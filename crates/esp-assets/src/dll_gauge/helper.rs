//! 32-bit gauge helper protocol prototype.
//!
//! FSX and P3D v3 gauges are 32-bit; they cannot load into the
//! 64-bit sim process. The design is a separate 32-bit helper
//! process per module, speaking length-prefixed frames over a
//! pipe: the sim sends lifecycle, update, draw and mouse
//! requests, the helper replies with canvas pixels, key events
//! and PANELS requests (named variables, calculator code) that
//! the sim answers from live sim state.
//!
//! This module is the wire codec and message set, verified by
//! round-trip tests. The helper binary itself is not built
//! yet: it needs an i686 Windows target and a PE32 loader with
//! stdcall PANELS marshaling, neither of which exists in this
//! workspace. Until then 32-bit modules are reported by
//! esp-check and not executed. See GAUGE_DLL.md.

/// One protocol message. Strings are length-prefixed UTF-8,
/// canvas pixels are raw RGBA rows.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Load {
        path: String,
    },
    Initialize,
    Update {
        gauge: String,
        update_due: bool,
    },
    Draw {
        gauge: String,
    },
    Canvas {
        gauge: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Mouse {
        gauge: String,
        x: i32,
        y: i32,
        flags: u32,
    },
    MouseResult {
        handled: bool,
    },
    KeyEvents {
        events: Vec<(u32, u32)>,
    },
    NamedVarGet {
        name: String,
    },
    NamedVarSet {
        name: String,
        value: f64,
    },
    NamedVarValue {
        value: f64,
    },
    Calculator {
        code: String,
    },
    CalculatorResult {
        value: f64,
    },
    Log {
        line: String,
    },
    Shutdown,
}

const MAX_FRAME: usize = 64 * 1024 * 1024;

fn put_str(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}

fn take_str(input: &mut &[u8]) -> Option<String> {
    let len = take_u32(input)? as usize;
    if input.len() < len {
        return None;
    }
    let (bytes, rest) = input.split_at(len);
    *input = rest;
    String::from_utf8(bytes.to_vec()).ok()
}

fn take_u32(input: &mut &[u8]) -> Option<u32> {
    let (bytes, rest) = input.split_at_checked(4)?;
    *input = rest;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn take_i32(input: &mut &[u8]) -> Option<i32> {
    take_u32(input).map(|value| value as i32)
}

fn take_f64(input: &mut &[u8]) -> Option<f64> {
    let (bytes, rest) = input.split_at_checked(8)?;
    *input = rest;
    Some(f64::from_le_bytes(bytes.try_into().ok()?))
}

fn take_bool(input: &mut &[u8]) -> Option<bool> {
    let (byte, rest) = input.split_first()?;
    *input = rest;
    Some(*byte != 0)
}

/// Encode one message as a length-prefixed frame.
pub fn encode(message: &Message) -> Vec<u8> {
    let mut body = Vec::new();
    match message {
        Message::Load { path } => {
            body.push(1);
            put_str(&mut body, path);
        }
        Message::Initialize => body.push(2),
        Message::Update { gauge, update_due } => {
            body.push(3);
            put_str(&mut body, gauge);
            body.push(u8::from(*update_due));
        }
        Message::Draw { gauge } => {
            body.push(4);
            put_str(&mut body, gauge);
        }
        Message::Canvas {
            gauge,
            width,
            height,
            rgba,
        } => {
            body.push(5);
            put_str(&mut body, gauge);
            body.extend_from_slice(&width.to_le_bytes());
            body.extend_from_slice(&height.to_le_bytes());
            body.extend_from_slice(&(rgba.len() as u32).to_le_bytes());
            body.extend_from_slice(rgba);
        }
        Message::Mouse { gauge, x, y, flags } => {
            body.push(6);
            put_str(&mut body, gauge);
            body.extend_from_slice(&x.to_le_bytes());
            body.extend_from_slice(&y.to_le_bytes());
            body.extend_from_slice(&flags.to_le_bytes());
        }
        Message::MouseResult { handled } => {
            body.push(7);
            body.push(u8::from(*handled));
        }
        Message::KeyEvents { events } => {
            body.push(8);
            body.extend_from_slice(&(events.len() as u32).to_le_bytes());
            for (id, value) in events {
                body.extend_from_slice(&id.to_le_bytes());
                body.extend_from_slice(&value.to_le_bytes());
            }
        }
        Message::NamedVarGet { name } => {
            body.push(9);
            put_str(&mut body, name);
        }
        Message::NamedVarSet { name, value } => {
            body.push(10);
            put_str(&mut body, name);
            body.extend_from_slice(&value.to_le_bytes());
        }
        Message::NamedVarValue { value } => {
            body.push(11);
            body.extend_from_slice(&value.to_le_bytes());
        }
        Message::Calculator { code } => {
            body.push(12);
            put_str(&mut body, code);
        }
        Message::CalculatorResult { value } => {
            body.push(13);
            body.extend_from_slice(&value.to_le_bytes());
        }
        Message::Log { line } => {
            body.push(14);
            put_str(&mut body, line);
        }
        Message::Shutdown => body.push(15),
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    frame
}

/// Decode one frame from the front of `input`, returning the
/// message and bytes consumed. Incomplete frames return None.
pub fn decode(input: &[u8]) -> Option<(Message, usize)> {
    let mut rest = input;
    let len = take_u32(&mut rest)? as usize;
    if len == 0 || len > MAX_FRAME || rest.len() < len {
        return None;
    }
    let (body, _) = rest.split_at(len);
    let mut body = body;
    let tag = *body.first()?;
    body = &body[1..];
    let message = match tag {
        1 => Message::Load {
            path: take_str(&mut body)?,
        },
        2 => Message::Initialize,
        3 => Message::Update {
            gauge: take_str(&mut body)?,
            update_due: take_bool(&mut body)?,
        },
        4 => Message::Draw {
            gauge: take_str(&mut body)?,
        },
        5 => {
            let gauge = take_str(&mut body)?;
            let width = take_u32(&mut body)?;
            let height = take_u32(&mut body)?;
            let pixels = take_u32(&mut body)? as usize;
            if body.len() < pixels {
                return None;
            }
            Message::Canvas {
                gauge,
                width,
                height,
                rgba: body[..pixels].to_vec(),
            }
        }
        6 => Message::Mouse {
            gauge: take_str(&mut body)?,
            x: take_i32(&mut body)?,
            y: take_i32(&mut body)?,
            flags: take_u32(&mut body)?,
        },
        7 => Message::MouseResult {
            handled: take_bool(&mut body)?,
        },
        8 => {
            let count = take_u32(&mut body)? as usize;
            let mut events = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                events.push((take_u32(&mut body)?, take_u32(&mut body)?));
            }
            Message::KeyEvents { events }
        }
        9 => Message::NamedVarGet {
            name: take_str(&mut body)?,
        },
        10 => Message::NamedVarSet {
            name: take_str(&mut body)?,
            value: take_f64(&mut body)?,
        },
        11 => Message::NamedVarValue {
            value: take_f64(&mut body)?,
        },
        12 => Message::Calculator {
            code: take_str(&mut body)?,
        },
        13 => Message::CalculatorResult {
            value: take_f64(&mut body)?,
        },
        14 => Message::Log {
            line: take_str(&mut body)?,
        },
        15 => Message::Shutdown,
        _ => return None,
    };
    Some((message, len + 4))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let messages = [
            Message::Load {
                path: "gauges/test.gau".into(),
            },
            Message::Initialize,
            Message::Update {
                gauge: "pfd".into(),
                update_due: true,
            },
            Message::Canvas {
                gauge: "pfd".into(),
                width: 2,
                height: 1,
                rgba: vec![255, 0, 0, 255, 0, 255, 0, 255],
            },
            Message::Mouse {
                gauge: "pfd".into(),
                x: 10,
                y: -3,
                flags: 0x2000_0000,
            },
            Message::KeyEvents {
                events: vec![(0x1234, 7), (0x99, 0)],
            },
            Message::NamedVarSet {
                name: "L:TEST".into(),
                value: 1.5,
            },
            Message::Calculator {
                code: "(A:AIRSPEED INDICATED,knots)".into(),
            },
            Message::Shutdown,
        ];
        let mut stream = Vec::new();
        for message in &messages {
            stream.extend_from_slice(&encode(message));
        }
        let mut offset = 0;
        for message in &messages {
            let (decoded, used) = decode(&stream[offset..]).expect("frame");
            assert_eq!(&decoded, message);
            offset += used;
        }
        assert_eq!(offset, stream.len());
        assert!(decode(&stream[..3]).is_none());
        assert!(decode(&[0xff, 0xff, 0xff, 0x7f, 1]).is_none());
    }
}
