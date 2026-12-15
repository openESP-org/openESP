use roxmltree::Document;

/// One `Launch.Addon` entry from dll.xml or exe.xml. These name the
/// native modules a simulator loads at startup; openESP records them
/// but does not execute native code.
#[derive(Debug, PartialEq, Eq)]
pub struct LaunchAddon {
    pub name: String,
    pub disabled: bool,
    pub manual_load: bool,
    pub path: String,
    pub command_line: Option<String>,
    pub dll_start: Option<String>,
    pub dll_stop: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid launch XML: {0}")]
    Xml(#[from] roxmltree::Error),
    #[error("unsupported launch document: {0}")]
    Document(String),
    #[error("launch add-on is missing {0}")]
    Missing(&'static str),
    #[error("invalid launch {0}: {1}")]
    Invalid(&'static str, String),
}

fn child_text(node: roxmltree::Node, tag: &str) -> Option<String> {
    node.children()
        .find(|child| child.has_tag_name(tag))
        .and_then(|child| child.text())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn boolean(node: roxmltree::Node, tag: &'static str) -> Result<bool, Error> {
    match child_text(node, tag).as_deref() {
        None => Ok(false),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(value) => Err(Error::Invalid(tag, value.into())),
    }
}

pub fn parse(text: &str) -> Result<Vec<LaunchAddon>, Error> {
    let document = Document::parse(text)?;
    let root = document.root_element();
    if !root.has_tag_name("SimBase.Document")
        || !root
            .attribute("Type")
            .is_some_and(|kind| kind.eq_ignore_ascii_case("Launch"))
    {
        return Err(Error::Document(root.tag_name().name().into()));
    }
    let mut addons = Vec::new();
    for node in root
        .children()
        .filter(|child| child.has_tag_name("Launch.Addon"))
    {
        addons.push(LaunchAddon {
            name: child_text(node, "Name").ok_or(Error::Missing("Name"))?,
            disabled: boolean(node, "Disabled")?,
            manual_load: boolean(node, "ManualLoad")?,
            path: child_text(node, "Path").ok_or(Error::Missing("Path"))?,
            command_line: child_text(node, "CommandLine"),
            dll_start: child_text(node, "DllStartName"),
            dll_stop: child_text(node, "DllStopName"),
        });
    }
    Ok(addons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_launch_addons() {
        let addons = parse(
            r#"<?xml version="1.0" encoding="utf-8"?>
<SimBase.Document Type="Launch" version="1,0">
  <Launch.Addon>
    <Name>Example Module</Name>
    <Disabled>False</Disabled>
    <ManualLoad>False</ManualLoad>
    <Path>Modules\example.dll</Path>
    <DllStartName>module_init</DllStartName>
    <DllStopName>module_deinit</DllStopName>
  </Launch.Addon>
  <Launch.Addon>
    <Name>Weather Engine</Name>
    <Disabled>True</Disabled>
    <Path>C:\Weather\engine.exe</Path>
    <CommandLine>-silent</CommandLine>
  </Launch.Addon>
</SimBase.Document>"#,
        )
        .unwrap();
        assert_eq!(addons.len(), 2);
        assert_eq!(addons[0].dll_start.as_deref(), Some("module_init"));
        assert!(!addons[0].disabled);
        assert!(addons[1].disabled);
        assert_eq!(addons[1].command_line.as_deref(), Some("-silent"));
    }

    #[test]
    fn rejects_broken_documents() {
        for text in [
            "<SimBase.Document Type=\"AddOnXml\"></SimBase.Document>",
            "<SimBase.Document Type=\"Launch\"><Launch.Addon>\
             <Name>X</Name></Launch.Addon></SimBase.Document>",
            "<SimBase.Document Type=\"Launch\"><Launch.Addon>\
             <Name>X</Name><Path>Y</Path><Disabled>maybe</Disabled>\
             </Launch.Addon></SimBase.Document>",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
        assert!(
            parse("<SimBase.Document Type=\"Launch\"></SimBase.Document>")
                .unwrap()
                .is_empty()
        );
    }
}
