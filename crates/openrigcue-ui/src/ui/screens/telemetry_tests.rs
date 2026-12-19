//! Tests of Games → Telemetry: its rows and actions, every value it stores, the live readings and history the
//! main loop reads, the reset, the snapshot, the shortcuts and the texts of every theme.

use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::navigate;

fn telemetry(backend: &Arc<FakeBackend>) -> MyApp {
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Telemetry);
    drop(app.take_threads());
    backend.calls.lock().unwrap().clear();
    app
}

fn label(name: &str) -> &'static str {
    crate::catalog::channels().into_iter().find(|c| c.name == name).unwrap().label
}

fn displayed() -> crate::catalog::ChannelRow {
    crate::catalog::channels().into_iter().find(|c| c.display && c.name != "roll" && c.name != "pitch").unwrap()
}

/// Capture running with a game and a table of readings.
fn live(backend: &FakeBackend) {
    let mut docs = backend.docs.lock().unwrap();
    docs["status"]["session"]["game"] = json!("acc");
    docs["status"]["controls"]["telemetry"]["capture"] = json!(true);
    docs["telemetry_table"] = json!([
        {"label": label("roll"), "value": 1.5, "min": -2.25, "max": 3},
        {"label": displayed().label, "value": 12, "min": 0, "max": 40},
    ]);
    docs["telemetry_history"] = json!([0.0, 1.23456, 2.5, 1.0]);
}

#[test]
fn the_screen_offers_capture_export_status_plot_channels_and_actions() {
    let backend = FakeBackend::new();
    let mut app = telemetry(&backend);
    let html = main(&app);
    assert!(
        html.contains("data-arg=\"Telemetry:capture_telemetry\"")
            && html.contains("data-arg=\"Telemetry:export_telemetry\"")
    );
    assert!(html.contains(">Options<") && html.contains("data-arg=\"Telemetry:capture_telemetry:0\">Reset<"));
    assert!(html.contains("No live telemetry") && html.contains("id=\"telemetry-plot\""));
    assert!(html.contains(">Actions<") && html.contains(">Shortcuts<"));
    assert!(html.contains("title=\"Capture the current values and save them as CSV\" disabled>Save CSV Snapshot<"));
    assert!(html.contains("More settings · "), "the channels beyond four are under More settings");
    assert!(html.contains(&format!("data-channel=\"{}\"", displayed().name)));
    assert!(!html.contains("aria-label=\"History of the plotted channel\""), "no chart without live telemetry");
    drop(app.take_threads());
}

#[test]
fn the_main_loop_reads_live_values_and_history_while_capture_runs() {
    let backend = FakeBackend::new();
    let mut app = telemetry(&backend);
    live(&backend);
    rules(&mut app).unwrap();
    let state = &app.ui.devices.telemetry;
    assert!(state.active);
    let roll = &state.readings["roll"];
    assert_eq!((roll.value.as_str(), roll.min.as_str(), roll.max.as_str()), ("1.500000 →", "-2.250000", "3"));
    assert_eq!(state.readings[displayed().name].value, "12");
    assert_eq!(state.history.as_deref(), Some(&[0.0, 1.2346, 2.5, 1.0][..]));
    let html = main(&app);
    assert!(html.contains("Live telemetry") && html.contains("1.500000 →"));
    assert!(html.contains("aria-label=\"History of the plotted channel\"") && html.contains("<polyline"));
    assert!(html.contains("save them as CSV\">Save CSV Snapshot<"), "the snapshot is offered while live");
    // A history of zeros draws no chart; leaving the screen stops the readings.
    backend.docs.lock().unwrap()["telemetry_history"] = json!([0, 0]);
    rules(&mut app).unwrap();
    assert!(app.ui.devices.telemetry.history.is_none());
    navigate(&mut app, Screen::Pc);
    backend.calls.lock().unwrap().clear();
    rules(&mut app).unwrap();
    assert!(!backend.calls.lock().unwrap().iter().any(|(_, p, _)| p == "telemetry/table"));
    // A row the service reports an error for ends the pass.
    navigate(&mut app, Screen::Telemetry);
    backend.docs.lock().unwrap()["telemetry_table"] = json!([{"label": label("roll"), "error": "ValueError: bad"}]);
    assert_eq!(rules(&mut app).unwrap_err(), "ValueError: bad");
    drop(app.take_threads());
}
