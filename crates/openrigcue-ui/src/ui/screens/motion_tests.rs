//! Tests of Tuning → Motion: its rows and rules, every value it stores, its buttons, Autotune and the hot keys.

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Region};

/// The app on the Motion screen with a game running (the tune is editable), loaded with a profile that has a
/// driving style (an empty one becomes Medium, so the choice is offered).
fn motion(backend: &std::sync::Arc<FakeBackend>) -> MyApp {
    {
        let mut docs = backend.docs.lock().unwrap();
        docs["status"]["session"]["game"] = json!("acc");
        if docs["tune"]["intellitune_motion_preference"] == json!("") {
            docs["tune"]["intellitune_motion_preference"] = json!("Medium");
        }
    }
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Motion);
    drop(app.take_threads());
    app
}

fn body(app: &MyApp) -> String {
    main(app)
}

fn stored(backend: &FakeBackend, path: &[&str]) -> serde_json::Value {
    let docs = backend.docs.lock().unwrap();
    path.iter().fold(docs["tune"].clone(), |value, key| value[*key].clone())
}

#[test]
fn every_group_of_the_page_is_offered_and_rows_follow_the_design_pattern() {
    let backend = FakeBackend::new();
    let mut app = motion(&backend);
    let page = body(&app);
    assert!(!page.contains("<select id=\"section-picker\""), "no group picker: every group is on the page");
    for (number, group) in
        ["Platform", "Effects", "Racing", "Flight", "Smoothing Effects", "Advanced"].iter().enumerate()
    {
        assert!(page.contains(&format!("data-name=\"{group}\"")), "{group}");
        assert!(page.contains(&format!("id=\"group-{number}\"")), "{group}");
    }
    let platform = group(&mut app, 0);
    assert!(platform.contains("data-arg=\"Motion:motion_max_power\""));
    // The page's header buttons are under Actions, the last group; Center only for a connected Yaw VR.
    let actions = crate::ui::components::group_markup(&page, super::super::ACTIONS_GROUP);
    assert!(actions.to_lowercase().contains(">actions<"));
    assert!(actions.contains(">Hardware setup<") && actions.contains(">Shortcuts<"));
    assert!(!page.contains("Move platform to center</button>"));
    // Effects: every row shown; each effect's switch and Max Telemetry under Options.
    let effects = group(&mut app, 1);
    assert!(!effects.contains("More settings"));
    assert!(effects.contains("data-arg=\"Motion:pitch:toggle\"") && effects.contains("data-arg=\"Motion:pitch:max\""));
    assert!(effects.contains(">Options<"));
    assert!(
        effects.contains(">Autotune<") && effects.contains(">Tuning Help<") && effects.contains(">Go to Telemetry<")
    );
    drop(app.take_threads());
}

#[test]
fn every_motion_value_is_stored_as_the_page_stores_it() {
    let backend = FakeBackend::new();
    with_axis_types(&backend);
    let mut app = motion(&backend);
    for (arg, value, path, expected) in [
        ("Motion:motion_max_power", "55", vec!["motion_max_power"], json!(55)),
        ("Motion:motion_smoothing_factor", "35", vec!["motion_smoothing_factor"], json!(35)),
        ("Motion:motion_boost_factor", "7", vec!["motion_boost_factor"], json!(7)),
        ("Motion:pitch", "14", vec!["motion_effects", "pitch"], json!(14)),
        ("Motion:pitch:toggle", "0", vec!["motion_switch", "pitch"], json!(false)),
        ("Motion:pitch:toggle", "1", vec!["motion_switch", "pitch"], json!(true)),
        ("Motion:pitch:max", "40", vec!["max_telemetry_vars", "pitch"], json!(40)),
        ("Motion:motion_smoothing_heave", "20", vec!["motion_effect_smoothing_factor", "heave"], json!(20)),
        ("Motion:min_traction_loss_activation", "30", vec!["min_traction_loss_activation"], json!(30)),
        ("Motion:gear_smoothing_factor", "12", vec!["gear_smoothing_factor"], json!(12)),
        ("Motion:belt_tensioner", "60", vec!["motion_belt_tensioner"], json!(60)),
        ("Motion:enhanced_gforces", "1", vec!["motion_enhanced_gforces"], json!(1)),
        ("Motion:motion_main_actuators_sway", "80", vec!["motion_main_actuators_sway"], json!(80)),
        ("Motion:thanos_spike_filter_vertical", "300", vec!["thanos_spike_filter_vertical"], json!(300)),
    ] {
        // The rows' writes, whatever the platform offers (the rows the model hides take nothing from the
        // screen; see `hidden_and_disabled_rows_take_no_change`).
        let mut parts = arg.splitn(3, ':').skip(1);
        let (control, part) = (parts.next().unwrap(), parts.next().unwrap_or(""));
        write(&mut app, control, part, value).unwrap();
        assert_eq!(stored(&backend, &path), expected, "{arg}");
    }
    // Rate: the axis follows the rate and its Max Telemetry stores the rate maximum.
    backend.docs.lock().unwrap()["tune"]["max_telemetry_vars"]["pitch_rate"] = json!(30);
    app.refresh_docs();
    dispatch(&mut app, "set", "Motion:pitch_type", "1").unwrap();
    assert_eq!(stored(&backend, &["motion_effects", "pitch_type"]), json!("rate"));
    dispatch(&mut app, "set", "Motion:pitch:max", "25").unwrap();
    assert_eq!(stored(&backend, &["max_telemetry_vars", "pitch_rate"]), json!(25));
    // Reaction Speed also sets the platform's reaction speed; the refresh rate is a platform setting.
    backend.calls.lock().unwrap().clear();
    write(&mut app, "reaction_speed", "", "90").unwrap();
    assert_eq!(stored(&backend, &["motion_reaction_speed"]), json!(90));
    write(&mut app, "refresh_rate", "", "200").unwrap();
    let settings: Vec<_> = backend.patches("settings");
    assert!(settings.iter().any(|p| p["motion"]["reaction_speed"] == json!(90)), "{settings:?}");
    assert!(settings.iter().any(|p| p["motion"]["refresh_rate"] == json!(200)), "{settings:?}");
    drop(app.take_threads());
}

#[test]
fn a_driving_style_sets_the_effects_within_its_range() {
    let backend = FakeBackend::new();
    let mut app = motion(&backend);
    dispatch(&mut app, "set", "Motion:intellitune", "2").unwrap();
    assert_eq!(stored(&backend, &["intellitune_motion_preference"]), json!("Aggressive"));
    for effect in ["sway", "roll", "pitch", "heave"] {
        let value = stored(&backend, &["motion_effects", effect]).as_i64().unwrap();
        assert!((17..=19).contains(&value), "{effect} {value}");
    }
    assert_eq!(stored(&backend, &["motion_effects", "yaw"]), json!(0));
    assert_eq!(stored(&backend, &["motion_effect_smoothing_factor", "roll"]), json!(10));
    drop(app.take_threads());
}

#[test]
fn autotune_runs_its_three_steps_and_cancel_stops_the_capture() {
    let backend = FakeBackend::new();
    let mut app = motion(&backend);
    dispatch(&mut app, "action", "Motion:intellitune:1", "").unwrap();
    assert!(matches!(app.ui.dialog, Some(Dialog::Wizard(WizardStep::Intro))));
    assert!(crate::ui::render(&app, Region::Dialog).contains("Autotune - Step 1/3"));
    drop(app.take_threads());
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(matches!(app.ui.dialog, Some(Dialog::Wizard(WizardStep::Countdown(None)))));
    assert_eq!(app.take_threads().len(), 1, "the count-down runs on its own thread");
    assert!(crate::ui::render(&app, Region::Dialog).contains("data-act=\"dialog-ok\" disabled"));
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    // The review applies each suggested maximum and the chosen preference.
    app.ui.dialog =
        Some(Dialog::Wizard(WizardStep::Review { rows: vec![("pitch".into(), "10".into(), 12)], preference: 0 }));
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(stored(&backend, &["max_telemetry_vars", "pitch"]), json!(12));
    assert_eq!(stored(&backend, &["intellitune_motion_preference"]), json!("Soft"));
    assert!(app.ui.dialog.is_none());
    drop(app.take_threads());
}

// ---- Rows, rules and stored values -----------------------------------------------------------------------

/// A profile with both axis types, so their rows are offered once it loads.
fn with_axis_types(backend: &FakeBackend) {
    let mut docs = backend.docs.lock().unwrap();
    docs["tune"]["motion_effects"]["roll_type"] = json!("angle");
    docs["tune"]["motion_effects"]["pitch_type"] = json!("angle");
}

/// The settings group `index` of the body.
fn group(app: &mut MyApp, index: usize) -> String {
    crate::ui::components::group_markup(&body(app), index)
}

// ---- Yaw VR, controller and Hardware rules ---------------------------------------------------------------

// ---- Autotune --------------------------------------------------------------------------------------------
