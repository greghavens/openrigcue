//! Tests of Hardware → Hardware: its groups and rows, every value it stores, the rules by device, model and
//! game, the device tests, the motion and belt tests, the controller dialogs and the main loop's work.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::{Backend, Method};
use crate::host::UiApp;
use crate::ui::dialogs_hardware::{self as dh, Device};
use crate::ui::{dispatch, navigate, Theme};

fn hardware(backend: &std::sync::Arc<FakeBackend>) -> MyApp {
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Hardware);
    drop(app.take_threads());
    app
}

/// A settings group (by its title) of the screen.
fn group(app: &mut MyApp, title: &str) -> String {
    let index = spec::hardware_page().sections.iter().position(|s| s.title == title).unwrap();
    components::group_markup(&main(app), index)
}

fn native(backend: &FakeBackend, section: &str, key: &str) -> LegacyValue {
    backend.native_setting(section, key).unwrap()
}

fn tune(backend: &FakeBackend, path: &[&str]) -> serde_json::Value {
    let docs = backend.docs.lock().unwrap();
    path.iter().fold(docs["tune"].clone(), |value, key| value[*key].clone())
}

fn control(backend: &FakeBackend, path: &[&str]) -> serde_json::Value {
    let docs = backend.docs.lock().unwrap();
    path.iter().fold(docs["status"]["controls"].clone(), |value, key| value[*key].clone())
}

fn called(backend: &FakeBackend, method: Method, path: &str) -> Vec<Option<serde_json::Value>> {
    backend
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| *m == method && p == path)
        .map(|(.., b)| b.clone())
        .collect()
}

fn option_index(html: &str, id: &str, shown: &str) -> String {
    let start = html.find(&format!("id=\"{id}\"")).unwrap_or_else(|| panic!("{id} in {html}"));
    let select = &html[start..html[start..].find("</select>").unwrap() + start];
    let at = select.find(&format!(">{shown}</option>")).unwrap_or_else(|| panic!("{shown} in {select}"));
    let value = select[..at].rsplit("value=\"").next().unwrap();
    value.split('"').next().unwrap().to_owned()
}

#[test]
fn every_group_is_offered_with_hapticr_only_when_enabled() {
    let backend = FakeBackend::new();
    let mut app = hardware(&backend);
    let html = main(&app);
    for title in ["Intellibox", "Shakers", "Motion", "Motion Compensation (WITMotion)", "Belt", "SIM3D", "HUD", "IFlag"]
    {
        assert!(html.contains(&format!("data-name=\"{title}\"")), "{title}");
    }
    assert!(!html.contains("data-name=\"HapticR\""));
    backend.docs.lock().unwrap()["settings"]["app"]["enable_hapticr"] = json!(true);
    app.refresh_docs();
    assert!(main(&app).contains("data-name=\"HapticR\""));
    // Each theme draws the screen with its own heading text.
    for theme in Theme::ALL {
        app.ui.theme = theme;
        let html = main(&app);
        assert!(html.contains("data-arg=\"Hardware:auto_search_INTELLIBOX\""), "{theme:?}");
        let title = if theme.capitals() { "INTELLIBOX" } else { "Intellibox" };
        assert!(html.contains(&format!("<h2>{title}</h2>")), "{theme:?}");
    }
    // Com Port rows name Windows ports: they are offered only where this program runs on Windows.
    assert_eq!(html.contains("Hardware:com_port_INTELLIBOX"), cfg!(windows));
    drop(app.take_threads());
}

#[test]
fn shakers_store_the_device_layout_and_volumes() {
    let backend = FakeBackend::new();
    let mut app = hardware(&backend);
    let html = group(&mut app, "Shakers");
    // Without a sound device the layout and the speakers are disabled.
    assert!(html.contains("data-arg=\"Hardware:shakers_profile:0\" disabled"));
    assert!(html.contains("data-arg=\"Hardware:fl:0\" disabled"));
    assert!(html.contains(">USB Sound Device</option>"), "device names are shown as named");
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "set", "Hardware:soundcard", &option_index(&html, "c-hardware-soundcard", "USB Sound Device"))
        .unwrap();
    assert_eq!(native(&backend, "SHAKEBOX", "soundcard"), LegacyValue::Str("USB Sound Device".into()));
    assert!(!called(&backend, Method::Put, "shakers/soundcard").is_empty(), "the device is opened");
    dispatch(&mut app, "set", "Hardware:sub", "12").unwrap();
    assert_eq!(tune(&backend, &["shaker_volume", "sub"]), json!(12));
    // The layout: stored, its effects loaded and the surround checked again.
    let html = main(&app);
    let layouts: Vec<String> = layouts(&app).into_iter().map(|c| c.label).collect();
    let other = layouts.iter().find(|name| **name != setting_text(&app, "SHAKEBOX", "profile")).unwrap().clone();
    backend.calls.lock().unwrap().clear();
    let index = layouts.iter().position(|name| *name == other).unwrap();
    assert!(html.contains("c-hardware-shakers_profile"));
    dispatch(&mut app, "set", "Hardware:shakers_profile", &index.to_string()).unwrap();
    assert_eq!(native(&backend, "SHAKEBOX", "profile"), LegacyValue::Str(other));
    assert!(!called(&backend, Method::Post, "shakers/effects/reload").is_empty());
    assert!(!called(&backend, Method::Post, "shakers/surround-recheck").is_empty());
    // The speaker test plays the speaker's sound.
    dispatch(&mut app, "action", "Hardware:fl:0", "").unwrap();
    dispatch(&mut app, "dialog-button", "start", "").unwrap();
    assert!(!called(&backend, Method::Post, "shakers/speakers/FL/test").is_empty());
    dispatch(&mut app, "set", "Hardware:use_srs_sounds", "1").unwrap();
    assert!(backend.patches("settings").iter().any(|p| p["shakers"]["use_srs_sounds"] == json!(true)));
    // The SRS installer import.
    dispatch(&mut app, "action", "Hardware:srs_import:", "").unwrap();
    assert!(crate::app::tests::alert_text(&app).unwrap().contains("Enter the path"));
    dispatch(&mut app, "set", "Hardware:srs_path", "/data/SRS").unwrap();
    dispatch(&mut app, "action", "Hardware:srs_import:", "").unwrap();
    assert_eq!(called(&backend, Method::Post, "srs-import"), vec![Some(json!({"path": "/data/SRS"}))]);
    drop(app.take_threads());
}

#[test]
fn motion_model_rules_and_cross_screen_writes() {
    let backend = FakeBackend::new();
    let mut app = hardware(&backend);
    let html = group(&mut app, "Motion");
    assert!(html.contains("Hardware:motion_manufacturer\"") && html.contains("Hardware:motion_model\""));
    // A manufacturer brings its refresh rate and its first model.
    let manufacturer = crate::catalog::manufacturers().into_iter().find(|m| m.name == "PROSIMU").unwrap();
    let index = crate::catalog::manufacturers().iter().position(|m| m.name == "PROSIMU").unwrap();
    dispatch(&mut app, "set", "Hardware:motion_manufacturer", &index.to_string()).unwrap();
    assert_eq!(
        native(&backend, "MOTIONBOX", "refresh_rate"),
        LegacyValue::Int(i64::from(manufacturer.default_refresh_rate))
    );
    let first = crate::catalog::models().iter().find(|m| m.manufacturer == "PROSIMU").unwrap();
    assert_eq!(native(&backend, "MOTIONBOX", "model"), LegacyValue::Str(first.name.clone()));
    // A model without "2 TL" zeroes and turns off the front traction loss.
    app.set_tune_native_checked(&["min_traction_loss_front_activation"], &LegacyValue::Int(30)).unwrap();
    let model = crate::catalog::models().iter().find(|m| !m.name.contains("2 TL") && m.name != "None").unwrap();
    let models: Vec<String> = models_of(&app, &model.manufacturer).iter().map(|m| m.name.clone()).collect();
    choose_model(&mut app, &model.name).unwrap();
    assert_eq!(tune(&backend, &["min_traction_loss_front_activation"]), json!(0));
    assert_eq!(tune(&backend, &["motion_switch", "traction_loss_front"]), json!(false));
    assert!(models.contains(&model.name));
    if let Some(two) = crate::catalog::models().iter().find(|m| m.name.contains("2 TL")) {
        choose_model(&mut app, &two.name).unwrap();
        assert_eq!(tune(&backend, &["motion_switch", "traction_loss_front"]), json!(true));
        assert!(group(&mut app, "Motion").contains("Hardware:traction_loss_front\""));
    }
    // A model without IntelliComp keeps the compensation sensor at WITMotion.
    app.set_setting_native_checked("MOTION_COMPENSATION", "type", &LegacyValue::Str("V".into())).unwrap();
    let plain = crate::catalog::models().iter().find(|m| !m.enable_intellicomp && m.name != "None").unwrap();
    choose_model(&mut app, &plain.name).unwrap();
    assert_eq!(native(&backend, "MOTION_COMPENSATION", "type"), LegacyValue::Str("W".into()));
    // Switch rows.
    dispatch(&mut app, "set", "Hardware:auto_smoothing_low_speed", "1").unwrap();
    assert_eq!(native(&backend, "MOTIONBOX", "auto_smoothing_low_speed"), LegacyValue::Int(1));
    drop(app.take_threads());
}

#[test]
fn the_motion_test_runs_only_while_allowed() {
    let backend = FakeBackend::new();
    let mut app = hardware(&backend);
    let model = crate::catalog::models().iter().find(|m| m.name != "None").unwrap();
    choose_model(&mut app, &model.name).unwrap();
    let html = group(&mut app, "Motion");
    assert!(html.contains("id=\"c-hardware-motion_test\"") && html.contains(">Start Test<"));
    assert!(html.contains("data-arg=\"Hardware:motion_test:\" disabled"), "not connected");
    backend.docs.lock().unwrap()["status"]["motion"]["link"]["status"] = json!("Connected");
    app.refresh_docs();
    dispatch(&mut app, "action", "Hardware:motion_test:", "").unwrap();
    assert_eq!(control(&backend, &["tests", "motion_test"]), json!(true));
    let html = main(&app);
    assert!(html.contains(">Stop Test<") && !html.contains("data-arg=\"Hardware:pitch\" data-output=\"c-hardware-pitch-out\" data-template=\"{}\" aria-describedby=\"c-hardware-pitch-hint\" disabled"));
    dispatch(&mut app, "set", "Hardware:pitch", "40").unwrap();
    assert_eq!(control(&backend, &["tests", "motion_sliders", "pitch"]), json!(40));
    // A running game stops the test: the sliders go back to 0.
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!("acc");
    app.refresh_docs();
    rules(&mut app).unwrap();
    assert_eq!(control(&backend, &["tests", "motion_test"]), json!(false));
    assert_eq!(control(&backend, &["tests", "motion_sliders", "pitch"]), json!(0));
    drop(app.take_threads());
}

fn thanos_backend(controller: &str) -> std::sync::Arc<FakeBackend> {
    let backend = FakeBackend::new();
    {
        let mut docs = backend.docs.lock().unwrap();
        docs["status"]["motion"]["link"] = json!({"status": "Connected", "ports": {"a": "/dev/ttyUSB0"}});
        let mut config = serde_json::Map::new();
        for port in 1..5 {
            config.insert(format!("stroke{port}"), json!(15));
            config.insert(format!("lead_screw{port}"), json!(2));
            config.insert(format!("inline{port}"), json!(1));
            config.insert(format!("ratio{port}"), json!(1));
        }
        for (key, value) in [
            ("park_position", 10),
            ("park_move_speed", 20),
            ("park_move_timeout", 5),
            ("6dof_start_pos", 127),
            ("start_move_step", 30),
            ("start_move_timeout", 5),
            ("spike_move_speed", 24),
            ("spike_fine_move_speed", 11),
            ("klm_mode", 1),
            ("estop_mode", 2),
            ("force_offline_mode", 2),
            ("filter_factor", 0),
            ("platform_check", 1),
        ] {
            config.insert(key.into(), json!(value));
        }
        docs["status"]["devices"]["thanos"] =
            json!({"controller": controller, "firmware": "3.1", "config": config, "config2": config});
    }
    backend
}

#[test]
fn the_thanos_dialog_keeps_pending_settings_until_ok() {
    let backend = thanos_backend("Thanos4U(S)");
    let mut app = hardware(&backend);
    let model = crate::catalog::models().iter().find(|m| m.manufacturer == "THANOS").unwrap();
    choose_model(&mut app, &model.name).unwrap();
    group(&mut app, "Motion");
    assert!(main(&app).contains("data-arg=\"Hardware:motion_model:2\""));
    dispatch(&mut app, "action", "Hardware:motion_model:2", "").unwrap();
    let html = crate::ui::render(&app, Region::Dialog);
    assert!(html.contains("Thanos - Thanos4U(S) - v3.1"), "the title names the controller and firmware");
    assert!(html.contains("Copy settings to all vertical actuators") && html.contains("Kill Motor Switch"));
    // The recommendation: 558 / 150 × 10 = 37°, 350 × 558 / 150 = 1302 (factor 1 for a Thanos4U).
    dispatch(&mut app, "dialog-field", "lateral", "558").unwrap();
    dispatch(&mut app, "dialog-field", "vertical", "150").unwrap();
    let Some(Device::Thanos(d)) = dh::device(&app).cloned() else { panic!("thanos dialog") };
    assert_eq!((d.max_angle, d.spike), (37, 1302));
    dispatch(&mut app, "dialog-field", "stroke:1", "200").unwrap();
    dispatch(&mut app, "dialog-field", "slider:park_position", "40").unwrap();
    dispatch(&mut app, "dialog-field", "mode:estop_mode", "0").unwrap();
    dispatch(&mut app, "dialog-field", "var:2:ratio", "2").unwrap();
    let Some(Device::Thanos(d)) = dh::device(&app).cloned() else { panic!() };
    assert!(d.pending.contains(&("stroke1".into(), 20)) && d.pending.contains(&("park_position".into(), 40)));
    assert!(d.pending2.contains(&("park_position".into(), 40)));
    assert!(d.pending.contains(&("estop_mode".into(), 1)) && d.pending.contains(&("ratio2".into(), 3)));
    // The calculator stores its values in PT-ACTUATOR.
    dispatch(&mut app, "dialog-field", "lateral", "600").unwrap();
    assert_eq!(native(&backend, "PT-ACTUATOR", "lateral_distance_actuators"), LegacyValue::Int(600));
    // Apply the max angle to every tune, after its confirmation.
    dispatch(&mut app, "dialog-button", "apply:angle", "").unwrap();
    assert!(crate::ui::render(&app, Region::Dialog).contains("Max Angle Confirmation"));
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(
        called(&backend, Method::Post, "tunes/apply-all"),
        vec![Some(json!({"field": "max_angle", "value": 40}))]
    );
    assert!(matches!(dh::device(&app), Some(Device::Thanos(_))), "back in the controller dialog");
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    let pending = called(&backend, Method::Put, "motion/thanos/pending");
    assert_eq!(pending[0].as_ref().unwrap()["replace"], json!(true));
    assert!(pending[0].as_ref().unwrap()["entries"].as_array().unwrap().contains(&json!(["stroke1", 20])));
    assert_eq!(
        pending.last().unwrap().as_ref().unwrap()["entries"],
        json!([["motor_number", model.motors as i64 - 4]])
    );
    assert!(app.ui.dialog.is_none());
    // The defaults: PT-Actuator strokes of 150 mm.
    dispatch(&mut app, "action", "Hardware:motion_model:2", "").unwrap();
    dispatch(&mut app, "dialog-button", "defaults:P", "").unwrap();
    let Some(Device::Thanos(d)) = dh::device(&app).cloned() else { panic!() };
    assert!(d.pending.contains(&("stroke1".into(), 15)) && d.pending.contains(&("start_move_step".into(), 5)));
    drop(app.take_threads());
}

#[test]
fn axis_assignment_sends_each_options_actuator() {
    let backend = FakeBackend::new();
    let model = crate::catalog::models().iter().find(|m| !m.assignment_options.is_empty()).unwrap();
    backend.docs.lock().unwrap()["status"]["motion"]["assignment"] = json!({"actuators": [
        {"key": 1, "axis": "1", "com_port": "/dev/ttyUSB0", "sn": "A1"},
        {"key": 2, "axis": "2", "com_port": "/dev/ttyUSB1", "sn": "B2"}
    ]});
    let mut app = hardware(&backend);
    choose_model(&mut app, &model.name).unwrap();
    dh::open_axis_assignment(&mut app).unwrap();
    let html = crate::ui::render(&app, Region::Dialog);
    assert!(html.contains("Actuator 1 - Axis 1 - /dev/ttyUSB0 - S/N A1"));
    dispatch(&mut app, "dialog-field", "axis:0", "2").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    let sent = called(&backend, Method::Post, "motion/axis-assignment");
    assert_eq!(sent[0].as_ref().unwrap()["assignment"]["0"], json!("2,B2"));
    drop(app.take_threads());
}

// ---- Fixtures of the tests below -----------------------------------------------------------------------------

// ---- Shakers: layouts, the sample switch and the SRS Installer row ----------------------------------------------

// ---- The groups and their rows -----------------------------------------------------------------------------------

// ---- The controller dialogs: VNM, Thanos reverse, DOF Reality, Yaw VR -------------------------------------------

// ---- The belt and motion test sliders and buttons ----------------------------------------------------------------

// ---- Device rows and the values they store -------------------------------------------------------------------------

#[test]
fn device_rows_store_their_settings() {
    let backend = FakeBackend::new();
    let mut app = hardware(&backend);
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "set", "Hardware:auto_search_BELT_TENSIONER", "0").unwrap();
    dispatch(&mut app, "set", "Hardware:com_port_BELT_TENSIONER", "3").unwrap();
    dispatch(&mut app, "set", "Hardware:com_port_BELT_TENSIONER", "0").unwrap();
    dispatch(&mut app, "set", "Hardware:nbr_fans", "1").unwrap();
    dispatch(&mut app, "set", "Hardware:iflag_orientation", "1").unwrap();
    dispatch(&mut app, "set", "Hardware:wind_type", "1").unwrap();
    assert_eq!(
        backend.patches("settings"),
        [
            json!({"belt": {"auto_search": false}}),
            json!({"belt": {"serial_port": "COM3"}}),
            json!({"belt": {"serial_port": ""}}),
            json!({"wind": {"fan_count": "2"}}),
            json!({"iflag": {"rotation_degrees": 270}}),
            json!({"wind": {"fan_kind": "B"}}),
        ]
    );
    drop(app.take_threads());
}

// ---- Start-up --------------------------------------------------------------------------------------------------------

// ---- The motion model and its ports ----------------------------------------------------------------------------------

// ---- The per-pass rules and the test buttons ---------------------------------------------------------------------------

// ---- The sound device list ----------------------------------------------------------------------------------------------

// ---- Number boxes and the measurement sweep ---------------------------------------------------------------
