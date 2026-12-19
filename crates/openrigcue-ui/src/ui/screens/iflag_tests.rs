//! Tests of Tuning → IFlag: the flag switches, the credits, and the flags the running game does not support.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

fn iflag(backend: &std::sync::Arc<FakeBackend>, game: &str) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!(game);
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::IFlag);
    app
}

#[test]
fn flags_are_stored_as_booleans_and_the_credits_show() {
    let backend = FakeBackend::new();
    let mut app = iflag(&backend, "acc");
    let html = main(&app);
    for group in ["RPM", "Start Lights", "Flags", "Pits", "Spotter", "Credits"] {
        assert!(html.contains(&format!("data-name=\"{group}\"")), "{group}");
    }
    let flag =
        page().controls().find(|c| c.field.is_some() && app.game_feature(&c.id) != Some(false)).unwrap().id.clone();
    dispatch(&mut app, "set", &format!("IFlag:{flag}"), "1").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["tune"]["iflag"][&flag], json!(true));
    dispatch(&mut app, "set", &format!("IFlag:{flag}"), "0").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["tune"]["iflag"][&flag], json!(false));
    let credits = page().sections.iter().position(|s| s.title == "Credits").unwrap();
    assert!(
        crate::ui::components::group_markup(&main(&app), credits).contains("The iFlag is a design by Petr Vostřel.")
    );
    drop(app.take_threads());
}
