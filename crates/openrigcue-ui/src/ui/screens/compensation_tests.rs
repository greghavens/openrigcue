//! Tests of Hardware → Motion Compensation: the rows and their rules, every stored value, calibration, the VR
//! status and set-up, the OpenVR settings dialog and the shortcut actions.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::{Backend, Method};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Theme};

const KEY: &str = "Motion Compensation";

fn screen(backend: &std::sync::Arc<FakeBackend>) -> MyApp {
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Compensation);
    drop(app.take_threads());
    app
}

fn set_model(backend: &FakeBackend, app: &mut MyApp, model: &str) {
    backend.docs.lock().unwrap()["settings"]["motion"]["model"] = json!(model);
    app.refresh_docs();
}

fn posts(backend: &FakeBackend) -> Vec<String> {
    backend.calls.lock().unwrap().iter().filter(|(m, _, _)| *m == Method::Post).map(|(_, p, _)| p.clone()).collect()
}

fn status() -> Value {
    json!({
        "rig_pose": {"writing": true, "running": true, "rate_hz": 90.0, "path": "/run/pose", "published": {"enabled": true, "age_ms": 3.0, "values": {"sway": 0.1, "surge": 0, "heave": 0, "yaw": 0, "roll": 0, "pitch": 0}, "rates": null}},
        "consumer": {"kind": "openvr", "pid": 42, "live": true},
        "steamvr_driver": {"state": "loaded"},
        "imu": {"connection": "Connected", "port": "/dev/ttyUSB0", "angles": [1.0, 2.0, 3.0], "rates": [0.1, 0.2, 0.3], "age_ms": 5.0},
        "motion_sensor": {"pitch": {"value": 1.23456}, "roll": {"value": 2}, "yaw": {"value": 0}, "heave": {"value": 0}, "sway": {"value": 0}, "surge": {"value": 0}},
        "settings": {"cor_forward_mm": 100.0, "cor_down_mm": null, "cor_right_mm": 0.0, "srs_export": true}
    })
}

#[test]
fn the_groups_rows_and_tools_follow_the_design_in_every_theme() {
    let backend = FakeBackend::new();
    let mut app = screen(&backend);
    for theme in Theme::ALL {
        app.ui.theme = theme;
        let html = main(&app);
        for group in ["Sensor", "Settings", "VR status"] {
            assert!(html.contains(&format!("data-name=\"{group}\"")), "{group}");
        }
        assert!(html.contains("data-arg=\"Motion Compensation:sensor_type\""));
        assert!(html.contains("Motion Compensation:vr-setup:") && html.contains("Motion Compensation:calibrate-all:"));
        assert!(html.contains(
            "<a class=\"button\" href=\"https://openrigcue.com/support/vr-overview/\" target=\"_blank\" rel=\"noopener\">Setup guide ↗</a>"
        ));
        assert!(html.contains("Motion Compensation:@header:0"), "Actions → Shortcuts");
    }
    app.ui.theme = Theme::Redline;
    assert!(main(&app).contains("SENSOR"));
    dispatch(&mut app, "action", &format!("{KEY}:@header:0"), "").unwrap();
    let Some(crate::ui::dialogs::Dialog::Shortcut(editor)) = &app.ui.dialog else { panic!("shortcut editor") };
    assert!(editor.actions.iter().any(|(key, _)| key == "motion_compensation_all_calibrate"));
    assert!(editor.actions.iter().any(|(key, _)| key == "motion_compensation_heave_switch"));
    drop(app.take_threads());
}

#[test]
fn every_row_stores_its_setting() {
    let backend = FakeBackend::new();
    let mut app = screen(&backend);
    set_model(&backend, &mut app, "H6");
    backend.calls.lock().unwrap().clear();
    for (control, value) in [
        ("pitch", "0"),
        ("roll_reverse", "1"),
        ("sway_factor", "40"),
        ("pitch_factor", "70"),
        ("surge_horizontal_factor", "30"),
        ("surge_horizontal_reverse", "1"),
        ("height", "900"),
        ("swap", "1"),
        ("installation_mode", "1"),
        ("actuator_distance_left_right", "600"),
        ("actuator_distance_front_back", "800"),
        ("vertical_actuators_stroke", "150"),
        ("surge_stroke", "100"),
        ("sensor_type", "0"),
    ] {
        dispatch(&mut app, "set", &format!("{KEY}:{control}"), value).unwrap();
    }
    let patches = backend.patches("settings");
    assert!(patches.iter().any(|p| p["compensation"]["pitch"]["enabled"] == json!(false)));
    assert!(patches.iter().any(|p| p["compensation"]["roll"]["reverse"] == json!(true)));
    let stored = |key: &str| backend.native_setting("MOTION_COMPENSATION", key).unwrap();
    for (key, expected) in [
        ("sway_factor", 40.0),
        ("pitch_factor", 70.0),
        ("surge_horizontal_factor", 30.0),
        ("height", 900.0),
        ("mm_distance_left_right", 600.0),
        ("mm_distance_front_back", 800.0),
        ("vertical_actuators_stroke", 150.0),
        ("surge_horizontal_stroke", 100.0),
    ] {
        assert_eq!(
            crate::backend::python_float(&crate::backend::native_json(&stored(key)).unwrap()).unwrap(),
            expected,
            "{key}"
        );
    }
    assert!(stored("surge_horizontal_reverse").is_truthy());
    assert!(stored("swap_roll_pitch").is_truthy());
    assert_eq!(stored("installation"), LegacyValue::Str("V".into()));
    assert_eq!(stored("type"), LegacyValue::Str("W".into()));
    drop(app.take_threads());
}

#[test]
fn calibration_asks_then_calibrates_one_or_all_axes() {
    let backend = FakeBackend::new();
    let mut app = screen(&backend);
    backend.docs.lock().unwrap()["settings"]["compensation"]["sensor"] = json!("witmotion");
    app.refresh_docs();
    dispatch(&mut app, "action", &format!("{KEY}:pitch:0"), "").unwrap();
    assert!(crate::ui::render(&app, Region::Dialog).contains("Calibrate Pitch"));
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(posts(&backend), ["compensation/actions/pitch_calibrate"]);
    dispatch(&mut app, "action", &format!("{KEY}:calibrate-all:"), "").unwrap();
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(
        posts(&backend),
        [
            "compensation/actions/yaw_calibrate",
            "compensation/actions/roll_calibrate",
            "compensation/actions/pitch_calibrate"
        ]
    );
    // A failure is reported.
    backend.docs.lock().unwrap()["mc_calibration_failure"] = json!("roll");
    dispatch(&mut app, "action", &format!("{KEY}:roll:0"), "").unwrap();
    assert!(dispatch(&mut app, "dialog-ok", "", "").is_err());
    assert!(crate::app::tests::alert_text(&app).unwrap().contains("fixture calibration failure"));
    drop(app.take_threads());
}

#[test]
fn the_vr_status_shows_live_readings_and_runs_the_component_setup() {
    let backend = FakeBackend::new();
    backend.docs.lock().unwrap()["compensation_sequence"] = json!([status()]);
    backend.docs.lock().unwrap()["compensation/setup"] = json!({
        "steamvr_runtime": "/steam",
        "openxr": {"status": "Setup failed: no runtime", "registered": false, "action": "Install"},
        "steamvr": {"status": "Installed", "registered": true}
    });
    let mut app = screen(&backend);
    rules(&mut app).unwrap();
    let html = main(&app);
    assert!(html.contains("Writing; 90.0 Hz; /run/pose; enabled; sample 3.0 ms old"));
    assert!(html.contains("openvr; PID 42; Live") && html.contains("state: loaded"));
    assert!(html.contains("Connected /dev/ttyUSB0; X: 1.0000"));
    assert!(html.contains("Pitch 1.2346") && html.contains("Roll 2"));
    assert!(html.contains("Setup failed: no runtime") && html.contains(">Installed<"));
    // Install runs on its own thread; the button is busy meanwhile.
    dispatch(&mut app, "action", &format!("{KEY}:install.openxr:"), "").unwrap();
    assert!(main(&app).contains("aria-busy=\"true\""));
    assert_eq!(app.take_threads().len(), 1);
    finish_operation(&mut app, "openxr", Ok(json!({"openxr": {"status": "Installed", "registered": true}})));
    let html = main(&app);
    assert!(!html.contains(":install.openxr:") && html.contains(":uninstall.openxr:"));
    finish_operation(&mut app, "openxr", Err(crate::backend::Failure { status: 500, detail: "no permission".into() }));
    assert!(crate::app::tests::alert_text(&app).unwrap().contains("no permission"));
    dispatch(&mut app, "action", &format!("{KEY}:uninstall.steamvr_compensation:"), "").unwrap();
    assert_eq!(app.take_threads().len(), 1);
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "action", &format!("{KEY}:recenter:"), "").unwrap();
    assert_eq!(posts(&backend), ["compensation/actions/recenter"]);
    dispatch(&mut app, "action", &format!("{KEY}:check:"), "").unwrap();
    assert!(backend.calls.lock().unwrap().iter().any(|(m, p, _)| *m == Method::Get && p == "compensation/setup"));
    drop(app.take_threads());
}

// ---- The rows, their rules and their values ---------------------------------------------------------------

// ---- The shortcut actions and the main loop ---------------------------------------------------------------

// ---- The VR status, the component set-up and the OpenVR setup dialog --------------------------------------
