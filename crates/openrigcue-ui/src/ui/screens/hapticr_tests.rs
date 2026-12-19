//! Tests of Tuning → HapticR: offered only while enabled, its writes and hot keys, the engine rows' feature
//! rule, and the defaults of a loaded profile.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::Backend;
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

fn hapticr(backend: &std::sync::Arc<FakeBackend>, enabled: bool) -> MyApp {
    {
        let mut docs = backend.docs.lock().unwrap();
        docs["status"]["session"]["game"] = json!("acc");
        docs["settings"]["app"]["enable_hapticr"] = json!(enabled);
    }
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::HapticR);
    app
}

fn stored(backend: &FakeBackend, path: &[&str]) -> serde_json::Value {
    let docs = backend.docs.lock().unwrap();
    path.iter().fold(docs["tune"].clone(), |value, key| value[*key].clone())
}

#[test]
fn hapticr_is_offered_only_while_enabled() {
    let backend = FakeBackend::new();
    let app = hapticr(&backend, false);
    assert_ne!(app.ui.screen, Screen::HapticR, "a disabled HapticR opens its section's start");
    assert!(!Screen::of_group(crate::ui::Group::Tuning, &app).contains(&Screen::HapticR));
    let mut app = app;
    backend.docs.lock().unwrap()["ui_actions"] = json!([format!("haptic_{}_up", haptic_effects()[0].id)]);
    let pending = |action: &str| backend.ui_action_pending(action);
    assert!(!apply_hotkeys(&mut app, &pending).unwrap(), "no hot keys while disabled");
    drop(app.take_threads());
}

#[test]
fn values_and_hot_keys_are_stored_in_the_haptic_tables() {
    let backend = FakeBackend::new();
    let mut app = hapticr(&backend, true);
    assert_eq!(app.ui.screen, Screen::HapticR);
    let html = main(&app);
    assert!(html.contains("switch HapticR off or to auto") && html.contains("data-name=\"Wheels\""));
    let effect = haptic_effects()[0].id.clone();
    dispatch(&mut app, "set", &format!("HapticR:{effect}"), "6").unwrap();
    assert_eq!(stored(&backend, &["haptic_effects", &effect]), json!(6));
    dispatch(&mut app, "set", &format!("HapticR:{effect}:toggle"), "1").unwrap();
    assert_eq!(stored(&backend, &["haptic_switch", &effect]), json!(true));
    dispatch(&mut app, "set", "HapticR:rpm_start_haptic_perc", "33").unwrap();
    assert_eq!(stored(&backend, &["haptic_effects", "rpm_start_rumble"]), json!(33));
    backend.docs.lock().unwrap()["ui_actions"] = json!([format!("haptic_{effect}_down")]);
    let pending = |action: &str| backend.ui_action_pending(action);
    assert!(apply_hotkeys(&mut app, &pending).unwrap());
    assert_eq!(stored(&backend, &["haptic_effects", &effect]), json!(5));
    drop(app.take_threads());
}
