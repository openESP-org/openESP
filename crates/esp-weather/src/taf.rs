//! TAF forecasts from the Aviation Weather Center. A TAF says what
//! the sky is expected to become, so the sim can trend conditions
//! toward it between METARs and scrub a few hours ahead honestly.

use crate::CloudLayer;
use anyhow::{Context, Result, ensure};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ForecastPeriod {
    pub from_unix: i64,
    pub to_unix: i64,
    /// FM, BECMG, TEMPO, PROB30 and so on, empty for the base period.
    pub change: String,
    pub probability: Option<f64>,
    pub wind_direction: Option<f64>,
    pub wind_knots: Option<f64>,
    pub gust_knots: Option<f64>,
    pub visibility_m: Option<f64>,
    pub weather: String,
    pub clouds: Vec<CloudLayer>,
    pub convective: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Taf {
    pub station: String,
    pub raw: String,
    pub latitude: f64,
    pub longitude: f64,
    pub valid_from: i64,
    pub valid_to: i64,
    pub periods: Vec<ForecastPeriod>,
}

impl Taf {
    /// The period in force at a time: a TEMPO or PROB period wins
    /// over the base period it overlaps, latest change wins.
    pub fn at(&self, unix: i64) -> Option<&ForecastPeriod> {
        self.periods
            .iter()
            .filter(|p| unix >= p.from_unix && unix < p.to_unix)
            .max_by_key(|p| (!p.change.is_empty(), p.from_unix))
    }
}

fn coverage(cover: &str) -> Option<f64> {
    match cover {
        "FEW" => Some(0.19),
        "SCT" => Some(0.44),
        "BKN" => Some(0.75),
        "OVC" | "OVX" => Some(1.0),
        "CLR" | "SKC" | "NSC" | "NCD" | "CAVOK" => Some(0.0),
        _ => None,
    }
}

pub fn parse_json(text: &str) -> Result<Vec<Taf>> {
    let value: serde_json::Value = serde_json::from_str(text).context("parsing TAF JSON")?;
    let entries = value.as_array().context("TAF JSON is not a list")?;
    let mut tafs = Vec::new();
    for entry in entries {
        let (Some(station), Some(raw)) = (
            entry.get("icaoId").and_then(|v| v.as_str()),
            entry.get("rawTAF").and_then(|v| v.as_str()),
        ) else {
            continue;
        };
        let mut periods = Vec::new();
        if let Some(fcsts) = entry.get("fcsts").and_then(|v| v.as_array()) {
            for fcst in fcsts {
                let weather = fcst
                    .get("wxString")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let mut clouds = Vec::new();
                let mut convective = weather.contains("TS");
                if let Some(list) = fcst.get("clouds").and_then(|v| v.as_array()) {
                    for cloud in list {
                        let cover = cloud.get("cover").and_then(|v| v.as_str()).unwrap_or("");
                        let Some(amount) = coverage(cover) else {
                            continue;
                        };
                        if amount == 0.0 {
                            continue;
                        }
                        let kind = cloud.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        let is_cb = kind == "CB" || kind == "TCU";
                        convective |= is_cb;
                        clouds.push(CloudLayer {
                            // AWC base is hundreds of feet AGL.
                            base_agl_m: cloud.get("base").and_then(|v| v.as_f64()).unwrap_or(0.0)
                                * 30.48,
                            coverage: amount,
                            convective: is_cb,
                        });
                    }
                }
                periods.push(ForecastPeriod {
                    from_unix: fcst.get("timeFrom").and_then(|v| v.as_i64()).unwrap_or(0),
                    to_unix: fcst.get("timeTo").and_then(|v| v.as_i64()).unwrap_or(0),
                    change: fcst
                        .get("fcstChange")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    probability: fcst.get("probability").and_then(|v| v.as_f64()),
                    wind_direction: fcst.get("wdir").and_then(|v| v.as_f64()),
                    wind_knots: fcst.get("wspd").and_then(|v| v.as_f64()),
                    gust_knots: fcst.get("wgst").and_then(|v| v.as_f64()),
                    visibility_m: fcst.get("visib").and_then(|v| v.as_str()).and_then(|v| {
                        v.trim_end_matches('+')
                            .parse::<f64>()
                            .ok()
                            .map(|miles| miles * 1609.344)
                    }),
                    weather,
                    clouds,
                    convective,
                });
            }
        }
        tafs.push(Taf {
            station: station.to_string(),
            raw: raw.to_string(),
            latitude: entry.get("lat").and_then(|v| v.as_f64()).unwrap_or(0.0),
            longitude: entry.get("lon").and_then(|v| v.as_f64()).unwrap_or(0.0),
            valid_from: entry
                .get("validTimeFrom")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            valid_to: entry
                .get("validTimeTo")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            periods,
        });
    }
    ensure!(!tafs.is_empty(), "no TAF in response");
    Ok(tafs)
}

pub fn fetch(station: &str) -> Result<Taf> {
    ensure!(
        station.len() == 4 && station.bytes().all(|b| b.is_ascii_alphanumeric()),
        "invalid TAF station"
    );
    let agent = crate::agent(Duration::from_secs(30));
    let text = agent
        .get("https://aviationweather.gov/api/data/taf")
        .query("ids", station)
        .query("format", "json")
        .header("User-Agent", "openESP/0.1 (flight simulator)")
        .call()
        .context("fetching TAF")?
        .body_mut()
        .read_to_string()
        .context("reading TAF")?;
    parse_json(&text)?
        .into_iter()
        .next()
        .context("no TAF available")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"[{
        "icaoId": "LTFG", "lat": 36.299, "lon": 32.3,
        "validTimeFrom": 1000, "validTimeTo": 9000,
        "rawTAF": "TAF LTFG 161340Z 1615/1624 05022G35KT 9999 SCT030 TEMPO 1615/1618 4000 +TSRA BKN008CB",
        "fcsts": [
            {"timeFrom": 1000, "timeTo": 9000, "fcstChange": null, "wdir": 50, "wspd": 22,
             "wgst": 35, "visib": "6+", "wxString": "NSW",
             "clouds": [{"cover": "SCT", "base": 30, "type": null}]},
            {"timeFrom": 2000, "timeTo": 4000, "fcstChange": "TEMPO", "probability": null,
             "wdir": 90, "wspd": 30, "wgst": null, "visib": "2.5", "wxString": "+TSRA",
             "clouds": [{"cover": "BKN", "base": 8, "type": "CB"}]}
        ]
    }]"#;

    #[test]
    fn parses_periods_and_tempo_wins() {
        let taf = parse_json(FIXTURE).unwrap().remove(0);
        assert_eq!(taf.station, "LTFG");
        assert_eq!(taf.periods.len(), 2);
        let base = taf.at(1500).unwrap();
        assert_eq!(base.clouds[0].coverage, 0.44);
        assert!((base.clouds[0].base_agl_m - 914.4).abs() < 0.1);
        let tempo = taf.at(3000).unwrap();
        assert_eq!(tempo.change, "TEMPO");
        assert!(tempo.convective && tempo.clouds[0].convective);
        assert!(taf.at(9500).is_none());
        assert!(parse_json("[]").is_err());
    }

    #[test]
    #[ignore = "requires network access to aviationweather.gov"]
    fn fetches_real_taf() {
        assert_eq!(fetch("LTFG").unwrap().station, "LTFG");
    }
}
