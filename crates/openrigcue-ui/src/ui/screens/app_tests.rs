//! Tests of Settings → App: every group's rows, every value it stores, the launcher switches, the factory
//! reset with its confirmation, the mobile companion, the startup page, the Wind max speed a unit change
//! stores, and the ways into Settings → Help.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::Method;
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Region};

fn on_app(backend: &std::sync::Arc<FakeBackend>) -> MyApp {
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::App);
    drop(app.take_threads());
    app
}

fn stored(backend: &FakeBackend, key: &str) -> serde_json::Value {
    backend.docs.lock().unwrap()["settings"]["app"][key].clone()
}

/// The index of a group of the page, by title.
fn group(title: &str) -> usize {
    page().sections.iter().position(|section| section.title == title).unwrap()
}

/// The markup of a group of the screen, by title.
fn shown(app: &MyApp, title: &str) -> String {
    crate::ui::components::group_markup(&main(app), group(title))
}

#[test]
fn every_app_setting_is_stored_under_its_settings_name() {
    let backend = FakeBackend::new();
    let mut app = on_app(&backend);
    let startup = page().control("startup_page").cloned().unwrap();
    let Widget::Select { options } = &startup.widget else { panic!("startup page select") };
    let motion = options.iter().position(|choice| choice.value == json!("Motion")).unwrap();
    for (arg, value, key, expected) in [
        ("App:startup_page", motion.to_string(), "start_page", json!("Motion")),
        ("App:x_button_exit", "0".into(), "close_button_quits", json!(false)),
        ("App:x_button_exit", "1".into(), "close_button_quits", json!(true)),
        ("App:start_minimized", "1".into(), "start_minimized", json!(true)),
        ("App:voice_notifications", "1".into(), "voice_notifications", json!(true)),
        ("App:shift_sound", "1".into(), "gear_shift_sound", json!(true)),
        ("App:shift_sound", "0".into(), "gear_shift_sound", json!(false)),
        ("App:log_level", "4".into(), "log_level", json!(10)),
        ("App:log_level", "0".into(), "log_level", json!(50)),
        ("App:measurement_unit", "1".into(), "speed_unit", json!("mph")),
        ("App:measurement_unit", "0".into(), "speed_unit", json!("kmh")),
    ] {
        dispatch(&mut app, "set", arg, &value).unwrap();
        assert_eq!(stored(&backend, key), expected, "{arg} {value}");
        assert_eq!(app.setting(&["app", key]), &expected, "the screen reads the stored value: {arg}");
    }
    // A position outside the choices stores nothing.
    let before = stored(&backend, "log_level");
    assert!(dispatch(&mut app, "set", "App:log_level", "9").is_err());
    assert_eq!(stored(&backend, "log_level"), before);
    drop(app.take_threads());
}

#[test]
fn factory_reset_asks_first_and_then_calls_the_service() {
    let backend = FakeBackend::new();
    let mut app = on_app(&backend);
    assert!(shown(&app, "Reset").contains("Restore Factory Settings"));
    dispatch(&mut app, "action", "App:reset:", "").unwrap();
    assert_eq!(app.ui.dialog, Some(Dialog::Settings(SettingsDialog::FactoryReset)));
    let dialog = crate::ui::render(&app, Region::Dialog);
    assert!(dialog.contains("Return to Factory Settings") && dialog.contains("erases your tuning profiles"));
    let resets = |backend: &FakeBackend| {
        backend.calls.lock().unwrap().iter().filter(|(m, p, _)| *m == Method::Post && p == "factory-reset").count()
    };
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    assert_eq!(resets(&backend), 0, "Cancel keeps everything");
    dispatch(&mut app, "action", "App:reset:", "").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    assert_eq!(resets(&backend), 1);
    drop(app.take_threads());
}
