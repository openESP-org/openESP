use anyhow::{Context, Result, bail};
use ddsfile::{D3DFormat, DxgiFormat};
use esp_formats::texture::{bc, bmp, dds};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Rgba8,
    /// Decoded PNG pixels; kept distinct so esp-check can name
    /// the source format instead of reporting uncompressed/BMP.
    Png,
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc4Snorm,
    Bc5,
    Bc5Snorm,
    Bc6hUf16,
    Bc6hSf16,
    Bc7,
}

pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct Texture {
    pub format: Format,
    pub mips: Vec<Mip>,
    pub flip_v: bool,
    /// DXT5 normal maps in the FSX/Prepar3D convention store X in alpha.
    pub normal_x_in_alpha: bool,
    /// Sampled values are already signed (BC4/BC5 SNORM kept
    /// compressed), so the shader must not expand them from 0..1.
    pub signed: bool,
}

pub fn gauge_bitmap(bytes: &[u8], alpha: bool, transparent: bool) -> Result<image::RgbaImage> {
    let bitmap = bmp::Bitmap::parse(bytes)?;
    let mut image = if alpha {
        bitmap.decode_alpha(image::Limits::default())?
    } else {
        bitmap.decode(image::Limits::default())?
    }
    .into_rgba8();
    if transparent && !alpha {
        for pixel in image.pixels_mut() {
            if pixel.0[..3] == [0, 0, 0] {
                pixel.0[3] = 0;
            }
        }
    }
    Ok(image)
}

impl Texture {
    pub fn load(path: &Path, compressed: bool) -> Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Self::from_bytes(&bytes, compressed)
            .with_context(|| format!("loading texture {}", path.display()))
    }

    pub fn from_bytes(bytes: &[u8], compressed: bool) -> Result<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            // PNG material textures use the same top-left origin
            // as DDS, so no vertical flip. The image crate is
            // already in the tree for BMP; its default limits cap
            // decoder allocation at 512 MiB.
            let image = image::ImageReader::with_format(
                std::io::Cursor::new(bytes),
                image::ImageFormat::Png,
            )
            .decode()?
            .into_rgba8();
            let mut texture = Self::rgba(image.width(), image.height(), image.into_raw(), false);
            texture.format = Format::Png;
            return Ok(texture);
        }
        if bytes.starts_with(b"DDS ") {
            let texture = dds::Texture::parse(bytes)?;
            if texture.layer_count() != 1 || texture.header().depth.unwrap_or(1) != 1 {
                bail!("expected a 2D texture");
            }
            // Legacy FourCC block formats plus the DX10 header forms
            // Prepar3D v4.4 and later PBR content uses (BC7 colour,
            // BC5 normals, BC4 masks), signed BC4/BC5, and BC6H HDR.
            let fourcc = texture
                .header()
                .spf
                .fourcc
                .as_ref()
                .map(|f| f.0.to_le_bytes());
            let format = match fourcc.as_ref() {
                Some(b"DXT1") => Some(Format::Bc1),
                // DXT2/DXT4 are the premultiplied-alpha spellings of
                // BC2/BC3. The blocks are identical; premultiplication
                // is not undone.
                Some(b"DXT2" | b"DXT3") => Some(Format::Bc2),
                Some(b"DXT4" | b"DXT5") => Some(Format::Bc3),
                Some(b"ATI1" | b"BC4U") => Some(Format::Bc4),
                Some(b"BC4S") => Some(Format::Bc4Snorm),
                Some(b"ATI2" | b"BC5U") => Some(Format::Bc5),
                Some(b"BC5S") => Some(Format::Bc5Snorm),
                _ => texture
                    .header10()
                    .and_then(|header| match header.dxgi_format {
                        DxgiFormat::BC1_UNorm | DxgiFormat::BC1_UNorm_sRGB => Some(Format::Bc1),
                        DxgiFormat::BC2_UNorm | DxgiFormat::BC2_UNorm_sRGB => Some(Format::Bc2),
                        DxgiFormat::BC3_UNorm | DxgiFormat::BC3_UNorm_sRGB => Some(Format::Bc3),
                        DxgiFormat::BC4_UNorm => Some(Format::Bc4),
                        DxgiFormat::BC4_SNorm => Some(Format::Bc4Snorm),
                        DxgiFormat::BC5_UNorm => Some(Format::Bc5),
                        DxgiFormat::BC5_SNorm => Some(Format::Bc5Snorm),
                        DxgiFormat::BC6H_UF16 => Some(Format::Bc6hUf16),
                        DxgiFormat::BC6H_SF16 => Some(Format::Bc6hSf16),
                        DxgiFormat::BC7_UNorm | DxgiFormat::BC7_UNorm_sRGB => Some(Format::Bc7),
                        _ => None,
                    }),
            };
            if compressed && let Some(format) = format {
                // Cap resident size at 2048: study aircraft ship
                // 8K panel textures, and keeping every top mip of
                // every material resident OOM-killed the FlyByWire
                // render. Lower mips carry the same image.
                let first = (0..texture.mip_count())
                    .find(|mip| {
                        texture
                            .surface(0, *mip)
                            .map(|surface| surface.width <= 2048 && surface.height <= 2048)
                            .unwrap_or(false)
                    })
                    .unwrap_or(0);
                let mips = (first..texture.mip_count())
                    .map(|mip| {
                        let surface = texture.surface(0, mip).context("missing DDS mip")?;
                        Ok(Mip {
                            width: surface.width,
                            height: surface.height,
                            data: surface.data.to_vec(),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                return Ok(Self {
                    format,
                    mips,
                    flip_v: false,
                    normal_x_in_alpha: format == Format::Bc3,
                    signed: matches!(format, Format::Bc4Snorm | Format::Bc5Snorm),
                });
            }
            if let Some(format) = format
                && matches!(
                    format,
                    Format::Bc4
                        | Format::Bc4Snorm
                        | Format::Bc5
                        | Format::Bc5Snorm
                        | Format::Bc6hUf16
                        | Format::Bc6hSf16
                )
            {
                return Self::decode_bc(&texture, format);
            }
            let mut decoder = dds_codec::Decoder::new(std::io::Cursor::new(bytes))?;
            let size = decoder.main_size();
            let length = u64::from(size.width) * u64::from(size.height) * 4;
            anyhow::ensure!(
                length <= 512 * 1024 * 1024,
                "decoded texture exceeds 512 MiB"
            );
            let mut data = Vec::new();
            data.try_reserve_exact(length as usize)?;
            data.resize(length as usize, 0);
            let view =
                dds_codec::ImageViewMut::new(&mut data, size, dds_codec::ColorFormat::RGBA_U8)
                    .context("invalid DDS output dimensions")?;
            decoder.read_surface(view)?;
            let mut image = Self::rgba(size.width, size.height, data, false);
            image.normal_x_in_alpha = format == Some(Format::Bc3);
            return Ok(image);
        }
        let bitmap = bmp::Bitmap::parse(bytes)?;
        if let Some(surface) = bitmap.compressed_surface()? {
            let format = match surface.format {
                D3DFormat::DXT1 => Format::Bc1,
                D3DFormat::DXT3 => Format::Bc2,
                D3DFormat::DXT5 => Format::Bc3,
                _ => bail!("unsupported compressed BMP"),
            };
            if !compressed {
                bail!("compressed BMP requires GPU BC texture support");
            }
            return Ok(Self {
                format,
                mips: vec![Mip {
                    width: surface.width,
                    height: surface.stored_height.unsigned_abs(),
                    data: surface.data.to_vec(),
                }],
                flip_v: true,
                normal_x_in_alpha: format == Format::Bc3,
                signed: false,
            });
        }
        let image = bitmap.decode(image::Limits::default())?.into_rgba8();
        Ok(Self::rgba(
            image.width(),
            image.height(),
            image.into_raw(),
            true,
        ))
    }

    pub fn rgba(width: u32, height: u32, data: Vec<u8>, flip_v: bool) -> Self {
        Self {
            format: Format::Rgba8,
            mips: vec![Mip {
                width,
                height,
                data,
            }],
            flip_v,
            normal_x_in_alpha: false,
            signed: false,
        }
    }

    /// CPU fallback when the GPU has no BC support. Signed values
    /// are biased into 0..1 so the shader expansion recovers them,
    /// and BC6H HDR values clamp to 0..1; both lose range compared
    /// with keeping the blocks compressed.
    fn decode_bc(texture: &dds::Texture, format: Format) -> Result<Self> {
        let surface = texture.surface(0, 0).context("missing DDS mip")?;
        let (width, height) = (surface.width, surface.height);
        let length = u64::from(width) * u64::from(height) * 4;
        anyhow::ensure!(
            length <= 512 * 1024 * 1024,
            "decoded texture exceeds 512 MiB"
        );
        let byte = |value: f32| {
            let value = if value.is_nan() { 0.0 } else { value };
            (value.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        let biased = |value: f32| byte(value * 0.5 + 0.5);
        let mut data = Vec::new();
        data.try_reserve_exact(length as usize)?;
        match format {
            Format::Bc4 | Format::Bc4Snorm => {
                let signed = format == Format::Bc4Snorm;
                for value in bc::decode_bc4(surface.data, width, height, signed)? {
                    let value = if signed { biased(value) } else { byte(value) };
                    data.extend([value, 0, 0, 255]);
                }
            }
            Format::Bc5 | Format::Bc5Snorm => {
                let signed = format == Format::Bc5Snorm;
                for [red, green] in bc::decode_bc5(surface.data, width, height, signed)? {
                    let map = |value| if signed { biased(value) } else { byte(value) };
                    data.extend([map(red), map(green), 0, 255]);
                }
            }
            Format::Bc6hUf16 | Format::Bc6hSf16 => {
                let signed = format == Format::Bc6hSf16;
                for [red, green, blue] in bc::decode_bc6h(surface.data, width, height, signed)? {
                    data.extend([byte(red), byte(green), byte(blue), 255]);
                }
            }
            _ => bail!("unsupported BC format for CPU decode"),
        }
        Ok(Self::rgba(width, height, data, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dds(format: D3DFormat, width: u32, height: u32) -> ddsfile::Dds {
        ddsfile::Dds::new_d3d(ddsfile::NewD3dParams {
            width,
            height,
            depth: None,
            format,
            mipmap_levels: None,
            caps2: None,
        })
        .unwrap()
    }
    fn bytes(dds: &ddsfile::Dds) -> Vec<u8> {
        let mut bytes = Vec::new();
        dds.write(&mut bytes).unwrap();
        bytes
    }
    #[test]
    fn decodes_uncompressed_bgra_and_preserves_alpha() {
        let mut dds = dds(D3DFormat::A8R8G8B8, 1, 1);
        dds.data.copy_from_slice(&[30, 20, 10, 40]);
        let bytes = bytes(&dds);
        let texture = Texture::from_bytes(&bytes, true).unwrap();
        assert_eq!(texture.format, Format::Rgba8);
        assert_eq!(texture.mips[0].data, [10, 20, 30, 40]);
        assert!(!texture.flip_v);
        for end in 0..bytes.len() {
            assert!(Texture::from_bytes(&bytes[..end], true).is_err());
        }
    }

    #[test]
    fn keeps_dx10_bc7_and_legacy_bc5_compressed() {
        // DX10 header naming BC7, as Prepar3D PBR textures ship.
        let mut bytes = bytes(&dds(D3DFormat::DXT5, 4, 4));
        bytes[84..88].copy_from_slice(b"DX10");
        let mut header10 = vec![0u8; 20];
        header10[..4].copy_from_slice(&98u32.to_le_bytes());
        header10[4..8].copy_from_slice(&3u32.to_le_bytes());
        header10[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes.splice(128..128, header10);
        let texture = Texture::from_bytes(&bytes, true).unwrap();
        assert_eq!(texture.format, Format::Bc7);
        assert_eq!(texture.mips[0].data.len(), 16);
        // DXT2/DXT4 spellings map to BC2/BC3 blocks.
        for (fourcc, format) in [(b"DXT2", Format::Bc2), (b"DXT4", Format::Bc3)] {
            let mut bytes = self::bytes(&dds(D3DFormat::DXT5, 4, 4));
            bytes[84..88].copy_from_slice(fourcc);
            assert_eq!(Texture::from_bytes(&bytes, true).unwrap().format, format);
        }
        // Legacy ATI2 FourCC is BC5.
        let mut bytes = self::bytes(&dds(D3DFormat::DXT5, 4, 4));
        bytes[84..88].copy_from_slice(b"ATI2");
        let texture = Texture::from_bytes(&bytes, true).unwrap();
        assert_eq!(texture.format, Format::Bc5);
    }

    #[test]
    fn gauge_black_key_and_alpha_are_explicit() {
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::bmp::BmpEncoder::new(&mut bytes);
        encoder
            .encode(&[0, 0, 0, 1, 1, 1], 2, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        let ordinary = gauge_bitmap(&bytes, false, false).unwrap();
        assert_eq!(ordinary.get_pixel(0, 0).0, [0, 0, 0, 255]);
        let transparent = gauge_bitmap(&bytes, false, true).unwrap();
        assert_eq!(transparent.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert_eq!(transparent.get_pixel(1, 0).0, [1, 1, 1, 255]);
        assert!(gauge_bitmap(&bytes, true, false).is_err());
        assert!(gauge_bitmap(b"invalid", false, true).is_err());

        // Alpha gauge shadows are black; the black color key must not erase them.
        let mut indexed = vec![0u8; 66];
        indexed[0..2].copy_from_slice(b"BM");
        indexed[2..6].copy_from_slice(&66u32.to_le_bytes());
        indexed[10..14].copy_from_slice(&62u32.to_le_bytes());
        indexed[14..18].copy_from_slice(&40u32.to_le_bytes());
        indexed[18..22].copy_from_slice(&1i32.to_le_bytes());
        indexed[22..26].copy_from_slice(&1i32.to_le_bytes());
        indexed[26..28].copy_from_slice(&1u16.to_le_bytes());
        indexed[28..30].copy_from_slice(&8u16.to_le_bytes());
        indexed[34..38].copy_from_slice(&4u32.to_le_bytes());
        indexed[46..50].copy_from_slice(&2u32.to_le_bytes());
        indexed[61] = 128;
        indexed[62] = 1;
        assert_eq!(
            gauge_bitmap(&indexed, true, true)
                .unwrap()
                .get_pixel(0, 0)
                .0,
            [0, 0, 0, 127]
        );
    }
    #[test]
    fn retains_bc_blocks_or_decodes_them_on_request() {
        let mut dds = dds(D3DFormat::DXT1, 4, 4);
        dds.data.copy_from_slice(&[0, 248, 0, 0, 0, 0, 0, 0]);
        let bytes = bytes(&dds);
        let compressed = Texture::from_bytes(&bytes, true).unwrap();
        assert_eq!(compressed.format, Format::Bc1);
        assert!(!compressed.normal_x_in_alpha);
        assert_eq!(compressed.mips[0].data, dds.data);
        let decoded = Texture::from_bytes(&bytes, false).unwrap();
        assert!(!decoded.normal_x_in_alpha);
        assert!(
            decoded.mips[0]
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p == &[255, 0, 0, 255])
        );
    }

    #[test]
    fn retains_dxt5_normal_packing_after_cpu_decode() {
        let bytes = bytes(&dds(D3DFormat::DXT5, 4, 4));
        assert!(Texture::from_bytes(&bytes, true).unwrap().normal_x_in_alpha);
        assert!(
            Texture::from_bytes(&bytes, false)
                .unwrap()
                .normal_x_in_alpha
        );
    }
    fn dx10(format: u32, block: &[u8]) -> Vec<u8> {
        let base = if block.len() == 8 {
            D3DFormat::DXT1
        } else {
            D3DFormat::DXT5
        };
        let mut dds = dds(base, 4, 4);
        dds.data.copy_from_slice(block);
        let mut bytes = bytes(&dds);
        bytes[84..88].copy_from_slice(b"DX10");
        let mut header10 = vec![0u8; 20];
        header10[..4].copy_from_slice(&format.to_le_bytes());
        header10[4..8].copy_from_slice(&3u32.to_le_bytes());
        header10[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes.splice(128..128, header10);
        bytes
    }

    #[test]
    fn keeps_signed_bc_and_bc6h_compressed_and_decodes_them() {
        // BC5 SNORM: red endpoints 127/-127 at code 2 is 5/7,
        // green endpoints 0/127 at code 7 is 1.
        let mut block = [0u8; 16];
        block[0] = 127;
        block[1] = (-127i8) as u8;
        block[8] = 0;
        block[9] = 127;
        for i in 0..16 {
            let bits = u64::from_le_bytes(block[..8].try_into().unwrap()) | 2u64 << (16 + 3 * i);
            block[..8].copy_from_slice(&bits.to_le_bytes());
            let bits = u64::from_le_bytes(block[8..].try_into().unwrap()) | 7u64 << (16 + 3 * i);
            block[8..].copy_from_slice(&bits.to_le_bytes());
        }
        let bytes = dx10(84, &block);
        let compressed = Texture::from_bytes(&bytes, true).unwrap();
        assert_eq!(compressed.format, Format::Bc5Snorm);
        assert!(compressed.signed);
        assert_eq!(compressed.mips[0].data, block);
        let decoded = Texture::from_bytes(&bytes, false).unwrap();
        assert!(!decoded.signed);
        // 5/7 biased into 0..1 is 219; 1 is 255.
        assert_eq!(decoded.mips[0].data[..4], [219, 255, 0, 255]);

        // Legacy BC4S FourCC, code 6 in the low branch is -1.
        let mut bytes = self::bytes(&dds(D3DFormat::DXT1, 4, 4));
        bytes[84..88].copy_from_slice(b"BC4S");
        bytes[128] = (-64i8) as u8;
        bytes[129] = 64;
        let mut bits = u64::from_le_bytes(bytes[128..136].try_into().unwrap());
        for i in 0..16 {
            bits |= 6u64 << (16 + 3 * i);
        }
        bytes[128..136].copy_from_slice(&bits.to_le_bytes());
        let compressed = Texture::from_bytes(&bytes, true).unwrap();
        assert_eq!(compressed.format, Format::Bc4Snorm);
        assert!(compressed.signed);
        let decoded = Texture::from_bytes(&bytes, false).unwrap();
        assert_eq!(decoded.mips[0].data[..4], [0, 0, 0, 255]);

        // BC6H UF16 mode 3 with endpoints (1, 65504, 0) and
        // (0, 0, 1); index 0 everywhere, HDR clamps on CPU decode.
        let mut bits = 3u128 | 495 << 5 | 1023 << 15 | 495 << 55;
        let bytes = dx10(95, &bits.to_le_bytes());
        let compressed = Texture::from_bytes(&bytes, true).unwrap();
        assert_eq!(compressed.format, Format::Bc6hUf16);
        assert!(!compressed.signed);
        let decoded = Texture::from_bytes(&bytes, false).unwrap();
        assert_eq!(decoded.mips[0].data[..4], [255, 255, 0, 255]);

        // BC6H SF16 mode 15, base (-1, 1, 0) as in the decoder
        // tests; the negative channel clamps to 0 on CPU decode.
        bits = 15;
        for (low, high, value) in [
            (5, 39, (-15856i16) as u16),
            (15, 49, 15856u16),
            (25, 59, 0u16),
        ] {
            bits |= u128::from(value & 0x3ff) << low;
            for i in 0..6 {
                bits |= u128::from((value >> (15 - i)) & 1) << (high + i);
            }
        }
        let bytes = dx10(96, &bits.to_le_bytes());
        assert_eq!(
            Texture::from_bytes(&bytes, true).unwrap().format,
            Format::Bc6hSf16
        );
        let decoded = Texture::from_bytes(&bytes, false).unwrap();
        assert_eq!(decoded.mips[0].data[..4], [0, 255, 0, 255]);

        // Truncation errors in both paths; a reserved BC6H mode
        // decodes to black instead of panicking.
        for end in 0..bytes.len() {
            assert!(Texture::from_bytes(&bytes[..end], true).is_err());
            assert!(Texture::from_bytes(&bytes[..end], false).is_err());
        }
        let bytes = dx10(95, &19u128.to_le_bytes());
        let decoded = Texture::from_bytes(&bytes, false).unwrap();
        assert_eq!(decoded.mips[0].data[..4], [0, 0, 0, 255]);
    }
    #[test]
    fn decodes_png_material_textures() {
        use image::ImageEncoder;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &[255, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 0, 10, 20, 30, 40],
                2,
                2,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        for compressed in [true, false] {
            let texture = Texture::from_bytes(&bytes, compressed).unwrap();
            assert_eq!(texture.format, Format::Png);
            assert!(!texture.flip_v);
            assert!(!texture.signed);
            assert_eq!(
                texture.mips[0].data,
                [255, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 0, 10, 20, 30, 40]
            );
        }
        // Grayscale and 16-bit PNGs convert to RGBA8.
        let mut gray = Vec::new();
        image::codecs::png::PngEncoder::new(&mut gray)
            .write_image(&[200, 90], 1, 1, image::ExtendedColorType::La8)
            .unwrap();
        let texture = Texture::from_bytes(&gray, true).unwrap();
        assert_eq!(texture.mips[0].data, [200, 200, 200, 90]);
        let mut deep = Vec::new();
        let pixels: Vec<u8> = [0x1234u16, 0xabcd, 0xff00, 0x8000]
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();
        image::codecs::png::PngEncoder::new(&mut deep)
            .write_image(&pixels, 1, 1, image::ExtendedColorType::Rgba16)
            .unwrap();
        let texture = Texture::from_bytes(&deep, true).unwrap();
        assert_eq!(texture.mips[0].data, [0x12, 0xab, 254, 0x80]);

        // Malformed PNGs error instead of panicking.
        assert!(Texture::from_bytes(&bytes[..8], true).is_err());
        assert!(Texture::from_bytes(&bytes[..bytes.len() / 2], true).is_err());
        let mut corrupt = bytes.clone();
        let last = corrupt.len() - 20;
        corrupt[last] ^= 0xff;
        assert!(Texture::from_bytes(&corrupt, true).is_err());
    }
}
