//! Tests of the interface: the frame, navigation, theme, language, notifications, profiles, search and help.

use std::collections::BTreeSet;

use serde_json::json;

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::Method;
use crate::host::UiApp;

fn html(app: &MyApp, region: Region) -> String {
    render(app, region)
}

/// The whole page as the browser has it.
fn page(app: &mut MyApp) -> String {
    app.gui.full_html()
}

#[test]
fn theme_switch_applies_at_once_and_keeps_the_screen_and_values() {
    let backend = FakeBackend::new();
    // A game runs, so the Motion values can be edited.
    backend.docs.lock().unwrap()["status"]["session"]["game"] = serde_json::json!("acc");
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Motion);
    dispatch(&mut app, "set", "Motion:pitch", "13").unwrap();
    dispatch(&mut app, "more", "motion:1", "1").unwrap();
    // Settings → App → General → Theme.
    navigate(&mut app, Screen::App);
    let general = html(&app, Region::Main);
    assert!(general.contains("data-arg=\"App:theme\""), "{general}");
    assert!(general.contains("<option value=\"0\" selected>Redline</option>"));
    dispatch(&mut app, "set", "App:theme", "2").unwrap();
    assert_eq!(app.ui.theme, Theme::Vector);
    assert_eq!(backend.docs.lock().unwrap()["settings"]["app"]["theme"], json!("vector"));
    assert!(page(&mut app).contains("class=\"orc vector\""));
    assert_eq!(app.ui.screen, Screen::App, "the screen stays");
    navigate(&mut app, Screen::Motion);
    assert_eq!(crate::backend::num(app.tune(&["motion_effects", "pitch"])), 13.0, "the edited value stays");
    assert!(app.ui.open_more.contains("motion:1"), "open disclosures stay");
    dispatch(&mut app, "theme", "", "apex").unwrap();
    assert!(page(&mut app).contains("class=\"orc apex\""));
    drop(app.take_threads());
}

#[test]
fn navigation_opens_each_section_and_the_page_selector() {
    let mut app = loaded(FakeBackend::new());
    for (group, screen) in
        [("Games", Screen::Pc), ("Hardware", Screen::Hardware), ("Settings", Screen::App), ("Tuning", Screen::Home)]
    {
        dispatch(&mut app, "nav", group, "").unwrap();
        assert_eq!(app.ui.screen, screen);
        assert!(html(&app, Region::Nav).contains(&format!("nav-item active\" data-act=\"nav\" data-arg=\"{group}\"")));
    }
    dispatch(&mut app, "open-tuning", "", "").unwrap();
    assert_eq!(app.ui.screen, Screen::Motion);
    let head = html(&app, Region::Head);
    assert!(!head.contains("<select"), "no page picker: every page of the section is a link");
    assert!(head.contains("class=\"page-tabs\"") && head.contains("data-act=\"screen\" data-arg=\"Routines\""));
    assert!(head.contains("class=\"active\" data-act=\"screen\" data-arg=\"Motion\" aria-current=\"page\""));
    assert!(!head.contains("Player") && !head.contains("Recorder") && !head.contains("Editor"), "no 4D videos");
    dispatch(&mut app, "screen", "Telemetry", "").unwrap();
    assert_eq!(app.ui.screen, Screen::Telemetry);
    // An old page name opens its screen.
    app.goto_page("Setup", "Motion Compensation");
    assert_eq!(app.ui.screen, Screen::Compensation);
    drop(app.take_threads());
}

#[test]
fn language_switcher_selects_the_language_for_every_region() {
    let backend = FakeBackend::new();
    let mut app = loaded(backend.clone());
    dispatch(&mut app, "popup", "language", "").unwrap();
    let menu = html(&app, Region::Popup);
    for (code, name) in shell::LANGUAGES {
        assert!(menu.contains(&format!("data-arg=\"{code}\"")) && menu.contains(name));
    }
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "language", "DE", "").unwrap();
    assert!(backend
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|(m, p, b)| *m == Method::Put && p == "i18n" && b.as_ref() == Some(&json!({"code": "DE"}))));
    assert_eq!(app.ui.popup, None);
    drop(app.take_threads());
}

#[test]
fn save_asks_for_the_level_with_a_vehicle_and_revert_confirms() {
    let backend = FakeBackend::new();
    let mut app = loaded(backend.clone());
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "save", "", "").unwrap();
    assert!(backend
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|(m, p, b)| *m == Method::Post && p == "profile/save" && b.as_ref() == Some(&json!({"level": "game"}))));
    assert!(app.ui.notices.history.iter().any(|n| n.message == "Settings and profile have been saved!"));
    app.ui.session.vehicle = "GT3".into();
    dispatch(&mut app, "save", "", "").unwrap();
    assert!(matches!(app.ui.dialog, Some(dialogs::Dialog::SaveChoice { .. })));
    let dialog = html(&app, Region::Dialog);
    assert!(dialog.contains("Vehicle: GT3") && dialog.contains("Game: "));
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(backend.calls.lock().unwrap().iter().any(|(m, p, b)| *m == Method::Post
        && p == "profile/save"
        && b.as_ref() == Some(&json!({"level": "vehicle", "vehicle": "GT3"}))));
    dispatch(&mut app, "revert", "", "").unwrap();
    assert!(matches!(app.ui.dialog, Some(dialogs::Dialog::Revert)));
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(backend.calls.lock().unwrap().iter().any(|(m, p, _)| *m == Method::Post && p == "profile/cancel"));
    drop(app.take_threads());
}

#[test]
fn manage_profiles_lists_edits_resets_and_exports() {
    let backend = FakeBackend::new();
    let mut app = loaded(backend.clone());
    dispatch(&mut app, "profile", "", "manage").unwrap();
    assert_eq!(app.ui.screen, Screen::Profiles);
    assert!(!app.ui.profiles.entries.is_empty());
    let first = app.ui.profiles.entries[0].clone();
    let body = html(&app, Region::Main);
    assert!(body.contains(&first.name) && body.contains("data-act=\"profile-export-all\""));
    dispatch(&mut app, "profiles-filter", "", "zzzz-no-such-game").unwrap();
    assert!(html(&app, Region::Main).contains("Try another game name."));
    backend.calls.lock().unwrap().clear();
    dispatch(&mut app, "profile-reset", &first.game, "").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(backend
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|(m, p, _)| *m == Method::Delete && p == &format!("tunes/{}", crate::backend::segment(&first.game))));
    dispatch(&mut app, "profile-edit", "acc^GT3 Car", "").unwrap();
    assert!(backend.calls.lock().unwrap().iter().any(|(m, p, b)| *m == Method::Post
        && p == "profile/edit"
        && b.as_ref() == Some(&json!({"game": "acc", "vehicle": "GT3 Car"}))));
    assert_eq!(app.ui.screen, Screen::Home);
    drop(app.take_threads());
}

#[test]
fn search_finds_screens_and_settings() {
    let mut app = loaded(FakeBackend::new());
    dispatch(&mut app, "popup", "search", "").unwrap();
    dispatch(&mut app, "search", "", "Sm").unwrap();
    assert!(html(&app, Region::Popup).contains("Enter 3 or more characters"));
    dispatch(&mut app, "search", "", "smoothing").unwrap();
    let results = html(&app, Region::Popup);
    assert!(results.contains("Overall Smoothing") && results.contains("data-arg=\"Motion:0\""), "{results}");
    app.ui.folded.insert("Motion:5".into());
    app.gui.take_javascript();
    dispatch(&mut app, "search-go", "Motion:5", "").unwrap();
    assert_eq!(app.ui.screen, Screen::Motion);
    assert!(!app.ui.folded.contains("Motion:5"), "the group is unfolded");
    assert!(app.gui.take_javascript().iter().any(|js| js.contains("getElementById('group-5')")), "and scrolled to");
    assert_eq!(app.ui.popup, None);
    drop(app.take_threads());
}

/// Every text the interface shows has an entry in every language: every region of every theme, every screen,
/// and the dialogs.
#[test]
fn every_interface_text_has_an_entry_in_every_language() {
    let backend = FakeBackend::new();
    backend.docs.lock().unwrap()["settings"]["app"]["enable_hapticr"] = json!(true);
    let mut app = loaded(backend.clone());
    backend.translations.lock().unwrap().clear();
    let session = session::Session {
        state: session::State::Telemetry,
        game_key: "acc".into(),
        game: "Assetto Corsa Competizione".into(),
        vehicle: "Car".into(),
        location: String::new(),
        racing: true,
    };
    for theme in Theme::ALL {
        app.ui.theme = theme;
        for screen in Screen::ALL {
            app.ui.screen = screen;
            for region in Region::ALL {
                render(&app, region);
            }
        }
        for tab in 0..3 {
            app.ui.screen = Screen::Home;
            app.ui.tab = tab;
            render(&app, Region::Main);
        }
        app.ui.session = session.clone();
        app.ui.readouts.live = true;
        render(&app, Region::Live);
        app.ui.session.racing = false;
        render(&app, Region::Live);
        app.ui.session = session::Session::default();
        app.ui.readouts.live = false;
    }
    for popup in [Popup::Language, Popup::Search] {
        app.ui.popup = Some(popup);
        app.ui.search = "motion".into();
        render(&app, Region::Popup);
    }
    for dialog in [
        dialogs::Dialog::SaveChoice { vehicle: "Car".into(), game: "acc".into(), choice: 0, library: true },
        dialogs::Dialog::Revert,
        dialogs::Dialog::ProfileConfirm { game: "acc".into(), vehicle: None },
        dialogs::Dialog::ProfileConfirm { game: "acc".into(), vehicle: Some("Car".into()) },
        dialogs::Dialog::Import { name: "x.srs".into() },
        dialogs::Dialog::SoundDevice { notice: 1, devices: vec![("a".into(), "A".into())], selected: 0 },
        dialogs::Dialog::ApplyingFix { default: true, ready: false },
        dialogs::Dialog::ApplyingFix { default: false, ready: true },
        dialogs::Dialog::Companion { url: "http://127.0.0.1:33733".into(), image: String::new() },
        dialogs::Dialog::Wizard(screens::motion::WizardStep::Intro),
        dialogs::Dialog::Wizard(screens::motion::WizardStep::Countdown(Some(3))),
        dialogs::Dialog::Wizard(screens::motion::WizardStep::Capture(30)),
        dialogs::Dialog::Wizard(screens::motion::WizardStep::Review {
            rows: vec![("pitch".into(), "10".into(), 12)],
            preference: 1,
        }),
    ] {
        app.ui.dialog = Some(dialog);
        render(&app, Region::Dialog);
    }
    shortcuts::open(&mut app, &["pitch".to_owned(), "roll".to_owned()]).unwrap();
    if let Some(dialogs::Dialog::Shortcut(editor)) = app.ui.dialog.as_mut() {
        editor.keyboard_denied = true;
        editor.joysticks = vec!["Wheel".into()];
        editor.joystick = "Wheel".into();
    }
    render(&app, Region::Dialog);
    app.ui.dialog = None;
    for (title, message) in [
        ("Changes reverted", "Restored the saved settings."),
        ("Changes reverted", "The profile is no longer being edited."),
        ("Export", "The file opens in your browser for download."),
        ("Motion platform connected", "Review the settings before you resume."),
        ("Autotune", "Autotune complete"),
    ] {
        notices::confirmation(&mut app, title, message);
    }
    app.ui.screen = Screen::Home;
    compare(&mut app);
    inspect(&mut app);
    app.ui.readouts.live = true;
    inspect(&mut app);
    app.ml.hardware_states.insert("Motionbox".into(), ("red".into(), String::new()));
    backend.docs.lock().unwrap()["settings"]["motion"]["model"] = json!("Yaw2 PRO");
    motion_link(&mut app);
    let notice = app.ui.notices.history.last().unwrap().id;
    app.ui.notices.get_mut(notice).unwrap().open = false;
    render(&app, Region::Drawer);
    let looked_up: BTreeSet<String> = backend.translations.lock().unwrap().iter().cloned().collect();
    let missing = crate::app::tests::texts_without_entry(&looked_up, &["Car", "A", "Wheel", "x.srs"]);
    assert_eq!(missing, Vec::<String>::new(), "interface texts without an entry in en.json");
    drop(app.take_threads());
}

// ---- The stand-by lock and its note -----------------------------------------------------------------------

// ---- Save and Revert ---------------------------------------------------------------------------------------

// ---- The active profile ------------------------------------------------------------------------------------

// ---- The rig panel's device modes ------------------------------------------------------------------------

// ---- Search, readouts, the frame's widgets and the action receiver ----------------------------------------

// ---- Settings writes, the game setup check, dialog replacement and the whole search -----------------------
