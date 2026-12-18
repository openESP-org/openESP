use crate::vor;
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(group(clap::ArgGroup::new("flight_start").args(["airspeed", "runway", "parking"]).multiple(true)))]
pub(crate) struct Arguments {
    #[arg(long, help = "Aircraft folder; omit to open the launcher menu")]
    pub(crate) aircraft: Option<PathBuf>,
    #[arg(long)]
    pub(crate) fsx_root: Option<PathBuf>,
    #[arg(
        long,
        group = "scenery_source",
        help = "Load airport runways from an FSX or Prepar3D BGL file"
    )]
    pub(crate) scenery_bgl: Option<PathBuf>,
    #[arg(long, group = "scenery_source", conflicts_with_all = ["scenery_bgl", "scenery_objects", "scenery_library", "scenery_textures"], help = "Discover airport, placements and libraries in an add-on folder; centre the local world at the selected airport")]
    pub(crate) scenery: Option<PathBuf>,
    #[arg(long, conflicts_with_all = ["scenery", "scenery_bgl", "scenery_objects", "scenery_library", "scenery_textures"], help = "Load active scenery areas from a scenery.cfg; relative paths resolve against --fsx-root")]
    pub(crate) scenery_cfg: Option<PathBuf>,
    #[arg(long = "addon", conflicts_with_all = ["scenery", "scenery_bgl", "scenery_objects", "scenery_library", "scenery_textures"], help = "Load a Prepar3D add-on package (add-on.xml file or its folder); may be repeated")]
    pub(crate) addons: Vec<PathBuf>,
    #[arg(
        long,
        help = "Select an airport by ICAO code from scenery or the installed simulator"
    )]
    pub(crate) airport: Option<String>,
    #[arg(
        long,
        conflicts_with = "weather_preset",
        help = "Use live real weather: METAR area, Open-Meteo model and TAF"
    )]
    pub(crate) live_weather: bool,
    #[arg(
        long = "weather-preset",
        value_parser = parse_weather_preset,
        conflicts_with_all = ["location", "weather_report"],
        help = "Deterministic weather preset: clear, overcast, rain, storm, fog or snow; same layers, visibility, precipitation and wind every run"
    )]
    pub(crate) weather_preset: Option<esp_weather::preset::Preset>,
    #[arg(
        long = "flight-plan",
        help = "Flight plan route by ident, for example 'LOWK KFT GRZ LOWW'; idents resolve against the GPS nav database"
    )]
    pub(crate) flight_plan: Option<String>,
    #[arg(
        long,
        allow_hyphen_values = true,
        help = "Weather and start location: lat,lon or ICAO code, for example 36.299,32.300 or LTFG; implies live weather"
    )]
    pub(crate) location: Option<String>,
    #[arg(
        long,
        conflicts_with = "utc_time",
        help = "Sim time follows real UTC now (the default without --utc-time)"
    )]
    pub(crate) real_time: bool,
    #[arg(
        long,
        help = "Fetch live weather for --location or --airport, print every field with source and timestamp plus the synthesized sky, then exit"
    )]
    pub(crate) weather_report: bool,
    #[arg(
        long,
        help = "Directory for cached raw weather responses, used and labelled by age when offline"
    )]
    pub(crate) weather_cache: Option<PathBuf>,
    #[arg(long, requires = "airport", conflicts_with_all = ["parking", "heading", "start_north", "start_east", "approach_distance"], help = "Spawn at a runway end, for example 06 or 24L")]
    pub(crate) runway: Option<String>,
    #[arg(long, requires = "airport", conflicts_with_all = ["runway", "heading", "start_north", "start_east", "approach_distance"], help = "Spawn at a zero-based parking stand index from the airport BGL")]
    pub(crate) parking: Option<usize>,
    #[arg(long, help = "Load placed library objects from a scenery BGL")]
    pub(crate) scenery_objects: Option<PathBuf>,
    #[arg(long, help = "Additional BGL model library; may be repeated")]
    pub(crate) scenery_library: Vec<PathBuf>,
    #[arg(long, help = "Texture directory for scenery model libraries")]
    pub(crate) scenery_textures: Option<PathBuf>,
    #[arg(long, default_value_t = 50.0, value_parser = parse_scenery_radius, help = "Cull scenery object files and placements beyond this many kilometres from the selected airport")]
    pub(crate) scenery_radius_km: f64,
    /// Object BGLs grouped by scenery priority, lowest first, filled in by
    /// folder and discovery loading. Empty for explicit file options.
    #[arg(skip)]
    pub(crate) scenery_layers: Vec<Vec<PathBuf>>,
    /// Airport merged across scenery layers, filled in by discovery.
    #[arg(skip)]
    pub(crate) scenery_airport: Option<esp_formats::bgl::airport::Airport>,
    #[arg(long, default_value_t = 0)]
    pub(crate) variant: u32,
    #[arg(long)]
    pub(crate) cockpit: bool,
    #[arg(
        long = "camera-pitch",
        allow_negative_numbers = true,
        help = "Initial camera pitch in degrees, negative looks down at the panel"
    )]
    pub(crate) camera_pitch: Option<f64>,
    #[arg(
        long = "camera-yaw",
        allow_negative_numbers = true,
        help = "Initial camera yaw in degrees relative to the aircraft nose"
    )]
    pub(crate) camera_yaw: Option<f64>,
    #[arg(
        long = "panel-window",
        help = "Show this 2D panel window index (for example 16 for an FMC popup) as an overlay"
    )]
    pub(crate) panel_window: Option<u32>,
    #[arg(
        long,
        help = "Timed systems script: lines of '<sim-seconds> event NAME[=VALUE]', '<t> click X Y', '<t> log'; each rendered frame advances one sim second"
    )]
    pub(crate) script: Option<PathBuf>,
    #[arg(
        long = "dll-gauges",
        help = "Execute 64-bit .gau/.dll gauges from the aircraft panel folder; native code runs in process, only for aircraft you trust"
    )]
    pub(crate) dll_gauges: bool,
    #[arg(long, default_value_t = 4, value_parser = parse_msaa, help = "MSAA samples: 1 (off), 2, 4, or 8")]
    pub(crate) msaa: u32,
    #[arg(
        long = "simconnect-port",
        help = "Serve SimConnect clients on this loopback TCP port (for example 500); off by default"
    )]
    pub(crate) simconnect_port: Option<u16>,
    #[arg(
        long = "simconnect-pipe",
        help = "Serve SimConnect clients on this Windows named pipe (for example openESP/SimConnect); off by default"
    )]
    pub(crate) simconnect_pipe: Option<String>,
    #[arg(
        long,
        help = "Serve SimConnect with MSFS discovery: default named pipe on Windows, IPv4 port 500, registry port value; external apps find openESP with no SimConnect.cfg"
    )]
    pub(crate) simconnect: bool,
    #[arg(
        long = "simconnect-xml",
        help = "Serve SimConnect per this SimConnect.xml server configuration"
    )]
    pub(crate) simconnect_xml: Option<PathBuf>,
    #[arg(
        long = "simconnect-log",
        help = "Log every SimConnect packet id, name and exception to stderr"
    )]
    pub(crate) simconnect_log: bool,
    #[arg(
        long = "exe-xml",
        help = "exe.xml whose Launch.Addon external apps may be launched; only --allow-external names run, implies --simconnect discovery"
    )]
    pub(crate) exe_xml: Option<PathBuf>,
    #[arg(
        long = "allow-external",
        help = "Allow launching this exe.xml Launch.Addon name (repeatable); your own installed program, never bundled"
    )]
    pub(crate) allow_external: Vec<String>,
    #[arg(
        long = "leave-external-running",
        help = "Leave launched external apps running when openESP exits; default stops them"
    )]
    pub(crate) leave_external_running: bool,
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true, value_parser = parse_exposure, help = "Exposure compensation in stops, on top of eye adaptation")]
    pub(crate) exposure: f64,
    #[arg(long, default_value_t = 1.0, value_parser = parse_saturation, help = "Colour saturation trim, 1 is calibrated")]
    pub(crate) saturation: f64,
    #[arg(long, default_value_t = 1.0, value_parser = parse_contrast, help = "Contrast trim, 1 is calibrated")]
    pub(crate) contrast: f64,
    #[arg(long = "white-balance", default_value_t = 0.0, allow_negative_numbers = true, value_parser = parse_white_balance, help = "White balance trim, -1 cool to 1 warm")]
    pub(crate) white_balance: f64,
    #[arg(long, default_value_t = 1.0, value_parser = parse_gamma, help = "Gamma trim for the monitor, 1 is calibrated")]
    pub(crate) gamma: f64,
    #[arg(long = "cloud-resolution", default_value = "half", value_parser = parse_cloud_resolution, help = "Cloud march resolution: full, half, or quarter")]
    pub(crate) cloud_divisor: u32,
    #[arg(
        long = "blackrack-path",
        help = "Your own Blackrack/EVE volumetric cloud install (KSP root, GameData, or StockVolumetricClouds folder); its cloud layer character maps onto the built-in renderer, nothing is bundled or copied"
    )]
    pub(crate) blackrack_path: Option<PathBuf>,
    #[arg(
        long = "blackrack-report",
        requires = "blackrack_path",
        help = "Print what the Blackrack/EVE import found and mapped, then exit"
    )]
    pub(crate) blackrack_report: bool,
    /// Mapped layers from --blackrack-path, filled in at startup.
    #[arg(skip)]
    pub(crate) blackrack_layers: [Option<esp_render::CloudLayer>; 3],
    #[arg(long, value_parser = parse_utc_time, help = "Set starting UTC time as HH:MM or HH:MM:SS")]
    pub(crate) utc_time: Option<f64>,
    #[arg(
        long,
        alias = "glide",
        help = "Enable flight physics at this airspeed in knots in the local test scene"
    )]
    pub(crate) airspeed: Option<f64>,
    #[arg(
        long,
        requires = "flight_start",
        help = "Start with the configured engines running at idle"
    )]
    pub(crate) engines_running: bool,
    #[arg(
        long,
        default_value_t = 1000.0,
        help = "Starting height in meters above the test grid; zero starts on the landing gear"
    )]
    pub(crate) height: f64,
    #[arg(
        long,
        requires = "airspeed",
        allow_negative_numbers = true,
        help = "Starting true heading in degrees"
    )]
    pub(crate) heading: Option<f64>,
    #[arg(
        long,
        requires = "airspeed",
        allow_negative_numbers = true,
        help = "Starting north offset from the test grid origin in meters"
    )]
    pub(crate) start_north: Option<f64>,
    #[arg(
        long,
        requires = "airspeed",
        allow_negative_numbers = true,
        help = "Starting east offset from the test grid origin in meters"
    )]
    pub(crate) start_east: Option<f64>,
    #[arg(long, requires_all = ["airspeed", "ils_course"], conflicts_with_all = ["heading", "start_north", "start_east", "height"], help = "Start on the ILS glideslope this many nautical miles before the threshold (0.5 to 10)")]
    pub(crate) approach_distance: Option<f64>,
    #[arg(
        long,
        default_value_t = 0.0,
        help = "Wind direction in degrees true, measured from where the wind comes"
    )]
    pub(crate) wind_direction: f64,
    #[arg(
        long,
        default_value_t = 0.0,
        allow_negative_numbers = true,
        help = "Latitude of the local test grid origin in degrees"
    )]
    pub(crate) latitude: f64,
    #[arg(
        long,
        default_value_t = 0.0,
        allow_negative_numbers = true,
        help = "Longitude of the local test grid origin in degrees"
    )]
    pub(crate) longitude: f64,
    #[arg(
        long,
        requires = "destination_longitude",
        allow_negative_numbers = true,
        help = "Direct-to destination latitude in degrees"
    )]
    pub(crate) destination_latitude: Option<f64>,
    #[arg(
        long,
        requires = "destination_latitude",
        allow_negative_numbers = true,
        help = "Direct-to destination longitude in degrees"
    )]
    pub(crate) destination_longitude: Option<f64>,
    #[arg(
        long,
        requires = "vor_longitude",
        allow_negative_numbers = true,
        help = "Local VOR station latitude in degrees"
    )]
    pub(crate) vor_latitude: Option<f64>,
    #[arg(
        long,
        requires = "vor_latitude",
        allow_negative_numbers = true,
        help = "Local VOR station longitude in degrees"
    )]
    pub(crate) vor_longitude: Option<f64>,
    #[arg(long, default_value_t = 113.0, help = "Local VOR frequency in MHz")]
    pub(crate) vor_frequency: f64,
    #[arg(
        long,
        default_value_t = 40.0,
        help = "Local VOR reception range in nautical miles"
    )]
    pub(crate) vor_range: f64,
    #[arg(
        long,
        default_value_t = 0.0,
        allow_negative_numbers = true,
        help = "Primary VOR or ILS station elevation in meters above the test grid"
    )]
    pub(crate) vor_elevation: f64,
    #[arg(
        long = "vor-station",
        value_name = "LAT,LON,MHZ,RANGE_NM[,ELEVATION_M]",
        allow_hyphen_values = true,
        help = "Add a VOR station; may be repeated"
    )]
    pub(crate) vor_stations: Vec<vor::Station>,
    #[arg(
        long,
        requires = "vor_latitude",
        allow_negative_numbers = true,
        help = "Use the local station as an ILS with this inbound magnetic course"
    )]
    pub(crate) ils_course: Option<f64>,
    #[arg(long, default_value_t = 3.0, help = "ILS glideslope angle in degrees")]
    pub(crate) ils_glideslope: f64,
    #[arg(
        long,
        default_value_t = 0.0,
        allow_negative_numbers = true,
        help = "Magnetic declination in degrees, positive east and negative west"
    )]
    pub(crate) magnetic_declination: f64,
    #[arg(long, default_value_t = 0.0, help = "Wind speed in knots")]
    pub(crate) wind_speed: f64,
    #[arg(
        long,
        default_value_t = 1013.25,
        help = "Sea-level pressure in hectopascals"
    )]
    pub(crate) sea_level_pressure: f64,
    #[arg(
        long,
        default_value_t = 15.0,
        allow_negative_numbers = true,
        help = "Sea-level temperature in degrees Celsius"
    )]
    pub(crate) sea_level_temperature: f64,
    #[arg(
        long,
        default_value_t = 50.0,
        requires = "airspeed",
        help = "Fill usable fuel tanks to this percentage (default 50, so a cold start has fuel)"
    )]
    pub(crate) fuel_percent: f64,
    #[arg(
        long,
        requires = "airspeed",
        help = "Load the aircraft's configured payload stations for the airborne test"
    )]
    pub(crate) payload: bool,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) frames: Option<u64>,
    #[arg(
        long,
        help = "Save the final requested frame, or the first frame without --frames"
    )]
    pub(crate) screenshot: Option<PathBuf>,
    #[arg(long = "variable", value_parser = parse_variable)]
    pub(crate) variables: Vec<Variable>,
    #[arg(long = "event", value_parser = parse_event, help = "Send a startup simulator event: NAME or NAME=VALUE")]
    pub(crate) events: Vec<StartupEvent>,
    #[arg(
        long,
        help = "Joystick, yoke, pedal and throttle profile file; defaults to controls.cfg in the per-user config folder, see CONTROLS.md"
    )]
    pub(crate) controls: Option<PathBuf>,
    #[arg(
        long,
        help = "Stream open world data (DEM terrain, Sentinel-2 imagery, rolling cache) around the airport; fills terrain where no simulator elevation exists"
    )]
    pub(crate) world: bool,
    #[arg(
        long = "world-cache",
        help = "Rolling cache directory for --world tiles"
    )]
    pub(crate) world_cache: Option<PathBuf>,
    #[arg(
        long = "world-offline",
        help = "World data from rolling cache only; missing tiles use labelled synthetic relief"
    )]
    pub(crate) world_offline: bool,
    #[arg(
        long = "world-buildings",
        help = "Building footprints GeoJSON (Overture/OSM export) extruded as autogen with --world"
    )]
    pub(crate) world_buildings: Option<PathBuf>,
}

#[derive(Clone)]
pub(crate) struct StartupEvent {
    pub(crate) name: String,
    pub(crate) value: f64,
}

fn parse_weather_preset(text: &str) -> Result<esp_weather::preset::Preset, String> {
    text.parse()
}

fn parse_range(text: &str, min: f64, max: f64) -> Result<f64, String> {
    let value = text
        .parse::<f64>()
        .map_err(|_| "expected a number".to_string())?;
    if value.is_finite() && (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(format!("must be between {min} and {max}"))
    }
}

fn parse_exposure(text: &str) -> Result<f64, String> {
    parse_range(text, -3.0, 3.0)
}

fn parse_saturation(text: &str) -> Result<f64, String> {
    parse_range(text, 0.0, 2.0)
}

fn parse_contrast(text: &str) -> Result<f64, String> {
    parse_range(text, 0.5, 1.5)
}

fn parse_white_balance(text: &str) -> Result<f64, String> {
    parse_range(text, -1.0, 1.0)
}

fn parse_gamma(text: &str) -> Result<f64, String> {
    parse_range(text, 0.5, 2.0)
}

fn parse_cloud_resolution(text: &str) -> Result<u32, String> {
    match text {
        "full" => Ok(1),
        "half" => Ok(2),
        "quarter" => Ok(4),
        _ => Err("cloud resolution must be full, half, or quarter".into()),
    }
}

fn parse_scenery_radius(text: &str) -> Result<f64, String> {
    let value = text
        .parse::<f64>()
        .map_err(|_| "scenery radius must be a number of kilometres".to_string())?;
    if value.is_finite() && (0.1..=500.0).contains(&value) {
        Ok(value)
    } else {
        Err("scenery radius must be between 0.1 and 500 kilometres".into())
    }
}

fn parse_msaa(text: &str) -> Result<u32, String> {
    match text.parse::<u32>() {
        Ok(value @ (1 | 2 | 4 | 8)) => Ok(value),
        _ => Err("MSAA must be 1, 2, 4, or 8".into()),
    }
}
pub(crate) fn parse_utc_time(text: &str) -> Result<f64, String> {
    let parts = text.split(':').collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len())
        || parts
            .iter()
            .any(|part| part.len() != 2 || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("expected UTC time HH:MM or HH:MM:SS".into());
    }
    let hour = parts[0].parse::<u32>().map_err(|e| e.to_string())?;
    let minute = parts[1].parse::<u32>().map_err(|e| e.to_string())?;
    let second = if parts.len() == 3 {
        parts[2].parse::<u32>().map_err(|e| e.to_string())?
    } else {
        0
    };
    if hour >= 24 || minute >= 60 || second >= 60 {
        return Err("invalid UTC time".into());
    }
    Ok(f64::from(hour * 3600 + minute * 60 + second))
}

pub(crate) fn parse_event(text: &str) -> Result<StartupEvent, String> {
    let (name, value) = text.split_once('=').unwrap_or((text, "0"));
    let name = name.trim();
    if name.is_empty() {
        return Err("event name is empty".into());
    }
    let value = value.trim().parse::<f64>().map_err(|e| e.to_string())?;
    if !value.is_finite() {
        return Err("event value must be finite".into());
    }
    Ok(StartupEvent {
        name: name.to_ascii_uppercase(),
        value,
    })
}

#[derive(Clone)]
pub(crate) struct Variable {
    pub(crate) category: char,
    pub(crate) name: String,
    pub(crate) unit: String,
    pub(crate) value: f64,
}

fn parse_variable(text: &str) -> Result<Variable, String> {
    let (reference, value) = text
        .rsplit_once('=')
        .ok_or("expected CATEGORY:NAME,UNIT=VALUE")?;
    let (category, name) = reference
        .split_once(':')
        .ok_or("expected variable category")?;
    let (name, unit) = name.rsplit_once(',').ok_or("expected variable unit")?;
    let mut chars = category.chars();
    let category = chars.next().ok_or("empty variable category")?;
    if chars.next().is_some() {
        return Err("invalid variable category".into());
    }
    let value = value.parse::<f64>().map_err(|e| e.to_string())?;
    if !value.is_finite() {
        return Err("variable must be finite".into());
    }
    Ok(Variable {
        category,
        name: name.into(),
        unit: unit.into(),
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn controls_path_is_optional() {
        let args = Arguments::parse_from(["openesp", "--aircraft", "test"]);
        assert_eq!(args.controls, None);
        let args = Arguments::parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--controls",
            "my-controls.cfg",
        ]);
        assert_eq!(args.controls, Some(PathBuf::from("my-controls.cfg")));
    }

    #[test]
    fn scenery_radius_defaults_to_50_km_and_is_validated() {
        let args = Arguments::parse_from(["openesp", "--aircraft", "test"]);
        assert_eq!(args.scenery_radius_km, 50.0);
        assert_eq!(args.fuel_percent, 50.0);
        let args = Arguments::parse_from([
            "openesp",
            "--aircraft",
            "test",
            "--scenery-radius-km",
            "12.5",
        ]);
        assert_eq!(args.scenery_radius_km, 12.5);
        for value in ["0", "-5", "501", "nan", "inf", "far"] {
            let flag = format!("--scenery-radius-km={value}");
            assert!(
                Arguments::try_parse_from(["openesp", "--aircraft", "test", &flag]).is_err(),
                "{value}"
            );
        }
    }
}
