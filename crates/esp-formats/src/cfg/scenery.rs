use super::{Config, ValueError};

/// One `[Area.NNN]` entry from scenery.cfg.
#[derive(Debug, PartialEq, Eq)]
pub struct Area<'a> {
    pub index: u32,
    pub title: &'a str,
    /// Path relative to the simulator root, or absolute. Exactly one of
    /// `local` and `remote` is set in a valid file.
    pub local: Option<&'a str>,
    pub remote: Option<&'a str>,
    /// Display priority. Higher layers win over lower ones.
    pub layer: u32,
    pub active: bool,
    pub required: bool,
}

fn boolean(config: &Config, section: &str, key: &str, default: bool) -> Result<bool, ValueError> {
    match config.value(section, key)? {
        None => Ok(default),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(value) => Err(ValueError::Invalid {
            section: section.into(),
            key: key.into(),
            value: value.into(),
        }),
    }
}

/// Parse scenery.cfg areas in priority order, highest layer first.
/// Inactive areas are kept so callers can show them; filter on `active`
/// when loading scenery.
pub fn areas(config: &Config) -> Result<Vec<Area<'_>>, ValueError> {
    let mut areas = Vec::new();
    for (name, _) in &config.sections {
        let Some(section) = name else { continue };
        let Some(suffix) = section
            .get(..5)
            .filter(|prefix| prefix.eq_ignore_ascii_case("area."))
            .map(|_| &section[5..])
        else {
            continue;
        };
        let index = suffix.parse::<u32>().map_err(|_| ValueError::Invalid {
            section: section.into(),
            key: "index".into(),
            value: suffix.into(),
        })?;
        let title = config
            .value(section, "title")?
            .ok_or_else(|| ValueError::Missing {
                section: section.into(),
                key: "title".into(),
            })?;
        let local = config.value(section, "local")?.filter(|v| !v.is_empty());
        let remote = config.value(section, "remote")?.filter(|v| !v.is_empty());
        if local.is_none() && remote.is_none() {
            return Err(ValueError::Missing {
                section: section.into(),
                key: "local".into(),
            });
        }
        let layer = match config.value(section, "layer")? {
            Some(value) => value.parse::<u32>().map_err(|_| ValueError::Invalid {
                section: section.into(),
                key: "layer".into(),
                value: value.into(),
            })?,
            None => index,
        };
        areas.push(Area {
            index,
            title,
            local,
            remote,
            layer,
            active: boolean(config, section, "active", true)?,
            required: boolean(config, section, "required", false)?,
        });
    }
    areas.sort_by(|a, b| b.layer.cmp(&a.layer).then(a.index.cmp(&b.index)));
    if let Some(pair) = areas.windows(2).find(|pair| pair[0].index == pair[1].index) {
        return Err(ValueError::Duplicate {
            section: format!("area.{}", pair[0].index),
            key: "index".into(),
        });
    }
    Ok(areas)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_areas_in_priority_order() {
        let config = Config::parse(
            "[General]\nTitle=FSX Scenery\n\n\
             [Area.001]\nTitle=Default Terrain\nLocal=Scenery\\BASE\nLayer=1\nActive=TRUE\nRequired=TRUE\n\n\
             [Area.115]\nTitle=Addon Airport\nLocal=Addon Scenery\\LTFO\nLayer=115\nActive=TRUE\nRequired=FALSE\n\n\
             [area.042]\ntitle=Remote Mesh\nremote=\\\\server\\mesh\nlayer=42\nactive=FALSE\n",
        )
        .unwrap();
        let areas = areas(&config).unwrap();
        assert_eq!(areas.len(), 3);
        assert_eq!(areas[0].title, "Addon Airport");
        assert_eq!(areas[0].local, Some("Addon Scenery\\LTFO"));
        assert!(areas[0].active && !areas[0].required);
        assert_eq!(areas[1].remote, Some("\\\\server\\mesh"));
        assert!(!areas[1].active);
        assert_eq!(areas[2].index, 1);
        assert!(areas[2].required);
    }

    #[test]
    fn rejects_broken_areas() {
        for text in [
            "[Area.001]\nLocal=Scenery\\BASE\n",
            "[Area.001]\nTitle=Nowhere\n",
            "[Area.001]\nTitle=X\nLocal=Y\nLayer=high\n",
            "[Area.001]\nTitle=X\nLocal=Y\nActive=maybe\n",
            "[Area.one]\nTitle=X\nLocal=Y\n",
            "[Area.001]\nTitle=X\nLocal=Y\n[Area.001]\nTitle=Z\nLocal=W\n",
        ] {
            assert!(areas(&Config::parse(text).unwrap()).is_err(), "{text}");
        }
        assert!(
            areas(&Config::parse("[General]\nTitle=Empty\n").unwrap())
                .unwrap()
                .is_empty()
        );
    }
}
