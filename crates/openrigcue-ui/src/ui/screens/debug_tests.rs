//! Tests of Settings → Debug: the custom-feature gate and Reload.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Screen, Theme};

/// The captured lines are shared by every test of the screen.
static CAPTURED_TEST: Mutex<()> = Mutex::new(());

#[test]
fn reload_shows_the_captured_output() {
    let _captured = CAPTURED_TEST.lock().unwrap();
    let backend = FakeBackend::new();
    backend.docs.lock().unwrap()["settings"]["features"]["show_debug_page"] = json!(true);
    let mut app = loaded(backend);
    navigate(&mut app, Screen::Debug);
    assert!(main(&app).contains("Press Reload to show the captured output."));
    dispatch(&mut app, "action", "Debug:reload:", "").unwrap();
    assert_eq!(app.ui.debug.output.as_deref(), Some(""));
    assert!(main(&app).contains("No output has been captured."));
    CAPTURED.lock().unwrap().extend(["<one>".to_owned(), "&two".to_owned()]);
    dispatch(&mut app, "action", "Debug:reload:", "").unwrap();
    let html = main(&app);
    assert!(html.contains("<p class=\"mono\">&lt;one&gt;</p><p class=\"mono\">&amp;two</p>"), "{html}");
    CAPTURED.lock().unwrap().clear();
    for theme in Theme::ALL {
        app.ui.theme = theme;
        assert!(main(&app).contains("data-arg=\"Debug:reload:\""), "{theme:?}");
    }
    drop(app.take_threads());
}
