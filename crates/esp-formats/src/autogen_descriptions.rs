//! Autogen description groupings, the XML form.
//!
//! An annotation names a vegetation or building class by GUID.
//! The descriptions file resolves that GUID to a grouping of
//! model entries, each with a relative weight and a scale range,
//! and each model entry names a library model per season. The
//! installed simulator ships this as AutogenDescriptions.spb, a
//! compiled SimProp binary; decoding that needs the property
//! definition schema for the autogen elements, which is part of
//! the SDK and is not shipped with the simulator, so only the
//! XML form (AutogenDescriptions.xml, as in the SDK samples and
//! scenery Autogen folders) is parsed here. The .spb form is
//! detected and reported by the caller, never guessed at.

use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid autogen descriptions XML: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("autogen descriptions contain no groupings or model entries")]
    Empty,
    #[error("autogen descriptions contain too many entries")]
    Count,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reference {
    pub target: Uuid,
    pub weight: f64,
    pub min_scale: f32,
    pub max_scale: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Grouping {
    pub name: Option<String>,
    pub references: Vec<Reference>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelEntry {
    pub name: Option<String>,
    /// Season name to library model GUID; a missing season in
    /// the file is stored under an empty name.
    pub seasons: Vec<(String, Uuid)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Descriptions {
    pub groupings: HashMap<Uuid, Grouping>,
    pub models: HashMap<Uuid, ModelEntry>,
}

const MAX_ENTRIES: usize = 200_000;

fn local_name<'a>(node: roxmltree::Node<'a, '_>) -> &'a str {
    let name = node.tag_name().name();
    name.rsplit('.').next().unwrap_or(name)
}

fn child_text(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.children()
        .find(|child| local_name(*child) == name)
        .and_then(|child| child.text())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn guid(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text.trim().trim_matches(['{', '}'])).ok()
}

fn number<T: std::str::FromStr>(node: roxmltree::Node<'_, '_>, name: &str) -> Option<T> {
    child_text(node, name).and_then(|text| text.parse().ok())
}

impl Descriptions {
    pub fn parse(text: &str) -> Result<Self, Error> {
        let document = roxmltree::Document::parse(text)?;
        let mut descriptions = Self::default();
        for node in document.descendants().filter(|node| node.is_element()) {
            match local_name(node) {
                "Grouping" => {
                    let Some(id) = node.attribute("id").and_then(guid) else {
                        continue;
                    };
                    let references = node
                        .children()
                        .filter(|child| local_name(*child) == "ReferenceEntry")
                        .filter_map(|entry| {
                            let target = child_text(entry, "TargetGuid").and_then(|t| guid(&t))?;
                            let weight = number::<f64>(entry, "RelativeWeight")
                                .filter(|weight| weight.is_finite() && *weight > 0.0)
                                .unwrap_or(1.0);
                            let scale = |name: &str| {
                                number::<f32>(entry, name)
                                    .filter(|scale| scale.is_finite() && *scale > 0.0)
                                    .unwrap_or(1.0)
                            };
                            let (min_scale, max_scale) = (scale("MinScale"), scale("MaxScale"));
                            Some(Reference {
                                target,
                                weight,
                                min_scale: min_scale.min(max_scale),
                                max_scale: min_scale.max(max_scale),
                            })
                        })
                        .collect();
                    descriptions.groupings.insert(
                        id,
                        Grouping {
                            name: child_text(node, "FriendlyName"),
                            references,
                        },
                    );
                }
                "ModelEntry" => {
                    let Some(id) = node.attribute("id").and_then(guid) else {
                        continue;
                    };
                    let seasons = node
                        .children()
                        .filter(|child| local_name(*child) == "SeasonEntry")
                        .filter_map(|entry| {
                            let target = child_text(entry, "TargetGuid").and_then(|t| guid(&t))?;
                            let season = child_text(entry, "Season").unwrap_or_default();
                            Some((season, target))
                        })
                        .collect();
                    descriptions.models.insert(
                        id,
                        ModelEntry {
                            name: child_text(node, "FriendlyName"),
                            seasons,
                        },
                    );
                }
                _ => {}
            }
            if descriptions.groupings.len() + descriptions.models.len() > MAX_ENTRIES {
                return Err(Error::Count);
            }
        }
        if descriptions.groupings.is_empty() && descriptions.models.is_empty() {
            return Err(Error::Empty);
        }
        Ok(descriptions)
    }

    /// Deterministic scale for one object of a class: `pick`
    /// chooses a reference by relative weight and `within`
    /// interpolates its scale range. Both are unit fractions.
    /// None when the class is not a known grouping, in which
    /// case the caller keeps its labelled fallback size.
    pub fn scale(&self, class: Uuid, pick: f64, within: f64) -> Option<f32> {
        let grouping = self.groupings.get(&class)?;
        let total: f64 = grouping.references.iter().map(|r| r.weight).sum();
        if total <= 0.0 || !total.is_finite() {
            return None;
        }
        let mut rest = pick.clamp(0.0, 1.0) * total;
        let mut chosen = grouping.references.last()?;
        for reference in &grouping.references {
            if rest < reference.weight {
                chosen = reference;
                break;
            }
            rest -= reference.weight;
        }
        let within = within.clamp(0.0, 1.0) as f32;
        Some(chosen.min_scale + within * (chosen.max_scale - chosen.min_scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<SimBase.Document>
  <Autogen.AutogenGroupings>
    <Grouping id="{e8b937fd-a1f2-4bd5-8548-2c80d30102af}">
      <FriendlyName>Terrain Autogen Class Small Leaf Mixed Woods</FriendlyName>
      <ReferenceEntry>
        <TargetGuid>{11111111-1111-1111-1111-111111111111}</TargetGuid>
        <RelativeWeight>75.0</RelativeWeight>
        <MinScale>0.8</MinScale>
        <MaxScale>1.2</MaxScale>
      </ReferenceEntry>
      <ReferenceEntry>
        <TargetGuid>{22222222-2222-2222-2222-222222222222}</TargetGuid>
        <RelativeWeight>25.0</RelativeWeight>
        <MinScale>1.5</MinScale>
        <MaxScale>2.0</MaxScale>
      </ReferenceEntry>
    </Grouping>
    <Groups.Grouping id="{33333333-3333-3333-3333-333333333333}">
      <FriendlyName>Prefixed</FriendlyName>
      <ReferenceEntry>
        <TargetGuid>{11111111-1111-1111-1111-111111111111}</TargetGuid>
      </ReferenceEntry>
    </Groups.Grouping>
  </Autogen.AutogenGroupings>
  <Autogen.SeasonalModels>
    <ModelEntry id="{11111111-1111-1111-1111-111111111111}">
      <FriendlyName>ag Forest Broadleaf 3-15m Short</FriendlyName>
      <SeasonEntry>
        <TargetGuid>{44444444-4444-4444-4444-444444444444}</TargetGuid>
      </SeasonEntry>
      <SeasonEntry>
        <Season>FALL</Season>
        <TargetGuid>{55555555-5555-5555-5555-555555555555}</TargetGuid>
      </SeasonEntry>
    </ModelEntry>
  </Autogen.SeasonalModels>
</SimBase.Document>"#;

    #[test]
    fn parses_groupings_models_and_scales() {
        let descriptions = Descriptions::parse(XML).unwrap();
        assert_eq!(descriptions.groupings.len(), 2);
        assert_eq!(descriptions.models.len(), 1);
        let class = Uuid::parse_str("e8b937fd-a1f2-4bd5-8548-2c80d30102af").unwrap();
        let grouping = &descriptions.groupings[&class];
        assert_eq!(
            grouping.name.as_deref(),
            Some("Terrain Autogen Class Small Leaf Mixed Woods")
        );
        assert_eq!(grouping.references.len(), 2);
        // Weighted pick: the first three quarters land in the
        // first reference, the rest in the second.
        assert_eq!(descriptions.scale(class, 0.5, 0.5), Some(1.0));
        assert_eq!(descriptions.scale(class, 0.9, 0.0), Some(1.5));
        assert_eq!(descriptions.scale(class, 0.9, 1.0), Some(2.0));
        // Missing weight and scale default to one.
        let prefixed = Uuid::from_u128(0x33333333333333333333333333333333);
        assert_eq!(descriptions.scale(prefixed, 0.5, 0.5), Some(1.0));
        assert_eq!(descriptions.scale(Uuid::nil(), 0.5, 0.5), None);
        let model = &descriptions.models[&Uuid::from_u128(0x11111111111111111111111111111111)];
        assert_eq!(model.seasons.len(), 2);
        assert_eq!(model.seasons[1].0, "FALL");
    }

    #[test]
    fn rejects_empty_and_malformed_documents() {
        assert!(matches!(
            Descriptions::parse("<SimBase.Document/>"),
            Err(Error::Empty)
        ));
        assert!(Descriptions::parse("<Grouping").is_err());
        // Entries without a usable GUID are skipped, not fatal.
        assert!(matches!(
            Descriptions::parse("<Grouping id='nope'/>"),
            Err(Error::Empty)
        ));
    }
}
