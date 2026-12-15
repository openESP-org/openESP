use binrw::BinRead;
use ddsfile::{D3DFormat, DataFormat};
use image::{DynamicImage, ImageDecoder, Limits, codecs::bmp::BmpDecoder};
use std::io::Cursor;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid BMP header: {0}")]
    Header(#[from] binrw::Error),
    #[error("invalid BMP file size, header size, or pixel offset")]
    Layout,
    #[error("unsupported extended BMP header size {0}")]
    UnsupportedHeader(usize),
    #[error("unsupported FS70 extension version {0}")]
    UnsupportedExtension(u32),
    #[error("invalid BMP dimensions or plane count")]
    Dimensions,
    #[error("explicit gauge alpha requires an 8-bit indexed or 32-bit uncompressed BMP")]
    AlphaFormat,
    #[error("unsupported BMP bit depth {0}")]
    UnsupportedBitDepth(u16),
    #[error("unsupported BMP compression {0} for {1}-bit pixels")]
    UnsupportedCompression(u32, u16),
    #[error("compressed BMP surface needs {required} bytes, found {available}")]
    TruncatedSurface { required: u64, available: usize },
    #[error("BMP decoding failed: {0}")]
    Decode(#[from] image::ImageError),
}

#[derive(Debug, Clone, PartialEq, Eq, BinRead)]
#[br(little, magic = b"BM")]
pub struct FileHeader {
    pub size: u32,
    pub reserved: [u16; 2],
    pub pixel_offset: u32,
}

#[derive(BinRead)]
#[br(little)]
struct InfoPrefix {
    _size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    compression: [u8; 4],
}

#[derive(Debug)]
pub struct CompressedSurface<'a> {
    pub width: u32,
    pub stored_height: i32,
    pub format: D3DFormat,
    pub row_pitch: usize,
    pub data: &'a [u8],
    pub remaining_data: &'a [u8],
}

#[derive(Debug)]
pub struct Bitmap<'a> {
    header: FileHeader,
    data: &'a [u8],
    dib_header: &'a [u8],
    metadata: &'a [u8],
    pixels: &'a [u8],
    trailing_data: &'a [u8],
}

impl<'a> Bitmap<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        let mut cursor = Cursor::new(bytes);
        let header = FileHeader::read(&mut cursor)?;
        let dib_size = u32::read_le(&mut cursor)?;
        let size = usize::try_from(header.size).map_err(|_| Error::Layout)?;
        let offset = usize::try_from(header.pixel_offset).map_err(|_| Error::Layout)?;
        let dib_end = usize::try_from(dib_size)
            .ok()
            .and_then(|size| 14usize.checked_add(size))
            .ok_or(Error::Layout)?;
        if dib_size < 12 || dib_end > offset || offset > size || size > bytes.len() {
            return Err(Error::Layout);
        }
        Ok(Self {
            header,
            data: &bytes[..size],
            dib_header: &bytes[14..dib_end],
            metadata: &bytes[dib_end..offset],
            pixels: &bytes[offset..size],
            trailing_data: &bytes[size..],
        })
    }

    pub fn header(&self) -> &FileHeader {
        &self.header
    }

    pub fn dib_header(&self) -> &'a [u8] {
        self.dib_header
    }

    pub fn metadata(&self) -> &'a [u8] {
        self.metadata
    }

    pub fn pixels(&self) -> &'a [u8] {
        self.pixels
    }

    pub fn trailing_data(&self) -> &'a [u8] {
        self.trailing_data
    }

    pub fn decode(&self, mut limits: Limits) -> Result<DynamicImage, Error> {
        let mut decoder = BmpDecoder::new(Cursor::new(self.data))?;
        decoder.set_limits(limits.clone())?;
        limits.reserve(decoder.total_bytes())?;
        Ok(DynamicImage::from_decoder(decoder)?)
    }

    pub fn decode_alpha(&self, mut limits: Limits) -> Result<DynamicImage, Error> {
        if !matches!(self.dib_header.len(), 40 | 108 | 124) {
            return Err(Error::UnsupportedHeader(self.dib_header.len()));
        }
        let info = InfoPrefix::read(&mut Cursor::new(self.dib_header))?;
        if !matches!(info.bits, 8 | 32) || info.compression != [0; 4] {
            return Err(Error::AlphaFormat);
        }
        if info.width <= 0 || info.height == 0 || info.planes != 1 {
            return Err(Error::Dimensions);
        }
        let width = info.width as usize;
        let rows = info.height.unsigned_abs() as usize;
        let stride = if info.bits == 8 {
            (u64::from(info.width as u32) + 3) & !3
        } else {
            u64::from(info.width as u32) * 4
        };
        if stride * rows as u64 > self.pixels.len() as u64 {
            return Err(Error::Layout);
        }
        limits.reserve(u64::from(info.width as u32) * rows as u64 * 4)?;
        let mut rgba = self.decode(limits)?.into_rgba8();
        // Indexed gauge palettes store transparency (255 is invisible), while
        // 32-bit BGRA pixels store opacity (255 is opaque).
        for (index, pixel) in rgba.pixels_mut().enumerate() {
            let y = index / width;
            let source_y = if info.height > 0 { rows - 1 - y } else { y };
            let row = source_y * stride as usize;
            pixel.0[3] = if info.bits == 8 {
                let entry = self.pixels[row + index % width] as usize;
                255 - *self.metadata.get(entry * 4 + 3).ok_or(Error::Layout)?
            } else {
                self.pixels[row + (index % width) * 4 + 3]
            };
        }
        Ok(DynamicImage::ImageRgba8(rgba))
    }

    pub fn compressed_surface(&self) -> Result<Option<CompressedSurface<'a>>, Error> {
        if !self.metadata.starts_with(b"FS70") {
            return Ok(None);
        }
        if self.dib_header.len() != 40 {
            return Err(Error::UnsupportedHeader(self.dib_header.len()));
        }
        let info = InfoPrefix::read(&mut Cursor::new(self.dib_header))?;
        let format = match &info.compression {
            b"DXT1" => D3DFormat::DXT1,
            b"DXT3" => D3DFormat::DXT3,
            b"DXT5" => D3DFormat::DXT5,
            _ => return Ok(None),
        };
        let version = u32::read_le(&mut Cursor::new(&self.metadata[4..]))?;
        if version != 20 {
            return Err(Error::UnsupportedExtension(version));
        }
        if self.metadata.len() < 20 {
            return Err(Error::Layout);
        }
        if info.width <= 0 || info.height == 0 || info.planes != 1 {
            return Err(Error::Dimensions);
        }
        let width = info.width as u32;
        let block_size = format.get_block_size().ok_or(Error::Layout)?;
        let pitch = u64::from(width.div_ceil(4)) * u64::from(block_size);
        let required = pitch * u64::from(info.height.unsigned_abs().div_ceil(4));
        let (data, remaining_data) = usize::try_from(required)
            .ok()
            .and_then(|size| self.pixels.split_at_checked(size))
            .ok_or(Error::TruncatedSurface {
                required,
                available: self.pixels.len(),
            })?;
        Ok(Some(CompressedSurface {
            width,
            stored_height: info.height,
            format,
            row_pitch: usize::try_from(pitch).map_err(|_| Error::Layout)?,
            data,
            remaining_data,
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DibInfo {
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u16,
    pub top_down: bool,
}

/// A DIB as stored in a PE RT_BITMAP resource: header, colour table and
/// pixels, with no BITMAPFILEHEADER in front. Decoding supplies that
/// header and goes through the same path as file bitmaps, so the alpha
/// conventions match: `decode` is opaque, `decode_alpha` reads the
/// explicit gauge alpha of 8-bit indexed and 32-bit bitmaps.
#[derive(Debug)]
pub struct Dib<'a> {
    data: &'a [u8],
    info: DibInfo,
    pixel_offset: usize,
}

impl<'a> Dib<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if data.len() > u32::MAX as usize - 14 {
            return Err(Error::Layout);
        }
        let field = |offset: usize| -> Result<u32, Error> {
            data.get(offset..offset + 4)
                .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
                .ok_or(Error::Layout)
        };
        let header_size = field(0)? as usize;
        let (width, height, planes, bits, compression, colors_used, palette_entry) =
            match header_size {
                12 => {
                    let short = |offset: usize| -> Result<u16, Error> {
                        data.get(offset..offset + 2)
                            .map(|bytes| u16::from_le_bytes(bytes.try_into().expect("2 bytes")))
                            .ok_or(Error::Layout)
                    };
                    (
                        i64::from(short(4)?),
                        i64::from(short(6)?),
                        short(8)?,
                        short(10)?,
                        0,
                        0,
                        3usize,
                    )
                }
                40 | 108 | 124 => (
                    i64::from(field(4)? as i32),
                    i64::from(field(8)? as i32),
                    (field(12)? & 0xffff) as u16,
                    (field(12)? >> 16) as u16,
                    field(16)?,
                    field(32)?,
                    4usize,
                ),
                size => return Err(Error::UnsupportedHeader(size)),
            };
        if data.len() < header_size {
            return Err(Error::Layout);
        }
        if width <= 0 || height == 0 || planes != 1 {
            return Err(Error::Dimensions);
        }
        if !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
            return Err(Error::UnsupportedBitDepth(bits));
        }
        let compression_ok = match compression {
            0 => true,
            1 => bits == 8,
            2 => bits == 4,
            3 => matches!(bits, 16 | 32),
            _ => false,
        };
        if !compression_ok {
            return Err(Error::UnsupportedCompression(compression, bits));
        }
        if height < 0 && matches!(compression, 1 | 2) {
            return Err(Error::Dimensions);
        }
        let palette_entries = if bits <= 8 {
            if colors_used > 1 << bits {
                return Err(Error::Layout);
            }
            if colors_used == 0 {
                1usize << bits
            } else {
                colors_used as usize
            }
        } else {
            colors_used as usize
        };
        // Bitfield masks sit between a 40-byte header and the colour
        // table; the 108/124-byte headers carry them inside the header.
        let masks = if compression == 3 && header_size == 40 {
            12
        } else {
            0
        };
        let pixel_offset = header_size
            .checked_add(masks)
            .and_then(|offset| {
                palette_entries
                    .checked_mul(palette_entry)
                    .and_then(|palette| offset.checked_add(palette))
            })
            .filter(|offset| *offset <= data.len())
            .ok_or(Error::Layout)?;
        if matches!(compression, 1 | 2) {
            if pixel_offset >= data.len() {
                return Err(Error::Layout);
            }
        } else {
            let stride = (width as u64 * u64::from(bits)).div_ceil(32) * 4;
            let required = stride * height.unsigned_abs();
            if pixel_offset as u64 + required > data.len() as u64 {
                return Err(Error::Layout);
            }
        }
        Ok(Self {
            data,
            info: DibInfo {
                width: width as u32,
                height: height.unsigned_abs() as u32,
                bits_per_pixel: bits,
                top_down: height < 0,
            },
            pixel_offset,
        })
    }

    pub fn info(&self) -> DibInfo {
        self.info
    }

    pub fn decode(&self, limits: Limits) -> Result<DynamicImage, Error> {
        Bitmap::parse(&self.file_bytes())?.decode(limits)
    }

    pub fn decode_alpha(&self, limits: Limits) -> Result<DynamicImage, Error> {
        Bitmap::parse(&self.file_bytes())?.decode_alpha(limits)
    }

    fn file_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(14 + self.data.len());
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&((14 + self.data.len()) as u32).to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&((14 + self.pixel_offset) as u32).to_le_bytes());
        bytes.extend_from_slice(self.data);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(
        width: i32,
        height: i32,
        bits: u16,
        compression: u32,
        metadata: &[u8],
        pixels: &[u8],
    ) -> Vec<u8> {
        let mut bytes = b"BM".to_vec();
        bytes.extend_from_slice(&(54 + metadata.len() as u32 + pixels.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&(54 + metadata.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(&compression.to_le_bytes());
        bytes.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[0; 8]);
        bytes.extend_from_slice(
            &(if bits <= 8 {
                metadata.len() as u32 / 4
            } else {
                0
            })
            .to_le_bytes(),
        );
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(metadata);
        bytes.extend_from_slice(pixels);
        bytes
    }

    fn fs70() -> [u8; 20] {
        let mut header = [0; 20];
        header[..4].copy_from_slice(b"FS70");
        header[4..8].copy_from_slice(&20u32.to_le_bytes());
        header[9] = 4;
        header[14] = 3;
        header
    }

    #[test]
    fn extracts_compressed_surfaces_without_interpreting_unknown_mip_fields() {
        for (compression, format, block_size) in [
            (*b"DXT1", D3DFormat::DXT1, 8),
            (*b"DXT3", D3DFormat::DXT3, 16),
            (*b"DXT5", D3DFormat::DXT5, 16),
        ] {
            let payload = vec![0xaa; block_size * 4 + 17];
            let bytes = bitmap(7, 5, 16, u32::from_le_bytes(compression), &fs70(), &payload);
            let bitmap = Bitmap::parse(&bytes).unwrap();
            let surface = bitmap.compressed_surface().unwrap().unwrap();
            assert_eq!(surface.width, 7);
            assert_eq!(surface.stored_height, 5);
            assert_eq!(surface.format, format);
            assert_eq!(surface.row_pitch, block_size * 2);
            assert_eq!(surface.data.len(), block_size * 4);
            assert_eq!(surface.remaining_data, [0xaa; 17]);
            assert_eq!(bitmap.metadata(), fs70());
            assert!(std::ptr::eq(surface.data.as_ptr(), bytes[74..].as_ptr()));
        }
        let bytes = bitmap(1, 1, 24, 0, &[], &[0; 4]);
        assert!(
            Bitmap::parse(&bytes)
                .unwrap()
                .compressed_surface()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn bounds_compressed_surfaces_and_rejects_unsupported_extensions() {
        let compression = u32::from_le_bytes(*b"DXT3");
        for size in 0..64 {
            let bytes = bitmap(7, 5, 16, compression, &fs70(), &vec![0; size]);
            assert!(matches!(
                Bitmap::parse(&bytes).unwrap().compressed_surface(),
                Err(Error::TruncatedSurface { required: 64, .. })
            ));
        }
        for (width, height) in [(0, 4), (-1, 4), (4, 0)] {
            let bytes = bitmap(width, height, 16, compression, &fs70(), &[0; 16]);
            assert!(matches!(
                Bitmap::parse(&bytes).unwrap().compressed_surface(),
                Err(Error::Dimensions)
            ));
        }
        let bytes = bitmap(i32::MAX, i32::MIN, 16, compression, &fs70(), &[]);
        assert!(matches!(
            Bitmap::parse(&bytes).unwrap().compressed_surface(),
            Err(Error::TruncatedSurface { .. })
        ));
        let mut extension = fs70();
        extension[4..8].copy_from_slice(&21u32.to_le_bytes());
        let bytes = bitmap(4, 4, 16, compression, &extension, &[0; 16]);
        assert!(matches!(
            Bitmap::parse(&bytes).unwrap().compressed_surface(),
            Err(Error::UnsupportedExtension(21))
        ));
        for size in 4..20 {
            let bytes = bitmap(4, 4, 16, compression, &fs70()[..size], &[0; 16]);
            assert!(Bitmap::parse(&bytes).unwrap().compressed_surface().is_err());
        }
    }

    #[test]
    fn decodes_explicit_gauge_alpha_without_changing_ordinary_bmp_semantics() {
        for height in [-2, 2] {
            let bytes = bitmap(
                2,
                height,
                32,
                0,
                &[],
                &[
                    0, 0, 255, 0, 0, 255, 0, 128, 255, 0, 0, 255, 255, 255, 255, 17,
                ],
            );
            let bmp = Bitmap::parse(&bytes).unwrap();
            let rgba = bmp.decode_alpha(Limits::default()).unwrap().into_rgba8();
            assert_eq!(rgba.dimensions(), (2, 2));
            let expected = if height < 0 {
                vec![
                    255, 0, 0, 0, 0, 255, 0, 128, 0, 0, 255, 255, 255, 255, 255, 17,
                ]
            } else {
                vec![
                    0, 0, 255, 255, 255, 255, 255, 17, 255, 0, 0, 0, 0, 255, 0, 128,
                ]
            };
            assert_eq!(rgba.as_raw(), &expected);
            assert!(
                bmp.decode(Limits::default())
                    .unwrap()
                    .into_rgba8()
                    .pixels()
                    .all(|pixel| pixel.0[3] == 255)
            );
            let mut limits = Limits::default();
            limits.max_alloc = Some(15);
            assert!(bmp.decode_alpha(limits).is_err());
        }
        let bytes = bitmap(1, 1, 24, 0, &[], &[0; 4]);
        assert!(matches!(
            Bitmap::parse(&bytes)
                .unwrap()
                .decode_alpha(Limits::default()),
            Err(Error::AlphaFormat)
        ));
        for size in 0..16 {
            let bytes = bitmap(2, 2, 32, 0, &[], &vec![0; size]);
            assert!(
                Bitmap::parse(&bytes)
                    .unwrap()
                    .decode_alpha(Limits::default())
                    .is_err()
            );
        }
    }

    #[test]
    fn decodes_indexed_gauge_alpha_with_padded_rows() {
        let palette = [0, 0, 0, 0, 0, 0, 0, 128, 255, 255, 255, 255];
        let pixels = [0, 1, 2, 0, 2, 1, 0, 0];
        for height in [-2, 2] {
            let bytes = bitmap(3, height, 8, 0, &palette, &pixels);
            let bmp = Bitmap::parse(&bytes).unwrap();
            let rgba = bmp.decode_alpha(Limits::default()).unwrap().into_rgba8();
            let alpha = rgba.pixels().map(|p| p.0[3]).collect::<Vec<_>>();
            assert_eq!(
                alpha,
                if height < 0 {
                    vec![255, 127, 0, 0, 127, 255]
                } else {
                    vec![0, 127, 255, 255, 127, 0]
                }
            );
            assert!(
                bmp.decode(Limits::default())
                    .unwrap()
                    .into_rgba8()
                    .pixels()
                    .all(|p| p.0[3] == 255)
            );
        }
        let truncated = bitmap(3, 2, 8, 0, &palette, &pixels[..7]);
        assert!(
            Bitmap::parse(&truncated)
                .unwrap()
                .decode_alpha(Limits::default())
                .is_err()
        );
    }

    #[test]
    fn decodes_padded_rows_and_both_orientations() {
        for height in [-2, 2] {
            let bytes = bitmap(1, height, 24, 0, &[], &[0, 0, 255, 99, 0, 255, 0, 99]);
            let bmp = Bitmap::parse(&bytes).unwrap();
            let image = bmp.decode(Limits::default()).unwrap().to_rgb8();
            assert_eq!(image.dimensions(), (1, 2));
            assert_eq!(
                image.as_raw(),
                if height < 0 {
                    &[255, 0, 0, 0, 255, 0]
                } else {
                    &[0, 255, 0, 255, 0, 0]
                }
            );
            assert_eq!(bmp.dib_header().len(), 40);
            assert!(bmp.metadata().is_empty());
        }
    }

    #[test]
    fn decodes_palettes_bitfields_and_rle() {
        let palette = [0, 0, 255, 0, 0, 255, 0, 255];
        for (bits, compression, pixels) in [
            (1, 0, &[0b01000000, 0, 0, 0][..]),
            (4, 0, &[0x01, 0, 0, 0][..]),
            (8, 0, &[0, 1, 0, 0][..]),
            (8, 1, &[1, 0, 1, 1, 0, 0, 0, 1][..]),
            (4, 2, &[2, 0x01, 0, 0, 0, 1][..]),
        ] {
            let bytes = bitmap(2, 1, bits, compression, &palette, pixels);
            let bmp = Bitmap::parse(&bytes).unwrap();
            assert_eq!(bmp.metadata(), palette);
            assert_eq!(
                bmp.decode(Limits::default()).unwrap().to_rgb8().as_raw(),
                &[255, 0, 0, 0, 255, 0]
            );
        }
        let masks: Vec<_> = [0xf800u32, 0x07e0, 0x001f]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let bytes = bitmap(2, 1, 16, 3, &masks, &[0, 248, 224, 7]);
        assert_eq!(
            Bitmap::parse(&bytes)
                .unwrap()
                .decode(Limits::default())
                .unwrap()
                .to_rgb8()
                .as_raw(),
            &[255, 0, 0, 0, 255, 0]
        );
    }

    #[test]
    fn bounds_files_and_decoded_allocations() {
        let bytes = bitmap(1, 1, 24, 0, &[], &[0, 0, 0, 0]);
        for end in 0..bytes.len() {
            assert!(Bitmap::parse(&bytes[..end]).is_err());
        }
        for (field, value) in [(2, 0u32), (10, 53), (10, u32::MAX), (14, u32::MAX)] {
            let mut corrupt = bytes.clone();
            corrupt[field..field + 4].copy_from_slice(&value.to_le_bytes());
            assert!(Bitmap::parse(&corrupt).is_err());
        }
        let mut limits = Limits::default();
        limits.max_alloc = Some(2);
        assert!(matches!(
            Bitmap::parse(&bytes).unwrap().decode(limits),
            Err(Error::Decode(image::ImageError::Limits(_)))
        ));
        let mut limits = Limits::default();
        limits.max_image_width = Some(0);
        assert!(Bitmap::parse(&bytes).unwrap().decode(limits).is_err());
        let mut trailing = bytes.clone();
        trailing.extend_from_slice(b"extra");
        let bmp = Bitmap::parse(&trailing).unwrap();
        assert_eq!(bmp.trailing_data(), b"extra");
        assert_eq!(bmp.pixels(), &[0, 0, 0, 0]);
        let bytes = bitmap(1, 1, 8, 1, &[0; 8], &[0]);
        assert!(
            Bitmap::parse(&bytes)
                .unwrap()
                .decode(Limits::default())
                .is_err()
        );
        let bytes = bitmap(0, 1, 24, 0, &[], &[]);
        assert!(
            Bitmap::parse(&bytes)
                .unwrap()
                .decode(Limits::default())
                .is_err()
        );
    }

    fn dib(
        width: i32,
        height: i32,
        bits: u16,
        compression: u32,
        metadata: &[u8],
        pixels: &[u8],
    ) -> Vec<u8> {
        bitmap(width, height, bits, compression, metadata, pixels)[14..].to_vec()
    }

    #[test]
    fn decodes_dib_bit_depths_and_orientations() {
        let palette = [0, 0, 255, 0, 0, 255, 0, 255];
        let masks: Vec<_> = [0xf800u32, 0x07e0, 0x001f]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        for (bits, compression, metadata, pixels) in [
            (1, 0, &palette[..], &[0b0100_0000, 0, 0, 0][..]),
            (4, 0, &palette[..], &[0x01, 0, 0, 0][..]),
            (8, 0, &palette[..], &[0, 1, 0, 0][..]),
            (8, 1, &palette[..], &[1, 0, 1, 1, 0, 0, 0, 1][..]),
            (4, 2, &palette[..], &[2, 0x01, 0, 0, 0, 1][..]),
            (16, 0, &[][..], &[0x00, 0x7c, 0xe0, 0x03][..]),
            (16, 3, &masks[..], &[0x00, 0xf8, 0xe0, 0x07][..]),
            (24, 0, &[][..], &[0, 0, 255, 0, 255, 0, 0, 0][..]),
            (32, 0, &[][..], &[0, 0, 255, 0, 0, 255, 0, 128][..]),
        ] {
            let bytes = dib(2, 1, bits, compression, metadata, pixels);
            let parsed = Dib::parse(&bytes).unwrap();
            assert_eq!(
                parsed.info(),
                DibInfo {
                    width: 2,
                    height: 1,
                    bits_per_pixel: bits,
                    top_down: false,
                }
            );
            let rgba = parsed.decode(Limits::default()).unwrap().into_rgba8();
            assert_eq!(
                rgba.as_raw(),
                &[255, 0, 0, 255, 0, 255, 0, 255],
                "bits {bits} compression {compression}"
            );
        }
        // 24-bit, red/green over blue/white, stored both ways up.
        let bottom_up = [255, 0, 0, 255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 0, 0];
        let top_down = [0, 0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0];
        for (height, pixels) in [(2, &bottom_up[..]), (-2, &top_down[..])] {
            let bytes = dib(2, height, 24, 0, &[], pixels);
            let parsed = Dib::parse(&bytes).unwrap();
            assert_eq!(parsed.info().top_down, height < 0);
            assert_eq!(
                parsed
                    .decode(Limits::default())
                    .unwrap()
                    .into_rgba8()
                    .as_raw(),
                &[
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255
                ]
            );
        }
    }

    #[test]
    fn decodes_dib_palettes_of_every_declared_size() {
        // colors_used = 0 means a full palette for the bit depth.
        for (bits, entries, pixels) in [
            (1u16, 2usize, &[0b0100_0000, 0, 0, 0][..]),
            (4, 16, &[0x01, 0, 0, 0][..]),
            (8, 256, &[0, 1, 0, 0][..]),
        ] {
            let mut palette = vec![0u8; entries * 4];
            palette[..8].copy_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0]);
            let mut bytes = dib(2, 1, bits, 0, &palette, pixels);
            bytes[32..36].copy_from_slice(&0u32.to_le_bytes());
            assert_eq!(
                Dib::parse(&bytes)
                    .unwrap()
                    .decode(Limits::default())
                    .unwrap()
                    .into_rgba8()
                    .as_raw(),
                &[255, 0, 0, 255, 0, 255, 0, 255],
                "bits {bits}"
            );
            let truncated = &bytes[..40 + entries * 2];
            assert!(Dib::parse(truncated).is_err(), "bits {bits}");
        }
        // A short declared palette puts pixels right after it, and a
        // palette may also precede direct-colour pixels.
        let palette = [0, 0, 255, 0, 0, 255, 0, 0];
        let bytes = dib(2, 1, 8, 0, &palette, &[1, 0, 0, 0]);
        assert_eq!(
            Dib::parse(&bytes)
                .unwrap()
                .decode(Limits::default())
                .unwrap()
                .into_rgba8()
                .as_raw(),
            &[0, 255, 0, 255, 255, 0, 0, 255]
        );
        let mut bytes = dib(2, 1, 24, 0, &palette, &[0, 0, 255, 0, 255, 0, 0, 0]);
        bytes[32..36].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            Dib::parse(&bytes)
                .unwrap()
                .decode(Limits::default())
                .unwrap()
                .into_rgba8()
                .as_raw(),
            &[255, 0, 0, 255, 0, 255, 0, 255]
        );
        let mut bytes = dib(2, 1, 8, 0, &palette, &[0, 1, 0, 0]);
        bytes[32..36].copy_from_slice(&257u32.to_le_bytes());
        assert!(matches!(Dib::parse(&bytes), Err(Error::Layout)));
    }

    #[test]
    fn decodes_core_and_extended_dib_headers() {
        // BITMAPCOREHEADER: 3-byte palette entries, always bottom-up.
        let mut core = Vec::new();
        core.extend_from_slice(&12u32.to_le_bytes());
        core.extend_from_slice(&2u16.to_le_bytes());
        core.extend_from_slice(&1u16.to_le_bytes());
        core.extend_from_slice(&1u16.to_le_bytes());
        core.extend_from_slice(&8u16.to_le_bytes());
        let mut palette = vec![0u8; 256 * 3];
        palette[..6].copy_from_slice(&[0, 0, 255, 0, 255, 0]);
        core.extend_from_slice(&palette);
        core.extend_from_slice(&[0, 1, 0, 0]);
        let parsed = Dib::parse(&core).unwrap();
        assert_eq!(parsed.info().bits_per_pixel, 8);
        assert!(!parsed.info().top_down);
        assert_eq!(
            parsed
                .decode(Limits::default())
                .unwrap()
                .into_rgba8()
                .as_raw(),
            &[255, 0, 0, 255, 0, 255, 0, 255]
        );
        assert!(matches!(
            parsed.decode_alpha(Limits::default()),
            Err(Error::UnsupportedHeader(12))
        ));

        for header_size in [108u32, 124] {
            let mut bytes = vec![0u8; header_size as usize];
            bytes[..4].copy_from_slice(&header_size.to_le_bytes());
            bytes[4..8].copy_from_slice(&2i32.to_le_bytes());
            bytes[8..12].copy_from_slice(&1i32.to_le_bytes());
            bytes[12..14].copy_from_slice(&1u16.to_le_bytes());
            bytes[14..16].copy_from_slice(&32u16.to_le_bytes());
            bytes.extend_from_slice(&[0, 0, 255, 17, 0, 255, 0, 128]);
            let parsed = Dib::parse(&bytes).unwrap();
            assert_eq!(
                parsed
                    .decode_alpha(Limits::default())
                    .unwrap()
                    .into_rgba8()
                    .as_raw(),
                &[255, 0, 0, 17, 0, 255, 0, 128],
                "header {header_size}"
            );
        }
    }

    #[test]
    fn decodes_dib_gauge_alpha() {
        let palette = [0, 0, 255, 0, 0, 255, 0, 128, 255, 255, 255, 255];
        let pixels = [0, 1, 2, 0, 2, 1, 0, 0];
        for height in [-2, 2] {
            let bytes = dib(3, height, 8, 0, &palette, &pixels);
            let rgba = Dib::parse(&bytes)
                .unwrap()
                .decode_alpha(Limits::default())
                .unwrap()
                .into_rgba8();
            let alpha: Vec<_> = rgba.pixels().map(|pixel| pixel.0[3]).collect();
            assert_eq!(
                alpha,
                if height < 0 {
                    vec![255, 127, 0, 0, 127, 255]
                } else {
                    vec![0, 127, 255, 255, 127, 0]
                }
            );
            let opaque = Dib::parse(&bytes)
                .unwrap()
                .decode(Limits::default())
                .unwrap()
                .into_rgba8();
            assert!(opaque.pixels().all(|pixel| pixel.0[3] == 255));
        }
        for height in [-1, 1] {
            let bytes = dib(2, height, 32, 0, &[], &[0, 0, 255, 0, 0, 255, 0, 128]);
            assert_eq!(
                Dib::parse(&bytes)
                    .unwrap()
                    .decode_alpha(Limits::default())
                    .unwrap()
                    .into_rgba8()
                    .as_raw(),
                &[255, 0, 0, 0, 0, 255, 0, 128]
            );
        }
        let bytes = dib(1, 1, 24, 0, &[], &[0, 0, 255, 0]);
        assert!(matches!(
            Dib::parse(&bytes).unwrap().decode_alpha(Limits::default()),
            Err(Error::AlphaFormat)
        ));
    }

    #[test]
    fn rejects_invalid_dibs() {
        let palette = [0, 0, 255, 0, 0, 255, 0, 0];
        let valid = dib(2, 1, 8, 0, &palette, &[0, 1, 0, 0]);
        for end in 0..valid.len() {
            assert!(Dib::parse(&valid[..end]).is_err(), "end {end}");
        }
        assert!(Dib::parse(&[]).is_err());
        for size in [0u32, 16, 39, 41, 52, 64, u32::MAX] {
            let mut bytes = valid.clone();
            bytes[..4].copy_from_slice(&size.to_le_bytes());
            assert!(
                matches!(Dib::parse(&bytes), Err(Error::UnsupportedHeader(_))),
                "size {size}"
            );
        }
        for (width, height) in [(0, 1), (-2, 1), (2, 0)] {
            let bytes = dib(width, height, 24, 0, &[], &[0; 8]);
            assert!(matches!(Dib::parse(&bytes), Err(Error::Dimensions)));
        }
        let mut bytes = valid.clone();
        bytes[12..14].copy_from_slice(&2u16.to_le_bytes());
        assert!(matches!(Dib::parse(&bytes), Err(Error::Dimensions)));
        for bits in [0u16, 2, 15, 64] {
            let bytes = dib(2, 1, bits, 0, &[], &[0; 16]);
            assert!(
                matches!(Dib::parse(&bytes), Err(Error::UnsupportedBitDepth(_))),
                "bits {bits}"
            );
        }
        for (bits, compression) in [(24, 1), (8, 2), (8, 3), (24, 4), (24, 5), (16, 9)] {
            let bytes = dib(2, 1, bits, compression, &palette, &[0; 16]);
            assert!(
                matches!(Dib::parse(&bytes), Err(Error::UnsupportedCompression(_, _))),
                "bits {bits} compression {compression}"
            );
        }
        // RLE bitmaps cannot be top-down.
        let bytes = dib(2, -1, 8, 1, &palette, &[1, 0, 0, 1]);
        assert!(matches!(Dib::parse(&bytes), Err(Error::Dimensions)));
        // Declared pixels must be present, however large the header claims.
        for (width, height) in [(100_000, 100_000), (i32::MAX, i32::MAX), (2, i32::MIN)] {
            let bytes = dib(width, height, 24, 0, &[], &[0; 8]);
            assert!(Dib::parse(&bytes).is_err(), "{width}x{height}");
        }
        let mut limits = Limits::default();
        limits.max_alloc = Some(1);
        assert!(Dib::parse(&valid).unwrap().decode(limits).is_err());
        let mut limits = Limits::default();
        limits.max_image_width = Some(1);
        assert!(Dib::parse(&valid).unwrap().decode(limits).is_err());
    }

    #[test]
    fn preserves_unsupported_compression_and_header_extensions() {
        let metadata = b"FS70\x14\0\0\0\0\x04\0\0\0\0\0\0\0\0\0\0";
        let bytes = bitmap(4, 4, 16, u32::from_le_bytes(*b"DXT3"), metadata, &[0; 16]);
        let bmp = Bitmap::parse(&bytes).unwrap();
        assert_eq!(bmp.metadata(), metadata);
        assert_eq!(bmp.pixels(), [0; 16]);
        assert!(matches!(
            bmp.decode(Limits::default()),
            Err(Error::Decode(image::ImageError::Decoding(_)))
        ));
    }
}
