//! Per-version compatibility matrix for one package: what the package
//! uses, and how each simulator version and openESP handle it.
//!
//! Cells: `ok` native in that version and handled here, `here`
//! handled here but not native in that version, `part` partially
//! handled here, `no` not handled here. The matrix is built only from
//! features actually seen while checking the package. It never claims
//! a package works in a version nobody tested it in.

use std::collections::BTreeSet;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    MdlForm(String),
    PbrMaterials,
    PbrExtraData,
    Material3,
    Index32,
    UnknownMdlSection(String),
    Animations,
    MouseRectangles,
    AttachedEffects,
    Texture(String),
    TextureMissing,
    XmlGauges,
    DllGaugeX86,
    DllGaugeX64,
    DllGaugeOther,
    GaugesOmitted,
    Sound,
    Helicopter,
    AddonXml,
    AddonComponent(String),
    NativeModule,
    LaunchEntry,
    BglAirport,
    BglAirportV5,
    BglPlacedLibrary,
    BglPlacedWindsock,
    BglPlacedBeacon,
    BglPlacedEffect,
    BglPlacedOther,
    BglPlacedObjects,
    BglLibrary,
    BglExclusion,
    BglTerrain,
    BglUnknownSection(u32),
    BglUnsupportedHeader,
    UnresolvedLibraryGuid,
    EffectFiles,
    SpeedTree,
    AutogenAnnotation,
    AutogenLandclass,
    AutogenDescriptions,
}

const OK: &str = "ok";
const HERE: &str = "here";
const PART: &str = "part";
const NO: &str = "no";

impl Feature {
    fn label(&self) -> String {
        match self {
            Self::MdlForm(form) => format!("MDL form {form}"),
            Self::PbrMaterials => "PBR materials (PBRM)".into(),
            Self::PbrExtraData => "PBR data this loader drops (v6 options)".into(),
            Self::Material3 => "extended materials (MAT3)".into(),
            Self::Index32 => "32-bit indices (IND3)".into(),
            Self::UnknownMdlSection(id) => format!("unknown MDL section {id}"),
            Self::Animations => "model animations".into(),
            Self::MouseRectangles => "VC mouse rectangles".into(),
            Self::AttachedEffects => "attached model effects".into(),
            Self::Texture(format) => format!("{format} textures"),
            Self::TextureMissing => "missing or unresolved textures".into(),
            Self::XmlGauges => "XML gauges".into(),
            Self::DllGaugeX86 => "32-bit DLL gauges".into(),
            Self::DllGaugeX64 => "64-bit DLL gauges".into(),
            Self::DllGaugeOther => "DLL gauges of unknown architecture".into(),
            Self::GaugesOmitted => "omitted gauges or elements".into(),
            Self::Sound => "sound set".into(),
            Self::Helicopter => "helicopter rotor model (engine_type 3)".into(),
            Self::AddonXml => "add-on.xml package".into(),
            Self::AddonComponent(category) => format!("add-on component: {category}"),
            Self::NativeModule => "native DLL/EXE module".into(),
            Self::LaunchEntry => "dll.xml/exe.xml launch entry".into(),
            Self::BglAirport => "airport BGL".into(),
            Self::BglAirportV5 => "v5 airport/taxi records".into(),
            Self::BglPlacedLibrary => "placed library objects".into(),
            Self::BglPlacedWindsock => "placed windsocks".into(),
            Self::BglPlacedBeacon => "placed beacons".into(),
            Self::BglPlacedEffect => "placed effects".into(),
            Self::BglPlacedOther => "other placed-object records".into(),
            Self::BglPlacedObjects => "placed-object BGL sections".into(),
            Self::BglLibrary => "model library BGL".into(),
            Self::BglExclusion => "exclusion rectangles".into(),
            Self::BglTerrain => "terrain/landclass BGL sections".into(),
            Self::BglUnknownSection(kind) => format!("BGL section kind 0x{kind:02x}"),
            Self::BglUnsupportedHeader => "BGL file with unsupported header (skipped)".into(),
            Self::UnresolvedLibraryGuid => "unresolved library GUIDs".into(),
            Self::EffectFiles => "effect files (.fx)".into(),
            Self::SpeedTree => "SpeedTree vegetation (.srt)".into(),
            Self::AutogenAnnotation => "autogen annotations (LOD13 .agn)".into(),
            Self::AutogenLandclass => "land-class autogen annotations (.agn)".into(),
            Self::AutogenDescriptions => "autogen descriptions (.spb)".into(),
        }
    }

    /// Cells for FSX, Prepar3D v3, v4.5, v5, v6.
    fn cells(&self) -> [&'static str; 5] {
        match self {
            Self::MdlForm(form) => match form.as_str() {
                "MDLX" => [OK; 5],
                "PV20" => [HERE, OK, OK, OK, OK],
                // PV44 is the v4.4 and later form, still used by v5
                // and v6 exports.
                _ => [HERE, HERE, OK, OK, OK],
            },
            Self::PbrMaterials => [HERE, HERE, OK, OK, OK],
            Self::Texture(_) if self.is_pbr_texture() => [HERE, HERE, OK, OK, OK],
            // PNG material textures are handled here; native
            // support in each Prepar3D version is not verified, so
            // the matrix does not claim it.
            Self::Texture(format) if format == "PNG" => [HERE; 5],
            Self::PbrExtraData => [PART; 5],
            Self::Material3 | Self::Index32 => [HERE, OK, OK, OK, OK],
            Self::UnknownMdlSection(_) => [PART; 5],
            Self::Animations | Self::MouseRectangles => [OK; 5],
            Self::AttachedEffects | Self::BglPlacedEffect | Self::EffectFiles => [PART; 5],
            Self::Texture(_) => [OK; 5],
            Self::TextureMissing | Self::GaugesOmitted | Self::UnresolvedLibraryGuid => [PART; 5],
            Self::XmlGauges | Self::Sound => [OK; 5],
            // Collective, cyclic, pedals, governed rotor and ground
            // effect fly here; vortex ring state, retreating-blade
            // stall and coaxial rotors do not.
            Self::Helicopter => [PART; 5],
            // 32-bit gauges load natively only in FSX and v3, the
            // last 32-bit releases. Here they are never executed.
            Self::DllGaugeX86 => [PART, PART, NO, NO, NO],
            Self::DllGaugeX64 => [NO, NO, PART, PART, PART],
            Self::DllGaugeOther => [NO; 5],
            Self::AddonXml => [HERE, OK, OK, OK, OK],
            Self::AddonComponent(category) => match category.to_ascii_lowercase().as_str() {
                "scenery" | "simobjects" => [HERE, OK, OK, OK, OK],
                "effects" => [PART; 5],
                _ => [NO; 5],
            },
            Self::NativeModule | Self::LaunchEntry => [NO; 5],
            Self::BglAirport
            | Self::BglPlacedObjects
            | Self::BglPlacedLibrary
            | Self::BglPlacedWindsock
            | Self::BglPlacedBeacon
            | Self::BglLibrary
            | Self::BglExclusion
            | Self::BglTerrain => [OK; 5],
            Self::BglAirportV5 => [HERE, HERE, HERE, OK, OK],
            Self::BglPlacedOther | Self::BglUnknownSection(_) | Self::BglUnsupportedHeader => {
                [PART; 5]
            }
            // SpeedTree shipped in Prepar3D up to v5 and was replaced
            // in v6. openESP does not render .srt trees at all.
            Self::SpeedTree | Self::AutogenLandclass | Self::AutogenDescriptions => [NO; 5],
            // LOD13 annotations place buildings and vegetation here
            // as instanced proxies; roof and species GUIDs from the
            // autogen descriptions are not resolved.
            Self::AutogenAnnotation => [PART; 5],
        }
    }

    fn is_pbr_texture(&self) -> bool {
        matches!(self, Self::Texture(format) if ["BC4", "BC5", "BC6H", "BC7"].iter().any(|prefix| format.starts_with(prefix)))
    }

    /// A distinct warning for gaps the rest of the report does not
    /// already name. `None` when the matrix row says enough.
    fn warning(&self) -> Option<String> {
        match self {
            Self::PbrExtraData => Some(
                "PBR materials carry data this loader drops (Prepar3D v6 precipitation \
                 options land there); the model loads without those options"
                    .into(),
            ),
            Self::UnknownMdlSection(id) => Some(format!(
                "MDL section {id} is preserved but not consumed; newer Prepar3D exports \
                 put features such as v6 vertex colours in sections like this"
            )),
            Self::DllGaugeX86 => Some(
                "32-bit DLL gauges cannot load in Prepar3D v4.5, v5 or v6 (64-bit) and \
                 are not executed here (a 32-bit helper process is still missing); \
                 only a static background may draw"
                    .into(),
            ),
            Self::DllGaugeX64 => Some(
                "64-bit DLL gauges cannot load in FSX or Prepar3D v3 (32-bit); here \
                 they execute only with the explicit --dll-gauges opt-in, and the \
                 per-gauge line lists imports that would trap"
                    .into(),
            ),
            Self::BglUnknownSection(kind) => Some(format!(
                "BGL section kind 0x{kind:02x} is not decoded; whatever it carries \
                 is skipped and counted in the scenery load log"
            )),
            Self::BglUnsupportedHeader => Some(
                "a BGL file has an unsupported header (for example an FS9 ground BGL); \
                 it is skipped and the rest of the scenery still loads"
                    .into(),
            ),
            Self::SpeedTree => Some(
                "SpeedTree .srt vegetation is not rendered here, and Prepar3D v6 replaced \
                 SpeedTree, so these trees are missing in both"
                    .into(),
            ),
            Self::AutogenAnnotation => Some(
                "autogen annotations (.agn) place buildings and vegetation here as \
                 instanced proxies; exact roof, wall texture and tree species from \
                 the autogen descriptions are not resolved"
                    .into(),
            ),
            Self::AutogenLandclass => Some(
                "land-class autogen annotations (.agn named after a ground texture) \
                 are not placed here; only LOD13 photo scenery annotations are"
                    .into(),
            ),
            Self::AutogenDescriptions => Some(
                "autogen descriptions (.spb) are not decoded here; roof, extrusion \
                 and vegetation GUIDs they define resolve to proxies or nothing"
                    .into(),
            ),
            Self::AddonComponent(category)
                if !matches!(
                    category.to_ascii_lowercase().as_str(),
                    "scenery" | "simobjects" | "effects" | "dll" | "exe"
                ) =>
            {
                Some(format!(
                    "add-on component category {category} is not consumed by openESP yet"
                ))
            }
            Self::Helicopter => Some(
                "helicopter flight here is a single main rotor with tail rotor, \
                 collective, cyclic and pedals from the aircraft.cfg helicopter \
                 sections; vortex ring state, retreating-blade stall, coaxial \
                 rotors and helicopter autopilot are not modelled"
                    .into(),
            ),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Matrix {
    features: BTreeSet<Feature>,
}

impl Matrix {
    pub fn record(&mut self, feature: Feature) {
        self.features.insert(feature);
    }

    pub fn is_empty(&self) -> bool {
        self.features.is_empty()
    }

    /// Matrix lines plus distinct warnings, in feature order.
    pub fn render(&self) -> (Vec<String>, Vec<String>) {
        let mut lines = vec![
            "compatibility matrix (ok = native and handled here, here = handled here \
             only, part = partial here, no = not handled here):"
                .to_owned(),
            format!(
                "  {:<44} {:<5} {:<5} {:<5} {:<5} {}",
                "package uses", "FSX", "v3", "v4.5", "v5", "v6"
            ),
        ];
        let mut warnings = Vec::new();
        for feature in &self.features {
            let cells = feature.cells();
            lines.push(format!(
                "  {:<44} {:<5} {:<5} {:<5} {:<5} {}",
                feature.label(),
                cells[0],
                cells[1],
                cells[2],
                cells[3],
                cells[4]
            ));
            if let Some(warning) = feature.warning() {
                warnings.push(warning);
            }
        }
        (lines, warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_names_versions_and_distinct_warnings() {
        let mut matrix = Matrix::default();
        assert!(matrix.is_empty());
        matrix.record(Feature::MdlForm("PV44".into()));
        matrix.record(Feature::DllGaugeX86);
        matrix.record(Feature::SpeedTree);
        matrix.record(Feature::Texture("BC7".into()));
        matrix.record(Feature::Texture("BC3".into()));
        let (lines, warnings) = matrix.render();
        let text = lines.join("\n");
        assert!(text.contains("package uses"), "{text}");
        assert!(text.contains("MDL form PV44"), "{text}");
        assert!(text.contains("here"), "{text}");
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings.iter().any(|w| w.contains("64-bit")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("SpeedTree")),
            "{warnings:?}"
        );
        // BC7 is a v4.4 and later texture, BC3 is native everywhere.
        assert_eq!(
            Feature::Texture("BC7".into()).cells(),
            [HERE, HERE, OK, OK, OK]
        );
        assert_eq!(Feature::Texture("BC3".into()).cells(), [OK; 5]);
        assert_eq!(Feature::MdlForm("MDLX".into()).cells(), [OK; 5]);
        assert_eq!(Feature::BglAirportV5.cells(), [HERE, HERE, HERE, OK, OK]);
    }
}
