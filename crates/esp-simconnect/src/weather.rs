//! Weather requests. Observations are METAR strings: station
//! observations come from live weather when the app supplies them,
//! otherwise the current ambient conditions are formatted as METAR.
//! The time group is omitted rather than fabricated.

use super::*;

pub(super) const REQUEST_INTERPOLATED: u32 = 0x2e;
pub(super) const REQUEST_AT_STATION: u32 = 0x2f;
pub(super) const REQUEST_AT_NEAREST: u32 = 0x30;
pub(super) const CREATE_STATION: u32 = 0x31;
pub(super) const REMOVE_STATION: u32 = 0x32;
pub(super) const SET_OBSERVATION: u32 = 0x33;
pub(super) const REQUEST_CLOUD_STATE: u32 = 0x34;

const RECV_WEATHER_OBSERVATION: u32 = 10;
const RECV_CLOUD_STATE: u32 = 11;

pub(super) struct CreatedStation {
    latitude: f64,
    longitude: f64,
    metar: Option<String>,
}

fn body_f64(body: &[u8], offset: usize) -> Option<f64> {
    body.get(offset..offset + 8)
        .map(|bytes| f64::from_le_bytes(bytes.try_into().expect("8 bytes")))
}

fn format_metar(station: &WeatherStation) -> String {
    let mut metar = station.ident.clone();
    if let Some(speed) = station.wind_knots {
        let mut direction = station.wind_direction.unwrap_or(0.0).rem_euclid(360.0);
        if direction == 0.0 && speed > 0.0 {
            direction = 360.0;
        }
        metar.push_str(&format!(" {:03.0}{:02.0}", direction, speed));
        if let Some(gust) = station.gust_knots.filter(|gust| *gust > speed) {
            metar.push_str(&format!("G{:02.0}", gust));
        }
        metar.push_str("KT");
    }
    if let Some(visibility) = station.visibility_m {
        if visibility >= 9999.0 {
            metar.push_str(" 9999");
        } else {
            metar.push_str(&format!(" {:04.0}", visibility.max(0.0)));
        }
    }
    if let Some(temperature) = station.temperature_c {
        let dewpoint = station.dewpoint_c.unwrap_or(temperature);
        let group = |value: f64| {
            if value < 0.0 {
                format!("M{:02.0}", value.abs())
            } else {
                format!("{:02.0}", value)
            }
        };
        metar.push_str(&format!(" {}/{}", group(temperature), group(dewpoint)));
    }
    if let Some(pressure) = station.pressure_hpa {
        metar.push_str(&format!(" Q{:04.0}", pressure));
    }
    metar
}

impl Hub {
    fn ambient_metar(&self, variables: &mut Variables, frame: Frame<'_>, ident: &str) -> String {
        let read = |variables: &mut Variables, name: &str, unit: &str| {
            read_datum(variables, name, Some(unit), frame)
        };
        format_metar(&WeatherStation {
            ident: ident.to_owned(),
            latitude: 0.0,
            longitude: 0.0,
            wind_direction: read(variables, "AMBIENT WIND DIRECTION", "degrees"),
            wind_knots: read(variables, "AMBIENT WIND VELOCITY", "knots"),
            gust_knots: read(variables, "OPENESP WIND GUST", "knots"),
            visibility_m: read(variables, "AMBIENT VISIBILITY", "meters"),
            temperature_c: read(variables, "AMBIENT TEMPERATURE", "celsius"),
            dewpoint_c: read(variables, "AMBIENT DEW POINT", "celsius"),
            pressure_hpa: read(variables, "SEA LEVEL PRESSURE", "millibars"),
        })
    }

    fn send_observation(&self, client: u64, request_id: u32, metar: &str) {
        let mut packet = recv_header(RECV_WEATHER_OBSERVATION);
        packet.extend(request_id.to_le_bytes());
        packet.extend(metar.as_bytes());
        packet.push(0);
        self.send(client, finish(packet));
    }

    fn nearest_ident(&self, frame: Frame<'_>, latitude: f64, longitude: f64) -> String {
        frame
            .facilities
            .iter()
            .filter(|facility| facility.kind == FacilityKind::Airport)
            .min_by(|a, b| {
                let distance = |facility: &Facility| {
                    (facility.latitude - latitude).powi(2)
                        + (facility.longitude - longitude).powi(2)
                };
                distance(a).total_cmp(&distance(b))
            })
            .map(|facility| facility.ident.clone())
            .unwrap_or_else(|| "ZZZZ".to_owned())
    }

    pub(super) fn handle_weather(
        &mut self,
        client: u64,
        kind: u32,
        send_id: u32,
        body: &[u8],
        variables: &mut Variables,
        frame: Frame<'_>,
    ) {
        match kind {
            REQUEST_INTERPOLATED | REQUEST_AT_NEAREST => {
                let (Some(request_id), Some(latitude), Some(longitude)) =
                    (body_u32(body, 0), body_f64(body, 4), body_f64(body, 12))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                if kind == REQUEST_AT_NEAREST {
                    let created = self
                        .created_stations
                        .values()
                        .filter_map(|station| station.metar.as_ref().map(|metar| (station, metar)))
                        .min_by(|(a, _), (b, _)| {
                            let distance = |station: &CreatedStation| {
                                (station.latitude - latitude).powi(2)
                                    + (station.longitude - longitude).powi(2)
                            };
                            distance(a).total_cmp(&distance(b))
                        })
                        .map(|(_, metar)| metar.clone());
                    if let Some(metar) = created {
                        return self.send_observation(client, request_id, &metar);
                    }
                    if let Some(station) = frame.weather_stations.iter().min_by(|a, b| {
                        let distance = |station: &WeatherStation| {
                            (station.latitude - latitude).powi(2)
                                + (station.longitude - longitude).powi(2)
                        };
                        distance(a).total_cmp(&distance(b))
                    }) {
                        let metar = format_metar(station);
                        return self.send_observation(client, request_id, &metar);
                    }
                }
                let ident = self.nearest_ident(frame, latitude, longitude);
                let metar = self.ambient_metar(variables, frame, &ident);
                self.send_observation(client, request_id, &metar);
            }
            REQUEST_AT_STATION => {
                let (Some(request_id), Some(station)) = (body_u32(body, 0), body_string(body, 4))
                else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let station = station.trim().to_ascii_uppercase();
                if let Some(metar) = self
                    .created_stations
                    .get(&station)
                    .and_then(|created| created.metar.clone())
                {
                    return self.send_observation(client, request_id, &metar);
                }
                if let Some(found) = frame
                    .weather_stations
                    .iter()
                    .find(|candidate| candidate.ident.eq_ignore_ascii_case(&station))
                {
                    let metar = format_metar(found);
                    return self.send_observation(client, request_id, &metar);
                }
                if self.created_stations.contains_key(&station) {
                    let metar = self.ambient_metar(variables, frame, &station);
                    return self.send_observation(client, request_id, &metar);
                }
                self.exception(
                    client,
                    EXCEPTION_WEATHER_UNABLE_TO_GET_OBSERVATION,
                    send_id,
                    0,
                );
            }
            CREATE_STATION => {
                let (Some(icao), Some(latitude), Some(longitude)) = (
                    body_string(body, 4),
                    body_f64(body, 4 + 512),
                    body_f64(body, 4 + 520),
                ) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let icao = icao.trim().to_ascii_uppercase();
                if icao.is_empty() {
                    return self.exception(
                        client,
                        EXCEPTION_WEATHER_UNABLE_TO_CREATE_STATION,
                        send_id,
                        0,
                    );
                }
                self.created_stations.entry(icao).or_insert(CreatedStation {
                    latitude,
                    longitude,
                    metar: None,
                });
            }
            REMOVE_STATION => {
                let Some(icao) = body_string(body, 4) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let icao = icao.trim().to_ascii_uppercase();
                if self.created_stations.remove(&icao).is_none() {
                    self.exception(
                        client,
                        EXCEPTION_WEATHER_UNABLE_TO_REMOVE_STATION,
                        send_id,
                        0,
                    );
                }
            }
            SET_OBSERVATION => {
                let Some(metar) = body.get(4..).map(c_string) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                match apply_metar(variables, frame, &metar) {
                    Some(ident) => {
                        if let Some(ident) = ident {
                            self.created_stations
                                .entry(ident)
                                .or_insert(CreatedStation {
                                    latitude: 0.0,
                                    longitude: 0.0,
                                    metar: None,
                                })
                                .metar = Some(metar);
                        }
                    }
                    None => self.exception(client, EXCEPTION_WEATHER_INVALID_METAR, send_id, 0),
                }
            }
            REQUEST_CLOUD_STATE => {
                let Some(request_id) = body_u32(body, 0) else {
                    return self.exception(client, EXCEPTION_ERROR, send_id, 0);
                };
                let min_altitude = body_f64(body, 20).unwrap_or(0.0);
                let max_altitude = body_f64(body, 44).unwrap_or(0.0);
                let mut cover = 0.0f64;
                let mut in_range = false;
                for layer in 1..=3 {
                    let layer_cover = read_datum(
                        variables,
                        &format!("OPENESP CLOUD COVER:{layer}"),
                        Some("number"),
                        frame,
                    )
                    .unwrap_or(0.0);
                    let base = read_datum(
                        variables,
                        &format!("OPENESP CLOUD BASE:{layer}"),
                        Some("meters"),
                        frame,
                    );
                    if layer_cover > cover {
                        cover = layer_cover;
                    }
                    if base.is_none_or(|base| {
                        base >= min_altitude.min(max_altitude)
                            && base <= min_altitude.max(max_altitude)
                    }) {
                        in_range = true;
                    }
                }
                let byte = if in_range {
                    (cover.clamp(0.0, 1.0) * 255.0) as u8
                } else {
                    0
                };
                let mut packet = recv_header(RECV_CLOUD_STATE);
                packet.extend(request_id.to_le_bytes());
                packet.extend([byte; 64 * 64]);
                self.send(client, finish(packet));
            }
            _ => self.exception(client, EXCEPTION_ERROR, send_id, kind),
        }
    }
}

/// Apply the groups this sim models from a METAR string. Returns the
/// station ident when present, or None when nothing recognizable was
/// found. The transition time is not modelled; weather applies now.
fn apply_metar(variables: &mut Variables, frame: Frame<'_>, metar: &str) -> Option<Option<String>> {
    let mut ident = None;
    let mut applied = false;
    for token in metar.split_whitespace() {
        let token = token.trim_end_matches('=');
        if ident.is_none()
            && (3..=4).contains(&token.len())
            && token.chars().all(|c| c.is_ascii_alphabetic())
            && token == token.to_ascii_uppercase()
        {
            ident = Some(token.to_owned());
            continue;
        }
        if let Some(wind) = token.strip_suffix("KT") {
            let (direction, speed) = wind.split_at(3.min(wind.len()));
            let speed = speed.split('G').next().unwrap_or("");
            if let Ok(speed) = speed.parse::<f64>() {
                if let Ok(direction) = direction.parse::<f64>() {
                    variables.set_number("AMBIENT WIND DIRECTION", "degrees", direction);
                }
                variables.set_number("AMBIENT WIND VELOCITY", "knots", speed);
                applied = true;
            }
            continue;
        }
        if token.len() == 4 && token.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(visibility) = token.parse::<f64>() {
                variables.set_number(
                    "AMBIENT VISIBILITY",
                    "meters",
                    if visibility >= 9999.0 {
                        100_000.0
                    } else {
                        visibility
                    },
                );
                applied = true;
            }
            continue;
        }
        if let Some((temperature, dewpoint)) = token.split_once('/') {
            let parse = |value: &str| {
                value
                    .strip_prefix('M')
                    .map(|rest| rest.parse::<f64>().map(|v| -v))
                    .unwrap_or_else(|| value.parse::<f64>())
                    .ok()
            };
            if let (Some(temperature), Some(dewpoint)) = (parse(temperature), parse(dewpoint)) {
                let origin = read_datum(variables, "WORLD ORIGIN ALTITUDE", Some("meters"), frame)
                    .unwrap_or(0.0);
                variables.set_number(
                    "SEA LEVEL TEMPERATURE",
                    "celsius",
                    temperature + origin * 0.0065,
                );
                variables.set_number("AMBIENT DEW POINT", "celsius", dewpoint);
                applied = true;
            }
            continue;
        }
        if let Some(pressure) = token.strip_prefix('Q') {
            if let Ok(pressure) = pressure.parse::<f64>() {
                variables.set_number("SEA LEVEL PRESSURE", "millibars", pressure);
                applied = true;
            }
            continue;
        }
        if let Some(altimeter) = token
            .strip_prefix('A')
            .and_then(|rest| rest.parse::<f64>().ok())
        {
            variables.set_number(
                "SEA LEVEL PRESSURE",
                "millibars",
                altimeter / 100.0 * 33.8639,
            );
            applied = true;
        }
    }
    applied.then_some(ident)
}
