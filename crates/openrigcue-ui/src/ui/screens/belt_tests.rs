//! Tests of Tuning → Belt: its writes, the calibration action and question, the calibration result, the hot
//! keys and the belt switch on a profile load.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::Method;
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Region};

fn belt(backend: &std::sync::Arc<FakeBackend>) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!("acc");
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Belt);
    app
}

fn stored(backend: &FakeBackend, key: &str) -> serde_json::Value {
    backend.docs.lock().unwrap()["tune"][key].clone()
}

fn header_index(text: &str) -> usize {
    page().header.iter().position(|b| matches!(b, Widget::Button { text: t, .. } if t == text)).unwrap()
}

#[test]
fn every_belt_value_is_stored_as_a_whole_number() {
    let backend = FakeBackend::new();
    let mut app = belt(&backend);
    let html = main(&app);
    for group in ["Surge", "Sway", "Heave"] {
        assert!(html.contains(&format!("data-name=\"{group}\"")), "{group}");
    }
    for (arg, value, key, expected) in [
        ("Belt:belt_surge_enabled", "1", "belt_surge_enabled", json!(1)),
        ("Belt:belt_surge_reverse", "0", "belt_surge_reverse", json!(0)),
        ("Belt:belt_surge", "12", "belt_surge", json!(12)),
        ("Belt:belt_surge_smoothing", "40", "belt_surge_smoothing", json!(40)),
        ("Belt:belt_sway_reverse", "1", "belt_sway_curving_reverse", json!(1)),
        ("Belt:belt_curving", "9", "belt_sway_curving_factor", json!(9)),
        ("Belt:belt_heave", "3", "belt_heave_factor", json!(3)),
        ("Belt:belt_heave_smoothing", "70", "belt_heave_smoothing", json!(70)),
    ] {
        dispatch(&mut app, "set", arg, value).unwrap();
        assert_eq!(stored(&backend, key), expected, "{arg}");
    }
    drop(app.take_threads());
}

#[test]
fn calibrate_needs_a_connected_belt_and_asks_first() {
    let backend = FakeBackend::new();
    let mut app = belt(&backend);
    let calibrate = header_index("Calibrate");
    let html = main(&app);
    assert!(
        html.contains("Connect the belt to calibrate it.") && html.contains(&format!("Belt:@header:{calibrate}\""))
    );
    backend.docs.lock().unwrap()["status"]["accessories"]["belt"] = json!("Connected");
    backend.docs.lock().unwrap()["status"]["controls"]["switches"]["belt"] = json!(1);
    app.refresh_docs();
    assert!(!main(&app).contains("Connect the belt to calibrate it."));
    dispatch(&mut app, "action", &format!("Belt:@header:{calibrate}"), "").unwrap();
    assert!(crate::ui::render(&app, Region::Dialog).contains("Do you have the belt on?"));
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(backend.calls.lock().unwrap().iter().any(|(m, p, _)| *m == Method::Post && p == "belt/homing"));
    drop(app.take_threads());
}
