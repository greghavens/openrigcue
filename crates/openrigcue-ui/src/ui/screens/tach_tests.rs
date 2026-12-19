//! Tests of Tuning → Tach: the brightness, the output test and the ways to Hardware and LED.

use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

fn tach(backend: &Arc<FakeBackend>) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!("acc");
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Tach);
    app
}

#[test]
fn the_brightness_is_part_of_the_profile_and_the_buttons_lead_on() {
    let backend = FakeBackend::new();
    let mut app = tach(&backend);
    let html = main(&app);
    assert!(html.contains("data-arg=\"Tach:shift_light_dim_perc\"") && html.contains(">Configure tachometer<"));
    assert!(html.contains(">Configure LEDs<") && html.contains(">Test<"));
    dispatch(&mut app, "set", "Tach:shift_light_dim_perc", "45").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["tune"]["gear_shift_dim_perc"], json!(45));
    dispatch(&mut app, "action", "Tach:hardware:", "").unwrap();
    assert_eq!(app.ui.screen, Screen::Hardware);
    navigate(&mut app, Screen::Tach);
    dispatch(&mut app, "action", "Tach:led:", "").unwrap();
    assert_eq!(app.ui.screen, Screen::Led);
    drop(app.take_threads());
}
