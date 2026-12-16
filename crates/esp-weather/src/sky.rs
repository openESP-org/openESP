//! Sky synthesis: turn observations plus model data into the sky
//! the renderer draws. The rule that makes the window test pass is
//! source priority. A fresh METAR near the position wins for what
//! a human sees (coverage, base, visibility, precipitation), the
//! model fills what METAR cannot say (cloud above the reported
//! layers, tops, convection potential, rates), and the TAF only
//! trends. Same inputs always give the same sky: the seed is a
//! hash of position, hour and coverage, so two runs at the same
//! place and time match, and the pattern only moves as data moves.

use crate::model::{ModelWeather, format_unix};
use crate::taf::Taf;
use crate::{CloudLayer, Observation};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudKind {
    Cumulus,
    Stratocumulus,
    Stratus,
    Altocumulus,
    Altostratus,
    Cirrus,
    Cumulonimbus,
    ToweringCumulus,
}

impl CloudKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cumulus => "cumulus",
            Self::Stratocumulus => "stratocumulus",
            Self::Stratus => "stratus",
            Self::Altocumulus => "altocumulus",
            Self::Altostratus => "altostratus",
            Self::Cirrus => "cirrus",
            Self::Cumulonimbus => "cumulonimbus",
            Self::ToweringCumulus => "towering cumulus",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyLayer {
    pub base_agl_m: f64,
    pub top_agl_m: f64,
    pub coverage: f64,
    pub kind: CloudKind,
    pub convective: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SkyState {
    pub latitude: f64,
    pub longitude: f64,
    pub unix: i64,
    pub layers: Vec<SkyLayer>,
    pub visibility_m: f64,
    /// Fog density 0..1, from visibility and dewpoint spread.
    pub fog: f64,
    /// Haze/aerosol proxy 0..1: murk that is not fog.
    pub haze: f64,
    pub rain_mm_h: f64,
    pub snow_cm_h: f64,
    /// Normalized renderer intensities.
    pub precipitation: [f64; 2],
    pub lightning_probability: f64,
    pub turbulence: f64,
    /// Icing risk 0..1 in cloud near the freezing level.
    pub icing: f64,
    pub wind_direction: Option<f64>,
    pub wind_knots: Option<f64>,
    pub gust_knots: Option<f64>,
    pub temperature_c: Option<f64>,
    pub dewpoint_c: Option<f64>,
    pub pressure_hpa: Option<f64>,
    pub seed: u64,
    /// Human readable provenance, one line per decision.
    pub notes: Vec<String>,
}

fn seed_for(latitude: f64, longitude: f64, unix: i64, coverage: f64) -> u64 {
    // FNV-1a over quantized inputs: stable across runs and builds.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |value: i64| {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix((latitude * 100.0).round() as i64);
    mix((longitude * 100.0).round() as i64);
    mix(unix.div_euclid(3600));
    mix((coverage * 20.0).round() as i64);
    hash
}

/// Lifted condensation level estimate, metres: 125 m per degree of
/// dewpoint spread. Where cumulus bases sit on a convective day.
fn lcl_m(temperature: f64, dewpoint: f64) -> f64 {
    ((temperature - dewpoint).max(0.0) * 125.0).clamp(100.0, 4000.0)
}

fn kind_for(base_m: f64, coverage: f64, convective: bool, cape: f64) -> CloudKind {
    if convective {
        return if cape > 800.0 {
            CloudKind::Cumulonimbus
        } else {
            CloudKind::ToweringCumulus
        };
    }
    match base_m {
        b if b < 600.0 && coverage > 0.85 => CloudKind::Stratus,
        b if b < 2000.0 && coverage > 0.6 => CloudKind::Stratocumulus,
        b if b < 2500.0 => CloudKind::Cumulus,
        b if b < 6000.0 && coverage > 0.6 => CloudKind::Altostratus,
        b if b < 7000.0 => CloudKind::Altocumulus,
        _ => CloudKind::Cirrus,
    }
}

fn top_for(base_m: f64, kind: CloudKind, cape: f64, freezing_m: Option<f64>) -> f64 {
    let depth = match kind {
        CloudKind::Stratus => 400.0,
        CloudKind::Stratocumulus => 800.0,
        CloudKind::Cumulus => 600.0 + cape.min(2000.0) * 0.5,
        CloudKind::ToweringCumulus => 3500.0,
        // Anvil near the tropopause; CAPE scales how hard it pushes.
        CloudKind::Cumulonimbus => 7000.0 + cape.min(3000.0),
        CloudKind::Altocumulus => 600.0,
        CloudKind::Altostratus => 1500.0,
        CloudKind::Cirrus => 800.0,
    };
    let top = base_m + depth;
    // Shallow cloud does not punch far past the freezing level
    // unless it is convective.
    match (freezing_m, kind) {
        (Some(freezing), CloudKind::Cumulus | CloudKind::Stratocumulus) => {
            top.min(freezing + 1500.0).max(base_m + 200.0)
        }
        _ => top,
    }
}

/// Synthesize the sky at a position and time. `metar` is the
/// interpolated observation, `metar_distance_km` how far the
/// nearest reporting station is, which decides how much the
/// model is trusted over the report.
pub fn synthesize(
    latitude: f64,
    longitude: f64,
    unix: i64,
    metar: Option<&Observation>,
    metar_distance_km: f64,
    model: Option<&ModelWeather>,
    taf: Option<&Taf>,
) -> SkyState {
    let mut notes = Vec::new();
    let cape = model.and_then(|m| m.cape_j_kg).unwrap_or(0.0);
    let freezing = model.and_then(|m| m.freezing_level_m);
    // METAR trust falls off with distance; past about 80 km the
    // model grid describes the local sky better than a far station.
    let metar_weight = (1.0 - (metar_distance_km / 120.0)).clamp(0.15, 1.0);
    let mut layers: Vec<SkyLayer> = Vec::new();

    if let Some(report) = metar
        && let Some(clouds) = &report.clouds
    {
        for layer in clouds {
            let kind = kind_for(layer.base_agl_m, layer.coverage, layer.convective, cape);
            layers.push(SkyLayer {
                base_agl_m: layer.base_agl_m,
                top_agl_m: top_for(layer.base_agl_m, kind, cape, freezing),
                coverage: layer.coverage,
                kind,
                convective: layer.convective,
            });
        }
        notes.push(format!(
            "METAR {} ({:.0} km, weight {:.2}): {} layer(s)",
            report.station,
            metar_distance_km,
            metar_weight,
            layers.len()
        ));
    }

    if let Some(model) = model {
        // Model levels fill gaps the METAR cannot see: cloud above
        // a low overcast is invisible from the ground, and away
        // from stations the model is the only source.
        let bands = [
            (model.cloud_low, 900.0, "low"),
            (model.cloud_mid, 4200.0, "mid"),
            (model.cloud_high, 8000.0, "high"),
        ];
        for (cover, base, name) in bands {
            let Some(cover) = cover.filter(|c| *c > 0.08) else {
                continue;
            };
            let covered = layers
                .iter()
                .any(|l| (l.base_agl_m - base).abs() < 1800.0 && l.coverage > 0.5);
            if covered && metar_weight > 0.6 {
                continue;
            }
            let base = if name == "low" {
                match (model.temperature_c, model.dewpoint_c) {
                    (Some(t), Some(d)) => lcl_m(t, d).min(base),
                    _ => base,
                }
            } else {
                base
            };
            let convective = name == "low" && cape > 1200.0 && cover > 0.25;
            let kind = kind_for(base, cover, convective, cape);
            layers.push(SkyLayer {
                base_agl_m: base,
                top_agl_m: top_for(base, kind, cape, freezing),
                coverage: cover * (1.0 - metar_weight * 0.5),
                kind,
                convective,
            });
            notes.push(format!(
                "model {name} cloud {:.0}% at {:.0} m added",
                cover * 100.0,
                base
            ));
        }
        // Convection the METAR missed: high CAPE, negative lifted
        // index and showers in the model mean towers nearby even
        // if the station reports none overhead.
        let lifted = model.lifted_index.unwrap_or(0.0);
        let showers = model.showers_mm_h.unwrap_or(0.0);
        if cape > 1500.0 && lifted < -3.0 && showers > 0.2 && !layers.iter().any(|l| l.convective) {
            let base = match (model.temperature_c, model.dewpoint_c) {
                (Some(t), Some(d)) => lcl_m(t, d),
                _ => 1200.0,
            };
            layers.push(SkyLayer {
                base_agl_m: base,
                top_agl_m: top_for(base, CloudKind::Cumulonimbus, cape, freezing),
                coverage: 0.3,
                kind: CloudKind::Cumulonimbus,
                convective: true,
            });
            notes.push(format!(
                "model convection: CAPE {cape:.0} J/kg, LI {lifted:.1}, showers {showers:.1} mm/h, CB added"
            ));
        }
    }

    if layers.is_empty()
        && let Some(period) = taf.and_then(|t| t.at(unix))
    {
        for layer in &period.clouds {
            let kind = kind_for(layer.base_agl_m, layer.coverage, layer.convective, cape);
            layers.push(SkyLayer {
                base_agl_m: layer.base_agl_m,
                top_agl_m: top_for(layer.base_agl_m, kind, cape, freezing),
                coverage: layer.coverage,
                kind,
                convective: layer.convective,
            });
        }
        if !layers.is_empty() {
            notes.push("no METAR or model cloud, TAF period used".into());
        }
    }
    layers.sort_by(|a, b| a.base_agl_m.total_cmp(&b.base_agl_m));
    layers.truncate(4);

    let temperature = metar
        .and_then(|m| m.temperature_c)
        .or_else(|| model.and_then(|m| m.temperature_c));
    let dewpoint = metar
        .and_then(|m| m.dewpoint_c)
        .or_else(|| model.and_then(|m| m.dewpoint_c));
    let spread = match (temperature, dewpoint) {
        (Some(t), Some(d)) => (t - d).max(0.0),
        _ => 10.0,
    };
    // Visibility: METAR first, model second, dewpoint spread as a
    // sanity floor so saturated air never renders crystal clear.
    let mut visibility = metar
        .and_then(|m| m.visibility_m)
        .or_else(|| model.and_then(|m| m.visibility_m))
        .unwrap_or(100_000.0);
    if spread < 1.0 {
        visibility = visibility.min(4000.0);
    } else if spread < 2.5 {
        visibility = visibility.min(9000.0);
    }
    let fog = if visibility < 1000.0 {
        1.0
    } else if visibility < 5000.0 && spread < 2.0 {
        0.7
    } else if visibility < 8000.0 && spread < 1.5 {
        0.4
    } else {
        0.0
    };
    let haze = if fog > 0.0 {
        0.0
    } else {
        ((15_000.0 - visibility) / 15_000.0).clamp(0.0, 0.8)
    };

    let rain_rate = model
        .and_then(|m| m.rain_mm_h)
        .unwrap_or(0.0)
        .max(model.and_then(|m| m.showers_mm_h).unwrap_or(0.0));
    let snow_rate = model.and_then(|m| m.snowfall_cm_h).unwrap_or(0.0);
    let metar_precip = metar.map(|m| m.precipitation).unwrap_or([0.0; 2]);
    // Rate to normalized intensity, METAR intensity as a floor so
    // reported rain always renders even if the model cell is dry.
    let rain = (rain_rate / 12.0).clamp(0.0, 1.0).max(metar_precip[0]);
    let snow = (snow_rate / 4.0).clamp(0.0, 1.0).max(metar_precip[1]);

    let thunder_code = model
        .and_then(|m| m.weather_code)
        .is_some_and(|code| code >= 95);
    let lightning = if metar.is_some_and(|m| m.convective) && metar_precip[0] > 0.0 {
        0.8
    } else if thunder_code {
        0.7
    } else if cape > 1500.0 && rain > 0.05 {
        0.45
    } else if cape > 800.0 && rain > 0.03 {
        0.2
    } else {
        0.0
    };

    let humidity_aloft = model
        .map(|m| {
            m.levels
                .iter()
                .filter(|l| l.pressure_hpa >= 700)
                .filter_map(|l| l.humidity_percent)
                .fold(0.0, f64::max)
        })
        .unwrap_or(0.0);
    let icing = if humidity_aloft > 80.0 && !layers.is_empty() {
        ((humidity_aloft - 80.0) / 20.0).clamp(0.0, 1.0) * 0.8
    } else {
        0.0
    };

    let total_cover = layers
        .iter()
        .fold(0.0, |acc, l| acc + l.coverage * (1.0 - acc));
    SkyState {
        latitude,
        longitude,
        unix,
        layers,
        visibility_m: visibility,
        fog,
        haze,
        rain_mm_h: rain_rate,
        snow_cm_h: snow_rate,
        precipitation: [rain, snow],
        lightning_probability: lightning,
        turbulence: metar
            .map(|m| m.turbulence)
            .unwrap_or(0.0)
            .max(if cape > 1500.0 { 0.5 } else { 0.0 }),
        icing,
        wind_direction: metar
            .and_then(|m| m.wind_direction)
            .or_else(|| model.and_then(|m| m.wind_direction)),
        wind_knots: metar
            .and_then(|m| m.wind_knots)
            .or_else(|| model.and_then(|m| m.wind_knots)),
        gust_knots: metar
            .and_then(|m| m.gust_knots)
            .or_else(|| model.and_then(|m| m.gust_knots)),
        temperature_c: temperature,
        dewpoint_c: dewpoint,
        pressure_hpa: metar
            .and_then(|m| m.pressure_hpa)
            .or_else(|| model.and_then(|m| m.pressure_hpa)),
        seed: seed_for(latitude, longitude, unix, total_cover),
        notes,
    }
}

impl SkyState {
    /// Renderer cloud layers, lowest first, at most three.
    pub fn render_layers(&self) -> Vec<CloudLayer> {
        self.layers
            .iter()
            .take(3)
            .map(|layer| CloudLayer {
                base_agl_m: layer.base_agl_m,
                coverage: layer.coverage,
                convective: layer.convective,
            })
            .collect()
    }

    pub fn report(&self) -> String {
        let mut out = format!(
            "sky at {:.3}, {:.3} for {}\n",
            self.latitude,
            self.longitude,
            format_unix(self.unix)
        );
        if self.layers.is_empty() {
            out.push_str("  cloud: clear\n");
        }
        for layer in &self.layers {
            out.push_str(&format!(
                "  cloud: {} {:.0}% base {:.0} m top {:.0} m{}\n",
                layer.kind.name(),
                layer.coverage * 100.0,
                layer.base_agl_m,
                layer.top_agl_m,
                if layer.convective { " convective" } else { "" }
            ));
        }
        out.push_str(&format!(
            "  visibility {:.0} m, fog {:.2}, haze {:.2}\n  rain {:.1} mm/h (intensity {:.2}), snow {:.1} cm/h (intensity {:.2}), lightning {:.2}\n  turbulence {:.2}, icing {:.2}, seed {:016x}\n",
            self.visibility_m,
            self.fog,
            self.haze,
            self.rain_mm_h,
            self.precipitation[0],
            self.snow_cm_h,
            self.precipitation[1],
            self.lightning_probability,
            self.turbulence,
            self.icing,
            self.seed
        ));
        for note in &self.notes {
            out.push_str(&format!("  note: {note}\n"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;

    fn model(cape: f64, low: f64, mid: f64, high: f64) -> ModelWeather {
        ModelWeather {
            temperature_c: Some(20.0),
            dewpoint_c: Some(16.0),
            cloud_low: Some(low),
            cloud_mid: Some(mid),
            cloud_high: Some(high),
            cape_j_kg: Some(cape),
            lifted_index: Some(-4.0),
            showers_mm_h: Some(1.0),
            freezing_level_m: Some(3200.0),
            ..Default::default()
        }
    }

    #[test]
    fn metar_wins_near_station_and_model_fills_above() {
        let metar = parse("LTFG 161350Z 05015KT 9999 FEW030 15/M01 Q1017", "LTFG").unwrap();
        let sky = synthesize(
            36.3,
            32.3,
            1_797_430_000,
            Some(&metar),
            2.0,
            Some(&model(0.0, 0.0, 0.0, 0.5)),
            None,
        );
        assert_eq!(sky.layers.len(), 2);
        assert_eq!(sky.layers[0].coverage, 0.19);
        assert_eq!(sky.layers[1].kind, CloudKind::Cirrus);
        assert_eq!(sky.visibility_m, 9999.0);
        assert_eq!(sky.fog, 0.0);
    }

    #[test]
    fn overcast_rain_and_fog_read_as_such() {
        let metar = parse("EKCH 161451Z 23012KT 4000 -SHRA OVC008 08/08 Q1013", "EKCH").unwrap();
        let sky = synthesize(55.6, 12.6, 1_797_430_000, Some(&metar), 1.0, None, None);
        assert_eq!(sky.layers[0].coverage, 1.0);
        assert_eq!(sky.layers[0].kind, CloudKind::Stratus);
        assert!(sky.precipitation[0] >= 0.3);
        assert!(sky.fog >= 0.7);
    }

    #[test]
    fn model_convection_adds_cb_and_lightning() {
        let metar = parse("TEST 161200Z 18008KT 9999 SCT040 28/22 Q1008", "TEST").unwrap();
        let sky = synthesize(
            36.0,
            32.0,
            1_797_430_000,
            Some(&metar),
            5.0,
            Some(&model(2200.0, 0.4, 0.2, 0.1)),
            None,
        );
        assert!(sky.layers.iter().any(|l| l.kind == CloudKind::Cumulonimbus));
        assert!(sky.lightning_probability > 0.0);
        assert!(sky.turbulence >= 0.5);
    }

    #[test]
    fn clear_stays_clear_and_seed_is_deterministic() {
        let metar = parse("LICJ 161450Z 03007KT CAVOK 16/11 Q1030", "LICJ").unwrap();
        let a = synthesize(
            38.2,
            13.1,
            1_797_430_000,
            Some(&metar),
            1.0,
            Some(&model(0.0, 0.0, 0.0, 0.0)),
            None,
        );
        let b = synthesize(
            38.2,
            13.1,
            1_797_430_000,
            Some(&metar),
            1.0,
            Some(&model(0.0, 0.0, 0.0, 0.0)),
            None,
        );
        assert!(a.layers.is_empty());
        assert_eq!(a.seed, b.seed);
        assert!(a.report().contains("clear"));
    }
}
