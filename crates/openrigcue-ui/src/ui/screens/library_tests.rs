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

fn tune(backend: &LibraryBackend) -> Value {
    backend.inner.docs.lock().unwrap()["tune"].clone()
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
