//! Tests of Hardware → Joystick: Status, the profiles, the rows and meters, the assignment dialog and its capture.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::Method;
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Theme};

fn joystick(backend: &std::sync::Arc<FakeBackend>) -> MyApp {
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Joystick);
    drop(app.take_threads());
    app
}

fn calls(backend: &FakeBackend, method: Method, path: &str) -> Vec<Option<Value>> {
    backend
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| *m == method && p == path)
        .map(|(_, _, b)| b.clone())
        .collect()
}

fn assign(app: &MyApp) -> Assign {
    match dialogs_hardware::current(app) {
        Some(Shared::Joystick(Dialog::Assign(assign))) => assign.clone(),
        other => panic!("no assignment dialog: {other:?}"),
    }
}

/// Devices with one joystick "Pad" whose axis 2 is held at `value`.
fn devices(value: i64) -> Value {
    json!({"joysticks": {"guid": {"name": "Pad"}}, "state": {"Pad": {"axis": {"2": value}, "button": {"1": 1}}}})
}

#[test]
fn the_screen_shows_status_profiles_seven_rows_and_shortcuts_in_every_theme() {
    let backend = FakeBackend::new();
    let mut app = joystick(&backend);
    for theme in Theme::ALL {
        app.ui.theme = theme;
        let html = main(&app);
        assert!(html.contains("data-arg=\"Joystick:status\""), "{theme:?}");
        assert!(html.contains("id=\"joystick-profile\"") && html.contains(">Default</option>"));
        for (key, _) in logic::ASSIGNMENTS {
            assert!(html.contains(&format!("data-arg=\"Joystick:assign.{key}:\"")), "{key}");
        }
        assert!(html.contains("More settings · 3"), "four rows, then the rest");
        assert!(html.contains("Not configured") && html.contains("<meter"));
        assert!(html.contains("data-arg=\"Joystick:@header:0\""), "Actions → Shortcuts");
        // Delete is off for the default profile.
        assert!(html.contains("<button type=\"button\" disabled>Delete</button>"));
    }
    app.ui.theme = Theme::Vector;
    assert!(main(&app).contains("JOYSTICK"));
    dispatch(&mut app, "action", "Joystick:@header:0", "").unwrap();
    let Some(crate::ui::dialogs::Dialog::Shortcut(editor)) = &app.ui.dialog else { panic!("shortcut editor") };
    assert_eq!(editor.actions[0].0, "joystick_switch");
    drop(app.take_threads());
}

#[test]
fn profiles_are_created_copied_chosen_and_deleted() {
    let backend = FakeBackend::new();
    let mut app = joystick(&backend);
    // New…: an empty profile under the typed name, then selected.
    dispatch(&mut app, "action", "Joystick:profile-new:", "").unwrap();
    assert!(crate::ui::render(&app, Region::Dialog).contains("maxlength=\"30\""));
    dispatch(&mut app, "dialog-field", "name", "Rally").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["joystick_db"]["Rally"], json!({}));
    assert_eq!(backend.docs.lock().unwrap()["joystick_profile"], json!("Rally"));
    assert!(app.ui.dialog.is_none());
    // A taken name keeps the dialog open with the reason.
    dispatch(&mut app, "action", "Joystick:profile-new:", "").unwrap();
    dispatch(&mut app, "dialog-field", "name", "Default").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(crate::ui::render(&app, Region::Dialog).contains(logic::NAME_EXISTS));
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    // Save as…: a copy under the proposed free name.
    backend.docs.lock().unwrap()["joystick_db"]["Rally"] = json!({"left": {"joystick": "Pad", "type": "button", "trigger": "1", "mode": "Single Axis", "invert_axis": false}});
    dispatch(&mut app, "action", "Joystick:profile-copy:", "").unwrap();
    assert!(crate::ui::render(&app, Region::Dialog).contains("value=\"Rally (1)\""));
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["joystick_db"]["Rally (1)"]["left"]["trigger"], json!("1"));
    assert!(main(&app).contains("Pad - button 1"));
    // Choosing a profile selects it; Delete asks, removes it and selects Default (which stays removable).
    dispatch(&mut app, "set", "Joystick:profile", "Rally").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["joystick_profile"], json!("Rally"));
    dispatch(&mut app, "action", "Joystick:profile-delete:", "").unwrap();
    assert!(crate::ui::render(&app, Region::Dialog).contains("Rally"));
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(calls(&backend, Method::Delete, "joystick/db").iter().any(|b| b.as_ref().unwrap()["key"] == "Rally"));
    assert_eq!(backend.docs.lock().unwrap()["joystick_profile"], json!("Default"));
    assert!(main(&app).contains("data-arg=\"Joystick:profile-delete:\""));
    drop(app.take_threads());
}

#[test]
fn an_unconfigured_row_captures_the_held_axis_and_apply_stores_it() {
    let backend = FakeBackend::new();
    let mut app = joystick(&backend);
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "action", "Joystick:assign.left:", "").unwrap();
    assert!(!calls(&backend, Method::Delete, "joystick/devices/last-state").is_empty());
    assert_eq!(app.take_threads().len(), 1, "the capture runs on its own thread");
    let html = crate::ui::render(&app, Region::Dialog);
    assert!(html.contains("No joystick found") && html.contains(">Dual Axis</option>"));
    assert!(!html.contains("joystick-reverse"), "no reverse in dual mode");
    // The joystick and single mode are chosen: the instruction and the reverse switch show.
    let mut current = assign(&app);
    current.joysticks = vec!["Pad".into()];
    app.ui.dialog = Some(crate::ui::dialogs::Dialog::Hardware(Shared::Joystick(Dialog::Assign(current.clone()))));
    dispatch(&mut app, "dialog-field", "joystick", "Pad").unwrap();
    dispatch(&mut app, "dialog-field", "mode", logic::SINGLE_AXIS).unwrap();
    dispatch(&mut app, "dialog-field", "invert", "1").unwrap();
    let html = crate::ui::render(&app, Region::Dialog);
    assert!(html.contains("MOVE the axis") && html.contains("joystick-reverse"));
    // A pass with axis 2 held past 60 % fills Type and Axis; the same axis is then stuck.
    let generation = assign(&app).generation;
    let (mut capture, mut previous) = (logic::Capture::default(), None);
    capture_pass(&mut app, generation, &devices(30000), &mut capture, &mut previous);
    assert_eq!((assign(&app).kind.as_str(), assign(&app).trigger.as_str()), ("axis >", "2"));
    // A changed joystick list clears the capture.
    capture_pass(&mut app, generation, &json!({"joysticks": {}, "state": {}}), &mut capture, &mut previous);
    assert!(assign(&app).trigger.is_empty());
    assert_eq!(assign(&app).joystick, logic::NO_JOYSTICK_FOUND);
    // The joystick comes back: it is listed again and chosen, then its axis is held the other way.
    capture_pass(&mut app, generation, &devices(0), &mut capture, &mut previous);
    assert_eq!(assign(&app).joysticks, ["Pad"]);
    dispatch(&mut app, "dialog-field", "joystick", "Pad").unwrap();
    capture_pass(&mut app, generation, &devices(-30000), &mut capture, &mut previous);
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    let stored = backend.docs.lock().unwrap()["joystick_db"]["Default"]["left"].clone();
    assert_eq!(
        stored,
        json!({"joystick": "Pad", "type": "axis <", "trigger": "2", "mode": "Single Axis", "invert_axis": true})
    );
    // The dialog is gone, so a capture thread still running stops.
    assert!(capturing(&app, generation).is_none());
    drop(app.take_threads());
}
