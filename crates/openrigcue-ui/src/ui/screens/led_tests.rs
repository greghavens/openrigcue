//! Tests of Tuning → LED: the shift point and segments, the segments offered by their number, the segment
//! types and the colour dialog.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Region};

fn led(backend: &std::sync::Arc<FakeBackend>) -> MyApp {
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Led);
    app
}

#[test]
fn segment_ranges_types_and_colours_are_stored_in_the_led_settings() {
    let backend = FakeBackend::new();
    let mut app = led(&backend);
    dispatch(&mut app, "set", "LED:segment1:high", "40").unwrap();
    dispatch(&mut app, "set", "LED:segment1", "5").unwrap();
    dispatch(&mut app, "set", "LED:segment1dropdown", "3").unwrap();
    {
        let docs = backend.docs.lock().unwrap();
        let segment = &docs["settings"]["leds"]["segments"][0];
        assert_eq!((segment["start"].clone(), segment["end"].clone()), (json!(5), json!(40)));
        assert_eq!(segment["kind"], json!("rpm_flag"));
    }
    dispatch(&mut app, "action", "LED:segment1color:", "").unwrap();
    let dialog = crate::ui::render(&app, Region::Dialog);
    assert!(dialog.contains("Segment 1 color") && dialog.contains("type=\"color\""));
    dispatch(&mut app, "dialog-field", "color", "#FF7952").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["settings"]["leds"]["segments"][0]["color"], json!([255, 121, 82]));
    assert!(main(&app).contains("#ff7952"), "the row shows the colour");
    assert!(parse_color("red").is_err());
    drop(app.take_threads());
}
