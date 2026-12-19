//! Tests of Games → PC and Games → Console: the list, search and pages, the Setup dialog (patch, instructions,
//! port, forwarding, other launchers), the refusals while a game runs, the PlayStation address, the game
//! detection, the start-up, the failures of the service's list and the texts of every theme.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::*;
use crate::app::tests::FakeBackend;
use crate::backend::{Backend, Failure, Method};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate};

/// The app's fake service plus the games routes.
struct GamesBackend {
    inner: Arc<FakeBackend>,
    calls: Mutex<Vec<(Method, String, Option<Value>)>>,
    /// The patch answer: `None` succeeds, else the failure's status and text.
    patch_failure: Mutex<Option<(u16, String)>>,
    restart_required: Mutex<bool>,
    table_error: Mutex<bool>,
    pc_rows: Mutex<Vec<Value>>,
    /// The answer of both lists (`GET games?page=`), in place of the rows above.
    table_answer: Mutex<Option<Value>>,
    /// `PUT games/detection` fails.
    detection_error: Mutex<bool>,
    /// `GET games/bridge-path` fails.
    bridge_error: Mutex<bool>,
}

fn row(key: &str, name: &str, status: &str, entry_type: &str, port_key: Option<&str>) -> Value {
    json!({"key": key, "name": name, "status": status, "entry_type": entry_type, "port_key": port_key})
}

impl GamesBackend {
    fn new() -> Arc<GamesBackend> {
        let inner = FakeBackend::new();
        {
            let mut docs = inner.docs.lock().unwrap();
            docs["settings"]["network_ports"] = json!({"f12020": 20782, "gt7": 33740});
            docs["settings"]["port_forwarding"] = json!({"gt7": ["127.0.0.1:20000"]});
            docs["settings"]["app"]["playstation_address"] = json!("");
            docs["games/bridge-path"] = json!({"bridge": "/opt/bridge.exe", "launch_helper": "/opt/launch", "launch_option": "/opt/launch %command%", "bridge_present": false});
        }
        let mut pc = vec![
            row("ac", "Assetto Corsa", "ready_to_play", "ready_to_play", None),
            row("f12020", "F1 2020", "config", "config", Some("f12020")),
            row("iracing", "IRacing", "not_installed", "config", None),
        ];
        pc[0]["bridge"] = json!(true);
        for i in 0..5 {
            pc.push(row(&format!("g{i}"), &format!("Game {i}"), "ready_to_play", "ready_to_play", None));
        }
        Arc::new(GamesBackend {
            inner,
            calls: Mutex::new(Vec::new()),
            patch_failure: Mutex::new(None),
            restart_required: Mutex::new(true),
            table_error: Mutex::new(false),
            pc_rows: Mutex::new(pc),
            table_answer: Mutex::new(None),
            detection_error: Mutex::new(false),
            bridge_error: Mutex::new(false),
        })
    }

    fn calls_to(&self, method: Method, path: &str) -> Vec<Option<Value>> {
        self.calls.lock().unwrap().iter().filter(|(m, p, _)| *m == method && p == path).map(|c| c.2.clone()).collect()
    }

    fn detections(&self) -> Vec<Value> {
        self.calls_to(Method::Put, "games/detection").into_iter().map(|b| b.unwrap()["entry"].clone()).collect()
    }

    fn run_game(&self, game: &str) {
        self.inner.docs.lock().unwrap()["status"]["session"]["game"] = json!(game);
    }
}

impl Backend for GamesBackend {
    fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        self.calls.lock().unwrap().push((method, path.to_owned(), body.clone()));
        if path.starts_with("games?page=") {
            if let Some(answer) = self.table_answer.lock().unwrap().as_ref() {
                return Ok(answer.clone());
            }
        }
        if path == "games/detection" && *self.detection_error.lock().unwrap() {
            return Err(Failure { status: 500, detail: "KeyError: 'vehicle_name'".into() });
        }
        if path == "games/bridge-path" && *self.bridge_error.lock().unwrap() {
            return Err(Failure { status: 500, detail: "i/o error".into() });
        }
        if path.starts_with("games?page=") && *self.table_error.lock().unwrap() {
            return Ok(
                json!({"rows": [row("ac", "Assetto Corsa", "ready_to_play", "ready_to_play", None)], "error": "f12020: permission denied"}),
            );
        }
        match path {
            "games?page=PC" => Ok(Value::Array(self.pc_rows.lock().unwrap().clone())),
            "games?page=Console" => Ok(json!([
                row("testmode", "*Stand By Mode", "ready_to_play", "ready_to_play", None),
                row("f12020", "F1 2020", "instructions", "config", Some("f12020")),
                row("gt7", "Grand Turismo 7 PS4/PS5", "instructions", "instructions", Some("gt7")),
            ])),
            "games/detection" => Ok(Value::Null),
            "games/bridge-path" => Ok(self.inner.docs.lock().unwrap()["games/bridge-path"].clone()),
            p if p.starts_with("games/") && p.ends_with("/patch?restart_steam=true") => Ok(Value::Null),
            p if p.starts_with("games/") && p.ends_with("/launch-options") => {
                Ok(json!({"launch_options": "/b/openrigcue-bridge-run %command% -x \"y\""}))
            }
            p if p.starts_with("games/") && p.ends_with("/patch") => match self.patch_failure.lock().unwrap().clone() {
                Some((status, detail)) => Err(Failure { status, detail }),
                None => Ok(Value::Null),
            },
            p if p.starts_with("games/") && p.ends_with("/port") => {
                Ok(json!({"restart_required": *self.restart_required.lock().unwrap()}))
            }
            _ => self.inner.call(method, path, body),
        }
    }

    fn upload(&self, path: &str, bytes: Vec<u8>) -> Result<Value, Failure> {
        self.inner.upload(path, bytes)
    }

    fn fetch(&self, path: &str) -> Result<(Vec<u8>, String), Failure> {
        self.calls.lock().unwrap().push((Method::Get, path.to_owned(), None));
        if path.starts_with("games/gt7/instructions") {
            Ok((b"<p>Port 33740 on 127.0.0.1</p>".to_vec(), String::new()))
        } else {
            Err(Failure { status: 404, detail: "no instructions page".into() })
        }
    }

    fn translate(&self, text: &str) -> String {
        self.inner.translate(text)
    }

    fn excluded_strings(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The app after the page load and one main-loop pass, on a screen.
fn app_on(backend: &Arc<GamesBackend>, screen: Screen) -> MyApp {
    let mut app = MyApp::new(backend.clone());
    let body = app.gui.create("body", "BODY");
    let root = app.main(body);
    app.gui.set_root(root);
    crate::remi::gui::dispatch(&mut app, body, "onload", &Default::default());
    app.main_loop_pass();
    drop(app.take_threads());
    navigate(&mut app, screen);
    backend.calls.lock().unwrap().clear();
    app
}

fn index_of(app: &MyApp, console: bool, key: &str) -> usize {
    app.ui.devices.games.list(console).games.iter().position(|g| g.key == key).unwrap()
}

fn warnings(app: &MyApp) -> Vec<(String, String)> {
    app.ui
        .notices
        .history
        .iter()
        .filter(|n| n.severity == Severity::Warning)
        .map(|n| (n.title.clone(), n.message.clone()))
        .collect()
}

#[test]
fn the_pc_list_pages_six_games_and_searches() {
    let backend = GamesBackend::new();
    let mut app = app_on(&backend, Screen::Pc);
    assert_eq!(backend.calls_to(Method::Get, "games?page=PC").len(), 0, "read before the calls were cleared");
    let html = main(&app);
    assert!(html.to_lowercase().contains("pc games"), "the panel title in the theme's capitals");
    assert!(html.contains("1–6 / 8") && html.contains(">Assetto Corsa<"));
    assert!(!html.contains(">Game 4<"), "the seventh game is on the next page");
    // A game not installed has nothing to set up.
    let iracing = index_of(&app, false, "iracing");
    assert!(html.contains(&format!("data-arg=\"PC:setup:{iracing}\" disabled")));
    assert!(html.contains(">Not installed<") && html.contains(">Config<"));
    dispatch(&mut app, "action", "PC:page-next:", "").unwrap();
    let html = main(&app);
    assert!(html.contains("7–8 / 8") && html.contains(">Game 4<"));
    // Search resets to the first page and matches names only (case-insensitive).
    dispatch(&mut app, "set", "PC:search", "f1").unwrap();
    let html = main(&app);
    assert!(html.contains(">F1 2020<") && html.contains("1–1 / 1") && !html.contains(">Assetto Corsa<"));
    dispatch(&mut app, "set", "PC:search", "not installed").unwrap();
    assert!(main(&app).contains("No matches"), "a status text matches no game");
    dispatch(&mut app, "set", "PC:search", "zzz").unwrap();
    assert!(main(&app).contains("No matches"));
    // Reload games reads the list again; opening the screen reads it too.
    dispatch(&mut app, "action", "PC:reload:", "").unwrap();
    navigate(&mut app, Screen::Pc);
    assert_eq!(backend.calls_to(Method::Get, "games?page=PC").len(), 2);
    assert!(main(&app).contains(">Reload games<"));
    drop(app.take_threads());
}

#[test]
fn apply_setup_patches_the_game_then_confirms_its_port() {
    let backend = GamesBackend::new();
    let mut app = app_on(&backend, Screen::Pc);
    let f1 = index_of(&app, false, "f12020");
    dispatch(&mut app, "action", &format!("PC:setup:{f1}"), "").unwrap();
    let html = crate::ui::render(&app, Region::Dialog);
    assert!(html.contains("F1 2020 — PC setup"), "{html}");
    assert!(html.contains("value=\"20782\"") && html.contains("min=\"1\" max=\"49152\""));
    assert!(html.contains(">Apply setup<"));
    assert!(!html.contains("go through the instructions again"), "the hint is for instructions games only");
    dispatch(&mut app, "dialog-field", "port", "20800").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(backend.calls_to(Method::Post, "games/f12020/patch").len(), 1);
    let ports = backend.calls_to(Method::Put, "games/f12020/port");
    assert_eq!(ports, vec![Some(json!({"port": 20800, "forwarding": []}))]);
    assert!(app.ui.dialog.is_none());
    assert!(warnings(&app).iter().any(|(t, m)| t == "Restart" && m.contains("RESTARTED")));
    assert!(app.ui.notices.history.iter().any(|n| n.title == "Game setup saved"));
    assert_eq!(backend.calls_to(Method::Get, "games?page=PC").len(), 1, "the list is read again");
    drop(app.take_threads());
}

/// The Setup dialog opens as always. Apply setup refused because Steam is running: the same dialog then shows the
/// launch options with a Copy button, and its button becomes Close Steam and apply, which runs the service's Steam
/// restart, then finishes the set-up and closes.
#[test]
fn a_steam_refusal_offers_close_steam_and_apply_and_the_launch_options_in_the_dialog() {
    let backend = GamesBackend::new();
    let shared = Arc::new(Mutex::new(app_on(&backend, Screen::Pc)));
    {
        let mut app = crate::host::lock(&shared);
        app.attach_shared(Arc::downgrade(&shared));
        let f1 = index_of(&app, false, "f12020");
        dispatch(&mut app, "action", &format!("PC:setup:{f1}"), "").unwrap();
        let html = crate::ui::render(&app, Region::Dialog);
        assert!(html.contains(">Apply setup<") && !html.contains("Steam"), "the dialog opens unchanged: {html}");
        *backend.patch_failure.lock().unwrap() = Some((409, "Steam is running. Close Steam, then try again.".into()));
        dispatch(&mut app, "dialog-ok", "", "").unwrap();
        let html = crate::ui::render(&app, Region::Dialog);
        assert!(html.contains("readonly value=\"/b/openrigcue-bridge-run %command% -x &quot;y&quot;\""), "{html}");
        assert!(html.contains("data-copy=\"/b/openrigcue-bridge-run %command% -x &quot;y&quot;\" class=\"quiet\" aria-label=\"Copy launch options\""));
        assert!(html.contains(">Close Steam and apply<"), "{html}");
        dispatch(&mut app, "dialog-button", "copy-launch-options", "").unwrap();
        assert!(app.ui.notices.history.iter().any(|n| n.title == "Copied"));
        backend.calls.lock().unwrap().clear();
        dispatch(&mut app, "dialog-ok", "", "").unwrap();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while crate::host::lock(&shared).ui.dialog.is_some() {
        assert!(std::time::Instant::now() < deadline, "the set-up did not finish");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let mut app = crate::host::lock(&shared);
    assert_eq!(backend.calls_to(Method::Post, "games/f12020/patch?restart_steam=true").len(), 1);
    assert!(app.ui.notices.history.iter().any(|n| n.title == "Game setup saved"));
    drop(app.take_threads());
}

/// A game with nothing to patch: Apply setup confirms its port, closes and says the setup was saved.
#[test]
fn apply_setup_without_a_patch_says_it_was_saved() {
    let backend = GamesBackend::new();
    *backend.restart_required.lock().unwrap() = false;
    let mut app = app_on(&backend, Screen::Console);
    let gt7 = index_of(&app, true, "gt7");
    dispatch(&mut app, "action", &format!("Console:setup:{gt7}"), "").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(backend.calls_to(Method::Post, "games/gt7/patch").is_empty());
    assert_eq!(backend.calls_to(Method::Put, "games/gt7/port").len(), 1);
    assert!(app.ui.dialog.is_none());
    assert!(app.ui.notices.history.iter().any(|n| n.title == "Game setup saved"));
    drop(app.take_threads());
}

#[test]
fn setup_is_refused_while_a_game_runs_and_reports_service_refusals() {
    let backend = GamesBackend::new();
    let mut app = app_on(&backend, Screen::Pc);
    let f1 = index_of(&app, false, "f12020");
    backend.run_game("acc");
    dispatch(&mut app, "action", &format!("PC:setup:{f1}"), "").unwrap();
    assert!(warnings(&app).iter().any(|(_, m)| m.contains("Game port settings are locked")));
    assert!(crate::ui::render(&app, Region::Dialog).contains("id=\"game-port\" class=\"field-input\" type=\"number\" value=\"20782\" aria-label=\"UDP port\" data-act=\"dialog-field\" data-arg=\"port\" min=\"1\" max=\"49152\" step=\"1\" disabled"));
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(warnings(&app).iter().any(|(t, _)| t == "Game Running"));
    assert!(backend.calls_to(Method::Post, "games/f12020/patch").is_empty());
    assert!(app.ui.dialog.is_some(), "the dialog stays to try again");
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    // Steam running: the service's text, and nothing else happens.
    backend.run_game("none");
    *backend.patch_failure.lock().unwrap() = Some((409, "Steam is running. Close Steam, then try again.".into()));
    dispatch(&mut app, "action", &format!("PC:setup:{f1}"), "").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    let html = crate::ui::render(&app, Region::Dialog);
    assert!(html.contains(">Close Steam and apply<"), "the dialog shows the Steam section: {html}");
    assert!(!warnings(&app).iter().any(|(t, _)| t == "Steam Running"), "no separate notice");
    assert_eq!(backend.calls_to(Method::Put, "games/f12020/port").len(), 1, "the port is confirmed apart");
    // Any other failure is an error.
    dispatch(&mut app, "dialog-close", "", "").unwrap();
    *backend.patch_failure.lock().unwrap() = Some((400, "configuring failed".into()));
    dispatch(&mut app, "action", &format!("PC:setup:{f1}"), "").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert!(app
        .ui
        .notices
        .history
        .iter()
        .any(|n| n.severity == Severity::Error && n.message.contains("configuring failed")));
    drop(app.take_threads());
}

#[test]
fn console_stores_the_playstation_address_and_runs_the_game_detection() {
    let backend = GamesBackend::new();
    let mut app = app_on(&backend, Screen::Console);
    let html = main(&app);
    assert!(html.contains("Console games") && html.contains("Connect your console and the PC to the same network."));
    assert!(html.contains("data-arg=\"Console:playstation_ip\"") && html.contains("id=\"console-detection\""));
    dispatch(&mut app, "set", "Console:playstation_ip", "192.168.1.9x").unwrap();
    assert!(warnings(&app).iter().any(|(_, m)| m == "192.168.1.9x is not a correctly formed IP address"));
    assert!(backend.calls_to(Method::Patch, "settings").is_empty());
    dispatch(&mut app, "set", "Console:playstation_ip", "192.168.1.90").unwrap();
    assert!(backend
        .calls_to(Method::Patch, "settings")
        .iter()
        .flatten()
        .any(|p| p["app"]["playstation_address"] == json!("192.168.1.90")));
    assert_eq!(app.setting(&["app", "playstation_address"]), &json!("192.168.1.90"));
    dispatch(&mut app, "set", "Console:playstation_ip", "").unwrap();
    assert_eq!(app.setting(&["app", "playstation_address"]), &json!(""), "an empty address is stored");
    // Auto offers no choice; Manual chooses the first game (Stand By forces none) and offers each game.
    assert!(!main(&app).contains("Use this game"));
    dispatch(&mut app, "set", "Console:detection", "1").unwrap();
    assert_eq!(backend.detections(), [Value::Null]);
    let html = main(&app);
    assert!(html.contains("Use this game") && html.contains("Selected game"));
    let gt7 = index_of(&app, true, "gt7");
    dispatch(&mut app, "action", &format!("Console:use:{gt7}"), "").unwrap();
    assert_eq!(backend.detections(), [Value::Null, json!("gt7")]);
    assert_eq!(app.ui.devices.games.chosen.as_deref(), Some("gt7"));
    dispatch(&mut app, "set", "Console:detection", "0").unwrap();
    assert_eq!(backend.detections(), [Value::Null, json!("gt7"), Value::Null]);
    assert!(app.ui.devices.games.chosen.is_none() && !main(&app).contains("Use this game"));
    drop(app.take_threads());
}

/// A game OpenRigCue sets up through its Steam launch options says to apply setup again after a port change; the
/// same entry outside Steam keeps the instructions hint.
#[test]
fn a_steam_arguments_game_says_to_apply_setup_again_after_a_port_change() {
    for (steam_arguments, status, hint) in [
        (true, "config", "apply setup again so Steam starts the game with the new port"),
        (false, "instructions", "go through the instructions again"),
    ] {
        let backend = GamesBackend::new();
        let mut nl2 = row("nl2_steam", "NoLimits 2 Roller Coaster Steam", status, "instructions", Some("nl2"));
        nl2["steam_arguments"] = json!(steam_arguments);
        backend.pc_rows.lock().unwrap().insert(0, nl2);
        backend.inner.docs.lock().unwrap()["settings"]["network_ports"]["nl2"] = json!(15151);
        let mut app = app_on(&backend, Screen::Pc);
        let index = index_of(&app, false, "nl2_steam");
        dispatch(&mut app, "action", &format!("PC:setup:{index}"), "").unwrap();
        let html = crate::ui::render(&app, Region::Dialog);
        assert!(html.contains(hint), "{html}");
        drop(app.take_threads());
    }
}
