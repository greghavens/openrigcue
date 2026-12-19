//! Tests of Tuning → SIM3D: its groups and writes, the feature rule of an effect and of its advanced rows,
//! the shortcut tooltip and the hot keys.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

fn sim3d(backend: &std::sync::Arc<FakeBackend>, game: &str) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!(game);
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Sim3d);
    app
}

fn stored(backend: &FakeBackend, path: &[&str]) -> serde_json::Value {
    let docs = backend.docs.lock().unwrap();
    path.iter().fold(docs["tune"].clone(), |value, key| value[*key].clone())
}

#[test]
fn groups_and_every_value_follow_the_page() {
    let backend = FakeBackend::new();
    let mut app = sim3d(&backend, "acc");
    let html = main(&app);
    for group in ["Throttle", "Brake", "Clutch", "Seat", "Advanced Settings - Engine Haptics"] {
        assert!(html.contains(&format!("data-name=\"{group}\"")), "{group}");
    }
    assert!(html.contains("switch SIM3D off or to auto"));
    let effect = &Registry::builtin().rumble_effects[0].id;
    for (arg, value, path, expected) in [
        (format!("SIM3D:{effect}"), "7", vec!["rumble_effects", effect.as_str()], json!(7)),
        (format!("SIM3D:{effect}:toggle"), "0", vec!["rumble_switch", effect.as_str()], json!(false)),
        ("SIM3D:rpm_start_rumble_perc".into(), "40", vec!["rumble_effects", "rpm_start_rumble"], json!(40)),
        ("SIM3D:rpm_fading_perc:high".into(), "90", vec!["rumble_effects", "rpm_stop_fading"], json!(90)),
        ("SIM3D:rpm_fading_perc".into(), "50", vec!["rumble_effects", "rpm_start_fading"], json!(50)),
        (
            "SIM3D:wheel_lock_min_activation_perc".into(),
            "35",
            vec!["rumble_effects", "wheel_lock_min_activation"],
            json!(35),
        ),
        (
            "SIM3D:traction_loss_min_activation_perc".into(),
            "25",
            vec!["rumble_effects", "traction_loss_min_activation"],
            json!(25),
        ),
    ] {
        dispatch(&mut app, "set", &arg, value).unwrap();
        assert_eq!(stored(&backend, &path), expected, "{arg}");
    }
    drop(app.take_threads());
}
