use super::*;

/// Every factory tune converts to the typed schema; spot values are pinned.
#[test]
fn factory_tunes_match_master_config() {
    let factory = FactoryTunes::builtin();
    assert_eq!(factory.games().count(), 126);
    assert!(factory.get("condor3").is_some(), "in master_config, not in the catalog");
    let ac = factory.get("ac").unwrap();
    assert_eq!(ac.gear_shift_perc, 90.0);
    assert_eq!(ac.default_max_speed_kmh, 150.0);
    assert_eq!(ac.motion_boost_factor, 5.0);
    assert_eq!(ac.gear_smoothing_factor, 95.0);
    assert_eq!(ac.wind_type, WindType::Fan);
    assert_eq!(ac.shaker_engine_type, "E");
    assert_eq!(ac.intellitune_motion_preference.as_deref(), Some(""));
    assert_eq!(ac.max_telemetry_vars.yaw, 1800.0);
    assert_eq!(ac.max_telemetry_vars.surge_acceleration, 18.0);
    assert_eq!(ac.max_telemetry_vars.pitch_rate, None);
    assert_eq!(ac.motion_effects.sway, 15.0);
    assert_eq!(ac.motion_effects.engine, 1.0);
    assert!(!ac.motion_switch.engine);
    assert_eq!(ac.shaker_volume.sub, 6.0);
    assert_eq!(ac.shaker_effects.road_bump, 6.0);
    assert_eq!(ac.shaker_cutoff.engine_fadeoff_start, 95.0);
    assert_eq!(ac.shaker_resonance.engine, 35.0);
    assert_eq!(ac.rumble_effects.rpm_start_fading, 70.0);
    assert_eq!(ac.haptic_effects.rpm_start_fading, 94.0);
    assert!(ac.vehicles.is_empty());

    let il2 = factory.get("il2").unwrap();
    assert_eq!(il2.motion_effects.pitch_type, Some(AxisSource::Angle));
    assert_eq!(il2.max_telemetry_vars.roll_rate, Some(60.0));

    let api = factory.get("api").unwrap();
    let vehicles: Vec<&str> = api.vehicles.keys().map(String::as_str).collect();
    assert_eq!(vehicles, ["Epic Roller Coasters", "Flashout 3", "Fly Dangerous", "Torque Drift"]);

    let redrover = factory.get("redrover").unwrap();
    assert_eq!(redrover.game.as_deref(), Some("redrover"));
    assert_eq!(redrover.vehicle, Some(ExportedVehicle::Game(0)));
    assert_eq!(redrover.srs_version.as_deref(), Some("2.13.0.0"));
    assert!(redrover.shaker_pitchshift.is_some());
}

/// The typed tune writes back the same profile dict (numbers compare numerically).
#[test]
fn tune_json_round_trip() {
    for (game, tune) in FactoryTunes::builtin().games() {
        let json = tune.to_json();
        let back = Tune::from_legacy(&json.into()).unwrap();
        assert_eq!(&back, tune, "{game}");
    }
}
