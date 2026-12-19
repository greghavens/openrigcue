//! Tests of Tuning → Wind: its rows, every value it stores, the fan-count, game and stand-by rules, its
//! buttons and the rule a loaded profile follows for one fan.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

/// A flight game of the catalogue (the ejection seat shows for it).
fn flight_game() -> String {
    openrigcue_config::catalog::Catalog::builtin()
        .games()
        .iter()
        .find(|g| g.kind != openrigcue_config::catalog::GameKind::Racing)
        .map(|g| g.id.clone())
        .expect("a game that is not a racing game")
}

/// The app on the Wind screen with `game` running.
fn wind(backend: &std::sync::Arc<FakeBackend>, game: &str) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!(game);
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Wind);
    app
}

fn stored(backend: &FakeBackend, key: &str) -> serde_json::Value {
    backend.docs.lock().unwrap()["tune"][key].clone()
}

#[test]
fn every_group_shows_its_rows_and_the_actions() {
    let backend = FakeBackend::new();
    let mut app = wind(&backend, "acc");
    let html = main(&app);
    for group in ["Left / Right", "Center", "Max Speed", "Wind Curving", "Speed"] {
        assert!(html.contains(&format!("data-name=\"{group}\"")), "{group}");
    }
    assert!(!html.contains("data-name=\"Special Effects\""), "racing games have no ejection seat");
    assert!(
        html.contains("data-arg=\"Wind:fan_power_perc\"") && html.contains("data-arg=\"Wind:fan_power_perc:high\"")
    );
    assert!(html.contains(">90%<"), "the actual power is the stored maximum");
    assert!(html.contains(">Lower-power shortcut<") && html.contains(">Raise-power shortcut<"));
    assert!(
        html.to_lowercase().contains(">actions<") && html.contains(">Shortcuts<") && html.contains(">Hardware setup<")
    );
    assert!(crate::ui::components::group_markup(&main(&app), 2).contains("Km/h"));
    drop(app.take_threads());
}

#[test]
fn every_wind_value_is_stored_as_the_page_stores_it() {
    let backend = FakeBackend::new();
    let mut app = wind(&backend, &flight_game());
    for (arg, value, key, expected) in [
        ("Wind:fan_power_perc", "20", "power_wind_min_speed_perc", json!(20)),
        ("Wind:fan_power_perc:high", "80", "power_wind_max_speed_perc", json!(80)),
        ("Wind:fan_power_perc", "95", "power_wind_min_speed_perc", json!(80)),
        ("Wind:fan_power_center_perc:high", "60", "power_center_wind_max_speed_perc", json!(60)),
        ("Wind:fan_power_center_perc", "10", "power_center_wind_min_speed_perc", json!(10)),
        ("Wind:default_max_speed", "250", "default_max_speed_kmh", json!(250)),
        ("Wind:wind_curving", "0", "wind_curving", json!(0)),
        ("Wind:curving_effect", "7", "curving_effect", json!(7)),
        ("Wind:speed_factor", "5", "speed_factor", json!(5)),
        ("Wind:ejection_seat", "1", "enable_ejection_seat", json!(1)),
    ] {
        dispatch(&mut app, "set", arg, value).unwrap();
        assert_eq!(stored(&backend, key), expected, "{arg} {value}");
    }
    assert!(main(&app).contains("data-name=\"Special Effects\""), "a flight game has the ejection seat");
    drop(app.take_threads());
}
