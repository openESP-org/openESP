//! CPU decoding for BC4, BC5 and BC6H blocks, following the
//! Khronos Data Format Specification sections 19 and 20.2 (which
//! restate the Direct3D definitions). BC1 to BC3 and BC7 keep using
//! the `dds` crate in esp-assets; these formats need signed and
//! HDR values that an RGBA8 decode would clamp away.

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid BC image dimensions {width}x{height}")]
    Dimensions { width: u32, height: u32 },
    #[error("truncated BC image: need {expected} bytes, found {actual}")]
    Truncated { expected: u64, actual: usize },
}

fn bc4_palette(block: &[u8; 8], signed: bool) -> [f32; 8] {
    let (a, b) = if signed {
        let value = |byte: u8| {
            let value = i32::from(byte as i8);
            if value == -128 {
                -1.0
            } else {
                value as f32 / 127.0
            }
        };
        (value(block[0]), value(block[1]))
    } else {
        (f32::from(block[0]) / 255.0, f32::from(block[1]) / 255.0)
    };
    let greater = if signed {
        (block[0] as i8) > (block[1] as i8)
    } else {
        block[0] > block[1]
    };
    if greater {
        [
            a,
            b,
            (6.0 * a + b) / 7.0,
            (5.0 * a + 2.0 * b) / 7.0,
            (4.0 * a + 3.0 * b) / 7.0,
            (3.0 * a + 4.0 * b) / 7.0,
            (2.0 * a + 5.0 * b) / 7.0,
            (a + 6.0 * b) / 7.0,
        ]
    } else {
        let (min, max) = if signed { (-1.0, 1.0) } else { (0.0, 1.0) };
        [
            a,
            b,
            (4.0 * a + b) / 5.0,
            (3.0 * a + 2.0 * b) / 5.0,
            (2.0 * a + 3.0 * b) / 5.0,
            (a + 4.0 * b) / 5.0,
            min,
            max,
        ]
    }
}

pub fn decode_bc4_block(block: &[u8; 8], signed: bool) -> [f32; 16] {
    let palette = bc4_palette(block, signed);
    let bits = u64::from_le_bytes(*block) >> 16;
    std::array::from_fn(|i| palette[((bits >> (3 * i)) & 7) as usize])
}

pub fn decode_bc5_block(block: &[u8; 16], signed: bool) -> [[f32; 2]; 16] {
    let red = decode_bc4_block(block[..8].try_into().unwrap(), signed);
    let green = decode_bc4_block(block[8..].try_into().unwrap(), signed);
    std::array::from_fn(|i| [red[i], green[i]])
}

// BC6H endpoint slots are endpoint * 3 + channel (R0, G0, B0, R1,
// ... B3); slot 12 is the partition index. Each layout step is
// (slot, low bit, high bit, reversed): stream bits fill the slot
// from its low bit upward, or from its high bit downward when
// reversed (the `10..11` and `10..15` ranges in the spec table).
type Step = (u8, u8, u8, bool);
const fn s(slot: u8, low: u8, high: u8) -> Step {
    (slot, low, high, false)
}
const fn r(slot: u8, low: u8, high: u8) -> Step {
    (slot, low, high, true)
}

struct Mode {
    transformed: bool,
    partition: bool,
    endpoint_bits: u32,
    delta_bits: [u32; 3],
    layout: &'static [Step],
}

const fn mode(
    transformed: bool,
    partition: bool,
    endpoint_bits: u32,
    delta_bits: [u32; 3],
    layout: &'static [Step],
) -> Mode {
    Mode {
        transformed,
        partition,
        endpoint_bits,
        delta_bits,
        layout,
    }
}

// Mode numbers are the low two bits when they are below two, else
// the low five bits. Layouts transcribed from DFS Table 122.
#[rustfmt::skip]
const MODES: &[(u32, Mode)] = &[
    (0, mode(true, true, 10, [5, 5, 5], &[
        s(7, 4, 4), s(8, 4, 4), s(11, 4, 4), s(0, 0, 9), s(1, 0, 9), s(2, 0, 9),
        s(3, 0, 4), s(10, 4, 4), s(7, 0, 3), s(4, 0, 4), s(11, 0, 0), s(10, 0, 3),
        s(5, 0, 4), s(11, 1, 1), s(8, 0, 3), s(6, 0, 4), s(11, 2, 2), s(9, 0, 4),
        s(11, 3, 3),
    ])),
    (1, mode(true, true, 7, [6, 6, 6], &[
        s(7, 5, 5), s(10, 4, 4), s(10, 5, 5), s(0, 0, 6), s(11, 0, 0), s(11, 1, 1),
        s(8, 4, 4), s(1, 0, 6), s(8, 5, 5), s(11, 2, 2), s(7, 4, 4), s(2, 0, 6),
        s(11, 3, 3), s(11, 5, 5), s(11, 4, 4), s(3, 0, 5), s(7, 0, 3), s(4, 0, 5),
        s(10, 0, 3), s(5, 0, 5), s(8, 0, 3), s(6, 0, 5), s(9, 0, 5),
    ])),
    (2, mode(true, true, 11, [5, 4, 4], &[
        s(0, 0, 9), s(1, 0, 9), s(2, 0, 9), s(3, 0, 4), s(0, 10, 10), s(7, 0, 3),
        s(4, 0, 3), s(1, 10, 10), s(11, 0, 0), s(10, 0, 3), s(5, 0, 3), s(2, 10, 10),
        s(11, 1, 1), s(8, 0, 3), s(6, 0, 4), s(11, 2, 2), s(9, 0, 4), s(11, 3, 3),
    ])),
    (6, mode(true, true, 11, [4, 5, 4], &[
        s(0, 0, 9), s(1, 0, 9), s(2, 0, 9), s(3, 0, 3), s(0, 10, 10), s(10, 4, 4),
        s(7, 0, 3), s(4, 0, 4), s(1, 10, 10), s(10, 0, 3), s(5, 0, 3), s(2, 10, 10),
        s(11, 1, 1), s(8, 0, 3), s(6, 0, 3), s(11, 0, 0), s(11, 2, 2), s(9, 0, 3),
        s(7, 4, 4), s(11, 3, 3),
    ])),
    (10, mode(true, true, 11, [4, 4, 5], &[
        s(0, 0, 9), s(1, 0, 9), s(2, 0, 9), s(3, 0, 3), s(0, 10, 10), s(8, 4, 4),
        s(7, 0, 3), s(4, 0, 3), s(1, 10, 10), s(11, 0, 0), s(10, 0, 3), s(5, 0, 4),
        s(2, 10, 10), s(8, 0, 3), s(6, 0, 3), s(11, 1, 1), s(11, 2, 2), s(9, 0, 3),
        s(11, 4, 4), s(11, 3, 3),
    ])),
    (14, mode(true, true, 9, [5, 5, 5], &[
        s(0, 0, 8), s(8, 4, 4), s(1, 0, 8), s(7, 4, 4), s(2, 0, 8), s(11, 4, 4),
        s(3, 0, 4), s(10, 4, 4), s(7, 0, 3), s(4, 0, 4), s(11, 0, 0), s(10, 0, 3),
        s(5, 0, 4), s(11, 1, 1), s(8, 0, 3), s(6, 0, 4), s(11, 2, 2), s(9, 0, 4),
        s(11, 3, 3),
    ])),
    (18, mode(true, true, 8, [6, 5, 5], &[
        s(0, 0, 7), s(10, 4, 4), s(8, 4, 4), s(1, 0, 7), s(11, 2, 2), s(7, 4, 4),
        s(2, 0, 7), s(11, 3, 3), s(11, 4, 4), s(3, 0, 5), s(7, 0, 3), s(4, 0, 4),
        s(11, 0, 0), s(10, 0, 3), s(5, 0, 4), s(11, 1, 1), s(8, 0, 3), s(6, 0, 5),
        s(9, 0, 5),
    ])),
    (22, mode(true, true, 8, [5, 6, 5], &[
        s(0, 0, 7), s(11, 0, 0), s(8, 4, 4), s(1, 0, 7), s(7, 5, 5), s(7, 4, 4),
        s(2, 0, 7), s(10, 5, 5), s(11, 4, 4), s(3, 0, 4), s(10, 4, 4), s(7, 0, 3),
        s(4, 0, 5), s(10, 0, 3), s(5, 0, 4), s(11, 1, 1), s(8, 0, 3), s(6, 0, 4),
        s(11, 2, 2), s(9, 0, 4), s(11, 3, 3),
    ])),
    (26, mode(true, true, 8, [5, 5, 6], &[
        s(0, 0, 7), s(11, 1, 1), s(8, 4, 4), s(1, 0, 7), s(8, 5, 5), s(7, 4, 4),
        s(2, 0, 7), s(11, 5, 5), s(11, 4, 4), s(3, 0, 4), s(10, 4, 4), s(7, 0, 3),
        s(4, 0, 4), s(11, 0, 0), s(10, 0, 3), s(5, 0, 5), s(8, 0, 3), s(6, 0, 4),
        s(11, 2, 2), s(9, 0, 4), s(11, 3, 3),
    ])),
    (30, mode(false, true, 6, [6, 6, 6], &[
        s(0, 0, 5), s(10, 4, 4), s(11, 0, 0), s(11, 1, 1), s(8, 4, 4), s(1, 0, 5),
        s(7, 5, 5), s(8, 5, 5), s(11, 2, 2), s(7, 4, 4), s(2, 0, 5), s(10, 5, 5),
        s(11, 3, 3), s(11, 5, 5), s(11, 4, 4), s(3, 0, 5), s(7, 0, 3), s(4, 0, 5),
        s(10, 0, 3), s(5, 0, 5), s(8, 0, 3), s(6, 0, 5), s(9, 0, 5),
    ])),
    (3, mode(false, false, 10, [10, 10, 10], &[
        s(0, 0, 9), s(1, 0, 9), s(2, 0, 9), s(3, 0, 9), s(4, 0, 9), s(5, 0, 9),
    ])),
    (7, mode(true, false, 11, [9, 9, 9], &[
        s(0, 0, 9), s(1, 0, 9), s(2, 0, 9), s(3, 0, 8), s(0, 10, 10), s(4, 0, 8),
        s(1, 10, 10), s(5, 0, 8), s(2, 10, 10),
    ])),
    (11, mode(true, false, 12, [8, 8, 8], &[
        s(0, 0, 9), s(1, 0, 9), s(2, 0, 9), s(3, 0, 7), r(0, 10, 11), s(4, 0, 7),
        r(1, 10, 11), s(5, 0, 7), r(2, 10, 11),
    ])),
    (15, mode(true, false, 16, [4, 4, 4], &[
        s(0, 0, 9), s(1, 0, 9), s(2, 0, 9), s(3, 0, 3), r(0, 10, 15), s(4, 0, 3),
        r(1, 10, 15), s(5, 0, 3), r(2, 10, 15),
    ])),
];

// Subset 1 membership per texel (bit y * 4 + x), the first half of
// DFS Table 114, and the subset 1 anchor texel from Table 118.
#[rustfmt::skip]
const PARTITIONS: [u16; 32] = [
    0xcccc, 0x8888, 0xeeee, 0xecc8, 0xc880, 0xfeec, 0xfec8, 0xec80,
    0xc800, 0xffec, 0xfe80, 0xe800, 0xffe8, 0xff00, 0xfff0, 0xf000,
    0xf710, 0x008e, 0x7100, 0x08ce, 0x008c, 0x7310, 0x3100, 0x8cce,
    0x088c, 0x3110, 0x6666, 0x366c, 0x17e8, 0x0ff0, 0x718e, 0x399c,
];
#[rustfmt::skip]
const ANCHORS: [usize; 32] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2,
];

const WEIGHTS3: [i32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
const WEIGHTS4: [i32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

fn sign_extend(value: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((value << shift) as i32) >> shift
}

fn unquantize(value: i32, signed: bool, bits: u32) -> i32 {
    if !signed {
        if bits >= 15 {
            value
        } else if value == 0 {
            0
        } else if value == (1 << bits) - 1 {
            0xffff
        } else {
            ((value << 15) + 0x4000) >> (bits - 1)
        }
    } else if bits >= 16 {
        value
    } else {
        let magnitude = value.unsigned_abs() as i32;
        let unquantized = if magnitude == 0 {
            0
        } else if magnitude >= (1 << (bits - 1)) - 1 {
            0x7fff
        } else {
            ((magnitude << 15) + 0x4000) >> (bits - 1)
        };
        if value < 0 { -unquantized } else { unquantized }
    }
}

fn finish_unquantize(value: i32, signed: bool) -> u16 {
    if signed {
        let scaled = (value.unsigned_abs() * 31) >> 5;
        let sign = if value < 0 { 0x8000 } else { 0 };
        (sign | scaled) as u16
    } else {
        ((value * 31) >> 6) as u16
    }
}

fn half_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let mantissa = f32::from(bits & 0x3ff);
    match exponent {
        0 => sign * mantissa * f32::powi(2.0, -24),
        31 => {
            if mantissa == 0.0 {
                sign * f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => sign * (1.0 + mantissa / 1024.0) * f32::powi(2.0, exponent - 15),
    }
}

pub fn decode_bc6h_block(block: &[u8; 16], signed: bool) -> [[f32; 3]; 16] {
    let bits = u128::from_le_bytes(*block);
    let low = (bits & 3) as u32;
    let number = if low < 2 { low } else { (bits & 31) as u32 };
    let Some((_, mode)) = MODES.iter().find(|(n, _)| *n == number) else {
        // Reserved modes decode to zero, per spec.
        return [[0.0; 3]; 16];
    };
    let mut raw = [0u32; 12];
    let mut position = if number < 2 { 2 } else { 5 };
    for &(slot, low, high, reversed) in mode.layout {
        for offset in 0..=(high - low) {
            let bit = if reversed {
                high - offset
            } else {
                low + offset
            };
            if (bits >> position) & 1 != 0 {
                raw[slot as usize] |= 1 << bit;
            }
            position += 1;
        }
    }
    let partition = if mode.partition {
        let value = ((bits >> position) & 31) as usize;
        position += 5;
        value
    } else {
        0
    };

    let endpoint_bits = mode.endpoint_bits;
    let mut endpoints = [[0i32; 3]; 4];
    for channel in 0..3 {
        let base = raw[channel];
        endpoints[0][channel] = if signed {
            sign_extend(base, endpoint_bits)
        } else {
            base as i32
        };
        for endpoint in 1..4 {
            let value = raw[endpoint * 3 + channel];
            endpoints[endpoint][channel] = if mode.transformed {
                let delta = sign_extend(value, mode.delta_bits[channel]);
                let wrapped = (base as i32 + delta) & ((1 << endpoint_bits) - 1);
                if signed {
                    sign_extend(wrapped as u32, endpoint_bits)
                } else {
                    wrapped
                }
            } else if signed {
                sign_extend(value, endpoint_bits)
            } else {
                value as i32
            };
        }
    }
    let endpoints: [[i32; 3]; 4] = std::array::from_fn(|endpoint| {
        std::array::from_fn(|channel| {
            unquantize(endpoints[endpoint][channel], signed, endpoint_bits)
        })
    });

    let index_bits = if mode.partition { 3 } else { 4 };
    let anchor = ANCHORS[partition];
    std::array::from_fn(|texel| {
        let subset = if mode.partition && (PARTITIONS[partition] >> texel) & 1 != 0 {
            1
        } else {
            0
        };
        let offset = match texel {
            0 => position,
            _ if !mode.partition || texel <= anchor => position + index_bits * texel - 1,
            _ => position + index_bits * texel - 2,
        };
        let width = if texel == 0 || (mode.partition && texel == anchor) {
            index_bits - 1
        } else {
            index_bits
        };
        let index = ((bits >> offset) & ((1u128 << width) - 1)) as usize;
        let weight = if mode.partition {
            WEIGHTS3[index]
        } else {
            WEIGHTS4[index]
        };
        std::array::from_fn(|channel| {
            let a = endpoints[subset * 2][channel];
            let b = endpoints[subset * 2 + 1][channel];
            let interpolated = ((64 - weight) * a + weight * b + 32) >> 6;
            half_to_f32(finish_unquantize(interpolated, signed))
        })
    })
}

fn decode_image<const N: usize, T>(
    data: &[u8],
    width: u32,
    height: u32,
    block: impl Fn(&[u8; N]) -> [T; 16],
) -> Result<Vec<T>, Error>
where
    T: Copy + Default,
{
    if width == 0 || height == 0 {
        return Err(Error::Dimensions { width, height });
    }
    let blocks_wide = u64::from(width.div_ceil(4));
    let blocks_high = u64::from(height.div_ceil(4));
    let expected = blocks_wide
        .checked_mul(blocks_high)
        .and_then(|blocks| blocks.checked_mul(N as u64))
        .unwrap_or(u64::MAX);
    if expected > data.len() as u64 {
        return Err(Error::Truncated {
            expected,
            actual: data.len(),
        });
    }
    let pixels = u64::from(width) * u64::from(height);
    let mut out = Vec::new();
    out.try_reserve_exact(pixels as usize)
        .map_err(|_| Error::Dimensions { width, height })?;
    out.resize(pixels as usize, T::default());
    for by in 0..blocks_high as usize {
        for bx in 0..blocks_wide as usize {
            let start = (by * blocks_wide as usize + bx) * N;
            let texels = block(data[start..start + N].try_into().unwrap());
            for y in 0..4 {
                for x in 0..4 {
                    let (px, py) = (bx * 4 + x, by * 4 + y);
                    if px < width as usize && py < height as usize {
                        out[py * width as usize + px] = texels[y * 4 + x];
                    }
                }
            }
        }
    }
    Ok(out)
}

pub fn decode_bc4(data: &[u8], width: u32, height: u32, signed: bool) -> Result<Vec<f32>, Error> {
    decode_image(data, width, height, |block| decode_bc4_block(block, signed))
}

pub fn decode_bc5(
    data: &[u8],
    width: u32,
    height: u32,
    signed: bool,
) -> Result<Vec<[f32; 2]>, Error> {
    decode_image(data, width, height, |block| decode_bc5_block(block, signed))
}

pub fn decode_bc6h(
    data: &[u8],
    width: u32,
    height: u32,
    signed: bool,
) -> Result<Vec<[f32; 3]>, Error> {
    decode_image(data, width, height, |block| {
        decode_bc6h_block(block, signed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bc4_block(a: u8, b: u8, codes: [u8; 16]) -> [u8; 8] {
        let mut bits = u64::from(a) | u64::from(b) << 8;
        for (i, code) in codes.iter().enumerate() {
            bits |= u64::from(code & 7) << (16 + 3 * i);
        }
        bits.to_le_bytes()
    }

    #[test]
    fn bc4_signed_interpolates_between_endpoints() {
        // Endpoints 127 and -127 decode to 1 and -1; codes 2..7
        // step by sevenths between them.
        let codes: [u8; 16] = std::array::from_fn(|i| (i % 8) as u8);
        let texels = decode_bc4_block(&bc4_block(127, (-127i8) as u8, codes), true);
        let expected = [
            1.0,
            -1.0,
            5.0 / 7.0,
            3.0 / 7.0,
            1.0 / 7.0,
            -1.0 / 7.0,
            -3.0 / 7.0,
            -5.0 / 7.0,
        ];
        assert_eq!(&texels[..8], &expected);
        assert_eq!(&texels[8..], &expected);
    }

    #[test]
    fn bc4_signed_low_branch_has_extreme_codes() {
        // -64 <= 64, so codes 2..5 step by fifths and codes 6 and
        // 7 are -1 and 1 exactly.
        let codes: [u8; 16] = std::array::from_fn(|i| (i % 8) as u8);
        let texels = decode_bc4_block(&bc4_block((-64i8) as u8, 64, codes), true);
        assert_eq!(texels[0], -64.0 / 127.0);
        assert_eq!(texels[1], 64.0 / 127.0);
        assert_eq!(texels[2], -192.0 / 635.0);
        assert_eq!(texels[5], 192.0 / 635.0);
        assert_eq!(texels[6], -1.0);
        assert_eq!(texels[7], 1.0);
        // -128 also decodes to -1.
        let texels = decode_bc4_block(&bc4_block((-128i8) as u8, 127, [0; 16]), true);
        assert_eq!(texels, [-1.0; 16]);
    }

    #[test]
    fn bc5_signed_decodes_both_channels() {
        let mut block = [0u8; 16];
        block[..8].copy_from_slice(&bc4_block(127, (-127i8) as u8, [2; 16]));
        block[8..].copy_from_slice(&bc4_block(0, 127, [7; 16]));
        // Red code 2 is 5/7; green 0 <= 127 so code 7 is 1.
        assert_eq!(decode_bc5_block(&block, true), [[5.0 / 7.0, 1.0]; 16]);
    }

    struct Bits(u128);
    impl Bits {
        fn set(&mut self, position: u32, width: u32, value: u128) {
            self.0 |= (value & ((1u128 << width) - 1)) << position;
        }
        fn block(&self) -> [u8; 16] {
            self.0.to_le_bytes()
        }
    }

    #[test]
    fn bc6h_uf16_explicit_endpoints_and_weights() {
        // Mode 3: two explicit 10-bit endpoints per channel.
        // 495 unquantizes to 31712, which finish-unquantizes to
        // half 0x3c00 = 1.0; 1023 maps to 0x7bff = 65504.
        let mut bits = Bits(0);
        bits.set(0, 5, 3);
        bits.set(5, 10, 495); // R0
        bits.set(15, 10, 1023); // G0
        bits.set(25, 10, 0); // B0
        bits.set(35, 10, 0); // R1
        bits.set(45, 10, 0); // G1
        bits.set(55, 10, 495); // B1
        // Texel 1 index 15 (all endpoint 1), texel 2 index 8
        // (weight 34), the rest index 0. Indices start at bit 65;
        // texel 0 stores only 3 of its 4 bits.
        bits.set(65 + 4 - 1, 4, 15);
        bits.set(65 + 8 - 1, 4, 8);
        let texels = decode_bc6h_block(&bits.block(), false);
        assert_eq!(texels[0], [1.0, 65504.0, 0.0]);
        assert_eq!(texels[1], [0.0, 0.0, 1.0]);
        // R at weight 34: ((30 * 31712) + 32) >> 6 = 14865, then
        // (14865 * 31) >> 6 = 7200 = half 0x1c20 = 1.03125 / 256.
        assert_eq!(texels[2][0], 1.03125 / 256.0);
        assert_eq!(texels[3], [1.0, 65504.0, 0.0]);
    }

    #[test]
    fn bc6h_sf16_full_precision_endpoints() {
        // Mode 15: 16-bit base endpoint, 4-bit delta. The base
        // high bits are stored reversed after the delta. A base of
        // -15856 finish-unquantizes to half 0xbc00 = -1.0, and
        // 15856 to 1.0.
        let mut bits = Bits(0);
        bits.set(0, 5, 15);
        let base = |bits: &mut Bits, low: u32, high: u32, value: u16| {
            bits.set(low, 10, u128::from(value & 0x3ff));
            for i in 0..6 {
                bits.set(high + i, 1, u128::from((value >> (15 - i)) & 1));
            }
        };
        base(&mut bits, 5, 39, (-15856i16) as u16); // R0
        base(&mut bits, 15, 49, 15856); // G0
        base(&mut bits, 25, 59, 0); // B0
        // Zero deltas at bits 35, 45, 55: endpoint 1 equals 0.
        let texels = decode_bc6h_block(&bits.block(), true);
        assert_eq!(texels, [[-1.0, 1.0, 0.0]; 16]);
    }

    #[test]
    fn bc6h_two_subset_delta_and_partition() {
        // Mode 0, partition 0: left half subset 0, right half
        // subset 1. R0 = 16 unquantizes to 1056 and finish-
        // unquantizes to half 0x01ff = 511 * 2^-24. The subset 1
        // red endpoint is R0 plus a -16 delta, so exactly 0.
        let mut bits = Bits(0);
        bits.set(5, 10, 16); // R0, after the 2 mode bits and 3 stray bits
        bits.set(65, 5, 16); // R2 delta -16 in 5-bit two's complement
        // Partition 0 at bits 77..81 and all-zero indices.
        let texels = decode_bc6h_block(&bits.block(), false);
        assert_eq!(texels[0][0], 511.0 / 16777216.0);
        assert_eq!(texels[1][0], 511.0 / 16777216.0);
        assert_eq!(texels[2][0], 0.0);
        assert_eq!(texels[15][0], 0.0);
    }

    #[test]
    fn bc6h_reserved_mode_is_zero() {
        let mut bits = Bits(u128::MAX);
        bits.0 = (bits.0 & !31) | 19;
        assert_eq!(decode_bc6h_block(&bits.block(), false), [[0.0; 3]; 16]);
        assert_eq!(decode_bc6h_block(&bits.block(), true), [[0.0; 3]; 16]);
    }

    #[test]
    fn bc6h_layouts_cover_each_endpoint_once() {
        for (number, mode) in MODES {
            let mut seen = [[false; 16]; 12];
            let mut total = if *number < 2 { 2 } else { 5 };
            for &(slot, low, high, _) in mode.layout {
                for bit in low..=high {
                    assert!(!seen[slot as usize][bit as usize], "mode {number}");
                    seen[slot as usize][bit as usize] = true;
                    total += 1;
                }
            }
            if mode.partition {
                total += 5;
            }
            assert_eq!(total, if mode.partition { 82 } else { 65 }, "mode {number}");
            for endpoint in 0..4 {
                for channel in 0..3 {
                    let count = seen[endpoint * 3 + channel].iter().filter(|b| **b).count();
                    let expected = if endpoint == 0 || !mode.transformed {
                        mode.endpoint_bits
                    } else {
                        mode.delta_bits[channel]
                    };
                    let expected = if !mode.partition && endpoint >= 2 {
                        0
                    } else {
                        expected
                    };
                    assert_eq!(count as u32, expected, "mode {number}");
                }
            }
        }
        for (partition, mask) in PARTITIONS.iter().enumerate() {
            assert_eq!(mask & 1, 0, "partition {partition}");
            assert_ne!((mask >> ANCHORS[partition]) & 1, 0, "partition {partition}");
        }
    }

    #[test]
    fn image_decoders_reject_bad_input() {
        assert!(decode_bc4(&[0; 7], 4, 4, true).is_err());
        assert!(decode_bc5(&[0; 15], 4, 4, true).is_err());
        assert!(decode_bc6h(&[0; 15], 4, 4, false).is_err());
        assert!(decode_bc4(&[0; 8], 0, 4, true).is_err());
        assert!(decode_bc6h(&[], u32::MAX, u32::MAX, true).is_err());
        // A 5x3 image reads two blocks and crops the padding.
        let data = [
            bc4_block(127, 0, [0; 16]),
            bc4_block((-127i8) as u8, 0, [0; 16]),
        ]
        .concat();
        let texels = decode_bc4(&data, 5, 3, true).unwrap();
        assert_eq!(texels.len(), 15);
        assert_eq!(texels[3], 1.0);
        assert_eq!(texels[4], -1.0);
    }
}
