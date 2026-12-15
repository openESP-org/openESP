use roxmltree::Document;

/// One `AddOn.Component` from a Prepar3D add-on.xml.
#[derive(Debug, PartialEq, Eq)]
pub struct Component {
    pub category: String,
    pub path: String,
    pub name: Option<String>,
    /// Scenery layer, higher wins. `None` means topmost in Prepar3D.
    pub layer: Option<u32>,
    pub active: bool,
    pub required: bool,
}

/// A parsed Prepar3D add-on.xml package.
#[derive(Debug, PartialEq, Eq)]
pub struct AddOn {
    pub name: String,
    /// Document version attribute, such as "4,0" from a Prepar3D v4
    /// package. Recorded for compatibility reporting; component
    /// handling does not depend on it yet.
    pub version: Option<String>,
    pub description: Option<String>,
    pub components: Vec<Component>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid add-on XML: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("unsupported add-on document: {0}")]
    Document(String),
    #[error("add-on component is missing {0}")]
    Missing(&'static str),
    #[error("invalid add-on {0}: {1}")]
    Invalid(&'static str, String),
}

fn child_text(node: roxmltree::Node, tag: &str) -> Option<String> {
    node.children()
        .find(|child| child.has_tag_name(tag))
        .and_then(|child| child.text())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn boolean(node: roxmltree::Node, tag: &'static str, default: bool) -> Result<bool, Error> {
    match child_text(node, tag).as_deref() {
        None => Ok(default),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(value) => Err(Error::Invalid(tag, value.into())),
    }
}

impl AddOn {
    pub fn parse(text: &str) -> Result<Self, Error> {
        let document = Document::parse(text)?;
        let root = document.root_element();
        if !root.has_tag_name("SimBase.Document")
            || !root
                .attribute("Type")
                .is_some_and(|kind| kind.eq_ignore_ascii_case("AddOnXml"))
        {
            return Err(Error::Document(root.tag_name().name().into()));
        }
        let name = child_text(root, "AddOn.Name").ok_or(Error::Missing("AddOn.Name"))?;
        let description = child_text(root, "AddOn.Description");
        let mut components = Vec::new();
        for node in root
            .children()
            .filter(|child| child.has_tag_name("AddOn.Component"))
        {
            let category = child_text(node, "Category").ok_or(Error::Missing("Category"))?;
            let path = child_text(node, "Path").ok_or(Error::Missing("Path"))?;
            let layer = child_text(node, "Layer")
                .map(|value| {
                    value
                        .parse::<u32>()
                        .map_err(|_| Error::Invalid("Layer", value))
                })
                .transpose()?;
            components.push(Component {
                category,
                path,
                name: child_text(node, "Name"),
                layer,
                active: boolean(node, "Active", true)?,
                required: boolean(node, "Required", false)?,
            });
        }
        Ok(Self {
            name,
            version: root.attribute("version").map(str::to_owned),
            description,
            components,
        })
    }

    /// Whether the category is one Prepar3D defines for add-on
    /// components. Unknown categories are reported, not guessed at.
    pub fn category_known(category: &str) -> bool {
        [
            "autogen",
            "dll",
            "effects",
            "exe",
            "fonts",
            "gauges",
            "missionobjects",
            "scaleform",
            "scenery",
            "scripts",
            "shadershlsl",
            "simobjects",
            "sounds",
            "textures",
            "weather",
        ]
        .iter()
        .any(|known| category.eq_ignore_ascii_case(known))
    }

    /// Scenery components in priority order, highest layer first.
    /// Components without a layer are topmost in Prepar3D and sort first.
    pub fn scenery(&self) -> Vec<&Component> {
        let mut scenery: Vec<_> = self
            .components
            .iter()
            .filter(|component| component.category.eq_ignore_ascii_case("scenery"))
            .collect();
        scenery.sort_by_key(|component| std::cmp::Reverse(component.layer.unwrap_or(u32::MAX)));
        scenery
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<SimBase.Document Type="AddOnXml" version="4,0" id="add-on">
  <AddOn.Name>Example Airport</AddOn.Name>
  <AddOn.Description>Scenery and effects</AddOn.Description>
  <AddOn.Component>
    <Category>Scenery</Category>
    <Path>Content\Example</Path>
    <Name>Example</Name>
    <Layer>127</Layer>
  </AddOn.Component>
  <AddOn.Component>
    <Category>Effects</Category>
    <Path>Content\Effects</Path>
  </AddOn.Component>
  <AddOn.Component>
    <Category>Scenery</Category>
    <Path>Content\Library</Path>
    <Name>Library</Name>
    <Active>FALSE</Active>
  </AddOn.Component>
  <AddOn.Component>
    <Category>SimObjects</Category>
    <Path>Content\SimObjects\Airplanes</Path>
    <Required>TRUE</Required>
  </AddOn.Component>
</SimBase.Document>"#;

    #[test]
    fn parses_components_and_scenery_priority() {
        let addon = AddOn::parse(SAMPLE).unwrap();
        assert_eq!(addon.name, "Example Airport");
        assert_eq!(addon.description.as_deref(), Some("Scenery and effects"));
        assert_eq!(addon.version.as_deref(), Some("4,0"));
        assert!(AddOn::category_known("SimObjects"));
        assert!(!AddOn::category_known("Banana"));
        assert_eq!(addon.components.len(), 4);
        assert!(addon.components[3].required);
        let scenery = addon.scenery();
        assert_eq!(scenery.len(), 2);
        // No layer means topmost, so the library sorts above layer 127.
        assert_eq!(scenery[0].name.as_deref(), Some("Library"));
        assert!(!scenery[0].active);
        assert_eq!(scenery[1].layer, Some(127));
    }

    #[test]
    fn rejects_broken_documents() {
        for text in [
            "<SimBase.Document Type=\"AceXML\"></SimBase.Document>",
            "<SimBase.Document Type=\"AddOnXml\"></SimBase.Document>",
            "<SimBase.Document Type=\"AddOnXml\"><AddOn.Name>X</AddOn.Name>\
             <AddOn.Component><Path>Y</Path></AddOn.Component></SimBase.Document>",
            "<SimBase.Document Type=\"AddOnXml\"><AddOn.Name>X</AddOn.Name>\
             <AddOn.Component><Category>Scenery</Category><Path>Y</Path>\
             <Layer>high</Layer></AddOn.Component></SimBase.Document>",
            "not xml",
        ] {
            assert!(AddOn::parse(text).is_err(), "{text}");
        }
    }
}
