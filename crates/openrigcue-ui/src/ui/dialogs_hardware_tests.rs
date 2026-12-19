//! Tests of the Hardware → Hardware device dialogs and the device tests they run: the Thanos / PT-ACTUATOR
//! controller dialog with its Thanos4U settings and maximum-angle calculator, the PTA Motion System
//! destinations, the Axis Assignment, the speaker matrix, the output tests, the sound device choice, the manual
//! motion ports and the main loop's Hardware rules.

use std::sync::Arc;

use serde_json::{json, Value};

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::screens::hardware as screen;
use crate::ui::{dispatch, navigate, Region, Screen};

// ---- Fixtures -------------------------------------------------------------------------------------------------

/// The Hardware screen, with the calls of the start-up left out of the record.
fn hardware(backend: &Arc<FakeBackend>) -> MyApp {
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Hardware);
    drop(app.take_threads());
    backend.calls.lock().unwrap().clear();
    app
}

fn dialog_html(app: &MyApp) -> String {
    crate::ui::render(app, Region::Dialog)
}

fn set(backend: &FakeBackend, path: &[&str], value: Value) {
    crate::backend::set_at(&mut backend.docs.lock().unwrap(), path, value);
}

/// The THANOS model with the most actuators.
fn thanos_model() -> &'static crate::catalog::ModelFlags {
    crate::catalog::models().iter().filter(|m| m.manufacturer == "THANOS").max_by_key(|m| m.port_mapping.len()).unwrap()
}

/// A connected Thanos controller with its configuration (strokes of 15 cm), a distance of 558 mm and a stroke
/// of 150 mm, and Reverse on port 5 in the THANOS settings only.
fn thanos_backend(controller: &str) -> Arc<FakeBackend> {
    let backend = FakeBackend::new();
    {
        let mut docs = backend.docs.lock().unwrap();
        docs["status"]["motion"]["link"] = json!({"status": "Connected", "ports": {"1": "/dev/ttyUSB0"}});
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
        for section in ["thanos", "pt_actuator"] {
            for port in 5..9 {
                docs["settings"][section][format!("reverse_controller_port_{port}")] =
                    json!(section == "thanos" && port == 5);
            }
            docs["settings"][section]["actuator_lateral_distance"] = json!(558.0);
            docs["settings"][section]["actuator_vertical_stroke"] = json!(150.0);
        }
    }
    backend
}

fn with_model(backend: &Arc<FakeBackend>, model: &str) -> MyApp {
    let mut app = hardware(backend);
    screen::choose_model(&mut app, model).unwrap();
    drop(app.take_threads());
    app
}

/// Controller Settings on the Motion model row.
fn open_controller(app: &mut MyApp) -> Result<(), String> {
    dispatch(app, "action", "Hardware:motion_model:2", "")
}

fn thanos(app: &MyApp) -> Thanos {
    match device(app) {
        Some(Device::Thanos(d)) => (**d).clone(),
        other => panic!("the controller dialog, not {other:?}"),
    }
}

// ---- The Thanos / PT-ACTUATOR controller dialog -------------------------------------------------------------

// ---- The maximum-angle calculator ----

#[test]
fn thanos_calculator_recommends_from_the_stored_distance_and_stroke() {
    let backend = thanos_backend("");
    let mut app = with_model(&backend, &thanos_model().name);
    open_controller(&mut app).unwrap();
    // 558 / 150 × 10 = 37°; 350 × 558 / 150 = 1302, times 10 for this controller.
    let d = thanos(&app);
    assert_eq!((d.lateral.as_str(), d.vertical.as_str(), d.max_angle, d.spike), ("558", "150", 37, 13020));
    let html = dialog_html(&app);
    assert!(html.contains("id=\"thanos-max-angle\">37<") && html.contains("id=\"thanos-spike\">13020<"));
    assert_eq!(slider_text(127, 1, 254), "49% 127");
    drop(app.take_threads());
}

// ---- Apply to all games / vehicles ----

// ---- OK ----

// ---- The Thanos4U settings ----

// ---- The PTA Motion System destinations ---------------------------------------------------------------------

// ---- Axis Assignment ----------------------------------------------------------------------------------------

// ---- The speaker matrix -------------------------------------------------------------------------------------

// ---- The output tests ---------------------------------------------------------------------------------------

fn start(app: &mut MyApp, action: &str) -> Result<(), String> {
    dispatch(app, "action", action, "")?;
    dispatch(app, "dialog-button", "start", "")
}

fn thread_names(app: &mut MyApp) -> Vec<&'static str> {
    app.take_threads().iter().map(|thread| thread.name).collect()
}

/// The iFlag, HapticR (enabled) and SIM3D (a four-port model) connected, so that their tests can run.
fn connect_test_devices(backend: &Arc<FakeBackend>) {
    set(backend, &["settings", "app", "enable_hapticr"], json!(true));
    set(backend, &["settings", "sim3d", "model"], json!("4 Ports"));
    for device in ["iflag", "hapticr", "sim3d"] {
        set(backend, &["status", "accessories", device], json!("Connected"));
    }
}

#[test]
fn device_tests_start_their_outputs_and_one_timer() {
    let backend = FakeBackend::new();
    connect_test_devices(&backend);
    let mut app = hardware(&backend);
    start(&mut app, "Hardware:wind_type:0").unwrap();
    assert_eq!(thread_names(&mut app), ["hardware_test"]);
    assert_eq!(app.ui.devices.hardware.test.as_ref().unwrap().target, Test::Wind);
    dispatch(&mut app, "dialog-button", "stop", "").unwrap();
    start(&mut app, "Hardware:iflag_test:").unwrap();
    assert_eq!(thread_names(&mut app), ["hardware_test"]);
    assert!(backend.patches("controls").contains(&json!({"tests": {"iflag_test": true}})));
    assert!(dialog_html(&app).contains("Testing…"));
}

// ---- The sound device ---------------------------------------------------------------------------------------

// ---- The main loop's test rules -----------------------------------------------------------------------------

// ---- HapticR group, manual motion ports -----------------------------------------------------------------------

// ---- Every text of the device dialogs ---------------------------------------------------------------------------
