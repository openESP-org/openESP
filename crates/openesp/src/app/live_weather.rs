//! Apply observed weather to simulation variables.
use esp_script::{Host, Reference, Value};
use esp_sim::{variables::Variables, weather};

pub(super) fn render_state(
    variables: &mut Variables,
    drift: &esp_weather::CloudDrift,
) -> esp_render::Weather {
    let read = |variables: &mut Variables, name: &str, unit: &str| {
        variables
            .read(&Reference::new('A', name, Some(unit)))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite())
    };
    let clouds = std::array::from_fn(|index| {
        let base = read(
            variables,
            &format!("OPENESP CLOUD BASE:{}", index + 1),
            "meters",
        )?;
        let coverage = read(
            variables,
            &format!("OPENESP CLOUD COVER:{}", index + 1),
            "number",
        )?;
        let convective = read(
            variables,
            &format!("OPENESP CLOUD CONVECTIVE:{}", index + 1),
            "number",
        )
        .is_some_and(|value| value > 0.5);
        (coverage > 0.0).then_some(esp_render::CloudLayer {
            base_msl: base,
            coverage,
            convective,
            style: esp_render::CloudStyle::default(),
        })
    });
    // Native aircraft wipers: if the aircraft's own switch
    // variable exists, it drives the mode, so clicking the
    // cockpit wiper switch works the clearing arc. The sweep
    // phase is written back to the common model animation
    // variables so authored wiper blades move in sync with the
    // clearing. Aliases cover the names add-on aircraft use;
    // writing one an aircraft does not read is harmless.
    let native_switch = [
        "XML_WIPER_SWITCH",
        "WIPER_SWITCH",
        "WiperSwitch",
        "A320_WIPER_SWITCH",
    ]
    .iter()
    .find_map(|name| {
        variables
            .read(&Reference::new('L', name, Some("number")))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite())
    });
    let wiper_mode = native_switch
        .map(|switch| switch.clamp(0.0, 3.0))
        .unwrap_or_else(|| read(variables, "OPENESP WIPER", "number").unwrap_or(2.0));
    let sim_time = variables
        .read(&Reference::new('E', "SIMULATION TIME", Some("seconds")))
        .ok()
        .and_then(|value| value.number().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0);
    let (sweep, moving) = esp_render::wiper_sweep(sim_time, wiper_mode);
    for name in [
        "XML_WIPER",
        "WIPER",
        "Wiper",
        "WIPER_LEFT",
        "WIPER_RIGHT",
        "XML_WIPER_LEFT",
        "XML_WIPER_RIGHT",
    ] {
        variables.set('L', name, Some("number"), Value::Number(sweep * 100.0));
    }
    variables.set_number("OPENESP WIPER SWEEP", "number", sweep);
    variables.set_number(
        "OPENESP WIPER MOVING",
        "number",
        if moving { 1.0 } else { 0.0 },
    );
    // Lightning flash phase, same 2.7 s double pulse the cloud
    // and cockpit shaders use, exposed for thunder audio with
    // distance delay and for add-ons.
    let rain = weather::precipitation(variables)[0];
    let convective = (1..=3).any(|index| {
        read(
            variables,
            &format!("OPENESP CLOUD CONVECTIVE:{index}"),
            "number",
        )
        .is_some_and(|value| value > 0.5)
    });
    let flash = if convective && rain > 0.02 {
        let cycle = sim_time / 2.7;
        let phase = cycle.rem_euclid(1.0);
        ((-phase * 26.0).exp() + 0.65 * (-(phase - 0.05).abs() * 44.0).exp())
            * ((rain - 0.05) / 0.25).clamp(0.0, 1.0)
    } else {
        0.0
    };
    variables.set_number("OPENESP LIGHTNING FLASH", "number", flash);
    esp_render::Weather {
        visibility_m: read(variables, "AMBIENT VISIBILITY", "meters").unwrap_or(100_000.0),
        origin_msl: weather::origin_elevation(variables),
        clouds,
        cloud_offset: [drift.east, drift.north],
        precipitation: weather::precipitation(variables),
        simulation_seconds: variables
            .read(&Reference::new('E', "SIMULATION TIME", Some("seconds")))
            .ok()
            .and_then(|value| value.number().ok())
            .filter(|value| value.is_finite())
            .unwrap_or(0.0),
        wind: {
            let direction = read(variables, "AMBIENT WIND DIRECTION", "degrees").unwrap_or(0.0);
            let speed = read(variables, "AMBIENT WIND VELOCITY", "knots").unwrap_or(0.0);
            weather::vector(direction, speed.max(0.0))
                .map(|wind| [wind.y, wind.x])
                .unwrap_or([0.0; 2])
        },
        moon: [0.0; 4],
        season: 0.0,
        wiper: wiper_mode,
        repellent: read(variables, "OPENESP RAIN REPELLENT", "number").unwrap_or(0.0),
        condensation: {
            let temp = read(variables, "AMBIENT TEMPERATURE", "celsius");
            let dew = read(variables, "AMBIENT DEWPOINT", "celsius");
            match (temp, dew) {
                (Some(temp), Some(dew)) => (1.0 - (temp - dew).max(0.0) / 6.0).clamp(0.0, 1.0),
                _ => read(variables, "OPENESP CONDENSATION", "number").unwrap_or(0.0),
            }
        },
        rainbow: read(variables, "OPENESP RAINBOW", "number").unwrap_or(-1.0),
        halo: read(variables, "OPENESP HALO", "number").unwrap_or(-1.0),
        icing: read(variables, "OPENESP ICING", "number").unwrap_or(0.0),
    }
}

pub(super) fn advance_clouds(
    variables: &mut Variables,
    drift: &mut esp_weather::CloudDrift,
    dt: f64,
) -> anyhow::Result<()> {
    let direction = variables
        .read(&Reference::new(
            'A',
            "AMBIENT WIND DIRECTION",
            Some("degrees"),
        ))?
        .number()?;
    let speed = variables
        .read(&Reference::new('A', "AMBIENT WIND VELOCITY", Some("knots")))?
        .number()?;
    let wind = weather::vector(direction, speed)?;
    drift.advance(dt, wind.y, wind.x)
}

pub(super) fn apply(variables: &mut Variables, report: &esp_weather::Observation) {
    let altitude = weather::origin_elevation(variables);
    if let Some(temperature) = report.temperature_c {
        variables.set_number(
            "SEA LEVEL TEMPERATURE",
            "celsius",
            (temperature + 0.0065 * altitude).clamp(-60.0, 60.0),
        );
    }
    if let Some(pressure) = report.pressure_hpa {
        variables.set_number("SEA LEVEL PRESSURE", "millibars", pressure);
    }
    if let Some(direction) = report.wind_direction {
        variables.set_number("AMBIENT WIND DIRECTION", "degrees", direction);
    }
    if let Some(speed) = report.wind_knots {
        variables.set_number("AMBIENT WIND VELOCITY", "knots", speed);
        variables.set_number(
            "OPENESP WIND GUST",
            "knots",
            report.gust_knots.unwrap_or(speed).max(speed),
        );
    }
    if let Some(visibility) = report.visibility_m {
        variables.set_number("AMBIENT VISIBILITY", "meters", visibility);
    }
    variables.set_number(
        "OPENESP PRECIPITATION RAIN",
        "number",
        report.precipitation[0],
    );
    variables.set_number(
        "OPENESP PRECIPITATION SNOW",
        "number",
        report.precipitation[1],
    );
    // Standard simulator weather variables for add-ons and rendering:
    // precip state 0 none, 1 rain, 2 snow, rate in mm of water per hour.
    let [rain, snow] = report.precipitation;
    variables.set_number(
        "AMBIENT PRECIP STATE",
        "enum",
        if snow > rain && snow > 0.0 {
            2.0
        } else if rain > 0.0 {
            1.0
        } else {
            0.0
        },
    );
    variables.set_number(
        "AMBIENT PRECIP RATE",
        "millimeters per hour",
        rain * 25.0 + snow * 10.0,
    );
    variables.set_number("OPENESP TURBULENCE", "number", report.turbulence);
    variables.set_number("OPENESP FOG", "number", f64::from(report.fog));
    variables.set_number("OPENESP HAZE", "number", f64::from(report.haze));
    if let Some(dewpoint) = report.dewpoint_c {
        variables.set_number("AMBIENT DEW POINT", "celsius", dewpoint);
    }
    if let Some(clouds) = &report.clouds {
        for (index, (base_name, cover_name, convective_name)) in [
            (
                "OPENESP CLOUD BASE:1",
                "OPENESP CLOUD COVER:1",
                "OPENESP CLOUD CONVECTIVE:1",
            ),
            (
                "OPENESP CLOUD BASE:2",
                "OPENESP CLOUD COVER:2",
                "OPENESP CLOUD CONVECTIVE:2",
            ),
            (
                "OPENESP CLOUD BASE:3",
                "OPENESP CLOUD COVER:3",
                "OPENESP CLOUD CONVECTIVE:3",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let layer = clouds.get(index);
            variables.set_number(
                base_name,
                "meters",
                layer.map_or(0.0, |layer| altitude + layer.base_agl_m),
            );
            variables.set_number(
                cover_name,
                "number",
                layer.map_or(0.0, |layer| layer.coverage),
            );
            variables.set_number(
                convective_name,
                "number",
                layer.map_or(0.0, |layer| f64::from(layer.convective)),
            );
        }
    }
}

/// Overlay the synthesized sky: model-filled layers, fog, rates
/// and lightning on top of the METAR application.
pub(super) fn apply_sky(variables: &mut Variables, state: &esp_weather::sky::SkyState) {
    let altitude = weather::origin_elevation(variables);
    for (index, (base_name, cover_name, convective_name)) in [
        (
            "OPENESP CLOUD BASE:1",
            "OPENESP CLOUD COVER:1",
            "OPENESP CLOUD CONVECTIVE:1",
        ),
        (
            "OPENESP CLOUD BASE:2",
            "OPENESP CLOUD COVER:2",
            "OPENESP CLOUD CONVECTIVE:2",
        ),
        (
            "OPENESP CLOUD BASE:3",
            "OPENESP CLOUD COVER:3",
            "OPENESP CLOUD CONVECTIVE:3",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let layer = state.layers.get(index);
        variables.set_number(
            base_name,
            "meters",
            layer.map_or(0.0, |l| altitude + l.base_agl_m),
        );
        variables.set_number(cover_name, "number", layer.map_or(0.0, |l| l.coverage));
        variables.set_number(
            convective_name,
            "number",
            layer.map_or(0.0, |l| f64::from(l.convective)),
        );
    }
    variables.set_number("AMBIENT VISIBILITY", "meters", state.visibility_m);
    variables.set_number(
        "OPENESP PRECIPITATION RAIN",
        "number",
        state.precipitation[0],
    );
    variables.set_number(
        "OPENESP PRECIPITATION SNOW",
        "number",
        state.precipitation[1],
    );
    variables.set_number(
        "AMBIENT PRECIP RATE",
        "millimeters per hour",
        state.rain_mm_h + state.snow_cm_h * 1.0,
    );
    variables.set_number("OPENESP FOG", "number", state.fog);
    variables.set_number("OPENESP HAZE", "number", state.haze);
    variables.set_number("OPENESP LIGHTNING", "number", state.lightning_probability);
    variables.set_number("OPENESP ICING", "number", state.icing);
    variables.set_number("OPENESP TURBULENCE", "number", state.turbulence);
    variables.set_number(
        "OPENESP WEATHER SEED",
        "number",
        (state.seed % 1_000_000) as f64,
    );
}

pub(super) fn apply_aloft(variables: &mut Variables, profile: &esp_weather::aloft::WindProfile) {
    for index in 1..=9 {
        let level = profile.levels.get(index - 1);
        variables.set_number(
            &format!("OPENESP WIND ALOFT ALT:{index}"),
            "meters",
            level.map_or(0.0, |level| level.altitude_m),
        );
        variables.set_number(
            &format!("OPENESP WIND ALOFT DIR:{index}"),
            "degrees",
            level.map_or(0.0, |level| level.direction_degrees),
        );
        variables.set_number(
            &format!("OPENESP WIND ALOFT SPEED:{index}"),
            "knots",
            level.map_or(0.0, |level| level.speed_knots),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cloud_motion_uses_reported_wind_direction_and_remains_continuous() {
        let mut variables = Variables::default();
        let mut drift = esp_weather::CloudDrift::default();
        variables.set_number("AMBIENT WIND DIRECTION", "degrees", 270.0);
        variables.set_number("AMBIENT WIND VELOCITY", "knots", 20.0);
        advance_clouds(&mut variables, &mut drift, 10.0).unwrap();
        assert!((drift.east - 20.0 * 1852.0 / 3600.0 * 10.0).abs() < 1e-8);
        let east = drift.east;
        variables.set_number("AMBIENT WIND DIRECTION", "degrees", 0.0);
        advance_clouds(&mut variables, &mut drift, 5.0).unwrap();
        assert!((drift.east - east).abs() < 1e-8);
        assert!(drift.north < -50.0);
        assert_eq!(
            render_state(&mut variables, &drift).cloud_offset,
            [drift.east, drift.north]
        );
    }
    #[test]
    fn observation_drives_flight_wind_atmosphere_and_visibility() {
        let mut variables = Variables::default();
        variables.set_number("WORLD ORIGIN ALTITUDE", "meters", 1000.0);
        let report = esp_weather::parse(
            "METAR TEST 081020Z 27020G30KT 4000 -RA BKN020 10/05 Q1000",
            "TEST",
        )
        .unwrap();
        apply(&mut variables, &report);
        assert_eq!(weather::precipitation(&mut variables), [0.3, 0.0]);
        let read = |variables: &mut Variables, name, unit| {
            variables
                .read(&Reference::new('A', name, Some(unit)))
                .unwrap()
                .number()
                .unwrap()
        };
        assert_eq!(read(&mut variables, "AMBIENT PRECIP STATE", "enum"), 1.0);
        assert!(
            (read(
                &mut variables,
                "AMBIENT PRECIP RATE",
                "millimeters per hour"
            ) - 7.5)
                .abs()
                < 1e-9
        );
        assert!(read(&mut variables, "OPENESP TURBULENCE", "number") > 0.3);
        assert_eq!(read(&mut variables, "AMBIENT DEW POINT", "celsius"), 5.0);
        let wind = weather::wind(&mut variables).unwrap();
        assert!((wind.y - 20.0 * 1852.0 / 3600.0).abs() < 1e-6);
        let atmosphere = weather::conditions(&mut variables)
            .unwrap()
            .at(1000.0)
            .unwrap();
        assert!((atmosphere.temperature - 283.15).abs() < 0.1);
        let visibility = variables
            .read(&Reference::new('A', "AMBIENT VISIBILITY", Some("meters")))
            .unwrap()
            .number()
            .unwrap();
        assert_eq!(visibility, 4000.0);
        assert_eq!(
            variables
                .read(&Reference::new('A', "OPENESP WIND GUST", Some("knots")))
                .unwrap()
                .number()
                .unwrap(),
            30.0
        );
        assert_eq!(
            variables
                .read(&Reference::new('A', "OPENESP CLOUD BASE:1", Some("meters")))
                .unwrap()
                .number()
                .unwrap(),
            1609.6
        );
        let clear = esp_weather::parse("TEST 081030Z 00000KT CAVOK 12/05 Q1000", "TEST").unwrap();
        apply(&mut variables, &clear);
        assert_eq!(weather::precipitation(&mut variables), [0.0, 0.0]);
        assert_eq!(
            variables
                .read(&Reference::new('A', "OPENESP WIND GUST", Some("knots")))
                .unwrap()
                .number()
                .unwrap(),
            0.0
        );
        assert!(
            render_state(&mut variables, &esp_weather::CloudDrift::default())
                .clouds
                .iter()
                .all(Option::is_none)
        );
    }

    #[test]
    fn weather_presets_apply_deterministically() {
        for (preset, visibility, rain, snow) in [
            (esp_weather::preset::Preset::Clear, 50_000.0, 0.0, 0.0),
            (esp_weather::preset::Preset::Rain, 6_000.0, 0.65, 0.0),
            (esp_weather::preset::Preset::Storm, 4_000.0, 0.9, 0.0),
            (esp_weather::preset::Preset::Fog, 350.0, 0.0, 0.0),
            (esp_weather::preset::Preset::Snow, 2_500.0, 0.0, 0.7),
        ] {
            let mut variables = Variables::default();
            variables.set_number("WORLD ORIGIN ALTITUDE", "meters", 446.0);
            apply(&mut variables, &preset.observation());
            let read = |variables: &mut Variables, name, unit| {
                variables
                    .read(&Reference::new('A', name, Some(unit)))
                    .unwrap()
                    .number()
                    .unwrap()
            };
            assert_eq!(
                read(&mut variables, "AMBIENT VISIBILITY", "meters"),
                visibility
            );
            assert_eq!(weather::precipitation(&mut variables), [rain, snow]);
            println!(
                "weather preset {} vis_m={:.0} rain={:.2} snow={:.2} wind_kt={:.0} cloud1_base_m={:.0} cover={:.2} convective={:.0} fog={:.0}",
                preset.name(),
                read(&mut variables, "AMBIENT VISIBILITY", "meters"),
                rain,
                snow,
                read(&mut variables, "AMBIENT WIND VELOCITY", "knots"),
                read(&mut variables, "OPENESP CLOUD BASE:1", "meters"),
                read(&mut variables, "OPENESP CLOUD COVER:1", "number"),
                read(&mut variables, "OPENESP CLOUD CONVECTIVE:1", "number"),
                read(&mut variables, "OPENESP FOG", "number"),
            );
            if preset == esp_weather::preset::Preset::Storm {
                assert_eq!(
                    read(&mut variables, "OPENESP CLOUD CONVECTIVE:1", "number"),
                    1.0
                );
                assert_eq!(
                    read(&mut variables, "OPENESP CLOUD BASE:1", "meters"),
                    446.0 + 700.0
                );
            }
            if preset == esp_weather::preset::Preset::Fog {
                assert_eq!(read(&mut variables, "OPENESP FOG", "number"), 1.0);
            }
        }
    }
}
