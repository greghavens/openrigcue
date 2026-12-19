//! Tests of the profile-load write-back: each row stores its value the way its control holds it, in order, a
//! required value that cannot be used stops the rows after it, HapticR's tables are emptied by an unusable
//! value, the STR-SCN6150 platforms take their fixed values, the axis types and the driving style follow the
//! profile, and the LED segments at start.

use std::sync::Arc;

use serde_json::{json, Value};

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;

fn app_for(backend: &Arc<FakeBackend>, game: &str) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!(game);
    let mut app = loaded(backend.clone());
    drop(app.take_threads());
    app
}

fn tune(backend: &FakeBackend, path: &[&str]) -> Value {
    let docs = backend.docs.lock().unwrap();
    path.iter().fold(docs["tune"].clone(), |value, key| value[*key].clone())
}

/// Sets tune values, then loads the profile again.
fn load(app: &mut MyApp, backend: &FakeBackend, values: &[(&[&str], Value)]) -> Result<(), String> {
    {
        let mut docs = backend.docs.lock().unwrap();
        for (path, value) in values {
            crate::backend::set_at(&mut docs["tune"], path, value.clone());
        }
    }
    app.refresh_docs();
    let result = profile_load(app);
    drop(app.take_threads());
    result
}

#[test]
fn sliders_round_to_their_step_and_keep_within_their_range() {
    let backend = FakeBackend::new();
    let mut app = app_for(&backend, "acc");
    load(
        &mut app,
        &backend,
        &[
            (&["motion_effects", "pitch"], json!(7.6)),
            (&["motion_effects", "heave"], json!(25)),
            (&["motion_max_power"], json!(-3)),
            (&["motion_boost_factor"], json!(0)),
            (&["motion_effect_smoothing_factor", "sway"], json!(42.5)),
            (&["motion_main_actuators_surge"], json!(130)),
            (&["shaker_effects", "engine"], json!(12.5)),
            (&["shaker_volume", "fl"], json!(21)),
            (&["rumble_effects", "throttle_engine"], json!(9.7)),
            (&["rumble_effects", "rpm_start_fading"], json!("70.6")),
            (&["rumble_effects", "rpm_stop_fading"], json!(60.9)),
            (&["rumble_effects", "wheel_slip_min_activation"], json!(33.8)),
            (&["belt_surge"], json!(0)),
            (&["belt_heave_smoothing"], json!(101)),
            (&["gear_shift_perc"], json!(150)),
            (&["gear_shift_dim_perc"], json!(-1)),
            (&["speed_factor"], json!(0)),
            (&["power_wind_min_speed_perc"], json!(70)),
            (&["power_wind_max_speed_perc"], json!(40)),
        ],
    )
    .unwrap();
    for (path, expected) in [
        (&["motion_effects", "pitch"][..], json!(8)),
        (&["motion_effects", "heave"], json!(20)),
        (&["motion_max_power"], json!(0)),
        (&["motion_boost_factor"], json!(1)),
        (&["motion_effect_smoothing_factor", "sway"], json!(42)),
        (&["motion_main_actuators_surge"], json!(100)),
        (&["shaker_effects", "engine"], json!(12)),
        (&["shaker_volume", "fl"], json!(20)),
        (&["rumble_effects", "throttle_engine"], json!(10)),
        // The fade start is read as a number and truncated, the stop truncated; then ordered.
        (&["rumble_effects", "rpm_start_fading"], json!(60)),
        (&["rumble_effects", "rpm_stop_fading"], json!(70)),
        (&["rumble_effects", "wheel_slip_min_activation"], json!(33)),
        (&["belt_surge"], json!(1)),
        (&["belt_heave_smoothing"], json!(100)),
        (&["gear_shift_perc"], json!(100)),
        (&["gear_shift_dim_perc"], json!(0)),
        (&["speed_factor"], json!(1)),
        (&["power_wind_min_speed_perc"], json!(40)),
        (&["power_wind_max_speed_perc"], json!(70)),
    ] {
        assert_eq!(tune(&backend, path), expected, "{path:?}");
    }
}

#[test]
fn one_fan_switches_wind_curving_off_and_missing_wind_values_take_their_defaults() {
    let backend = FakeBackend::new();
    let mut app = app_for(&backend, "acc");
    backend.docs.lock().unwrap()["settings"]["wind"]["fan_count"] = json!("1");
    {
        let mut docs = backend.docs.lock().unwrap();
        let tune = docs["tune"].as_object_mut().unwrap();
        tune.remove("enable_ejection_seat");
        tune.remove("power_center_wind_max_speed_perc");
    }
    load(&mut app, &backend, &[(&["wind_curving"], json!(true)), (&["curving_effect"], json!(6))]).unwrap();
    assert_eq!(tune(&backend, &["wind_curving"]), json!(0));
    assert_eq!(tune(&backend, &["curving_effect"]), json!(1));
    assert_eq!(tune(&backend, &["enable_ejection_seat"]), json!(0));
    assert_eq!(tune(&backend, &["power_center_wind_min_speed_perc"]), json!(0));
    assert_eq!(tune(&backend, &["power_center_wind_max_speed_perc"]), json!(100));
}
