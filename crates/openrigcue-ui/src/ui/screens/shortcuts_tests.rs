//! Tests of Settings → Shortcuts: the service's table by page, the search, Assign through the shortcut editor
//! and the stored bindings.

use std::sync::Arc;

use openrigcue_model::native_value::LegacyValue;
use serde_json::{json, Value};

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::{Backend, Failure, Method};
use crate::host::UiApp;
use crate::ui::dialogs::Dialog;
use crate::ui::{dispatch, navigate};

/// The fixture service with a shortcut table.
struct HotkeysBackend {
    inner: Arc<FakeBackend>,
    view: Value,
}

impl Backend for HotkeysBackend {
    fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        if method == Method::Get && path == "hotkeys" {
            self.inner.calls.lock().unwrap().push((method, path.to_owned(), None));
            return Ok(self.view.clone());
        }
        self.inner.call(method, path, body)
    }
    fn native_setting(&self, section: &str, key: &str) -> Result<LegacyValue, Failure> {
        self.inner.native_setting(section, key)
    }
    fn upload(&self, path: &str, bytes: Vec<u8>) -> Result<Value, Failure> {
        self.inner.upload(path, bytes)
    }
    fn fetch(&self, path: &str) -> Result<(Vec<u8>, String), Failure> {
        self.inner.fetch(path)
    }
    fn translate(&self, text: &str) -> String {
        self.inner.translate(text)
    }
    fn excluded_strings(&self) -> Vec<String> {
        self.inner.excluded_strings()
    }
}

fn action(name: &str, label: &str, keys: &str, joystick: &str, button: &str) -> Value {
    json!({"action": name, "label": label, "keys": keys, "joystick": joystick, "button": button,
           "buttons": if button.is_empty() { String::new() } else { format!("{joystick}^{button}") }})
}

fn view(denied: bool) -> Value {
    json!({
        "joysticks": ["Wheel"],
        "capturing": false,
        "keyboard_denied": denied,
        "groups": [
            {"page": "Wind", "actions": [action("power_wind_up", "Wind Power Up", "ctrl+w", "", "")]},
            {"page": "Motion", "actions": [
                action("motion_box_switch", "Motion On/Off", "", "Wheel", "7"),
                action("motion_compensation_switch", "Motion Compensation On/Off", "", "", "")
            ]},
            {"page": "HapticR", "actions": [action("haptic_switch", "HapticR On/Off", "", "", "")]},
            {"page": "Motion Compensation", "actions": [
                action("motion_compensation_switch", "Motion Compensation On/Off", "", "", ""),
                action("motion_compensation_recenter", "Re-center", "", "", "")
            ]}
        ]
    })
}

fn on_shortcuts(backend: &Arc<FakeBackend>, denied: bool) -> MyApp {
    let mut app = loaded(backend.clone());
    app.backend = Arc::new(HotkeysBackend { inner: backend.clone(), view: view(denied) });
    navigate(&mut app, Screen::Shortcuts);
    drop(app.take_threads());
    app
}

#[test]
fn the_screen_shows_every_page_and_the_bindings() {
    let backend = FakeBackend::new();
    let app = on_shortcuts(&backend, false);
    let page = main(&app);
    assert!(page.contains("data-name=\"Wind\"") && page.contains("data-name=\"Motion\""));
    let wind = crate::ui::components::group_markup(&page, 0);
    assert!(wind.contains("Wind Power Up") && wind.contains("ctrl+w"));
    assert!(!wind.contains("Motion On/Off"));
    assert!(wind.contains("data-arg=\"Shortcuts:power_wind_up:\""));
    let motion = crate::ui::components::group_markup(&main(&app), 1);
    assert!(motion.contains("Motion On/Off") && motion.contains("Wheel · 7"));
    assert!(motion.contains("Unassigned"), "an action without a binding says so");
    assert!(!motion.contains("keyboard access rule"));
}

#[test]
fn assign_opens_the_editor_and_confirm_stores_the_binding() {
    let backend = FakeBackend::new();
    let mut app = on_shortcuts(&backend, false);
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "action", "Shortcuts:power_wind_up:", "").unwrap();
    let Some(Dialog::Shortcut(mut editor)) = app.ui.dialog.clone() else { panic!("the shortcut editor") };
    assert_eq!(editor.actions, vec![("power_wind_up".to_owned(), "Wind Power Up".to_owned())]);
    assert!(backend.calls.lock().unwrap().iter().any(|(m, p, _)| *m == Method::Post && p == "hotkeys/capture"));
    editor.keys = "ctrl+alt+w".into();
    editor.joystick = "Wheel".into();
    editor.button = "3".into();
    app.ui.dialog = Some(Dialog::Shortcut(editor));
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    let calls = backend.calls.lock().unwrap();
    assert!(calls.iter().any(|(m, p, _)| *m == Method::Delete && p == "hotkeys/capture"));
    let written: Vec<&Value> = calls
        .iter()
        .filter(|(m, p, _)| *m == Method::Patch && p == "settings")
        .filter_map(|(_, _, b)| b.as_ref())
        .collect();
    let text = format!("{written:?}");
    assert!(text.contains("ctrl+alt+w") && text.contains("Wheel^3"), "{text}");
    drop(calls);
    // An action the service does not list has no editor.
    assert!(dispatch(&mut app, "action", "Shortcuts:no_such_action:", "").is_err());
    drop(app.take_threads());
}

// ---- The shortcut editor ----------------------------------------------------------------------------------
