//! SimConnect AI traffic in the scene. The hub queues creates;
//! each frame the app resolves the container title across the
//! install roots, loads the exterior model, adds it as a
//! dynamic renderer instance and completes the create. A title
//! or model that cannot load completes as CREATE_OBJECT_FAILED
//! with no object, and no draw is left behind.
use anyhow::{Context, Result};
use esp_assets::Exterior;
use esp_render::Renderer;
use esp_simconnect::{AiCreate, AiPosition, Hub};
use glam::{DVec3, Mat4};
use std::{collections::HashMap, path::PathBuf, sync::Arc};

use crate::navigation;

pub(super) struct AiTraffic {
    roots: Vec<PathBuf>,
    /// Titles scanned on the first create, so a traffic
    /// injector creating many objects does not rescan every
    /// container config per object. Containers installed
    /// after that need a restart, as in the simulator.
    titles: Option<Vec<esp_assets::ContainerTitle>>,
    /// Loaded exteriors by title, shared between objects.
    models: HashMap<String, (Arc<Exterior>, bool)>,
    /// Object id to renderer instance and ground offset.
    draws: HashMap<u32, (u64, f32)>,
}

impl AiTraffic {
    pub(super) fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            titles: None,
            models: HashMap::new(),
            draws: HashMap::new(),
        }
    }

    /// Service pending creates and sync instance transforms
    /// with the hub, before rendering. The scene origin is the
    /// arguments latitude/longitude and the world origin
    /// altitude the flight publishes.
    pub(super) fn service(
        &mut self,
        hub: &mut Hub,
        renderer: &mut Renderer,
        origin_latitude: f64,
        origin_longitude: f64,
        origin_altitude_m: f64,
    ) {
        let mut add = |exterior: &Exterior, create: &AiCreate| {
            let (origin, rotation) = placement(
                create.position,
                exterior.ground_offset_m,
                origin_latitude,
                origin_longitude,
                origin_altitude_m,
            )?;
            renderer.add_dynamic_model(
                &exterior.model,
                &exterior.texture_directories,
                origin,
                rotation,
            )
        };
        for renderer_id in self.service_creates(hub, &mut add) {
            renderer.remove_dynamic_model(renderer_id);
        }
        let objects = hub.ai_objects();
        self.draws.retain(|id, (renderer_id, _)| {
            let live = objects.iter().any(|object| object.id == *id);
            if !live {
                renderer.remove_dynamic_model(*renderer_id);
            }
            live
        });
        for object in objects {
            if let Some((renderer_id, ground_offset)) = self.draws.get(&object.id)
                && let Ok((origin, rotation)) = placement(
                    object.position,
                    *ground_offset,
                    origin_latitude,
                    origin_longitude,
                    origin_altitude_m,
                )
            {
                renderer.update_dynamic_model(*renderer_id, origin, rotation);
            }
        }
    }

    /// Returns renderer instances whose create completed with
    /// no object (the client went away), for the caller to drop.
    fn service_creates(
        &mut self,
        hub: &mut Hub,
        add: &mut dyn FnMut(&Exterior, &AiCreate) -> Result<u64>,
    ) -> Vec<u64> {
        let mut orphans = Vec::new();
        for create in hub.take_ai_creates() {
            let loaded = self.load(&create).and_then(|(exterior, helicopter)| {
                let renderer_id = add(&exterior, &create)?;
                Ok((renderer_id, exterior.ground_offset_m, helicopter))
            });
            match loaded {
                Ok((renderer_id, ground_offset, helicopter)) => {
                    match hub.complete_ai_create(create.token, Some(helicopter)) {
                        Some(id) => {
                            eprintln!(
                                "simconnect: ai object {id} {:?} {:?}",
                                create.title, create.tail_number
                            );
                            self.draws.insert(id, (renderer_id, ground_offset));
                        }
                        None => orphans.push(renderer_id),
                    }
                }
                Err(error) => {
                    eprintln!("simconnect: ai create {:?} failed: {error:#}", create.title);
                    hub.complete_ai_create(create.token, None);
                }
            }
        }
        orphans
    }
}

impl AiTraffic {
    fn load(&mut self, create: &AiCreate) -> Result<(Arc<Exterior>, bool)> {
        let key = create.title.to_ascii_lowercase();
        if let Some((exterior, helicopter)) = self.models.get(&key) {
            return Ok((Arc::clone(exterior), *helicopter));
        }
        if self.titles.is_none() {
            self.titles = Some(
                self.roots
                    .iter()
                    .flat_map(|root| esp_assets::discover_titles(root))
                    .collect(),
            );
        }
        let (exterior, helicopter) = load_create(create, self.titles.as_deref().unwrap_or(&[]))?;
        let exterior = Arc::new(exterior);
        self.models.insert(key, (Arc::clone(&exterior), helicopter));
        Ok((exterior, helicopter))
    }
}

/// Resolve a create title and load its exterior model.
fn load_create(
    create: &AiCreate,
    titles: &[esp_assets::ContainerTitle],
) -> Result<(Exterior, bool)> {
    let found = titles
        .iter()
        .find(|found| found.title.eq_ignore_ascii_case(create.title.trim()))
        .with_context(|| format!("no container titled {:?}", create.title))?;
    let simulator_root = found
        .path
        .ancestors()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("SimObjects"))
        })
        .and_then(|path| path.parent())
        .map(PathBuf::from);
    let helicopter = found.category.eq_ignore_ascii_case("Rotorcraft");
    let exterior =
        esp_assets::Aircraft::load_exterior(&found.path, found.variant, simulator_root.as_deref())?;
    Ok((exterior, helicopter))
}

/// World placement for an AI position: east, up, north meters
/// from the scene origin, with the model origin lifted by its
/// ground offset while on the ground.
fn placement(
    position: AiPosition,
    ground_offset_m: f32,
    origin_latitude: f64,
    origin_longitude: f64,
    origin_altitude_m: f64,
) -> Result<(DVec3, Mat4)> {
    let (north, east) = navigation::Origin::new(origin_latitude, origin_longitude)?
        .local_position(position.latitude_deg, position.longitude_deg)?;
    let up = position.altitude_m - origin_altitude_m
        + if position.on_ground {
            f64::from(ground_offset_m)
        } else {
            0.0
        };
    Ok((DVec3::new(east, up, north), rotation(position)))
}

/// Attitude rotation in renderer axes (x east, y up, z north;
/// model forward is +z, right is +x). Pitch is nose-down
/// positive and bank left positive, as the data definitions
/// read them.
fn rotation(position: AiPosition) -> Mat4 {
    Mat4::from_rotation_y(position.heading_deg.to_radians() as f32)
        * Mat4::from_rotation_x(position.pitch_deg.to_radians() as f32)
        * Mat4::from_rotation_z(position.bank_deg.to_radians() as f32)
}

/// Install roots to resolve AI titles across: the explicit
/// root, discovered installs, the install the user aircraft
/// came from, and the user container itself.
pub(super) fn roots(
    aircraft: &std::path::Path,
    fsx_root: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.contains(&path) {
            roots.push(path);
        }
    };
    if let Some(root) = fsx_root {
        push(root.to_path_buf());
    }
    for install in esp_installs::discover() {
        push(install.root);
    }
    if let Some(simobjects) = aircraft.ancestors().find(|path| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("SimObjects"))
    }) && let Some(root) = simobjects.parent()
    {
        push(root.to_path_buf());
    }
    push(aircraft.to_path_buf());
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_sim::variables::Variables;
    use esp_simconnect::{Facility, Frame};
    use glam::Vec3;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
    };

    fn position() -> AiPosition {
        AiPosition {
            latitude_deg: 41.3,
            longitude_deg: 28.8,
            altitude_m: 300.0,
            pitch_deg: 0.0,
            bank_deg: 0.0,
            heading_deg: 0.0,
            on_ground: false,
            airspeed_knots: 120.0,
        }
    }

    #[test]
    fn rotation_points_the_model_by_heading_pitch_and_bank() {
        let forward = |position| rotation(position).transform_vector3(Vec3::Z);
        assert!(forward(position()).abs_diff_eq(Vec3::Z, 1e-6));
        assert!(
            forward(AiPosition {
                heading_deg: 90.0,
                ..position()
            })
            .abs_diff_eq(Vec3::X, 1e-6)
        );
        // Nose down pitches the forward axis below the horizon.
        assert!(
            forward(AiPosition {
                pitch_deg: 30.0,
                ..position()
            })
            .y < -0.49
        );
        // Bank left lifts the right wing.
        let right = rotation(AiPosition {
            bank_deg: 30.0,
            ..position()
        })
        .transform_vector3(Vec3::X);
        assert!(right.y > 0.49);
        let (origin, _) = placement(
            AiPosition {
                on_ground: true,
                altitude_m: 100.0,
                ..position()
            },
            1.5,
            41.3,
            28.8,
            90.0,
        )
        .unwrap();
        assert!(origin.abs_diff_eq(DVec3::new(0.0, 11.5, 0.0), 1e-6));
    }

    #[test]
    fn roots_cover_the_user_aircraft_install() {
        let roots = roots(
            std::path::Path::new("/sim/SimObjects/Airplanes/Cessna"),
            Some(std::path::Path::new("/explicit")),
        );
        assert_eq!(roots[0], PathBuf::from("/explicit"));
        assert!(roots.contains(&PathBuf::from("/sim")));
        assert_eq!(
            roots.last().unwrap(),
            &PathBuf::from("/sim/SimObjects/Airplanes/Cessna")
        );
    }

    fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut bytes = id.to_vec();
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        bytes
    }

    fn synthetic_mdl() -> Vec<u8> {
        let mut vertices = Vec::new();
        for point in [[-5.0f32, -1.5, 0.0], [5.0, -1.5, 0.0], [0.0, 1.0, 4.0]] {
            for value in point.into_iter().chain([0.0, 1.0, 0.0]).chain([0.0, 0.0]) {
                vertices.extend(value.to_le_bytes());
            }
        }
        let mut material = vec![0u8; 120];
        for offset in [36, 40, 44, 48] {
            material[offset..offset + 4].copy_from_slice(&1.0f32.to_le_bytes());
        }
        material[100..104].copy_from_slice(&2u32.to_le_bytes());
        material[104..108].copy_from_slice(&1u32.to_le_bytes());
        let mut body = chunk(b"VERB", &chunk(b"VERT", &vertices));
        body.extend(chunk(b"INDE", &[0, 0, 1, 0, 2, 0]));
        body.extend(chunk(b"MATE", &material));
        body.extend(chunk(b"SCEN", &[255, 255, 255, 255, 0, 0, 0, 0]));
        body.extend(chunk(b"AMAP", &[0; 8]));
        let identity: Vec<u8> = Mat4::IDENTITY
            .to_cols_array()
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        body.extend(chunk(b"TRAN", &identity));
        let mut lod = 100i32.to_le_bytes().to_vec();
        let part: Vec<u8> = [1i32, 0, 0, 0, 0, 3, 0, 3, -1]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect();
        lod.extend(chunk(b"PART", &part));
        body.extend(chunk(b"LODT", &chunk(b"LODE", &lod)));
        let mut payload = b"MDLX".to_vec();
        payload.extend(chunk(b"MDLD", &body));
        chunk(b"RIFF", &payload)
    }

    fn synthetic_install() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let cessna = temp.path().join("SimObjects/Airplanes/Cessna");
        std::fs::create_dir_all(cessna.join("model")).unwrap();
        std::fs::create_dir_all(cessna.join("texture")).unwrap();
        std::fs::write(
            cessna.join("aircraft.cfg"),
            "[fltsim.0]\ntitle=Cessna Skyhawk\n",
        )
        .unwrap();
        std::fs::write(cessna.join("model/model.cfg"), "[models]\nnormal=cessna\n").unwrap();
        std::fs::write(cessna.join("model/cessna.mdl"), synthetic_mdl()).unwrap();
        temp
    }

    const SEND_MASK: u32 = 0xf000_0000;

    fn packet(kind: u32, send_id: u32, body: &[u8]) -> Vec<u8> {
        let mut packet = Vec::new();
        packet.extend(((16 + body.len()) as u32).to_le_bytes());
        packet.extend(4u32.to_le_bytes());
        packet.extend((SEND_MASK | kind).to_le_bytes());
        packet.extend(send_id.to_le_bytes());
        packet.extend(body);
        packet
    }

    fn fixed(text: &str, size: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; size];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        bytes
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn read_packet(stream: &mut TcpStream) -> Vec<u8> {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).unwrap();
        let size = u32::from_le_bytes(header) as usize;
        let mut packet = vec![0u8; size];
        packet[..4].copy_from_slice(&header);
        stream.read_exact(&mut packet[4..]).unwrap();
        packet
    }

    fn word(packet: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(packet[offset..offset + 4].try_into().unwrap())
    }

    fn float(packet: &[u8], offset: usize) -> f64 {
        f64::from_le_bytes(packet[offset..offset + 8].try_into().unwrap())
    }

    fn text(packet: &[u8], offset: usize, size: usize) -> String {
        let bytes = &packet[offset..offset + size];
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(size);
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    }

    fn define(client: &mut TcpStream, define_id: u32, name: &str, unit: &str, data_type: u32) {
        let mut body = words(&[define_id]);
        body.extend(fixed(name, 256));
        body.extend(fixed(unit, 256));
        body.extend(words(&[data_type]));
        body.extend(0f32.to_le_bytes());
        body.extend(words(&[0]));
        client.write_all(&packet(0x0c, 1, &body)).unwrap();
    }

    fn init_position(lat: f64, lon: f64, alt_feet: f64, heading: f64, ground: u32) -> Vec<u8> {
        let mut body = Vec::new();
        for value in [lat, lon, alt_feet, 0.0, 0.0, heading] {
            body.extend(value.to_le_bytes());
        }
        body.extend(words(&[ground, 120]));
        body
    }

    #[test]
    fn ai_traffic_round_trip_over_the_wire() {
        let install = synthetic_install();
        let roots = vec![install.path().to_path_buf()];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut hub = Hub::spawn(listener);
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut variables = Variables::default();
        variables.set_number("PLANE LATITUDE", "degrees", 41.3);
        variables.set_number("PLANE LONGITUDE", "degrees", 28.8);
        let facilities = vec![Facility::airport(
            "LTFM".into(),
            "LT".into(),
            41.275,
            28.751,
            99.0,
        )];
        let mut traffic = AiTraffic::new(roots.clone());
        let added = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let added_in_pump = added.clone();
        let pump =
            |hub: &mut Hub, variables: &mut Variables, traffic: &mut AiTraffic, seconds: f64| {
                for _ in 0..50 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    hub.poll(
                        variables,
                        Frame {
                            simulation_seconds: seconds,
                            frame_rate: 60.0,
                            sim_speed: 1.0,
                            paused: false,
                            aircraft_title: "User Plane",
                            facilities: &facilities,
                            weather_stations: &[],
                        },
                    );
                    traffic.service_creates(hub, &mut |exterior, _| {
                        assert!(!exterior.model.lods[0].meshes.is_empty());
                        let mut added = added_in_pump.borrow_mut();
                        added.push(exterior.title.clone());
                        Ok(added.len() as u64)
                    });
                }
            };
        let mut open = fixed("Traffic", 256);
        open.extend(words(&[0]));
        open.push(0);
        open.extend(b"XSF");
        open.extend(words(&[10, 0, 61637, 0]));
        client.write_all(&packet(0x01, 0, &open)).unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 10.0);
        assert_eq!(word(&read_packet(&mut client), 8), 2);

        for (event_id, name) in [(70, "ObjectAdded"), (71, "ObjectRemoved")] {
            let mut body = words(&[event_id]);
            body.extend(fixed(name, 256));
            client.write_all(&packet(0x17, 2, &body)).unwrap();
        }
        define(&mut client, 1, "PLANE LATITUDE", "degrees", 4);
        define(&mut client, 1, "PLANE LONGITUDE", "degrees", 4);
        define(&mut client, 1, "PLANE ALTITUDE", "feet", 4);
        define(&mut client, 1, "PLANE HEADING DEGREES TRUE", "degrees", 4);
        define(&mut client, 1, "TITLE", "", 9);
        define(&mut client, 1, "ATC ID", "", 6);
        define(&mut client, 2, "PLANE LATITUDE", "degrees", 4);
        define(&mut client, 2, "PLANE HEADING DEGREES TRUE", "degrees", 4);
        define(&mut client, 3, "GROUND VELOCITY", "knots", 4);

        // Create a NonATC Cessna from the synthetic install.
        let mut create = fixed("Cessna Skyhawk", 256);
        create.extend(fixed("TC-AAA", 256));
        create.extend(init_position(41.3, 28.8, 1000.0, 90.0, 0));
        create.extend(words(&[42]));
        client.write_all(&packet(0x24, 3, &create)).unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 10.0);
        let assigned = read_packet(&mut client);
        assert_eq!(word(&assigned, 8), 12);
        assert_eq!(word(&assigned, 12), 42);
        let object = word(&assigned, 16);
        assert_ne!(object, 0);
        let added_event = read_packet(&mut client);
        assert_eq!(word(&added_event, 8), 5);
        assert_eq!(word(&added_event, 16), 70);
        assert_eq!(word(&added_event, 24), object);
        assert_eq!(added.borrow().as_slice(), ["Cessna Skyhawk"]);
        assert_eq!(hub.ai_objects().len(), 1);

        let request = |client: &mut TcpStream, define_id: u32, object: u32| {
            client
                .write_all(&packet(
                    0x0e,
                    4,
                    &words(&[9, define_id, object, 1, 0, 0, 0, 0]),
                ))
                .unwrap();
        };
        request(&mut client, 1, object);
        pump(&mut hub, &mut variables, &mut traffic, 10.0);
        let data = read_packet(&mut client);
        assert_eq!(word(&data, 8), 8);
        assert_eq!(word(&data, 16), object);
        assert_eq!(float(&data, 40), 41.3);
        assert_eq!(float(&data, 48), 28.8);
        assert!((float(&data, 56) - 1000.0).abs() < 0.01);
        assert_eq!(float(&data, 64), 90.0);
        assert_eq!(text(&data, 72, 256), "Cessna Skyhawk");
        assert_eq!(text(&data, 328, 32), "TC-AAA");

        // Drive it north by position; ground speed follows.
        let set = |client: &mut TcpStream, object: u32, latitude: f64, heading: f64| {
            let mut body = words(&[2, object, 0, 0, 0]);
            body.extend(latitude.to_le_bytes());
            body.extend(heading.to_le_bytes());
            client.write_all(&packet(0x10, 5, &body)).unwrap();
        };
        set(&mut client, object, 41.3, 0.0);
        pump(&mut hub, &mut variables, &mut traffic, 10.0);
        set(&mut client, object, 41.301, 0.0);
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        request(&mut client, 3, object);
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        let data = read_packet(&mut client);
        let knots = float(&data, 40);
        assert!((200.0..230.0).contains(&knots), "{knots}");

        // Parked at LTFM: at the airport point, under ATC until
        // released, so data sets fail before release.
        let mut parked = fixed("Cessna Skyhawk", 256);
        parked.extend(fixed("TC-BBB", 256));
        parked.extend(fixed("LTFM", 256));
        parked.extend(words(&[43]));
        client.write_all(&packet(0x22, 6, &parked)).unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        let assigned = read_packet(&mut client);
        assert_eq!(word(&assigned, 12), 43);
        let parked_object = word(&assigned, 16);
        assert_eq!(word(&read_packet(&mut client), 24), parked_object);
        set(&mut client, parked_object, 41.0, 45.0);
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        let exception = read_packet(&mut client);
        assert_eq!(word(&exception, 8), 1);
        assert_eq!(word(&exception, 12), 25);
        client
            .write_all(&packet(0x26, 7, &words(&[parked_object, 44])))
            .unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        set(&mut client, parked_object, 41.275, 45.0);
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        assert_eq!(hub.ai_objects()[1].position.heading_deg, 45.0);
        assert!(hub.ai_objects()[1].position.on_ground);
        // Flight plans have no model behind them.
        let mut plan = words(&[parked_object]);
        plan.extend(fixed("plan.pln", 256));
        plan.extend(words(&[45]));
        client.write_all(&packet(0x28, 8, &plan)).unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        assert_eq!(word(&read_packet(&mut client), 12), 25);

        // Unknown title and enroute creation fail with no id.
        let mut unknown = fixed("Boeing 737-800", 256);
        unknown.extend(fixed("TC-CCC", 256));
        unknown.extend(init_position(41.3, 28.8, 1000.0, 0.0, 0));
        unknown.extend(words(&[46]));
        client.write_all(&packet(0x24, 9, &unknown)).unwrap();
        let mut enroute = fixed("Cessna Skyhawk", 256);
        enroute.extend(fixed("TC-DDD", 256));
        enroute.extend(words(&[1234]));
        enroute.extend(fixed("plan.pln", 256));
        enroute.extend(0.5f64.to_le_bytes());
        enroute.extend(words(&[0, 47]));
        client.write_all(&packet(0x23, 10, &enroute)).unwrap();
        // Parked at an unknown airport fails too.
        let mut nowhere = fixed("Cessna Skyhawk", 256);
        nowhere.extend(fixed("TC-EEE", 256));
        nowhere.extend(fixed("XXXX", 256));
        nowhere.extend(words(&[48]));
        client.write_all(&packet(0x22, 11, &nowhere)).unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        // The unknown title completes after the load attempt,
        // so its exception can arrive after the immediate ones.
        let mut send_ids = Vec::new();
        for _ in 0..3 {
            let exception = read_packet(&mut client);
            assert_eq!(word(&exception, 8), 1);
            assert_eq!(word(&exception, 12), 22);
            send_ids.push(word(&exception, 16));
        }
        send_ids.sort_unstable();
        assert_eq!(send_ids, [9, 10, 11]);
        assert_eq!(hub.ai_objects().len(), 2);

        // By-type lists the user and both AI aircraft.
        client
            .write_all(&packet(0x0f, 12, &words(&[20, 3, 0, 2])))
            .unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        for entry in 1..=3 {
            let data = read_packet(&mut client);
            assert_eq!(word(&data, 8), 9);
            assert_eq!(word(&data, 28), entry);
            assert_eq!(word(&data, 32), 3);
        }

        // Remove the parked object; it is gone for data too.
        client
            .write_all(&packet(0x27, 13, &words(&[parked_object, 49])))
            .unwrap();
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        let removed = read_packet(&mut client);
        assert_eq!(word(&removed, 8), 5);
        assert_eq!(word(&removed, 16), 71);
        assert_eq!(word(&removed, 24), parked_object);
        assert_eq!(hub.ai_objects().len(), 1);
        request(&mut client, 1, parked_object);
        pump(&mut hub, &mut variables, &mut traffic, 11.0);
        let exception = read_packet(&mut client);
        assert_eq!(word(&exception, 12), 3);
    }
}
