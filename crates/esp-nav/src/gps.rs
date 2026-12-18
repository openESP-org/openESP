//! The fs9gps gauge module host: a navigation database, the
//! active flight plan and the search, nearest and facility
//! cursors stock GPS and FMC gauges drive through
//! `C:fs9gps:...` calculator variables.
//!
//! Variable names arrive uppercased from the calculator, so all
//! matching here is on the uppercase spelling. Reads return a
//! value plus its canonical unit; the variable store converts to
//! the unit the gauge asked for. Unknown variables fall back to
//! plain storage, because gauges also park their own state in
//! this namespace (the Project Airbus FMC macros `c` and `g`
//! both expand to `C:fs9gps`).
use esp_script::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacilityKind {
    Airport,
    Waypoint,
    Ndb,
    Vor,
}

impl FacilityKind {
    /// The type letter used in ICAO strings such as `A      LOWK`.
    pub fn letter(self) -> char {
        match self {
            Self::Airport => 'A',
            Self::Waypoint => 'W',
            Self::Ndb => 'N',
            Self::Vor => 'V',
        }
    }

    fn from_letter(letter: char) -> Option<Self> {
        match letter {
            'A' => Some(Self::Airport),
            'W' => Some(Self::Waypoint),
            'N' => Some(Self::Ndb),
            'V' => Some(Self::Vor),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunwayInfo {
    pub designation: String,
    pub length_m: f64,
    pub width_m: f64,
    pub heading_deg: f64,
    pub surface: u16,
    pub latitude: f64,
    pub longitude: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Facility {
    pub ident: String,
    pub name: String,
    pub city: String,
    pub region: String,
    pub kind: FacilityKind,
    pub latitude: f64,
    pub longitude: f64,
    pub altitude_m: f64,
    pub mag_var_deg: f64,
    pub frequency_hz: u32,
    pub runways: Vec<RunwayInfo>,
    /// Airport communications: name, frequency, type label.
    pub frequencies: Vec<(String, u32, String)>,
}

impl Facility {
    /// The padded ICAO string gauges pass around, for example
    /// `A      LOWK` or `VLO    GRZ`.
    pub fn icao_string(&self) -> String {
        format!(
            "{}{:<6}{}",
            self.kind.letter(),
            self.region,
            self.ident.to_ascii_uppercase()
        )
    }
}

/// Split an ICAO string or plain ident into its type letter (if
/// present) and ident. Gauges write both `A      LOWK` and a
/// bare `LOWK`.
fn parse_icao(text: &str) -> (Option<FacilityKind>, String) {
    let text = text.trim();
    if let Some((head, ident)) = text.split_once(char::is_whitespace) {
        let kind = head.chars().next().and_then(FacilityKind::from_letter);
        // `VLO    GRZ`: the head carries type and region.
        let kind = if head.len() <= 3 { kind } else { None };
        return (kind, ident.trim().to_ascii_uppercase());
    }
    (None, text.to_ascii_uppercase())
}

pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (lat1, lat2) = (lat1.to_radians(), lat2.to_radians());
    let dlat = lat2 - lat1;
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * a.sqrt().asin()
}

/// Initial true bearing in degrees, 0 to 360.
pub fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (lat1, lat2) = (lat1.to_radians(), lat2.to_radians());
    let dlon = (lon2 - lon1).to_radians();
    let y = dlon.sin() * lat2.cos();
    let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

/// One route leg, for ND drawing and proof logs.
#[derive(Clone, Debug, PartialEq)]
pub struct Leg {
    pub from_ident: String,
    pub to_ident: String,
    pub latitude: f64,
    pub longitude: f64,
    pub bearing_deg: f64,
    pub distance_m: f64,
    pub active: bool,
}

/// Guidance to the active waypoint, for the A:GPS variables ND
/// and PFD gauges read.
#[derive(Clone, Debug, PartialEq)]
pub struct Guidance {
    pub ident: String,
    pub latitude: f64,
    pub longitude: f64,
    pub altitude_m: f64,
    pub bearing_deg: f64,
    pub distance_m: f64,
    pub desired_track_deg: f64,
    pub cross_track_m: f64,
    pub ete_seconds: f64,
}

pub struct Gps {
    database: Vec<Facility>,
    plan: Vec<Facility>,
    active: usize,
    direct_to: bool,
    title: String,
    /// FlightPlanWaypointIndex: the waypoint gauges are looking
    /// at, independent of the active waypoint.
    cursor: usize,
    pending: Option<Facility>,
    facility: Option<Facility>,
    facility_raw: String,
    airport: Option<Facility>,
    airport_raw: String,
    vor: Option<Facility>,
    ndb: Option<Facility>,
    intersection: Option<Facility>,
    current_runway: usize,
    current_frequency: usize,
    search: String,
    search_kind: Option<FacilityKind>,
    matched: Vec<Facility>,
    matched_cursor: usize,
    nearest_line: [usize; 4],
    nearest_max_items: [f64; 4],
    nearest_max_distance_m: [f64; 4],
    geocalc: [f64; 4],
    position: (f64, f64),
    ground_speed_ms: f64,
    sim_seconds: f64,
    storage: HashMap<String, Value>,
}

impl Default for Gps {
    fn default() -> Self {
        Self::new()
    }
}

impl Gps {
    pub fn new() -> Self {
        Self {
            database: fixture(),
            plan: Vec::new(),
            active: 0,
            direct_to: false,
            title: String::new(),
            cursor: 0,
            pending: None,
            facility: None,
            facility_raw: String::new(),
            airport: None,
            airport_raw: String::new(),
            vor: None,
            ndb: None,
            intersection: None,
            current_runway: 0,
            current_frequency: 0,
            search: String::new(),
            search_kind: None,
            matched: Vec::new(),
            matched_cursor: 0,
            nearest_line: [0; 4],
            nearest_max_items: [0.0; 4],
            nearest_max_distance_m: [0.0; 4],
            geocalc: [0.0; 4],
            position: (0.0, 0.0),
            ground_speed_ms: 0.0,
            sim_seconds: 0.0,
            storage: HashMap::new(),
        }
    }

    /// Merge facilities from BGL scenery data. A record with the
    /// same kind, ident and region replaces the built-in fixture
    /// or an earlier scan; runways and frequencies already known
    /// survive a merge that does not carry them.
    pub fn merge_database(&mut self, facilities: impl IntoIterator<Item = Facility>) {
        for facility in facilities {
            if facility.ident.is_empty()
                || !facility.latitude.is_finite()
                || !facility.longitude.is_finite()
            {
                continue;
            }
            let existing = self.database.iter_mut().find(|known| {
                known.kind == facility.kind
                    && known.ident.eq_ignore_ascii_case(&facility.ident)
                    && (known.region == facility.region
                        || known.region.is_empty()
                        || facility.region.is_empty())
            });
            match existing {
                Some(known) => {
                    let runways = std::mem::take(&mut known.runways);
                    let frequencies = std::mem::take(&mut known.frequencies);
                    let name = std::mem::take(&mut known.name);
                    let city = std::mem::take(&mut known.city);
                    *known = facility;
                    if known.runways.is_empty() {
                        known.runways = runways;
                    }
                    if known.frequencies.is_empty() {
                        known.frequencies = frequencies;
                    }
                    if known.name.is_empty() {
                        known.name = name;
                    }
                    if known.city.is_empty() {
                        known.city = city;
                    }
                }
                None => self.database.push(facility),
            }
        }
        self.refresh_search();
    }

    pub fn database_len(&self) -> usize {
        self.database.len()
    }

    pub fn find(&self, ident: &str, kind: Option<FacilityKind>) -> Option<Facility> {
        let ident = ident.trim().to_ascii_uppercase();
        // An exact ident of the requested kind wins; otherwise an
        // airport beats a navaid sharing the ident.
        let mut best: Option<&Facility> = None;
        for facility in &self.database {
            if !facility.ident.eq_ignore_ascii_case(&ident) {
                continue;
            }
            if kind.is_some_and(|kind| facility.kind == kind) {
                return Some(facility.clone());
            }
            if best.is_none() || facility.kind == FacilityKind::Airport {
                best = Some(facility);
            }
        }
        best.cloned()
    }

    /// Replace the flight plan from idents, the flight planner
    /// equivalent. Unknown idents are reported, not dropped.
    pub fn set_route(&mut self, idents: &[&str]) -> Result<(), Vec<String>> {
        let mut plan = Vec::new();
        let mut unknown = Vec::new();
        for ident in idents {
            let (kind, ident) = parse_icao(ident);
            match self.find(&ident, kind) {
                Some(facility) => plan.push(facility),
                None => unknown.push(ident),
            }
        }
        if !unknown.is_empty() {
            return Err(unknown);
        }
        self.title = match (plan.first(), plan.last()) {
            (Some(first), Some(last)) if plan.len() > 1 => {
                format!("{} to {}", first.ident, last.ident)
            }
            (Some(first), _) => first.ident.clone(),
            _ => String::new(),
        };
        self.plan = plan;
        self.active = usize::from(self.plan.len() > 1);
        self.cursor = self.active;
        self.direct_to = false;
        Ok(())
    }

    pub fn direct_to(&mut self, ident: &str) -> Result<(), String> {
        let (kind, ident) = parse_icao(ident);
        let facility = self.find(&ident, kind).ok_or(ident)?;
        self.title = format!("Direct to {}", facility.ident);
        self.plan = vec![facility];
        self.active = 0;
        self.cursor = 0;
        self.direct_to = true;
        Ok(())
    }

    pub fn direct_to_facility(&mut self, facility: Facility) {
        self.title = format!("Direct to {}", facility.ident);
        self.plan = vec![facility];
        self.active = 0;
        self.cursor = 0;
        self.direct_to = true;
    }

    pub fn plan(&self) -> &[Facility] {
        &self.plan
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn is_direct_to(&self) -> bool {
        self.direct_to
    }

    pub fn active_guidance(&self) -> Option<Guidance> {
        let waypoint = self.plan.get(self.active)?;
        let (lat, lon) = self.position;
        let distance = distance_m(lat, lon, waypoint.latitude, waypoint.longitude);
        let (desired_track_deg, cross_track_m) = if self.active > 0 {
            let from = &self.plan[self.active - 1];
            let track = bearing_deg(
                from.latitude,
                from.longitude,
                waypoint.latitude,
                waypoint.longitude,
            );
            // Signed cross-track: positive right of the leg.
            let to_aircraft = bearing_deg(from.latitude, from.longitude, lat, lon);
            let along = distance_m(from.latitude, from.longitude, lat, lon);
            let cross = along * (to_aircraft - track).to_radians().sin();
            (track, cross)
        } else {
            (
                bearing_deg(lat, lon, waypoint.latitude, waypoint.longitude),
                0.0,
            )
        };
        Some(Guidance {
            ident: waypoint.ident.clone(),
            latitude: waypoint.latitude,
            longitude: waypoint.longitude,
            altitude_m: waypoint.altitude_m,
            bearing_deg: bearing_deg(lat, lon, waypoint.latitude, waypoint.longitude),
            distance_m: distance,
            desired_track_deg,
            cross_track_m,
            ete_seconds: self.ete_to(self.active),
        })
    }

    pub fn route_legs(&self) -> Vec<Leg> {
        self.plan
            .windows(2)
            .enumerate()
            .map(|(index, pair)| Leg {
                from_ident: pair[0].ident.clone(),
                to_ident: pair[1].ident.clone(),
                latitude: pair[1].latitude,
                longitude: pair[1].longitude,
                bearing_deg: bearing_deg(
                    pair[0].latitude,
                    pair[0].longitude,
                    pair[1].latitude,
                    pair[1].longitude,
                ),
                distance_m: distance_m(
                    pair[0].latitude,
                    pair[0].longitude,
                    pair[1].latitude,
                    pair[1].longitude,
                ),
                active: index + 1 == self.active,
            })
            .collect()
    }

    /// Feed aircraft position and sequence the active waypoint
    /// when the aircraft comes within half a nautical mile of
    /// it. Returns true when the active leg advanced.
    pub fn update(
        &mut self,
        latitude: f64,
        longitude: f64,
        ground_speed_ms: f64,
        seconds: f64,
    ) -> bool {
        if latitude.is_finite() && longitude.is_finite() {
            self.position = (latitude, longitude);
        }
        if ground_speed_ms.is_finite() && ground_speed_ms >= 0.0 {
            self.ground_speed_ms = ground_speed_ms;
        }
        if seconds.is_finite() {
            self.sim_seconds = seconds;
        }
        let mut advanced = false;
        while self.active + 1 < self.plan.len() {
            let waypoint = &self.plan[self.active];
            let remaining = distance_m(
                self.position.0,
                self.position.1,
                waypoint.latitude,
                waypoint.longitude,
            );
            if remaining > 926.0 {
                break;
            }
            self.active += 1;
            advanced = true;
        }
        advanced
    }

    fn cursor_waypoint(&self) -> Option<&Facility> {
        self.plan.get(self.cursor)
    }

    /// Distance from the aircraft along the plan to waypoint
    /// `index`, through the active waypoint.
    fn remaining_to(&self, index: usize) -> f64 {
        if index < self.active || self.plan.is_empty() {
            return 0.0;
        }
        let active = &self.plan[self.active];
        let mut total = distance_m(
            self.position.0,
            self.position.1,
            active.latitude,
            active.longitude,
        );
        for pair in self.plan[self.active..=index].windows(2) {
            total += distance_m(
                pair[0].latitude,
                pair[0].longitude,
                pair[1].latitude,
                pair[1].longitude,
            );
        }
        total
    }

    fn refresh_search(&mut self) {
        let search = self.search.to_ascii_uppercase();
        self.matched = self
            .database
            .iter()
            .filter(|facility| {
                facility.ident.to_ascii_uppercase().starts_with(&search)
                    && self.search_kind.is_none_or(|kind| facility.kind == kind)
            })
            .cloned()
            .collect();
        self.matched.sort_by(|a, b| {
            a.ident
                .cmp(&b.ident)
                .then(a.kind.letter().cmp(&b.kind.letter()))
        });
        self.matched_cursor = self
            .matched_cursor
            .min(self.matched.len().saturating_sub(1));
    }

    fn nearest(&self, kind: FacilityKind) -> Vec<Facility> {
        let index = kind_index(kind);
        let max_distance = self.nearest_max_distance_m[index];
        let mut found: Vec<Facility> = self
            .database
            .iter()
            .filter(|facility| facility.kind == kind)
            .filter(|facility| {
                max_distance <= 0.0
                    || distance_m(
                        self.position.0,
                        self.position.1,
                        facility.latitude,
                        facility.longitude,
                    ) <= max_distance
            })
            .cloned()
            .collect();
        found.sort_by(|a, b| {
            distance_m(self.position.0, self.position.1, a.latitude, a.longitude)
                .partial_cmp(&distance_m(
                    self.position.0,
                    self.position.1,
                    b.latitude,
                    b.longitude,
                ))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let max_items = self.nearest_max_items[index];
        if max_items > 0.0 {
            found.truncate(max_items as usize);
        }
        found
    }

    /// Read one fs9gps variable by its uppercase name. Returns
    /// the value and canonical unit, or None for a variable the
    /// host does not model (the caller then checks storage).
    pub fn read(&mut self, name: &str) -> Option<(Value, Option<&'static str>)> {
        let number = |value: f64| Some((Value::Number(value), Some("number")));
        let text = |value: String| Some((Value::Text(value), Some("string")));
        let meters = |value: f64| Some((Value::Number(value), Some("meters")));
        let degrees = |value: f64| Some((Value::Number(value), Some("degrees")));
        let seconds = |value: f64| Some((Value::Number(value), Some("seconds")));
        match name {
            "FLIGHTPLANTITLE" => text(self.title.clone()),
            "FLIGHTPLANIDENT" => text(
                self.plan
                    .first()
                    .map(|facility| facility.ident.clone())
                    .unwrap_or_default(),
            ),
            "FLIGHTPLANWAYPOINTSNUMBER" => number(self.plan.len() as f64),
            "FLIGHTPLANWAYPOINTINDEX" => number(self.cursor as f64),
            "FLIGHTPLANACTIVEWAYPOINT" => number(self.active as f64),
            "FLIGHTPLANISACTIVEFLIGHTPLAN" => number(f64::from(!self.plan.is_empty())),
            "FLIGHTPLANISDIRECTTO" => number(f64::from(self.direct_to)),
            "FLIGHTPLANDIRECTTOWAYPOINT" => number(if self.direct_to {
                self.active as f64
            } else {
                -1.0
            }),
            "FLIGHTPLANDEPARTUREAIRPORTIDENT" => text(
                self.plan
                    .first()
                    .filter(|facility| facility.kind == FacilityKind::Airport)
                    .map(|facility| facility.ident.clone())
                    .unwrap_or_default(),
            ),
            "FLIGHTPLANDESTINATIONAIRPORTIDENT" => text(
                self.plan
                    .last()
                    .filter(|facility| facility.kind == FacilityKind::Airport)
                    .map(|facility| facility.ident.clone())
                    .unwrap_or_default(),
            ),
            "FLIGHTPLANDEPARTUREALTITUDE" => meters(
                self.plan
                    .first()
                    .map_or(0.0, |facility| facility.altitude_m),
            ),
            "FLIGHTPLANDESTINATIONALTITUDE" => {
                meters(self.plan.last().map_or(0.0, |facility| facility.altitude_m))
            }
            "FLIGHTPLANWAYPOINTIDENT" => text(
                self.cursor_waypoint()
                    .map_or(String::new(), |w| w.ident.clone()),
            ),
            "FLIGHTPLANWAYPOINTICAO" => text(
                self.cursor_waypoint()
                    .map_or(String::new(), |w| w.icao_string()),
            ),
            "FLIGHTPLANWAYPOINTLATITUDE" => {
                degrees(self.cursor_waypoint().map_or(0.0, |w| w.latitude))
            }
            "FLIGHTPLANWAYPOINTLONGITUDE" => {
                degrees(self.cursor_waypoint().map_or(0.0, |w| w.longitude))
            }
            "FLIGHTPLANWAYPOINTALTITUDE" => {
                meters(self.cursor_waypoint().map_or(0.0, |w| w.altitude_m))
            }
            "FLIGHTPLANWAYPOINTDISTANCE" => meters(self.leg_into(self.cursor).1),
            "FLIGHTPLANWAYPOINTMAGNETICHEADING" => {
                let (bearing, _) = self.leg_into(self.cursor);
                let variation = self.cursor_waypoint().map_or(0.0, |w| w.mag_var_deg);
                degrees((bearing - variation).rem_euclid(360.0))
            }
            "FLIGHTPLANWAYPOINTREMAININGDISTANCE" => meters(if self.cursor == self.active {
                self.remaining_to(self.cursor)
            } else {
                self.leg_into(self.cursor).1
            }),
            "FLIGHTPLANWAYPOINTREMAININGTOTALDISTANCE" => meters(self.remaining_to(self.cursor)),
            "FLIGHTPLANWAYPOINTDISTANCETOTAL" => {
                meters(self.route_legs().iter().map(|leg| leg.distance_m).sum())
            }
            "FLIGHTPLANWAYPOINTETE" | "FLIGHTPLANWAYPOINTESTIMATEDTIMEREMAINING" => {
                seconds(self.ete_to(self.cursor))
            }
            "FLIGHTPLANWAYPOINTETA" => seconds(self.sim_seconds + self.ete_to(self.cursor)),
            "FLIGHTPLANWAYPOINTTIMEZONEDEVIATION" => seconds(0.0),
            // No approach is ever loaded: the database carries no
            // procedure legs, so these honestly report none.
            "FLIGHTPLANISLOADEDAPPROACH" | "FLIGHTPLANISACTIVEAPPROACH" => number(0.0),
            "FLIGHTPLANAPPROACHWAYPOINTSNUMBER" | "FLIGHTPLANWAYPOINTAPPROACHINDEX" => number(0.0),
            "FLIGHTPLANAPPROACHNAME"
            | "FLIGHTPLANWAYPOINTAPPROACHNAME"
            | "FLIGHTPLANWAYPOINTAPPROACHTYPE" => text(String::new()),
            "FLIGHTPLANWAYPOINTAPPROACHREMAININGDISTANCE"
            | "FLIGHTPLANWAYPOINTAPPROACHREMAININGTOTALDISTANCE"
            | "FLIGHTPLANWAYPOINTAPPROACHCOURSE"
            | "FLIGHTPLANWAYPOINTAPPROACHTARGET" => meters(0.0),
            "FACILITYIDENT" => text(
                self.facility
                    .as_ref()
                    .map_or(String::new(), |f| f.ident.clone()),
            ),
            "FACILITYICAO" => text(self.facility_raw.clone()),
            "FACILITYNAME" => text(
                self.facility
                    .as_ref()
                    .map_or(String::new(), |f| f.name.clone()),
            ),
            "FACILITYCITY" => text(
                self.facility
                    .as_ref()
                    .map_or(String::new(), |f| f.city.clone()),
            ),
            "FACILITYREGION" => text(
                self.facility
                    .as_ref()
                    .map_or(String::new(), |f| f.region.clone()),
            ),
            "FACILITYLATITUDE" => degrees(self.facility.as_ref().map_or(0.0, |f| f.latitude)),
            "FACILITYLONGITUDE" => degrees(self.facility.as_ref().map_or(0.0, |f| f.longitude)),
            "FACILITYMAGNETICVARIATION" => {
                degrees(self.facility.as_ref().map_or(0.0, |f| f.mag_var_deg))
            }
            "FACILITYVALID" => number(f64::from(self.facility.is_some())),
            "WAYPOINTAIRPORTIDENT" => text(
                self.airport
                    .as_ref()
                    .map_or(String::new(), |f| f.ident.clone()),
            ),
            "WAYPOINTAIRPORTICAO" => text(self.airport_raw.clone()),
            "WAYPOINTAIRPORTNAME" => text(
                self.airport
                    .as_ref()
                    .map_or(String::new(), |f| f.name.clone()),
            ),
            "WAYPOINTAIRPORTCITY" => text(
                self.airport
                    .as_ref()
                    .map_or(String::new(), |f| f.city.clone()),
            ),
            "WAYPOINTAIRPORTLATITUDE" => degrees(self.airport.as_ref().map_or(0.0, |f| f.latitude)),
            "WAYPOINTAIRPORTLONGITUDE" => {
                degrees(self.airport.as_ref().map_or(0.0, |f| f.longitude))
            }
            "WAYPOINTAIRPORTELEVATION" => {
                meters(self.airport.as_ref().map_or(0.0, |f| f.altitude_m))
            }
            "WAYPOINTAIRPORTTYPE" => number(0.0),
            "WAYPOINTAIRPORTRUNWAYSNUMBER" => {
                number(self.airport.as_ref().map_or(0, |f| f.runways.len()) as f64)
            }
            "WAYPOINTAIRPORTCURRENTRUNWAY" => number(self.current_runway as f64),
            "WAYPOINTAIRPORTAPPROACHESNUMBER" | "WAYPOINTAIRPORTCURRENTAPPROACH" => number(0.0),
            "WAYPOINTAIRPORTBESTAPPROACH" => meters(0.0),
            "WAYPOINTAIRPORTFREQUENCIESNUMBER" => {
                number(self.airport.as_ref().map_or(0, |f| f.frequencies.len()) as f64)
            }
            "WAYPOINTAIRPORTCURRENTFREQUENCY" => number(self.current_frequency as f64),
            "ICAOSEARCHCURRENTIDENT" => text(
                self.matched
                    .get(self.matched_cursor)
                    .map_or(String::new(), |f| f.ident.clone()),
            ),
            "ICAOSEARCHCURRENTICAO" => text(
                self.matched
                    .get(self.matched_cursor)
                    .map_or(String::new(), |f| f.icao_string()),
            ),
            "ICAOSEARCHCURRENTICAOTYPE" => text(
                self.matched
                    .get(self.matched_cursor)
                    .map_or(String::new(), |f| f.kind.letter().to_string()),
            ),
            "ICAOSEARCHCURRENTICAOREGION" => text(
                self.matched
                    .get(self.matched_cursor)
                    .map_or(String::new(), |f| f.region.clone()),
            ),
            "ICAOSEARCHMATCHEDICAOSNUMBER" => number(self.matched.len() as f64),
            "ICAOSEARCHCURSORPOSITION" => number(self.search.len() as f64),
            "GEOCALCDISTANCE" => meters(distance_m(
                self.geocalc[0],
                self.geocalc[1],
                self.geocalc[2],
                self.geocalc[3],
            )),
            "GEOCALCBEARING" => degrees(bearing_deg(
                self.geocalc[0],
                self.geocalc[1],
                self.geocalc[2],
                self.geocalc[3],
            )),
            _ => self.read_prefixed(name),
        }
    }

    fn leg_into(&self, index: usize) -> (f64, f64) {
        if index == 0 || index >= self.plan.len() {
            return (0.0, 0.0);
        }
        let (from, to) = (&self.plan[index - 1], &self.plan[index]);
        (
            bearing_deg(from.latitude, from.longitude, to.latitude, to.longitude),
            distance_m(from.latitude, from.longitude, to.latitude, to.longitude),
        )
    }

    fn ete_to(&self, index: usize) -> f64 {
        if self.ground_speed_ms < 1.0 {
            return 0.0;
        }
        self.remaining_to(index) / self.ground_speed_ms
    }

    fn read_prefixed(&mut self, name: &str) -> Option<(Value, Option<&'static str>)> {
        let number = |value: f64| Some((Value::Number(value), Some("number")));
        let text = |value: String| Some((Value::Text(value), Some("string")));
        // WaypointVor, WaypointNdb and WaypointIntersection
        // cursors share one shape.
        for (prefix, facility) in [
            ("WAYPOINTVOR", &self.vor),
            ("WAYPOINTNDB", &self.ndb),
            ("WAYPOINTINTERSECTION", &self.intersection),
        ] {
            if let Some(field) = name.strip_prefix(prefix) {
                return match field {
                    "IDENT" => text(facility.as_ref().map_or(String::new(), |f| f.ident.clone())),
                    "ICAO" => text(facility.as_ref().map_or(String::new(), |f| f.icao_string())),
                    "REGION" => text(
                        facility
                            .as_ref()
                            .map_or(String::new(), |f| f.region.clone()),
                    ),
                    "LATITUDE" => Some((
                        Value::Number(facility.as_ref().map_or(0.0, |f| f.latitude)),
                        Some("degrees"),
                    )),
                    "LONGITUDE" => Some((
                        Value::Number(facility.as_ref().map_or(0.0, |f| f.longitude)),
                        Some("degrees"),
                    )),
                    "FREQUENCY" => Some((
                        Value::Number(facility.as_ref().map_or(0, |f| f.frequency_hz) as f64),
                        Some("hertz"),
                    )),
                    "MAGNETICVARIATION" => Some((
                        Value::Number(facility.as_ref().map_or(0.0, |f| f.mag_var_deg)),
                        Some("degrees"),
                    )),
                    _ => None,
                };
            }
        }
        if let Some(field) = name.strip_prefix("WAYPOINTAIRPORTRUNWAY") {
            let runway = self
                .airport
                .as_ref()
                .and_then(|airport| airport.runways.get(self.current_runway));
            return match field {
                "DESIGNATION" => {
                    text(runway.map_or(String::new(), |runway| runway.designation.clone()))
                }
                "LENGTH" => Some((
                    Value::Number(runway.map_or(0.0, |runway| runway.length_m)),
                    Some("meters"),
                )),
                "WIDTH" => Some((
                    Value::Number(runway.map_or(0.0, |runway| runway.width_m)),
                    Some("meters"),
                )),
                "DIRECTION" => Some((
                    Value::Number(runway.map_or(0.0, |runway| runway.heading_deg)),
                    Some("degrees"),
                )),
                "SURFACE" => number(runway.map_or(0, |runway| runway.surface) as f64),
                "LATITUDE" => Some((
                    Value::Number(runway.map_or(0.0, |runway| runway.latitude)),
                    Some("degrees"),
                )),
                "LONGITUDE" => Some((
                    Value::Number(runway.map_or(0.0, |runway| runway.longitude)),
                    Some("degrees"),
                )),
                _ => None,
            };
        }
        if let Some(field) = name.strip_prefix("WAYPOINTAIRPORTFREQUENCY") {
            let frequency = self
                .airport
                .as_ref()
                .and_then(|airport| airport.frequencies.get(self.current_frequency));
            return match field {
                "NAME" => text(frequency.map_or(String::new(), |f| f.0.clone())),
                "VALUE" => Some((
                    Value::Number(frequency.map_or(0, |f| f.1) as f64),
                    Some("hertz"),
                )),
                "TYPE" => text(frequency.map_or(String::new(), |f| f.2.clone())),
                "LIMIT" => number(0.0),
                _ => None,
            };
        }
        for (prefix, kind) in [
            ("NEARESTAIRPORT", FacilityKind::Airport),
            ("NEARESTVOR", FacilityKind::Vor),
            ("NEARESTNDB", FacilityKind::Ndb),
            ("NEARESTINTERSECTION", FacilityKind::Waypoint),
        ] {
            if let Some(field) = name.strip_prefix(prefix) {
                let index = kind_index(kind);
                let list = self.nearest(kind);
                let current = list.get(self.nearest_line[index]);
                return match field {
                    "ITEMSNUMBER" => number(list.len() as f64),
                    "CURRENTLINE" => number(self.nearest_line[index] as f64),
                    "MAXIMUMITEMS" => number(self.nearest_max_items[index]),
                    "MAXIMUMDISTANCE" => Some((
                        Value::Number(self.nearest_max_distance_m[index]),
                        Some("meters"),
                    )),
                    "CURRENTIDENT" => text(current.map_or(String::new(), |f| f.ident.clone())),
                    "CURRENTICAO" => text(current.map_or(String::new(), |f| f.icao_string())),
                    "CURRENTTYPE" => {
                        text(current.map_or(String::new(), |f| f.kind.letter().to_string()))
                    }
                    "CURRENTLATITUDE" => Some((
                        Value::Number(current.map_or(0.0, |f| f.latitude)),
                        Some("degrees"),
                    )),
                    "CURRENTLONGITUDE" => Some((
                        Value::Number(current.map_or(0.0, |f| f.longitude)),
                        Some("degrees"),
                    )),
                    "CURRENTDISTANCE" => Some((
                        Value::Number(current.map_or(0.0, |f| {
                            distance_m(self.position.0, self.position.1, f.latitude, f.longitude)
                        })),
                        Some("meters"),
                    )),
                    "CURRENTTRUEBEARING" => Some((
                        Value::Number(current.map_or(0.0, |f| {
                            bearing_deg(self.position.0, self.position.1, f.latitude, f.longitude)
                        })),
                        Some("degrees"),
                    )),
                    "CURRENTFREQUENCY" | "CURRENTCOMFREQUENCYVALUE" => Some((
                        Value::Number(current.map_or(0, |f| {
                            if kind == FacilityKind::Airport {
                                f.frequencies.first().map_or(0, |frequency| frequency.1)
                            } else {
                                f.frequency_hz
                            }
                        }) as f64),
                        Some("hertz"),
                    )),
                    _ => None,
                };
            }
        }
        None
    }

    /// Write one fs9gps variable. `unit` is the unit the gauge
    /// wrote in, for the few numeric inputs that carry one.
    /// Returns false when the host does not model the variable
    /// and the caller should store it as gauge state.
    pub fn write(&mut self, name: &str, value: &Value, unit: Option<&str>) -> bool {
        let number = value.number().ok();
        let text = match value {
            Value::Text(text) => Some(text.clone()),
            Value::Number(_) => None,
        };
        match name {
            "FLIGHTPLANWAYPOINTINDEX" => {
                if let Some(index) = number {
                    self.cursor = (index.max(0.0) as usize).min(self.plan.len().saturating_sub(1));
                }
                true
            }
            "FLIGHTPLANACTIVEWAYPOINT" => {
                if let Some(index) = number
                    && !self.plan.is_empty()
                {
                    self.active = (index.max(0.0) as usize).min(self.plan.len() - 1);
                }
                true
            }
            "FLIGHTPLANTITLE" => {
                if let Some(title) = text {
                    self.title = title;
                }
                true
            }
            // The FMC direct-to flow: stage the facility, then
            // commit with FlightPlanDirectToDestination.
            "FLIGHTPLANNEWWAYPOINTICAO" => {
                if let Some(text) = text {
                    let (kind, ident) = parse_icao(&text);
                    self.pending = self.find(&ident, kind);
                }
                true
            }
            "FLIGHTPLANDIRECTTODESTINATION" => {
                if number.is_some_and(|value| value != 0.0)
                    && let Some(facility) = self.pending.take()
                {
                    self.title = format!("Direct to {}", facility.ident);
                    self.plan = vec![facility];
                    self.active = 0;
                    self.cursor = 0;
                    self.direct_to = true;
                }
                true
            }
            // Insert the staged or named waypoint after the
            // cursor. Stock gauges build routes in the planner,
            // but FMC-style editors write these spellings.
            "FLIGHTPLANADDWAYPOINTICAO" | "FLIGHTPLANINSERTWAYPOINTICAO" => {
                let facility = match text {
                    Some(text) => {
                        let (kind, ident) = parse_icao(&text);
                        self.find(&ident, kind)
                    }
                    None => self.pending.take(),
                };
                if let Some(facility) = facility {
                    let at = (self.cursor + 1).min(self.plan.len());
                    self.plan.insert(at, facility);
                    if self.plan.len() == 1 {
                        self.active = 0;
                    }
                    self.cursor = at;
                }
                true
            }
            "FLIGHTPLANDELETEWAYPOINT" | "FLIGHTPLANWAYPOINTDELETE" => {
                if number.is_some_and(|value| value != 0.0) && self.cursor < self.plan.len() {
                    self.plan.remove(self.cursor);
                    self.cursor = self.cursor.min(self.plan.len().saturating_sub(1));
                    self.active = self.active.min(self.plan.len().saturating_sub(1));
                    if self.plan.is_empty() {
                        self.direct_to = false;
                    }
                }
                true
            }
            "FACILITYICAO" => {
                if let Some(text) = text {
                    let (kind, ident) = parse_icao(&text);
                    self.facility = self.find(&ident, kind);
                    self.facility_raw = text;
                }
                true
            }
            "WAYPOINTAIRPORTICAO" => {
                if let Some(text) = text {
                    let (_, ident) = parse_icao(&text);
                    self.airport = self.find(&ident, Some(FacilityKind::Airport));
                    self.airport_raw = text;
                    self.current_runway = 0;
                    self.current_frequency = 0;
                }
                true
            }
            "WAYPOINTVORICAO" | "WAYPOINTNDBICAO" | "WAYPOINTINTERSECTIONICAO" => {
                if let Some(text) = text {
                    let (kind, ident) = parse_icao(&text);
                    let facility = self.find(&ident, kind);
                    match name {
                        "WAYPOINTVORICAO" => self.vor = facility,
                        "WAYPOINTNDBICAO" => self.ndb = facility,
                        _ => self.intersection = facility,
                    }
                }
                true
            }
            "WAYPOINTAIRPORTCURRENTRUNWAY" => {
                if let Some(index) = number {
                    self.current_runway = index.max(0.0) as usize;
                }
                true
            }
            "WAYPOINTAIRPORTCURRENTFREQUENCY" => {
                if let Some(index) = number {
                    self.current_frequency = index.max(0.0) as usize;
                }
                true
            }
            "ICAOSEARCHINITIALICAO" => {
                if let Some(text) = text {
                    let (kind, ident) = parse_icao(&text);
                    self.search_kind = kind;
                    self.search = ident;
                    self.matched_cursor = 0;
                    self.refresh_search();
                }
                true
            }
            "ICAOSEARCHENTERCHAR" => {
                if let Some(text) = text {
                    for ch in text.chars() {
                        if ch.is_ascii_alphanumeric() && self.search.len() < 8 {
                            self.search.push(ch.to_ascii_uppercase());
                        }
                    }
                    self.matched_cursor = 0;
                    self.refresh_search();
                }
                true
            }
            "ICAOSEARCHBACKUPCHAR" => {
                self.search.pop();
                self.matched_cursor = 0;
                self.refresh_search();
                true
            }
            "ICAOSEARCHMATCHEDICAO" => {
                if let Some(index) = number {
                    self.matched_cursor =
                        (index.max(0.0) as usize).min(self.matched.len().saturating_sub(1));
                }
                true
            }
            "NAMESEARCHENTERCHAR" | "NAMESEARCHBACKUPCHAR" => {
                // Name search shares the ident search; facility
                // names in BGL data are not available to match.
                if name == "NAMESEARCHBACKUPCHAR" {
                    self.search.pop();
                } else if let Some(text) = text {
                    for ch in text.chars() {
                        if ch.is_ascii_alphanumeric() && self.search.len() < 8 {
                            self.search.push(ch.to_ascii_uppercase());
                        }
                    }
                }
                self.matched_cursor = 0;
                self.refresh_search();
                true
            }
            "GEOCALCLATITUDE1" | "GEOCALCLONGITUDE1" | "GEOCALCLATITUDE2" | "GEOCALCLONGITUDE2" => {
                if let Some(mut value) = number {
                    if unit == Some("radians") {
                        value = value.to_degrees();
                    }
                    let slot = match name {
                        "GEOCALCLATITUDE1" => 0,
                        "GEOCALCLONGITUDE1" => 1,
                        "GEOCALCLATITUDE2" => 2,
                        _ => 3,
                    };
                    self.geocalc[slot] = value;
                }
                true
            }
            _ => self.write_prefixed(name, number, unit),
        }
    }

    fn write_prefixed(&mut self, name: &str, number: Option<f64>, unit: Option<&str>) -> bool {
        for (prefix, kind) in [
            ("NEARESTAIRPORT", FacilityKind::Airport),
            ("NEARESTVOR", FacilityKind::Vor),
            ("NEARESTNDB", FacilityKind::Ndb),
            ("NEARESTINTERSECTION", FacilityKind::Waypoint),
        ] {
            if let Some(field) = name.strip_prefix(prefix) {
                let index = kind_index(kind);
                match field {
                    "CURRENTLINE" => {
                        if let Some(line) = number {
                            self.nearest_line[index] = line.max(0.0) as usize;
                        }
                        return true;
                    }
                    "MAXIMUMITEMS" => {
                        if let Some(items) = number {
                            self.nearest_max_items[index] = items.max(0.0);
                        }
                        return true;
                    }
                    "MAXIMUMDISTANCE" => {
                        if let Some(mut distance) = number {
                            if matches!(unit, Some("nmiles" | "nautical miles" | "nmile")) {
                                distance *= 1852.0;
                            }
                            self.nearest_max_distance_m[index] = distance.max(0.0);
                        }
                        return true;
                    }
                    // The FMC seeds the nearest search centre with
                    // the aircraft position; our position already
                    // comes from the simulator.
                    "CURRENTLATITUDE" | "CURRENTLONGITUDE" => return true,
                    _ => return false,
                }
            }
        }
        false
    }

    pub fn stored(&self, name: &str) -> Option<&Value> {
        self.storage.get(name)
    }

    pub fn store(&mut self, name: &str, value: Value) {
        self.storage.insert(name.to_owned(), value);
    }
}

fn kind_index(kind: FacilityKind) -> usize {
    match kind {
        FacilityKind::Airport => 0,
        FacilityKind::Vor => 1,
        FacilityKind::Ndb => 2,
        FacilityKind::Waypoint => 3,
    }
}

/// Small built-in database so route entry works with no scenery
/// installed: the Klagenfurt to Vienna corridor the A320 test
/// content flies, plus the Turkish fields the launcher defaults
/// to. Coordinates are approximate; BGL facilities merged over
/// these records replace them.
fn fixture() -> Vec<Facility> {
    fn airport(
        ident: &str,
        name: &str,
        latitude: f64,
        longitude: f64,
        altitude_m: f64,
        runways: &[(&str, f64, f64, f64)],
        frequencies: &[(&str, u32, &str)],
    ) -> Facility {
        Facility {
            ident: ident.into(),
            name: name.into(),
            city: name.into(),
            region: ident[..2].into(),
            kind: FacilityKind::Airport,
            latitude,
            longitude,
            altitude_m,
            mag_var_deg: 3.0,
            frequency_hz: 0,
            runways: runways
                .iter()
                .map(|(designation, length_m, width_m, heading_deg)| RunwayInfo {
                    designation: (*designation).into(),
                    length_m: *length_m,
                    width_m: *width_m,
                    heading_deg: *heading_deg,
                    surface: 1,
                    latitude,
                    longitude,
                })
                .collect(),
            frequencies: frequencies
                .iter()
                .map(|(name, hz, kind)| ((*name).into(), *hz, (*kind).into()))
                .collect(),
        }
    }
    fn navaid(
        ident: &str,
        kind: FacilityKind,
        latitude: f64,
        longitude: f64,
        altitude_m: f64,
        frequency_hz: u32,
    ) -> Facility {
        Facility {
            ident: ident.into(),
            name: String::new(),
            city: String::new(),
            region: "LO".into(),
            kind,
            latitude,
            longitude,
            altitude_m,
            mag_var_deg: 3.0,
            frequency_hz,
            runways: Vec::new(),
            frequencies: Vec::new(),
        }
    }
    vec![
        airport(
            "LOWK",
            "Klagenfurt",
            46.6425,
            14.3377,
            446.0,
            &[("10", 2720.0, 45.0, 102.0), ("28", 2720.0, 45.0, 282.0)],
            &[("KLAGENFURT TOWER", 118_100_000, "TOWER")],
        ),
        airport(
            "LOWG",
            "Graz",
            46.9911,
            15.4396,
            340.0,
            &[("16", 3000.0, 45.0, 163.0), ("34", 3000.0, 45.0, 343.0)],
            &[("GRAZ TOWER", 118_200_000, "TOWER")],
        ),
        airport(
            "LOWW",
            "Vienna International",
            48.1103,
            16.5697,
            183.0,
            &[
                ("11", 3500.0, 45.0, 115.0),
                ("29", 3500.0, 45.0, 295.0),
                ("16", 3600.0, 45.0, 163.0),
                ("34", 3600.0, 45.0, 343.0),
            ],
            &[("WIEN TOWER", 119_400_000, "TOWER")],
        ),
        airport(
            "LOWS",
            "Salzburg",
            47.7944,
            13.0033,
            430.0,
            &[("15", 2750.0, 45.0, 153.0), ("33", 2750.0, 45.0, 333.0)],
            &[("SALZBURG TOWER", 118_100_000, "TOWER")],
        ),
        airport(
            "LTFG",
            "Gazipasa",
            36.299,
            32.300,
            28.0,
            &[("08", 2350.0, 45.0, 83.0), ("26", 2350.0, 45.0, 263.0)],
            &[],
        ),
        airport(
            "LTFM",
            "Istanbul",
            41.275,
            28.751,
            99.0,
            &[("16R", 4100.0, 60.0, 163.0), ("34L", 4100.0, 60.0, 343.0)],
            &[],
        ),
        navaid("KFT", FacilityKind::Vor, 46.65, 14.33, 446.0, 112_200_000),
        navaid("GRZ", FacilityKind::Vor, 46.99, 15.44, 340.0, 112_600_000),
        navaid("SBG", FacilityKind::Vor, 47.79, 13.00, 430.0, 113_800_000),
        navaid("KFT", FacilityKind::Ndb, 46.60, 14.40, 446.0, 338_000),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(gps: &mut Gps, name: &str) -> f64 {
        gps.read(name).unwrap().0.number().unwrap()
    }

    fn text(gps: &mut Gps, name: &str) -> String {
        match gps.read(name).unwrap().0 {
            Value::Text(text) => text,
            other => panic!("{name} is {other:?}"),
        }
    }

    #[test]
    fn route_entry_legs_and_sequencing() {
        let mut gps = Gps::new();
        gps.set_route(&["LOWK", "KFT", "GRZ", "LOWW"]).unwrap();
        assert_eq!(text(&mut gps, "FLIGHTPLANTITLE"), "LOWK to LOWW");
        assert_eq!(number(&mut gps, "FLIGHTPLANWAYPOINTSNUMBER"), 4.0);
        assert_eq!(number(&mut gps, "FLIGHTPLANACTIVEWAYPOINT"), 1.0);
        assert_eq!(number(&mut gps, "FLIGHTPLANISACTIVEFLIGHTPLAN"), 1.0);
        assert_eq!(text(&mut gps, "FLIGHTPLANDEPARTUREAIRPORTIDENT"), "LOWK");
        assert_eq!(text(&mut gps, "FLIGHTPLANDESTINATIONAIRPORTIDENT"), "LOWW");
        let legs = gps.route_legs();
        assert_eq!(legs.len(), 3);
        assert!(legs[0].active);
        // Klagenfurt to Vienna is roughly 200 km in a straight line.
        let total: f64 = legs.iter().map(|leg| leg.distance_m).sum();
        assert!((180_000.0..260_000.0).contains(&total), "total {total}");
        assert!(legs[1].bearing_deg > 40.0 && legs[1].bearing_deg < 110.0);
        // Cursor reads follow FlightPlanWaypointIndex writes.
        assert!(gps.write("FLIGHTPLANWAYPOINTINDEX", &Value::Number(3.0), None));
        assert_eq!(text(&mut gps, "FLIGHTPLANWAYPOINTIDENT"), "LOWW");
        assert!((number(&mut gps, "FLIGHTPLANWAYPOINTLATITUDE") - 48.1103).abs() < 1e-9);
        // Remaining total at the destination from LOWK, with ETE
        // at 250 m/s ground speed.
        gps.update(46.6425, 14.3377, 250.0, 3600.0);
        let remaining = number(&mut gps, "FLIGHTPLANWAYPOINTREMAININGTOTALDISTANCE");
        assert!(
            (remaining - total).abs() < 5_000.0,
            "{remaining} vs {total}"
        );
        let ete = number(&mut gps, "FLIGHTPLANWAYPOINTETE");
        assert!((ete - remaining / 250.0).abs() < 1.0);
        assert_eq!(number(&mut gps, "FLIGHTPLANWAYPOINTETA"), 3600.0 + ete);
        // Flying over KFT sequences to GRZ, then GRZ to LOWW.
        assert!(gps.update(46.65, 14.33, 250.0, 3700.0));
        assert_eq!(gps.active_index(), 2);
        assert!(gps.update(46.99, 15.44, 250.0, 4000.0));
        assert_eq!(gps.active_index(), 3);
        assert!(!gps.update(48.1103, 16.5697, 250.0, 4400.0));
        assert_eq!(gps.active_index(), 3);
    }

    #[test]
    fn unknown_route_idents_are_reported_and_plan_kept() {
        let mut gps = Gps::new();
        gps.set_route(&["LOWK", "LOWW"]).unwrap();
        let unknown = gps.set_route(&["LOWK", "XXXX", "LOWW"]).unwrap_err();
        assert_eq!(unknown, ["XXXX"]);
        assert_eq!(gps.plan().len(), 2);
    }

    #[test]
    fn search_and_facility_cursors_resolve_idents() {
        let mut gps = Gps::new();
        for ch in "LOW".chars() {
            assert!(gps.write("ICAOSEARCHENTERCHAR", &Value::Text(ch.to_string()), None));
        }
        assert_eq!(number(&mut gps, "ICAOSEARCHMATCHEDICAOSNUMBER"), 4.0);
        assert_eq!(text(&mut gps, "ICAOSEARCHCURRENTIDENT"), "LOWG");
        assert_eq!(text(&mut gps, "ICAOSEARCHCURRENTICAOTYPE"), "A");
        assert!(gps.write("ICAOSEARCHMATCHEDICAO", &Value::Number(3.0), None));
        assert_eq!(text(&mut gps, "ICAOSEARCHCURRENTIDENT"), "LOWW");
        assert!(gps.write("ICAOSEARCHBACKUPCHAR", &Value::Number(-1.0), None));
        assert_eq!(number(&mut gps, "ICAOSEARCHCURSORPOSITION"), 2.0);
        // The MFD writes the padded ICAO string form.
        assert!(gps.write(
            "WAYPOINTAIRPORTICAO",
            &Value::Text("A      LOWW".into()),
            Some("string")
        ));
        assert_eq!(text(&mut gps, "WAYPOINTAIRPORTICAO"), "A      LOWW");
        assert_eq!(text(&mut gps, "WAYPOINTAIRPORTIDENT"), "LOWW");
        assert_eq!(number(&mut gps, "WAYPOINTAIRPORTRUNWAYSNUMBER"), 4.0);
        assert!(gps.write("WAYPOINTAIRPORTCURRENTRUNWAY", &Value::Number(2.0), None));
        assert_eq!(text(&mut gps, "WAYPOINTAIRPORTRUNWAYDESIGNATION"), "16");
        assert_eq!(number(&mut gps, "WAYPOINTAIRPORTFREQUENCIESNUMBER"), 1.0);
        assert_eq!(text(&mut gps, "WAYPOINTAIRPORTFREQUENCYNAME"), "WIEN TOWER");
        assert!(gps.write(
            "FACILITYICAO",
            &Value::Text("V      GRZ".into()),
            Some("string")
        ));
        assert_eq!(text(&mut gps, "FACILITYIDENT"), "GRZ");
        assert_eq!(number(&mut gps, "FACILITYVALID"), 1.0);
    }

    #[test]
    fn direct_to_add_and_delete_via_calculator_writes() {
        let mut gps = Gps::new();
        gps.set_route(&["LOWK", "GRZ", "LOWW"]).unwrap();
        // FMC flow: stage then commit.
        assert!(gps.write(
            "FLIGHTPLANNEWWAYPOINTICAO",
            &Value::Text("A      LOWG".into()),
            Some("string")
        ));
        assert!(gps.write("FLIGHTPLANDIRECTTODESTINATION", &Value::Number(1.0), None));
        assert_eq!(gps.plan().len(), 1);
        assert_eq!(gps.plan()[0].ident, "LOWG");
        assert_eq!(number(&mut gps, "FLIGHTPLANISDIRECTTO"), 1.0);
        // Add after the cursor, then delete it again.
        assert!(gps.write(
            "FLIGHTPLANADDWAYPOINTICAO",
            &Value::Text("LOWW".into()),
            Some("string")
        ));
        assert_eq!(gps.plan().len(), 2);
        assert!(gps.write("FLIGHTPLANDELETEWAYPOINT", &Value::Number(1.0), None));
        assert_eq!(gps.plan().len(), 1);
        assert_eq!(gps.plan()[0].ident, "LOWG");
    }

    #[test]
    fn nearest_lists_sort_by_distance_from_aircraft() {
        let mut gps = Gps::new();
        gps.update(46.6425, 14.3377, 0.0, 0.0);
        assert_eq!(text(&mut gps, "NEARESTAIRPORTCURRENTIDENT"), "LOWK");
        assert!(number(&mut gps, "NEARESTAIRPORTCURRENTDISTANCE") < 1.0);
        assert!(gps.write("NEARESTAIRPORTCURRENTLINE", &Value::Number(1.0), None));
        assert_eq!(text(&mut gps, "NEARESTAIRPORTCURRENTIDENT"), "LOWG");
        let bearing = number(&mut gps, "NEARESTAIRPORTCURRENTTRUEBEARING");
        assert!((30.0..90.0).contains(&bearing), "bearing {bearing}");
        assert_eq!(text(&mut gps, "NEARESTVORCURRENTIDENT"), "KFT");
    }

    #[test]
    fn merged_bgl_facilities_replace_fixture_records() {
        let mut gps = Gps::new();
        let before = gps.database_len();
        gps.merge_database([Facility {
            ident: "LOWK".into(),
            name: String::new(),
            city: String::new(),
            region: "LO".into(),
            kind: FacilityKind::Airport,
            latitude: 46.6427,
            longitude: 14.3378,
            altitude_m: 447.0,
            mag_var_deg: 3.1,
            frequency_hz: 0,
            runways: Vec::new(),
            frequencies: Vec::new(),
        }]);
        assert_eq!(gps.database_len(), before);
        let lowk = gps.find("LOWK", Some(FacilityKind::Airport)).unwrap();
        assert!((lowk.latitude - 46.6427).abs() < 1e-9);
        // Fixture runways and name survive the merge.
        assert_eq!(lowk.runways.len(), 2);
        assert_eq!(lowk.name, "Klagenfurt");
    }

    #[test]
    fn geocalc_matches_route_geometry() {
        let mut gps = Gps::new();
        for (name, value) in [
            ("GEOCALCLATITUDE1", 46.6425),
            ("GEOCALCLONGITUDE1", 14.3377),
            ("GEOCALCLATITUDE2", 48.1103),
            ("GEOCALCLONGITUDE2", 16.5697),
        ] {
            assert!(gps.write(name, &Value::Number(value), Some("degrees")));
        }
        let distance = number(&mut gps, "GEOCALCDISTANCE");
        assert!((220_000.0..250_000.0).contains(&distance), "{distance}");
        let bearing = number(&mut gps, "GEOCALCBEARING");
        assert!((35.0..55.0).contains(&bearing), "{bearing}");
    }
}
