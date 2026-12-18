use anyhow::{Result, bail, ensure};
use esp_formats::mdl::{self, animation::KeyValue, visibility::Condition};
use glam::Vec4;

pub enum Source {
    /// The authored parameter could not be read. The animation or
    /// visibility condition degrades to its fallback at evaluation.
    Unavailable(String),
    Sim(String),
    Code {
        expression: String,
        lag: Option<f64>,
    },
}

pub struct Animation {
    pub name: String,
    pub length: f32,
    pub kind: String,
    pub parameters: String,
    pub source: Option<Source>,
    pub tracks: Vec<Track>,
    /// glTF channels carry absolute local TRS; MDL tracks are
    /// relative to the node bind transform.
    pub absolute: bool,
    pub wrap: bool,
    pub delta: bool,
}

/// A behavior update script. Once updates run on the first model
/// update; the rest run every frame, or at frequency_hz when set.
pub struct Update {
    pub expression: String,
    pub once: bool,
    pub frequency_hz: Option<f64>,
    pub label: String,
}

/// One published MSFS input event. Reading (B:name) evaluates the
/// value code when present; writing (B:name_Set), _Inc or _Dec runs
/// the matching code with the written value as parameter p0.
pub struct InputEvent {
    pub name: String,
    pub value_code: Option<String>,
    pub set_code: Option<String>,
    pub inc_code: Option<String>,
    pub dec_code: Option<String>,
    pub init_code: Option<String>,
}

pub struct Track {
    pub id: u32,
    pub kind: u32,
    pub keys: Vec<Key>,
}

pub struct Key {
    pub time: f32,
    pub value: Vec4,
}

pub struct Visibility {
    pub default_visible: bool,
    pub source: Option<Source>,
}

fn text(bytes: &[u8]) -> Result<String> {
    Ok(std::str::from_utf8(bytes.strip_suffix(&[0]).unwrap_or(bytes))?.to_owned())
}

fn code(bytes: &[u8]) -> Result<Source> {
    let code = mdl::parameter::Code::parse(bytes)?;
    Ok(Source::Code {
        expression: code.expression.into(),
        lag: code.lag,
    })
}

pub(super) fn animations(data: &mdl::data::ModelData<'_>) -> Result<Vec<Animation>> {
    let mut animations = Vec::new();
    for (index, animation) in data
        .animations
        .iter()
        .flat_map(|b| &b.animations)
        .enumerate()
    {
        if !animation.length.is_finite() || animation.length < 0.0 {
            eprintln!(
                "model animation {index}: invalid length {}; animation skipped, others continue",
                animation.length
            );
            continue;
        }
        let mut source = None;
        for chunk in &animation.unknown {
            let parameter = match &chunk.id {
                b"XAPS" => text(chunk.data).map(Source::Sim),
                b"XAPC" => code(chunk.data),
                _ => continue,
            };
            match parameter {
                Ok(parameter) if source.is_none() => source = Some(parameter),
                Ok(_) => {
                    eprintln!("model animation {index}: duplicate parameter; keeping the first")
                }
                Err(error) => {
                    if source.is_none() {
                        source = Some(Source::Unavailable(error.to_string()));
                    }
                }
            }
        }
        let mut tracks = Vec::new();
        for track in &animation.tracks {
            match convert_track(track) {
                Ok(track) => tracks.push(track),
                Err(error) => eprintln!(
                    "model animation {index} track {}: {error}; track skipped, other animations continue",
                    track.id
                ),
            }
        }
        animations.push(Animation {
            name: String::new(),
            length: animation.length,
            kind: String::from_utf8_lossy(
                animation
                    .type_name
                    .strip_suffix(&[0])
                    .unwrap_or(animation.type_name),
            )
            .into_owned(),
            parameters: String::from_utf8_lossy(
                animation
                    .type_parameter
                    .strip_suffix(&[0])
                    .unwrap_or(animation.type_parameter),
            )
            .into_owned(),
            source,
            tracks,
            absolute: false,
            wrap: false,
            delta: false,
        });
    }
    Ok(animations)
}

fn convert_track(track: &mdl::animation::Track<'_>) -> Result<Track> {
    ensure!(
        matches!(track.kind, 0 | 2),
        "unsupported animation track kind {}",
        track.kind
    );
    let mut keys: Vec<Key> = Vec::new();
    for key in &track.keys {
        let value = match key.value {
            KeyValue::Translation(v) if track.kind == 2 => Vec4::new(v[0], v[1], v[2], 0.0),
            KeyValue::Rotation(v) if track.kind == 0 => Vec4::from_array(v),
            _ => bail!("unsupported animation key"),
        };
        ensure!(
            key.time.is_finite() && value.is_finite(),
            "non-finite animation key"
        );
        if track.kind == 0 {
            ensure!(value.length_squared() > 1e-12, "zero animation quaternion");
        }
        if let Some(previous) = keys.last() {
            ensure!(key.time >= previous.time, "unordered animation keys");
        }
        keys.push(Key {
            time: key.time,
            value,
        });
    }
    Ok(Track {
        id: track.id,
        kind: track.kind,
        keys,
    })
}

pub(super) fn visibility(data: &mdl::data::ModelData<'_>) -> Result<Vec<Visibility>> {
    Ok(data
        .visibility
        .iter()
        .map(|condition| {
            let (default_visible, source) = match condition {
                Condition::Sim {
                    default_visible,
                    definition,
                } => (
                    *default_visible,
                    text(definition).map(Source::Sim).map(Some),
                ),
                Condition::Code {
                    default_visible,
                    definition,
                } => (*default_visible, code(definition).map(Some)),
                Condition::Unknown(_) => (true, Ok(None)),
            };
            let source = match source {
                Ok(source) => source,
                Err(error) => Some(Source::Unavailable(error.to_string())),
            };
            Visibility {
                default_visible,
                source,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn data(keys: Vec<mdl::animation::Key<'static>>, kind: u32) -> mdl::data::ModelData<'static> {
        mdl::data::ModelData {
            animations: Some(mdl::animation::AnimationBlock {
                version: Some(9.2),
                unknown: vec![],
                unknown_list_sections: vec![],
                trailing_data: &[],
                animations: vec![mdl::animation::Animation {
                    guid: Default::default(),
                    length: 100.0,
                    type_name: b"Sim",
                    type_parameter: b"AutoPlay",
                    unknown: vec![],
                    tracks: vec![mdl::animation::Track {
                        kind,
                        id: 42,
                        length: 100.0,
                        keys,
                        unknown: vec![],
                    }],
                }],
            }),
            ..Default::default()
        }
    }
    #[test]
    fn skips_nonfinite_unordered_and_zero_rotation_tracks() {
        let key = |time, value| mdl::animation::Key {
            time,
            value: KeyValue::Translation(value),
        };
        assert!(
            animations(&data(vec![key(f32::NAN, [0.0; 3])], 2)).unwrap()[0]
                .tracks
                .is_empty()
        );
        assert!(
            animations(&data(vec![key(0.0, [f32::INFINITY; 3])], 2)).unwrap()[0]
                .tracks
                .is_empty()
        );
        assert!(
            animations(&data(vec![key(2.0, [0.0; 3]), key(1.0, [0.0; 3])], 2)).unwrap()[0]
                .tracks
                .is_empty()
        );
        assert!(
            animations(&data(
                vec![mdl::animation::Key {
                    time: 0.0,
                    value: KeyValue::Rotation([0.0; 4])
                }],
                0
            ))
            .unwrap()[0]
                .tracks
                .is_empty()
        );
        assert_eq!(
            animations(&data(vec![key(0.0, [0.0; 3]), key(1.0, [1.0; 3])], 2)).unwrap()[0]
                .tracks
                .len(),
            1
        );
        // An unsupported track kind skips only that track.
        assert!(
            animations(&data(vec![key(0.0, [0.0; 3])], 7)).unwrap()[0]
                .tracks
                .is_empty()
        );
    }
}
