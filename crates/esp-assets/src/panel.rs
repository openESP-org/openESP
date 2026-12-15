use anyhow::{Context, Result};
use esp_formats::{
    cabinet::Cabinet,
    cfg,
    gau::{GaugeHeader, GaugeModule},
    pe::Pe,
};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(test)]
pub(crate) mod dll_fixture;

pub struct Panel {
    pub directory: PathBuf,
    gauges: Option<PathBuf>,
    fonts: Option<PathBuf>,
    config: cfg::Config,
    resources: Mutex<ResourceCache>,
    cabinets: Mutex<HashMap<PathBuf, Arc<Mutex<Cabinet<std::fs::File>>>>>,
    dll_modules: Mutex<DllModuleCache>,
}

/// A gauge reference resolved to a .gau or .dll file. The module is
/// described, not executed: `gauge` is the named header when the DLL
/// contains it, and the full list is in `module.gauges` either way.
pub struct DllGauge {
    pub path: PathBuf,
    pub module: Arc<GaugeModule>,
    pub gauge: Option<GaugeHeader>,
    /// RT_BITMAP resource count, or None when the resource directory
    /// could not be read.
    pub bitmap_count: Option<usize>,
    /// Decoded static bitmap, present only when the module holds exactly
    /// one gauge and one bitmap, so the bitmap can only belong to that
    /// gauge. With several gauges or bitmaps nothing maps a resource to
    /// a gauge background short of the element chain, so no bitmap is
    /// picked by guessing.
    pub background: Option<DllBackground>,
}

#[derive(Clone)]
pub struct DllBackground {
    pub image: Arc<image::RgbaImage>,
    pub resource_id: Option<u32>,
    pub resource_name: Option<String>,
}

type DllModuleCache = HashMap<
    (PathBuf, Option<std::time::SystemTime>, u64),
    std::result::Result<(Arc<GaugeModule>, Option<usize>, Option<DllBackground>), String>,
>;

#[derive(Default)]
struct ResourceCache {
    bytes: usize,
    entries: HashMap<(PathBuf, Option<std::time::SystemTime>, u64, String), Vec<u8>>,
}

impl Panel {
    pub fn load(aircraft: &Path, suffix: Option<&str>) -> Result<Option<Self>> {
        Self::load_with_root(aircraft, suffix, None)
    }

    pub fn load_with_root(
        aircraft: &Path,
        suffix: Option<&str>,
        fsx_root: Option<&Path>,
    ) -> Result<Option<Self>> {
        let name = suffix
            .filter(|suffix| !suffix.is_empty())
            .map_or_else(|| "panel".to_owned(), |suffix| format!("panel.{suffix}"));
        let Some(directory) = child(aircraft, &name)? else {
            return Ok(None);
        };
        let (directory, config) =
            super::resolve_container_alias(&directory, "panel.cfg", fsx_root)?;
        cfg::panel::Panel::from_config(&config)?;
        let gauges = fsx_root
            .map(|root| child(root, "Gauges"))
            .transpose()?
            .flatten();
        let fonts = fsx_root
            .map(|root| child(root, "Fonts"))
            .transpose()?
            .flatten();
        Ok(Some(Self {
            directory,
            gauges,
            fonts,
            config,
            resources: Mutex::new(ResourceCache::default()),
            cabinets: Mutex::new(HashMap::new()),
            dll_modules: Mutex::new(HashMap::new()),
        }))
    }

    pub fn layout(&self) -> Result<cfg::panel::Panel<'_>> {
        Ok(cfg::panel::Panel::from_config(&self.config)?)
    }

    pub fn background(&self, section: &str) -> Result<[u8; 4]> {
        let Some(value) = self.config.value(section, "background_color")? else {
            return Ok([0, 0, 0, 255]);
        };
        let components = value
            .split(',')
            .map(|part| part.trim().parse::<u8>())
            .collect::<std::result::Result<Vec<_>, _>>()?;
        anyhow::ensure!(components.len() == 3, "invalid panel background color");
        Ok([components[0], components[1], components[2], 255])
    }

    /// Load outline fonts shipped with the selected simulator or gauge module.
    /// Keep these scoped to this panel rather than installing them globally.
    pub(crate) fn font_resources(&self, module: &str) -> Result<Vec<Vec<u8>>> {
        anyhow::ensure!(
            !module.is_empty() && !module.contains(['/', '\\']),
            "invalid gauge module"
        );
        const FONT_LIMIT: usize = 16 * 1024 * 1024;
        const TOTAL_LIMIT: usize = 96 * 1024 * 1024;
        fn is_font(name: &str) -> bool {
            let name = name.to_ascii_lowercase();
            name.ends_with(".ttf") || name.ends_with(".otf") || name.ends_with(".ttc")
        }
        fn directory_fonts(
            path: &Path,
            output: &mut Vec<Vec<u8>>,
            total: &mut usize,
        ) -> Result<()> {
            if !path.is_dir() {
                return Ok(());
            }
            let mut paths = std::fs::read_dir(path)?
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|path| {
                    path.file_name()
                        .is_some_and(|name| is_font(&name.to_string_lossy()))
                })
                .collect::<Vec<_>>();
            paths.sort();
            for path in paths {
                let size = std::fs::metadata(&path)?.len();
                if size == 0 || size > FONT_LIMIT as u64 || *total + size as usize > TOTAL_LIMIT {
                    continue;
                }
                let bytes = std::fs::read(path)?;
                *total += bytes.len();
                output.push(bytes);
            }
            Ok(())
        }
        let mut output = Vec::new();
        let mut total = 0;
        directory_fonts(&self.directory, &mut output, &mut total)?;
        if let Some(fonts) = &self.fonts {
            directory_fonts(fonts, &mut output, &mut total)?;
        }
        for root in std::iter::once(&self.directory).chain(self.gauges.iter()) {
            if let Some(directory) = child(root, module)? {
                directory_fonts(&directory, &mut output, &mut total)?;
            }
            if let Some(path) = child(root, &format!("{module}.cab"))? {
                let mut cabinet = Cabinet::new(std::fs::File::open(path)?)?;
                let names: Vec<_> = cabinet
                    .entries()
                    .iter()
                    .filter(|entry| is_font(&entry.name))
                    .map(|entry| entry.name.clone())
                    .collect();
                for name in names {
                    if let Ok(bytes) = cabinet.read_file_bytes(&name, FONT_LIMIT)
                        && total + bytes.len() <= TOTAL_LIMIT
                    {
                        total += bytes.len();
                        output.push(bytes);
                    }
                }
            }
        }
        Ok(output)
    }
    pub fn read_xml_gauge(&self, reference: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        let (module, gauge) = reference
            .split_once('!')
            .context("invalid gauge reference")?;
        anyhow::ensure!(
            !module.is_empty() && !gauge.is_empty(),
            "invalid gauge reference"
        );
        anyhow::ensure!(
            !module.contains(['/', '\\']) && !gauge.contains(['/', '\\']),
            "invalid gauge reference"
        );
        let name = format!("{gauge}.xml");
        self.read_resource(module, &name, limit)
    }

    /// Resolve a gauge reference to a .gau or .dll module in the panel
    /// folder or the simulator Gauges folder and describe it. Returns
    /// None when no such file exists; a file that exists but does not
    /// parse as a gauge DLL is an error, so callers can report it
    /// distinctly from a plain missing gauge.
    pub fn inspect_dll_gauge(&self, reference: &str) -> Result<Option<DllGauge>> {
        let (module, gauge) = reference
            .split_once('!')
            .context("invalid gauge reference")?;
        anyhow::ensure!(
            !module.is_empty() && !gauge.is_empty(),
            "invalid gauge reference"
        );
        anyhow::ensure!(
            !module.contains(['/', '\\', ':']) && module != "." && module != "..",
            "invalid gauge reference"
        );
        let lower = module.to_ascii_lowercase();
        let candidates: Vec<String> = if lower.ends_with(".gau") || lower.ends_with(".dll") {
            vec![module.to_owned()]
        } else {
            vec![format!("{module}.gau"), format!("{module}.dll")]
        };
        for root in std::iter::once(&self.directory).chain(self.gauges.iter()) {
            for candidate in &candidates {
                if let Some(path) = child(root, candidate)?
                    && path.is_file()
                {
                    let (module, bitmap_count, background) = self
                        .dll_module(&path)
                        .with_context(|| format!("inspecting {}", path.display()))?;
                    let gauge = module.gauge(gauge).cloned();
                    return Ok(Some(DllGauge {
                        path,
                        module,
                        background: gauge.as_ref().and(background),
                        gauge,
                        bitmap_count,
                    }));
                }
            }
        }
        Ok(None)
    }

    fn dll_module(
        &self,
        path: &Path,
    ) -> Result<(Arc<GaugeModule>, Option<usize>, Option<DllBackground>)> {
        const LIMIT: usize = 128 * 1024 * 1024;
        let metadata = std::fs::metadata(path)?;
        anyhow::ensure!(
            metadata.len() <= LIMIT as u64,
            "gauge DLL exceeds size limit"
        );
        let key = (path.to_path_buf(), metadata.modified().ok(), metadata.len());
        if let Some(cached) = self
            .dll_modules
            .lock()
            .map_err(|_| anyhow::anyhow!("gauge DLL cache lock was poisoned"))?
            .get(&key)
        {
            return cached.clone().map_err(anyhow::Error::msg);
        }
        let result = (|| -> Result<(Arc<GaugeModule>, Option<usize>, Option<DllBackground>)> {
            let mut bytes = Vec::new();
            std::fs::File::open(path)?
                .take((LIMIT as u64).saturating_add(1))
                .read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() <= LIMIT, "gauge DLL exceeds size limit");
            let pe = Pe::parse(&bytes)?;
            let module = GaugeModule::from_pe(&pe)?;
            let bitmaps = pe.bitmap_resources().ok();
            let bitmap_count = bitmaps.as_ref().map(|bitmaps| bitmaps.len());
            let background = match &bitmaps {
                Some(bitmaps) if module.gauges.len() == 1 && bitmaps.len() == 1 => {
                    decode_background(&bitmaps[0])
                }
                _ => None,
            };
            Ok((Arc::new(module), bitmap_count, background))
        })()
        .map_err(|error| format!("{error:#}"));
        self.dll_modules
            .lock()
            .map_err(|_| anyhow::anyhow!("gauge DLL cache lock was poisoned"))?
            .insert(key, result.clone());
        result.map_err(anyhow::Error::msg)
    }

    pub fn read_resource(&self, module: &str, name: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        anyhow::ensure!(
            !module.is_empty()
                && !name.is_empty()
                && !module.contains(['/', '\\'])
                && !module.contains(':')
                && module != "."
                && module != "..",
            "invalid gauge resource name"
        );
        let components: Vec<_> = name.split(['/', '\\']).collect();
        anyhow::ensure!(
            components.iter().all(|part| !part.is_empty()
                && *part != "."
                && *part != ".."
                && !part.contains(':')),
            "invalid gauge resource name"
        );
        let archive_name = components.join("\\");
        for root in std::iter::once(&self.directory).chain(self.gauges.iter()) {
            if let Some(directory) = child(root, module)?
                && directory.is_dir()
                && let Some(path) = nested_child(&directory, &components)?
            {
                let size = std::fs::metadata(&path)?.len();
                anyhow::ensure!(size <= limit as u64, "gauge resource exceeds size limit");
                let mut bytes = Vec::new();
                std::fs::File::open(path)?
                    .take((limit as u64).saturating_add(1))
                    .read_to_end(&mut bytes)?;
                anyhow::ensure!(bytes.len() <= limit, "gauge resource exceeds size limit");
                return Ok(Some(bytes));
            }
            if let Some(path) = child(root, &format!("{module}.cab"))? {
                let metadata = std::fs::metadata(&path)?;
                let key = (
                    path.clone(),
                    metadata.modified().ok(),
                    metadata.len(),
                    archive_name.to_ascii_lowercase(),
                );
                if let Some(bytes) = self
                    .resources
                    .lock()
                    .map_err(|_| anyhow::anyhow!("gauge resource cache lock was poisoned"))?
                    .entries
                    .get(&key)
                {
                    anyhow::ensure!(bytes.len() <= limit, "gauge resource exceeds size limit");
                    return Ok(Some(bytes.clone()));
                }
                // Parsing a cabinet validates every folder and block;
                // a gauge CAB with a thousand members must be parsed
                // once per panel, not once per image it contains.
                let cabinet = self.cabinet(&path)?;
                let mut cabinet = cabinet
                    .lock()
                    .map_err(|_| anyhow::anyhow!("gauge cabinet lock was poisoned"))?;
                if cabinet.entry(&archive_name).is_some() {
                    let bytes = cabinet.read_file_bytes(&archive_name, limit)?;
                    drop(cabinet);
                    self.cache_resource(key, &bytes)?;
                    return Ok(Some(bytes));
                }
            }
        }
        Ok(None)
    }

    fn cabinet(&self, path: &Path) -> Result<Arc<Mutex<Cabinet<std::fs::File>>>> {
        if let Some(cabinet) = self
            .cabinets
            .lock()
            .map_err(|_| anyhow::anyhow!("gauge cabinet cache lock was poisoned"))?
            .get(path)
        {
            return Ok(cabinet.clone());
        }
        let cabinet = Arc::new(Mutex::new(
            Cabinet::new(std::fs::File::open(path)?)
                .with_context(|| format!("opening {}", path.display()))?,
        ));
        let mut cabinets = self
            .cabinets
            .lock()
            .map_err(|_| anyhow::anyhow!("gauge cabinet cache lock was poisoned"))?;
        Ok(cabinets
            .entry(path.to_path_buf())
            .or_insert(cabinet)
            .clone())
    }

    fn cache_resource(
        &self,
        key: (PathBuf, Option<std::time::SystemTime>, u64, String),
        bytes: &[u8],
    ) -> Result<()> {
        const MAX_RESOURCE: usize = 4 * 1024 * 1024;
        const MAX_TOTAL: usize = 128 * 1024 * 1024;
        if bytes.len() <= MAX_RESOURCE {
            let mut cache = self
                .resources
                .lock()
                .map_err(|_| anyhow::anyhow!("gauge resource cache lock was poisoned"))?;
            if !cache.entries.contains_key(&key) && bytes.len() <= MAX_TOTAL - cache.bytes {
                cache.bytes += bytes.len();
                cache.entries.insert(key, bytes.to_vec());
            }
        }
        Ok(())
    }
}

fn decode_background(resource: &esp_formats::pe::BitmapResource<'_>) -> Option<DllBackground> {
    let dib = resource.dib().ok()?;
    let info = dib.info();
    if info.width > 8192
        || info.height > 8192
        || u64::from(info.width) * u64::from(info.height) > 16_777_216
    {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    let image = dib.decode(limits).ok()?.into_rgba8();
    Some(DllBackground {
        image: Arc::new(image),
        resource_id: resource.id,
        resource_name: resource.name.clone(),
    })
}

fn nested_child(directory: &Path, components: &[&str]) -> Result<Option<PathBuf>> {
    let mut current = directory.to_path_buf();
    for name in components {
        if !current.is_dir() {
            return Ok(None);
        }
        let Some(next) = child(&current, name)? else {
            return Ok(None);
        };
        current = next;
    }
    Ok(Some(current))
}

fn child(directory: &Path, name: &str) -> Result<Option<PathBuf>> {
    let mut found = None;
    for entry in
        std::fs::read_dir(directory).with_context(|| format!("reading {}", directory.display()))?
    {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(name)
        {
            anyhow::ensure!(
                found.is_none(),
                "ambiguous {name} in {}",
                directory.display()
            );
            found = Some(entry.path());
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caches_repeated_resources_without_bypassing_limits() {
        use cabinet::{CabinetBuilder, WriteCompression};
        use std::io::Cursor;
        let root = tempfile::tempdir().unwrap();
        let panel_dir = root.path().join("panel");
        std::fs::create_dir_all(&panel_dir).unwrap();
        std::fs::write(panel_dir.join("panel.cfg"), "[VCockpit01]\ntexture=$panel").unwrap();
        let mut builder = CabinetBuilder::new(WriteCompression::MsZip);
        builder.add_file("Needle.bmp", b"artwork").unwrap();
        let mut archive = Cursor::new(Vec::new());
        builder.write(&mut archive).unwrap();
        std::fs::write(panel_dir.join("Example.cab"), archive.into_inner()).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        assert_eq!(
            panel
                .read_resource("example", "needle.bmp", 7)
                .unwrap()
                .unwrap(),
            b"artwork"
        );
        assert_eq!(
            panel
                .read_resource("EXAMPLE", "NEEDLE.BMP", 7)
                .unwrap()
                .unwrap(),
            b"artwork"
        );
        assert!(panel.read_resource("example", "needle.bmp", 6).is_err());
        let cache = panel.resources.lock().unwrap();
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.bytes, 7);
    }

    #[test]
    fn loads_nested_gauge_art_from_directories_and_cabinets() {
        use cabinet::{CabinetBuilder, WriteCompression};
        use std::io::Cursor;
        let root = tempfile::tempdir().unwrap();
        let panel_dir = root.path().join("panel");
        let image_dir = panel_dir.join("Pack/Art/Day");
        std::fs::create_dir_all(&image_dir).unwrap();
        std::fs::write(panel_dir.join("panel.cfg"), "[VCockpit01]\ntexture=$panel").unwrap();
        std::fs::write(image_dir.join("Needle.BMP"), b"directory").unwrap();
        let mut builder = CabinetBuilder::new(WriteCompression::MsZip);
        builder
            .add_file("Art\\Night\\Needle.BMP", b"cabinet")
            .unwrap();
        let mut archive = Cursor::new(Vec::new());
        builder.write(&mut archive).unwrap();
        std::fs::write(panel_dir.join("Pack.cab"), archive.into_inner()).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        assert_eq!(
            panel
                .read_resource("pack", "art\\day/needle.bmp", 20)
                .unwrap()
                .unwrap(),
            b"directory"
        );
        assert_eq!(
            panel
                .read_resource("pack", "ART/night/NEEDLE.bmp", 20)
                .unwrap()
                .unwrap(),
            b"cabinet"
        );
        assert!(
            panel
                .read_resource("pack", "art/night/needle.bmp", 1)
                .is_err()
        );
        for path in [
            "../panel.cfg",
            "art/../panel.cfg",
            "/absolute",
            "C:\\absolute",
            "art//x",
        ] {
            assert!(panel.read_resource("pack", path, 100).is_err(), "{path}");
        }
    }

    #[test]
    fn renders_gauge_with_nested_bitmap() {
        let root = tempfile::tempdir().unwrap();
        let panel_dir = root.path().join("panel");
        let module = panel_dir.join("pack");
        std::fs::create_dir_all(module.join("Art")).unwrap();
        std::fs::write(
            panel_dir.join("panel.cfg"),
            "[VCockpit01]\nsize_mm=2,2\npixel_size=2,2\ntexture=$panel\ngauge00=pack!dial,0,0,2,2",
        )
        .unwrap();
        std::fs::write(
            module.join("dial.xml"),
            r#"<Gauge><Size X="2" Y="2"/><Image Name="art\lamp.bmp"/></Gauge>"#,
        )
        .unwrap();
        let mut bitmap = Vec::new();
        image::codecs::bmp::BmpEncoder::new(&mut bitmap)
            .encode(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(module.join("Art/LAMP.BMP"), bitmap).unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let image = crate::gauge::load_panel(&panel, "$panel").unwrap().unwrap();
        assert_eq!(image.omitted_elements, 0);
        assert_eq!(image.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }
    #[test]
    fn loads_selected_panel_and_unpacked_gauge() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("Panel.IFR");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(
            directory.join("PANEL.CFG"),
            "[VCockpit01]\nsize_mm=128,128\ntexture=$panel\ngauge00=Example!Dial,1,2,30,30",
        )
        .unwrap();
        std::fs::create_dir(directory.join("example")).unwrap();
        std::fs::write(directory.join("example/DIAL.XML"), b"<Gauge />").unwrap();
        let panel = Panel::load(root.path(), Some("ifr")).unwrap().unwrap();
        assert_eq!(panel.layout().unwrap().windows[0].texture, Some("$panel"));
        assert_eq!(
            panel.read_xml_gauge("Example!Dial", 100).unwrap().unwrap(),
            b"<Gauge />"
        );
        assert!(
            panel
                .read_xml_gauge("Example!Missing", 100)
                .unwrap()
                .is_none()
        );
        assert!(panel.read_xml_gauge("Example!Dial", 1).is_err());
        assert!(panel.read_xml_gauge("../Example!Dial", 100).is_err());
        assert!(Panel::load(root.path(), Some("missing")).unwrap().is_none());
    }

    #[test]
    fn resolves_shared_gauges_after_local_resources() {
        let root = tempfile::tempdir().unwrap();
        let aircraft = root.path().join("aircraft");
        let panel_dir = aircraft.join("panel");
        let shared = root.path().join("gAuGeS").join("Example");
        std::fs::create_dir_all(&panel_dir).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(panel_dir.join("panel.cfg"), "[VCockpit01]\ntexture=$panel").unwrap();
        std::fs::write(shared.join("DIAL.XML"), b"shared").unwrap();
        std::fs::write(shared.join("image.bmp"), b"art").unwrap();
        let panel = Panel::load_with_root(&aircraft, None, Some(root.path()))
            .unwrap()
            .unwrap();
        assert_eq!(
            panel.read_xml_gauge("example!dial", 20).unwrap().unwrap(),
            b"shared"
        );
        assert_eq!(
            panel
                .read_resource("example", "IMAGE.BMP", 20)
                .unwrap()
                .unwrap(),
            b"art"
        );
        std::fs::create_dir(panel_dir.join("example")).unwrap();
        std::fs::write(panel_dir.join("example/dial.xml"), b"local").unwrap();
        assert_eq!(
            panel.read_xml_gauge("EXAMPLE!DIAL", 20).unwrap().unwrap(),
            b"local"
        );
        assert!(panel.read_resource("example", "image.bmp", 1).is_err());
    }

    #[test]
    fn follows_panel_alias_and_uses_target_gauge_resources() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("SimObjects/Airplanes/Source/panel");
        let target = root.path().join("SimObjects/Airplanes/Shared/panel.IFR");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(target.join("Example")).unwrap();
        std::fs::write(
            source.join("panel.cfg"),
            "[fltsim]\nalias=shared\\panel.ifr",
        )
        .unwrap();
        std::fs::write(target.join("panel.cfg"), "[VCockpit01]\ntexture=$shared").unwrap();
        std::fs::write(target.join("Example/Dial.xml"), b"<Gauge />").unwrap();
        let aircraft = source.parent().unwrap();
        let panel = Panel::load_with_root(aircraft, None, Some(root.path()))
            .unwrap()
            .unwrap();
        assert_eq!(panel.directory, target);
        assert_eq!(panel.layout().unwrap().windows[0].texture, Some("$shared"));
        assert_eq!(
            panel.read_xml_gauge("Example!Dial", 100).unwrap().unwrap(),
            b"<Gauge />"
        );
    }
    #[test]
    fn inspects_dll_gauges_in_panel_and_gauges_folders() {
        let root = tempfile::tempdir().unwrap();
        let aircraft = root.path().join("aircraft");
        let panel_dir = aircraft.join("panel");
        let gauges_dir = root.path().join("Gauges");
        std::fs::create_dir_all(&panel_dir).unwrap();
        std::fs::create_dir_all(&gauges_dir).unwrap();
        std::fs::write(panel_dir.join("panel.cfg"), "[VCockpit01]\ntexture=$panel").unwrap();
        std::fs::write(
            panel_dir.join("Example.GAU"),
            dll_fixture::build(false, &["Attitude", "Clock"]),
        )
        .unwrap();
        std::fs::write(
            gauges_dir.join("Shared.dll"),
            dll_fixture::build(true, &["Radio"]),
        )
        .unwrap();
        let panel = Panel::load_with_root(&aircraft, None, Some(root.path()))
            .unwrap()
            .unwrap();
        let found = panel
            .inspect_dll_gauge("example!attitude")
            .unwrap()
            .unwrap();
        assert_eq!(found.gauge.as_ref().unwrap().name, "Attitude");
        assert_eq!(
            found.module.architecture,
            esp_formats::pe::Architecture::X86
        );
        assert_eq!(found.bitmap_count, Some(0));
        let missing = panel.inspect_dll_gauge("Example!Missing").unwrap().unwrap();
        assert!(missing.gauge.is_none());
        assert_eq!(missing.module.gauges.len(), 2);
        let shared = panel.inspect_dll_gauge("shared!radio").unwrap().unwrap();
        assert_eq!(shared.gauge.as_ref().unwrap().name, "Radio");
        assert_eq!(
            shared.module.architecture,
            esp_formats::pe::Architecture::X64
        );
        assert!(panel.inspect_dll_gauge("Absent!Gauge").unwrap().is_none());
        assert!(panel.inspect_dll_gauge("../Example!Attitude").is_err());
        // A module named with its extension resolves to the same file.
        assert!(
            panel
                .inspect_dll_gauge("Example.gau!Clock")
                .unwrap()
                .unwrap()
                .gauge
                .is_some()
        );
    }

    #[test]
    fn decodes_only_unambiguous_dll_gauge_backgrounds() {
        let root = tempfile::tempdir().unwrap();
        let panel_dir = root.path().join("panel");
        std::fs::create_dir_all(&panel_dir).unwrap();
        std::fs::write(panel_dir.join("panel.cfg"), "[VCockpit01]\ntexture=$panel").unwrap();
        let dib = dll_fixture::background_dib();
        std::fs::write(
            panel_dir.join("Solo.gau"),
            dll_fixture::build_with_bitmaps(false, &["Attitude"], &[&dib]),
        )
        .unwrap();
        std::fs::write(
            panel_dir.join("Pair.gau"),
            dll_fixture::build_with_bitmaps(false, &["Attitude"], &[&dib, &dib]),
        )
        .unwrap();
        std::fs::write(
            panel_dir.join("Duo.gau"),
            dll_fixture::build_with_bitmaps(true, &["Attitude", "Clock"], &[&dib]),
        )
        .unwrap();
        std::fs::write(
            panel_dir.join("Broken.gau"),
            dll_fixture::build_with_bitmaps(false, &["Attitude"], &[&[0u8; 48]]),
        )
        .unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let solo = panel.inspect_dll_gauge("Solo!Attitude").unwrap().unwrap();
        assert_eq!(solo.bitmap_count, Some(1));
        let background = solo.background.unwrap();
        assert_eq!(background.resource_id, Some(101));
        assert_eq!(background.image.dimensions(), (2, 2));
        assert_eq!(background.image.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(background.image.get_pixel(1, 1).0, [255, 255, 255, 255]);
        // A second bitmap or a second gauge makes ownership ambiguous.
        let pair = panel.inspect_dll_gauge("Pair!Attitude").unwrap().unwrap();
        assert_eq!(pair.bitmap_count, Some(2));
        assert!(pair.background.is_none());
        let duo = panel.inspect_dll_gauge("Duo!Clock").unwrap().unwrap();
        assert_eq!(duo.bitmap_count, Some(1));
        assert!(duo.background.is_none());
        // The sole bitmap of the sole gauge still has to decode.
        let broken = panel.inspect_dll_gauge("Broken!Attitude").unwrap().unwrap();
        assert_eq!(broken.bitmap_count, Some(1));
        assert!(broken.background.is_none());
        assert!(
            panel
                .inspect_dll_gauge("Solo!Missing")
                .unwrap()
                .unwrap()
                .background
                .is_none()
        );
    }

    #[test]
    fn reports_unreadable_dll_gauge_files() {
        let root = tempfile::tempdir().unwrap();
        let panel_dir = root.path().join("panel");
        std::fs::create_dir_all(&panel_dir).unwrap();
        std::fs::write(panel_dir.join("panel.cfg"), "[VCockpit01]\ntexture=$panel").unwrap();
        std::fs::write(panel_dir.join("Broken.gau"), b"not a dll").unwrap();
        let panel = Panel::load(root.path(), None).unwrap().unwrap();
        let error = panel.inspect_dll_gauge("Broken!Gauge").err().unwrap();
        assert!(format!("{error:#}").contains("Broken.gau"), "{error:#}");
    }
}
