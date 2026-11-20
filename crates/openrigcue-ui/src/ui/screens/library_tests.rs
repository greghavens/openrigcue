//! Tests of the tuning pages' profile button, as SRS's Cloud Tune button: its place in the page header, the
//! pop-up of the page's profiles for the current game and vehicle, Import, and the confirmation at Save.

use std::sync::{Arc, Mutex};

use openrigcue_config::synced_profiles::Target;
use serde_json::{json, Value};

use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::backend::{Backend, Failure, Method};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

/// A service whose library holds the given entries, all with the same content (or the same read failure).
struct LibraryBackend {
    inner: Arc<FakeBackend>,
    entries: Mutex<Vec<Entry>>,
    content: Mutex<Result<LegacyValue, String>>,
    /// How many times a profile's content was read.
    reads: Mutex<usize>,
    /// The vehicle of the loaded profile, when it differs from the session's.
    loaded_vehicle: Mutex<Option<LegacyValue>>,
    /// When set, a translated text is the text between `«` and `»`.
    marks_translations: Mutex<bool>,
}

impl Backend for LibraryBackend {
    fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        self.inner.call(method, path, body)
    }
    fn cached_profiles(&self) -> Result<Vec<Entry>, Failure> {
        Ok(self.entries.lock().unwrap().clone())
    }
    fn cached_profile(&self, id: &str) -> Result<(Entry, LegacyValue), Failure> {
        *self.reads.lock().unwrap() += 1;
        let entry = self.entries.lock().unwrap().iter().find(|e| e.id == id).cloned().unwrap();
        let content = self.content.lock().unwrap().clone().map_err(|detail| Failure { status: 500, detail })?;
        Ok((entry, content))
    }
    fn active_profile_vehicle(&self) -> Result<LegacyValue, Failure> {
        match self.loaded_vehicle.lock().unwrap().clone() {
            Some(vehicle) => Ok(vehicle),
            None => self.inner.active_profile_vehicle(),
        }
    }
    fn upload(&self, path: &str, bytes: Vec<u8>) -> Result<Value, Failure> {
        self.inner.upload(path, bytes)
    }
    fn fetch(&self, path: &str) -> Result<(Vec<u8>, String), Failure> {
        self.inner.fetch(path)
    }
    fn translate(&self, text: &str) -> String {
        if *self.marks_translations.lock().unwrap() {
            format!("«{text}»")
        } else {
            self.inner.translate(text)
        }
    }
    fn excluded_strings(&self) -> Vec<String> {
        Vec::new()
    }
}

fn entry(id: &str, game: &str, page: Category) -> Entry {
    Entry {
        id: id.into(),
        target: Target { game: game.into(), page, vehicle: Vehicle::Game(0) },
        source_vehicle: Some(Vehicle::Game(0)),
        author: "A. Driver".into(),
        description: "DOF REALITY [H3]".into(),
        kind: String::new(),
        likes: None,
        downloads: None,
        order: None,
        version: "4".into(),
        state: FileState::Ready,
    }
}

/// The app with "ac" running, HapticR enabled and a library of the given entries whose content is the
/// current tune; no screen is opened.
fn library(entries: Vec<Entry>) -> (MyApp, Arc<LibraryBackend>) {
    let inner = FakeBackend::new();
    inner.docs.lock().unwrap()["status"]["session"]["game"] = json!("ac");
    inner.docs.lock().unwrap()["settings"]["app"]["enable_hapticr"] = json!(true);
    let mut app = loaded(inner.clone());
    let content = LegacyValue::from(inner.docs.lock().unwrap()["tune"].clone());
    let backend = Arc::new(LibraryBackend {
        inner,
        entries: Mutex::new(entries),
        content: Mutex::new(Ok(content)),
        reads: Mutex::new(0),
        loaded_vehicle: Mutex::new(None),
        marks_translations: Mutex::new(false),
    });
    app.backend = backend.clone();
    (app, backend)
}

/// The app on the page of `category` with its profile pop-up open, from its header button; the library holds
/// one Ready entry "entry" of `category` for "ac".
fn single(category: Category) -> (MyApp, Arc<LibraryBackend>) {
    let (mut app, backend) = library(vec![entry("entry", "ac", category)]);
    open_from_header(&mut app, category);
    (app, backend)
}

/// Opens the page of `category` and clicks its header's profile button.
fn open_from_header(app: &mut MyApp, category: Category) {
    let screen = screen_of(category);
    navigate(app, screen);
    dispatch(app, "library", &format!("open:{}", screen.key()), "").unwrap();
}

fn reads(backend: &LibraryBackend) -> usize {
    *backend.reads.lock().unwrap()
}

/// The pop-up as drawn.
fn popup(app: &MyApp) -> String {
    crate::ui::render(app, Region::Dialog)
}

/// The newest notice's message.
fn last_message(app: &MyApp) -> String {
    app.ui.notices.history.last().map(|n| n.message.clone()).unwrap_or_default()
}

/// The profile saves the service received.
fn saves(backend: &LibraryBackend) -> Vec<Value> {
    let calls = backend.inner.calls.lock().unwrap();
    calls.iter().filter(|(_, path, _)| path == "profile/save").map(|(_, _, body)| body.clone().unwrap()).collect()
}

const SAVE_ALERT: &str = "Confirm to adopt this cloud share profile in place of your current one; test it before saving. Cancel throws the changes away (PROFILE IN USE box).";

fn tune(backend: &LibraryBackend) -> Value {
    backend.inner.docs.lock().unwrap()["tune"].clone()
}

/// Each page with profiles has SRS's profile button at the right of its header and none at the bottom; it
/// opens the pop-up over the page (the page stays), which lists the page's profile with SRS's columns
/// without reading a profile's content or contacting the network. A page without profiles has no button.
#[test]
fn each_page_has_the_profile_button_in_its_header_and_it_opens_the_popup_over_the_page() {
    for category in CATEGORIES {
        let screen = screen_of(category);
        let (mut app, backend) = library(vec![entry("entry", "ac", category)]);
        navigate(&mut app, screen);
        let heading = crate::ui::screens::heading(&app);
        assert!(
            heading.contains(&format!(
                "data-act=\"library\" data-arg=\"open:{}\" title=\"Professional Tuned Profile\"",
                screen.key()
            )),
            "{heading}"
        );
        let body = crate::ui::screens::main(&app);
        assert!(!body.contains("data-act=\"library\"") && !body.contains("Downloaded profiles"), "{screen:?}");
        dispatch(&mut app, "library", &format!("open:{}", screen.key()), "").unwrap();
        assert_eq!(app.ui.screen, screen, "the page stays");
        assert_eq!(tuning::open_one(&app), Some(&Dialog::Library));
        let html = popup(&app);
        assert!(html.contains("<dialog") && html.contains("data-modal"), "a pop-up");
        for head in ["Alias", "Description", "Import", "Likes", "Downloads"] {
            assert!(html.contains(&format!("<th scope=\"col\">{head}</th>")), "{head}");
        }
        assert!(html.contains("<td class=\"count\">—</td><td class=\"count\">—</td>"), "no counts synced yet");
        assert!(!html.contains(">Type<"), "no Type column without a vehicle");
        assert!(html.contains("<td translate=\"no\">A. Driver</td><td translate=\"no\">DOF REALITY [H3]</td>"));
        assert!(html.contains("data-arg=\"import:0\">Import<"), "{html}");
        assert_eq!(reads(&backend), 0);
        assert!(!backend.inner.calls.lock().unwrap().iter().any(|(_, path, _)| path.contains("cloud")));
        drop(app.take_threads());
    }
    let (mut app, _backend) = library(Vec::new());
    navigate(&mut app, Screen::Wind);
    assert!(!crate::ui::screens::heading(&app).contains("profile-button"));
    drop(app.take_threads());
}

/// The pop-up lists only the page's profiles for the current game (and the selected vehicle), the search
/// keeps those whose alias or description matches, and Close leaves the page as it was.
#[test]
fn the_popup_lists_the_page_profiles_for_the_current_game_and_the_search_filters_them() {
    let (mut app, backend) = library(vec![
        entry("shakers", "ac", Category::Shakers),
        entry("belt", "ac", Category::Belt),
        Entry {
            author: "Second Author".into(),
            description: "Other rig".into(),
            ..entry("belt2", "ac", Category::Belt)
        },
        entry("other-game", "gt7", Category::Belt),
        Entry {
            target: Target { vehicle: Vehicle::Named("Some car".into()), ..entry("x", "ac", Category::Belt).target },
            ..entry("car", "ac", Category::Belt)
        },
    ]);
    open_from_header(&mut app, Category::Belt);
    let before = tune(&backend);
    let html = popup(&app);
    assert_eq!(html.matches("data-arg=\"import:").count(), 2, "{html}");
    assert!(html.contains("import:1\"") && html.contains("import:2\""));
    dispatch(&mut app, "library", "filter", "second").unwrap();
    let html = popup(&app);
    assert!(html.contains("value=\"second\""), "the search keeps its text");
    assert!(!html.contains("import:1\"") && html.contains("import:2\""));
    dispatch(&mut app, "library", "filter", "dof reality").unwrap();
    assert!(popup(&app).contains("import:1\"") && !popup(&app).contains("import:2\""));
    dispatch(&mut app, "library", "filter", "nothing like it").unwrap();
    assert!(popup(&app).contains("No downloaded profiles here yet."));
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    assert_eq!(app.ui.screen, Screen::Belt);
    assert_eq!(tune(&backend), before);
    assert_eq!(reads(&backend), 0);
    // Opening it again starts with an empty search.
    open_from_header(&mut app, Category::Belt);
    assert!(popup(&app).contains("value=\"\""));
    drop(app.take_threads());
}

/// The synced Likes and Downloads show in their columns, the listing's own Type in the Type column.
#[test]
fn synced_counts_and_type_are_shown() {
    let (mut app, backend) = library(vec![Entry {
        kind: "Pro tune".into(),
        likes: Some(12),
        downloads: Some(340),
        ..entry("entry", "ac", Category::Belt)
    }]);
    backend.inner.docs.lock().unwrap()["status"]["session"]["vehicle"] = json!("Some car");
    open_from_header(&mut app, Category::Belt);
    let html = popup(&app);
    assert!(html.contains("<td translate=\"no\">Pro tune</td>"), "{html}");
    assert!(html.contains("<td class=\"count\">12</td><td class=\"count\">340</td>"), "{html}");
    drop(app.take_threads());
}

/// With a vehicle selected the pop-up has SRS's Type column and lists the vehicle's profiles with the game's.
#[test]
fn a_selected_vehicle_adds_the_type_column_and_its_profiles() {
    let (mut app, backend) = library(vec![
        entry("game", "ac", Category::Belt),
        Entry {
            target: Target { vehicle: Vehicle::Named("Some car".into()), ..entry("x", "ac", Category::Belt).target },
            ..entry("car", "ac", Category::Belt)
        },
    ]);
    backend.inner.docs.lock().unwrap()["status"]["session"]["vehicle"] = json!("Some car");
    open_from_header(&mut app, Category::Belt);
    let html = popup(&app);
    assert!(html.contains("<th scope=\"col\">Type</th>"), "{html}");
    assert!(
        html.contains("<td translate=\"no\">All vehicles</td>") && html.contains("<td translate=\"no\">Some car</td>")
    );
    assert_eq!(html.matches("data-arg=\"import:").count(), 2);
    drop(app.take_threads());
}

/// For each category Import sets the page's value (a whole number stays one) and leaves the other categories,
/// closes the pop-up, says "Profile imported successfully!" and saves nothing; Save will ask first.
#[test]
fn import_sets_the_page_values_closes_the_popup_and_says_so() {
    for (category, table, key) in [
        (Category::Belt, "", "belt_surge"),
        (Category::Shakers, "shaker_effects", "gear"),
        (Category::Rumble, "rumble_effects", "brake_gear"),
        (Category::Haptic, "haptic_effects", "wheel_gear"),
    ] {
        let (mut app, backend) = single(category);
        let before = tune(&backend);
        let mut content = before.clone();
        if table.is_empty() {
            content[key] = json!(17);
        } else {
            content[table][key] = json!(17);
        }
        *backend.content.lock().unwrap() = Ok(content.into());
        dispatch(&mut app, "library", "import:0", "").unwrap();
        let after = tune(&backend);
        let actual = if table.is_empty() { &after[key] } else { &after[table][key] };
        assert_eq!(actual, &json!(17), "{category:?} {key}");
        assert_eq!(after["motion_max_power"], before["motion_max_power"]);
        assert_eq!(after["speed_factor"], before["speed_factor"]);
        assert!(app.ui.dialog.is_none(), "the pop-up closes");
        assert_eq!(app.ui.screen, screen_of(category), "the page stays");
        assert_eq!(last_message(&app), "Profile imported successfully!");
        assert!(app.ui.tuning.library_applied, "Save asks to adopt it");
        assert!(saves(&backend).is_empty());
        assert_eq!(reads(&backend), 1);
        drop(app.take_threads());
    }
}

/// Import reads the file and checks the game again: an edited file or another game writes nothing, is
/// explained, and the pop-up stays open.
#[test]
fn import_checks_the_file_and_the_game_before_writing() {
    for changed_file in [false, true] {
        let (mut app, backend) = single(Category::Belt);
        let before = tune(&backend);
        if changed_file {
            *backend.content.lock().unwrap() = Err("The downloaded file was edited".into());
        } else {
            backend.inner.docs.lock().unwrap()["status"]["session"]["game"] = json!("gt7");
        }
        dispatch(&mut app, "library", "import:0", "").unwrap();
        assert_eq!(tune(&backend), before);
        let expected = if changed_file {
            "The downloaded file was edited"
        } else {
            "The active game or vehicle changed; select the profile again."
        };
        assert_eq!(last_message(&app), expected);
        assert!(!app.ui.tuning.library_applied);
        assert_eq!(tuning::open_one(&app), Some(&Dialog::Library), "the pop-up stays open");
        drop(app.take_threads());
    }
}

/// A profile for the selected vehicle is not imported while that vehicle's controls are still loading.
#[test]
fn a_vehicle_profile_waits_for_the_loaded_vehicle() {
    let (mut app, backend) = library(vec![Entry {
        target: Target { vehicle: Vehicle::Named("new car".into()), ..entry("x", "ac", Category::Belt).target },
        ..entry("entry", "ac", Category::Belt)
    }]);
    backend.inner.docs.lock().unwrap()["status"]["session"]["vehicle"] = json!("new car");
    *backend.loaded_vehicle.lock().unwrap() = Some("old car".into());
    open_from_header(&mut app, Category::Belt);
    let before = tune(&backend);
    dispatch(&mut app, "library", "import:0", "").unwrap();
    assert_eq!(tune(&backend), before);
    assert_eq!(
        last_message(&app),
        "The selected vehicle’s tuning controls are still loading. Try again after they refresh."
    );
    *backend.loaded_vehicle.lock().unwrap() = Some("new car".into());
    dispatch(&mut app, "library", "import:0", "").unwrap();
    assert_eq!(last_message(&app), "Profile imported successfully!");
    drop(app.take_threads());
}

/// A missing, locally edited or invalid file is listed, its Import disabled with the reason.
#[test]
fn missing_edited_and_invalid_files_are_listed_but_cannot_be_imported() {
    for (state, text) in [
        (FileState::Missing, "Missing file"),
        (FileState::Edited, "Locally edited — not applied"),
        (FileState::Invalid("Invalid profile ZIP".into()), "Invalid profile ZIP"),
    ] {
        let (mut app, backend) = library(vec![Entry { state, ..entry("entry", "ac", Category::Motion) }]);
        open_from_header(&mut app, Category::Motion);
        let html = popup(&app);
        assert!(html.contains(&format!("data-arg=\"import:0\" title=\"{text}\" disabled>")), "{html}");
        assert_eq!(reads(&backend), 0);
        drop(app.take_threads());
    }
}

/// The fixed texts go through the translation; the alias, the description, a named vehicle and a validation
/// message are shown as they are.
#[test]
fn fixed_texts_are_translated_and_names_are_not() {
    let (mut app, backend) = library(vec![
        Entry { state: FileState::Invalid("bad tune".into()), ..entry("entry", "ac", Category::Belt) },
        Entry {
            target: Target { vehicle: Vehicle::Named("Some car".into()), ..entry("x", "ac", Category::Belt).target },
            ..entry("car", "ac", Category::Belt)
        },
    ]);
    backend.inner.docs.lock().unwrap()["status"]["session"]["vehicle"] = json!("Some car");
    *backend.marks_translations.lock().unwrap() = true;
    navigate(&mut app, Screen::Belt);
    assert!(crate::ui::screens::heading(&app).contains("title=\"«Professional Tuned Profile»\""));
    dispatch(&mut app, "library", "open:Belt", "").unwrap();
    let html = popup(&app);
    for head in ["Alias", "Description", "Type", "Import", "Likes", "Downloads"] {
        assert!(html.contains(&format!("<th scope=\"col\">«{head}»</th>")), "{head}: {html}");
    }
    assert!(html.contains("<td translate=\"no\">A. Driver</td><td translate=\"no\">DOF REALITY [H3]</td>"));
    assert!(
        html.contains("<td translate=\"no\">«All vehicles»</td>")
            && html.contains("<td translate=\"no\">Some car</td>")
    );
    assert!(html.contains("title=\"bad tune\" disabled>«Import»<"), "{html}");
    drop(app.take_threads());
}

/// Every text the button and the pop-up show has a translation entry.
#[test]
fn the_profile_texts_have_entries() {
    let (mut app, backend) = single(Category::Belt);
    backend.inner.translations.lock().unwrap().clear();
    crate::ui::screens::heading(&app);
    popup(&app);
    app.ui.tuning.library.clear();
    popup(&app);
    dispatch(&mut app, "library", "open:Belt", "").unwrap();
    dispatch(&mut app, "library", "import:0", "").unwrap();
    crate::ui::render(&app, Region::Toasts);
    let looked_up = backend.inner.translations.lock().unwrap().iter().cloned().collect();
    assert_eq!(crate::app::tests::texts_without_entry(&looked_up, &[]), Vec::<String>::new());
    drop(app.take_threads());
}

/// Profiles has no way into the library (in SRS it opens from a tuning page); an empty library says so, and
/// nothing is read.
#[test]
fn profiles_has_no_library_button_and_an_empty_library_says_so() {
    let (mut app, backend) = library(Vec::new());
    navigate(&mut app, Screen::Profiles);
    assert!(!crate::ui::screens::main(&app).contains("profile-library"));
    open_from_header(&mut app, Category::Motion);
    assert!(
        popup(&app).contains("No downloaded profiles here yet. Sync your library first; browsing never contacts SRS.")
    );
    assert_eq!(reads(&backend), 0);
    drop(app.take_threads());
}

/// After an import Save asks to adopt the profile even at game level (with the game as the only choice) and
/// saves once confirmed; the next game-level Save is direct again.
#[test]
fn an_imported_profile_is_confirmed_once_at_save() {
    let (mut app, backend) = single(Category::Belt);
    assert_eq!(app.ui.session.vehicle, "");
    dispatch(&mut app, "library", "import:0", "").unwrap();
    assert!(app.ui.tuning.library_applied);
    dispatch(&mut app, "save", "", "").unwrap();
    assert!(matches!(app.ui.dialog, Some(crate::ui::dialogs::Dialog::SaveChoice { library: true, .. })));
    let dialog = crate::ui::dialogs::render(&app);
    assert!(dialog.contains(SAVE_ALERT), "{dialog}");
    assert!(dialog.contains(">Game: ac<") && !dialog.contains("Vehicle: "), "{dialog}");
    assert!(saves(&backend).is_empty());
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(saves(&backend), [json!({"level": "game"})]);
    assert!(!app.ui.tuning.library_applied);
    dispatch(&mut app, "save", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    assert!(!crate::ui::dialogs::render(&app).contains(SAVE_ALERT));
    assert_eq!(saves(&backend).len(), 2);
    drop(app.take_threads());
}

/// Closing the Save dialog keeps the confirmation; a confirmed Revert ends it and has the service reload the
/// stored profile.
#[test]
fn the_import_confirmation_survives_a_closed_save_and_ends_with_a_revert() {
    let (mut app, backend) = single(Category::Belt);
    dispatch(&mut app, "library", "import:0", "").unwrap();
    dispatch(&mut app, "save", "", "").unwrap();
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    assert!(app.ui.tuning.library_applied);
    dispatch(&mut app, "save", "", "").unwrap();
    assert!(matches!(app.ui.dialog, Some(crate::ui::dialogs::Dialog::SaveChoice { library: true, .. })));
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    // Outside an edit Revert asks first; only the confirmation ends the import's confirmation.
    dispatch(&mut app, "revert", "", "").unwrap();
    assert!(matches!(app.ui.dialog, Some(crate::ui::dialogs::Dialog::Revert)));
    assert!(app.ui.tuning.library_applied);
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(!app.ui.tuning.library_applied);
    assert!(backend.inner.calls.lock().unwrap().iter().any(|(_, path, _)| path == "profile/cancel"));
    dispatch(&mut app, "save", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    assert_eq!(saves(&backend).len(), 1);
    drop(app.take_threads());
}

/// A refused import does not ask for the confirmation; Revert during an edit ends it at once.
#[test]
fn a_refused_import_sets_no_confirmation_and_an_edit_revert_ends_it() {
    let (mut app, backend) = single(Category::Belt);
    *backend.content.lock().unwrap() = Err("The downloaded file was edited".into());
    dispatch(&mut app, "library", "import:0", "").unwrap();
    assert!(!app.ui.tuning.library_applied);
    *backend.content.lock().unwrap() = Ok(LegacyValue::from(tune(&backend)));
    dispatch(&mut app, "library", "import:0", "").unwrap();
    assert!(app.ui.tuning.library_applied);
    backend.inner.docs.lock().unwrap()["status"]["controls"]["profile_edit"] = json!({"game": "ac"});
    dispatch(&mut app, "revert", "", "").unwrap();
    assert!(app.ui.dialog.is_none());
    assert!(!app.ui.tuning.library_applied);
    assert!(backend.inner.calls.lock().unwrap().iter().any(|(m, p, _)| *m == Method::Delete && p == "profile/edit"));
    assert!(saves(&backend).is_empty());
    drop(app.take_threads());
}

/// Motion applies the file's motion values and leaves shakers, belt and wind.
#[test]
fn motion_applies_its_values_and_leaves_shakers_belt_and_wind() {
    let (mut app, backend) = single(Category::Motion);
    let before = tune(&backend);
    let mut content = before.clone();
    content["motion_max_power"] = json!(63);
    content["motion_enhanced_gforces"] = json!(1);
    content["gear_smoothing_factor"] = json!(21);
    content["min_traction_loss_activation"] = json!(10);
    content["motion_smoothing_factor"] = json!(42);
    content["motion_boost_factor"] = json!(7);
    content["motion_effect_smoothing_factor"] =
        json!({"surge":0,"sway":0,"traction_loss":0,"traction_loss_front":0,"roll":0,"heave":0,"pitch":0,"yaw":0});
    apply_to_current(&mut app, Category::Motion, &content.into()).unwrap();
    let after = tune(&backend);
    assert_eq!(after["motion_max_power"], json!(63));
    assert_eq!(after["motion_smoothing_factor"], json!(42));
    assert_eq!(after["shaker_effects"], before["shaker_effects"]);
    assert_eq!(after["belt_surge"], before["belt_surge"]);
    assert_eq!(after["power_wind_max_speed_perc"], before["power_wind_max_speed_perc"]);
    drop(app.take_threads());
}

/// Applied values go through their controls: sliders round to their steps within their ranges, spin boxes keep
/// within theirs, and a switch takes only a yes or no word (so "no" is off and other words change nothing).
#[test]
fn applied_values_go_through_their_controls() {
    // Shakers.
    let (mut app, backend) = single(Category::Shakers);
    backend.inner.docs.lock().unwrap()["tune"]["shaker_switch"]["engine"] = json!(true);
    backend.inner.docs.lock().unwrap()["tune"]["shaker_switch"]["gear"] = json!(true);
    app.refresh_docs();
    let mut content = tune(&backend);
    content["shaker_effects"]["engine"] = json!(25);
    content["shaker_effects"]["gear"] = json!(7.6);
    content["shaker_switch"]["engine"] = json!("no");
    content["shaker_switch"]["gear"] = json!("maybe");
    apply_to_current(&mut app, Category::Shakers, &content.into()).unwrap();
    let after = tune(&backend);
    assert_eq!(after["shaker_effects"]["engine"], json!(20));
    assert_eq!(after["shaker_effects"]["gear"], json!(8));
    assert_eq!(after["shaker_switch"]["engine"], json!(false), "no is off");
    assert_eq!(after["shaker_switch"]["gear"], json!(true), "a word that is no yes or no changes nothing");
    drop(app.take_threads());
    // Belt: the yes / no switches and the sliders' ranges.
    let (mut app, backend) = single(Category::Belt);
    backend.inner.docs.lock().unwrap()["tune"]["belt_surge_enabled"] = json!(0);
    backend.inner.docs.lock().unwrap()["tune"]["belt_heave_reverse"] = json!(1);
    app.refresh_docs();
    let mut content = tune(&backend);
    content["belt_surge_enabled"] = json!("yes");
    content["belt_heave_reverse"] = json!("no");
    content["belt_surge"] = json!(0);
    content["belt_heave_smoothing"] = json!(140);
    apply_to_current(&mut app, Category::Belt, &content.into()).unwrap();
    let after = tune(&backend);
    assert_eq!(after["belt_surge_enabled"], json!(1));
    assert_eq!(after["belt_heave_reverse"], json!(0));
    assert_eq!(after["belt_surge"], json!(1));
    assert_eq!(after["belt_heave_smoothing"], json!(100));
    drop(app.take_threads());
    // SIM3D: an effect's switch that is no yes or no word is switched on; the fade range is ordered.
    let (mut app, backend) = single(Category::Rumble);
    backend.inner.docs.lock().unwrap()["tune"]["rumble_switch"]["brake_gear"] = json!(false);
    app.refresh_docs();
    let mut content = tune(&backend);
    content["rumble_switch"]["brake_gear"] = json!("maybe");
    content["rumble_effects"]["brake_gear"] = json!(33);
    content["rumble_effects"]["rpm_start_fading"] = json!(90);
    content["rumble_effects"]["rpm_stop_fading"] = json!(80);
    apply_to_current(&mut app, Category::Rumble, &content.into()).unwrap();
    let after = tune(&backend);
    assert_eq!(after["rumble_switch"]["brake_gear"], json!(true));
    assert_eq!(after["rumble_effects"]["brake_gear"], json!(20));
    assert_eq!(
        (after["rumble_effects"]["rpm_start_fading"].clone(), after["rumble_effects"]["rpm_stop_fading"].clone()),
        (json!(80), json!(90))
    );
    drop(app.take_threads());
    // Motion: Max Telemetry within its range, "no" off, an unknown axis type follows the rate.
    let (mut app, backend) = single(Category::Motion);
    {
        let mut docs = backend.inner.docs.lock().unwrap();
        docs["tune"]["motion_switch"]["sway"] = json!(true);
        docs["tune"]["max_telemetry_vars"]["roll_rate"] = json!(9);
    }
    app.refresh_docs();
    let mut content = tune(&backend);
    content["motion_switch"]["sway"] = json!("no");
    content["max_telemetry_vars"]["sway"] = json!(5000);
    content["motion_effects"]["sway"] = json!(30);
    content["motion_effects"]["roll_type"] = json!("sideways");
    content["min_traction_loss_activation"] = json!(-9);
    apply_to_current(&mut app, Category::Motion, &content.into()).unwrap();
    let after = tune(&backend);
    assert_eq!(after["motion_switch"]["sway"], json!(false));
    assert_eq!(after["max_telemetry_vars"]["sway"], json!(1800));
    assert_eq!(after["motion_effects"]["sway"].as_f64(), Some(20.0), "the service keeps effects as floats");
    assert_eq!(after["motion_effects"]["roll_type"], json!("rate"));
    assert_eq!(after["min_traction_loss_activation"].as_f64(), Some(0.0));
    assert!(!app.ui.tuning.motion_hidden.contains("roll_type"));
    drop(app.take_threads());
}

/// A file without the category's values writes the defaults: shakers 0, SIM3D and HapticR effects 10, as
/// whole numbers; other categories stay.
#[test]
fn missing_values_get_the_category_defaults() {
    for (category, table, key, expected) in [
        (Category::Shakers, "shaker_effects", "gear", json!(0)),
        (Category::Rumble, "rumble_effects", "brake_gear", json!(10)),
        (Category::Haptic, "haptic_effects", "wheel_gear", json!(10)),
    ] {
        let (mut app, backend) = single(category);
        let before = tune(&backend);
        apply_to_current(&mut app, category, &LegacyValue::from(json!({}))).unwrap();
        let after = tune(&backend);
        assert_eq!(after["belt_surge"], before["belt_surge"]);
        assert_eq!(after["motion_max_power"], before["motion_max_power"]);
        // The number is what counts: a value its control already holds is not written again.
        assert_eq!(after[table][key].as_f64(), expected.as_f64(), "{category:?}");
        drop(app.take_threads());
    }
}
