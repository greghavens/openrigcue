//! Tests of Tuning → Shake: its groups and writes, the game feature rule, the Test and Filter buttons, the
//! filter dialog, the hot keys and the default engine type.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::Method;
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Region};

fn shake(backend: &std::sync::Arc<FakeBackend>, game: &str) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!(game);
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Shake);
    app
}

fn stored(backend: &FakeBackend, path: &[&str]) -> serde_json::Value {
    let docs = backend.docs.lock().unwrap();
    path.iter().fold(docs["tune"].clone(), |value, key| value[*key].clone())
}

#[test]
fn groups_rows_and_writes_follow_the_page() {
    let backend = FakeBackend::new();
    let mut app = shake(&backend, "acc");
    let html = main(&app);
    for group in ["Common", "Racing", "Flight"] {
        assert!(html.contains(&format!("data-name=\"{group}\"")), "{group}");
    }
    assert!(!html.contains("More settings"), "every row is shown");
    assert!(html.contains("data-arg=\"Shake:engine:toggle\"") && html.contains(">Filter<"));
    assert!(!html.contains(">Test<"), "the Test buttons need enable_test_effect");
    dispatch(&mut app, "set", "Shake:engine_type", "1").unwrap();
    assert_eq!(stored(&backend, &["shaker_engine_type"]), json!("E"));
    dispatch(&mut app, "set", "Shake:engine", "13").unwrap();
    assert_eq!(stored(&backend, &["shaker_effects", "engine"]), json!(13));
    dispatch(&mut app, "set", "Shake:engine:toggle", "0").unwrap();
    assert_eq!(stored(&backend, &["shaker_switch", "engine"]), json!(false));
    assert!(main(&app).contains("id=\"c-shake-engine\" type=\"range\"") && main(&app).contains(" disabled"));
    drop(app.take_threads());
}

#[test]
fn test_plays_on_the_sound_device_and_asks_for_one_without() {
    let backend = FakeBackend::new();
    backend.docs.lock().unwrap()["settings"]["shakers"]["test_effect_enabled"] = json!(true);
    let mut app = shake(&backend, "acc");
    assert!(main(&app).contains(">Test<"));
    let page = page();
    let index = page
        .control("engine")
        .unwrap()
        .buttons
        .iter()
        .position(|b| matches!(b, Widget::Button { run: Action::TestShakerEffect { .. }, .. }));
    let arg = format!("Shake:engine:{}", index.unwrap());
    dispatch(&mut app, "action", &arg, "").unwrap();
    assert!(app.ui.notices.history.last().unwrap().message.contains("sound device"));
    backend.docs.lock().unwrap()["settings"]["shakers"]["sound_card"] = json!("USB Sound Device");
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "action", &arg, "").unwrap();
    assert!(backend
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|(m, p, _)| *m == Method::Post && p.starts_with("shakers/test/engine")));
    drop(app.take_threads());
}

#[test]
fn the_filter_dialog_writes_live_and_cancel_restores() {
    let backend = FakeBackend::new();
    let mut app = shake(&backend, "acc");
    let before = stored(&backend, &["shaker_cutoff", "road_bump"]);
    dispatch(&mut app, "action", "Shake:road_bump:0", "").unwrap();
    let dialog = crate::ui::render(&app, Region::Dialog);
    assert!(dialog.contains(">Filter · ") && dialog.contains(">Strength<") && !dialog.contains(">Fade Off<"));
    dispatch(&mut app, "dialog-field", "enabled", "1").unwrap();
    dispatch(&mut app, "dialog-field", "cutoff", "120").unwrap();
    assert_eq!(stored(&backend, &["shaker_cutoff", "road_bump"]), json!(120));
    assert_eq!(stored(&backend, &["shaker_dsp_type", "road_bump"]), json!(1));
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    assert_eq!(stored(&backend, &["shaker_cutoff", "road_bump"]), before);
    // The engine's dialog: Speed and the fade-off range; Confirm keeps the values.
    dispatch(&mut app, "action", "Shake:engine:0", "").unwrap();
    let dialog = crate::ui::render(&app, Region::Dialog);
    assert!(dialog.contains(">Speed<") && dialog.contains(">Fade Off<") && dialog.contains(">Cutoff<"));
    dispatch(&mut app, "dialog-field", "fade_start", "20").unwrap();
    dispatch(&mut app, "dialog-field", "fade_end", "10").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(stored(&backend, &["shaker_cutoff", "engine_fadeoff_start"]), json!(20));
    assert_eq!(stored(&backend, &["shaker_cutoff", "engine_fadeoff_end"]), json!(20), "the end stays above the start");
    assert!(app.ui.dialog.is_none());
    drop(app.take_threads());
}
