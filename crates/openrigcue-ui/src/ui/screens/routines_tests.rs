//! Tests of Tuning → Routines: the rows, the Options work and its configuration, the Wayland warning, the
//! start of the enabled routines, and the controllers driving the other programs' windows.

use std::sync::{Arc, Mutex};

use openrigcue_model::automation::{Element, Request, Response, Selector};
use serde_json::json;

use super::desktop::fake::FakeDesktop;
use super::desktop::{Provider, UiaWindow};
use super::*;
use crate::app::tests::{loaded, FakeBackend};
use crate::host::UiApp;
use crate::ui::{dispatch, navigate, Region, Screen};

fn routines(backend: &Arc<FakeBackend>) -> MyApp {
    backend.docs.lock().unwrap()["status"]["session"]["game"] = json!("acc");
    let mut app = loaded(backend.clone());
    navigate(&mut app, Screen::Routines);
    drop(app.take_threads());
    app
}

#[test]
fn rows_show_each_routine_status_and_the_disclaimer() {
    let backend = FakeBackend::new();
    backend.docs.lock().unwrap()["tune"]["routines"] = json!({"Fanalab": {"enabled": true, "profile": "3"}});
    let app = routines(&backend);
    let html = main(&app);
    for (name, ..) in ROUTINES {
        assert!(html.contains(&format!("data-arg=\"Routines:{name}:\"")), "{name}");
    }
    assert!(html.contains(">Enabled<") && html.contains(">Disabled<"));
    assert!(html.contains("Routines are an experimental part of OpenRigCue"));
}

#[test]
fn options_read_the_profiles_on_a_thread_and_the_configuration_is_stored() {
    let backend = FakeBackend::new();
    let mut app = routines(&backend);
    dispatch(&mut app, "action", "Routines:Fanalab:", "").unwrap();
    assert!(main(&app).contains("Loading…"));
    assert_eq!(app.take_threads().len(), 1);
    let shared = Arc::new(Mutex::new(app));
    prepare_options(&Arc::downgrade(&shared), &FakeDesktop::default(), "Fanalab", "OpenRigCue");
    let mut app = crate::host::lock(&shared);
    assert!(app.ui.tuning.routine_busy.is_none());
    let dialog = crate::ui::render(&app, Region::Dialog);
    assert!(dialog.contains("Routine Configuration") && dialog.contains(">Auto Setup<"));
    dispatch(&mut app, "dialog-field", "enabled", "1").unwrap();
    dispatch(&mut app, "dialog-field", "profile", "2").unwrap();
    dispatch(&mut app, "dialog-ok", "", "").unwrap();
    assert_eq!(backend.docs.lock().unwrap()["tune"]["routines"]["Fanalab"], json!({"enabled": true, "profile": "2"}));
    assert!(main(&app).contains(">Enabled<"));
}

#[test]
fn a_loaded_profile_starts_the_enabled_routines() {
    let backend = FakeBackend::new();
    let mut app = routines(&backend);
    on_profile_load(&mut app);
    let threads = app.take_threads();
    assert_eq!(threads.iter().map(|t| t.name).collect::<Vec<_>>(), ["launch_routine"]);
    backend.docs.lock().unwrap()["tune"]["routines"] = json!({"CrewChief": {"enabled": true, "profile": "AC"}});
    let shared = Arc::new(Mutex::new(app));
    let desktop = FakeDesktop::with_titles(&["OpenRigCue"]);
    launch_routine(&Arc::downgrade(&shared), &desktop, "OpenRigCue");
    let app = crate::host::lock(&shared);
    let last = app.ui.notices.history.last().expect("the failed routine is recorded");
    assert!(last.title.contains("CrewChief"), "{last:?}");
    assert!(desktop.calls().iter().any(|call| call == "activate OpenRigCue"), "{:?}", desktop.calls());
}

// ---- The controllers driving the other programs' windows ------------------------------------------------

/// A scripted window tree of the other programs: records every request, and can miss or fail a control.
#[derive(Default)]
struct Tree {
    calls: Mutex<Vec<Request>>,
    missing: Mutex<Option<String>>,
    fail_click: Mutex<Option<String>>,
    fail_operation: Mutex<Option<String>>,
    app_activations: Mutex<Vec<String>>,
}

fn element_label(element: &Element) -> String {
    element
        .path
        .iter()
        .map(|part| match part {
            Selector::Name { value, .. } | Selector::AutomationId { value, .. } => value.clone(),
            Selector::Child { index } => format!("#{index}"),
        })
        .collect::<Vec<_>>()
        .join("/")
}

impl Provider for Tree {
    fn request(&self, request: Request) -> Result<Response, String> {
        self.calls.lock().unwrap().push(request.clone());
        let operation = match &request {
            Request::Children { element } => Some(format!("children:{}", element_label(element))),
            Request::Activate { element } => Some(format!("activate:{}", element_label(element))),
            _ => None,
        };
        if operation.is_some() && *self.fail_operation.lock().unwrap() == operation {
            return Err("fixture native exception".into());
        }
        let mut response = Response { found: true, ..Default::default() };
        match &request {
            Request::Exists { element } => {
                response.found = self.missing.lock().unwrap().as_deref() != Some(element_label(element).as_str())
            }
            Request::Click { element }
                if self.fail_click.lock().unwrap().as_deref() == Some(element_label(element).as_str()) =>
            {
                return Err("fixture click failure".into())
            }
            Request::Children { element } => {
                response.values = if element_label(element) == "gameDefinitionList" {
                    vec!["Vertical".into(), "AC".into()]
                } else {
                    vec!["one".into(), "two".into(), "three".into()]
                }
            }
            Request::Name { element } => {
                if self.missing.lock().unwrap().as_deref() == Some(element_label(element).as_str()) {
                    return Err("fixture missing control".into());
                }
                response.values = vec![match element_label(element).as_str() {
                    "startApplicationButton" => "Stop",
                    "gameDefinitionList/#0" => "Vertical",
                    "gameDefinitionList/#1" => "AC",
                    _ => "Selected",
                }
                .into()]
            }
            _ => {}
        }
        Ok(response)
    }
}

/// A desktop with one program window already open, driven through `tree`.
struct Windows {
    tree: Arc<Tree>,
    title: &'static str,
}

impl Desktop for Windows {
    fn all_titles(&self) -> Vec<String> {
        vec![self.title.into()]
    }
    fn popen(&self, _: &str) -> std::io::Result<()> {
        panic!("an open window must not be launched again")
    }
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn sleep(&self, _: std::time::Duration) {
        panic!("an open window must not be waited for")
    }
    fn window_control_exists(&self, name: Option<&str>, _: f64, _: f64) -> Option<UiaWindow> {
        Some(UiaWindow::root(self.tree.clone(), name.unwrap().into()))
    }
    fn activate(&self, title: &str) -> Result<(), ActivateError> {
        self.tree.app_activations.lock().unwrap().push(title.into());
        Ok(())
    }
}

fn tree_calls(tree: &Tree) -> Vec<String> {
    tree.calls
        .lock()
        .unwrap()
        .iter()
        .map(|request| match request {
            Request::Activate { element } => format!("activate:{}", element_label(element)),
            Request::Focus { element } => format!("focus:{}", element_label(element)),
            Request::Topmost { element } => format!("topmost:{}", element_label(element)),
            Request::Click { element } => format!("click:{}", element_label(element)),
            Request::Exists { element } => format!("exists:{}", element_label(element)),
            Request::Name { element } => format!("name:{}", element_label(element)),
            Request::Children { element } => format!("children:{}", element_label(element)),
            _ => format!("{request:?}"),
        })
        .collect()
}

#[test]
fn crewchief_lists_its_games_then_stops_selects_and_starts_again() {
    let tree = Arc::new(Tree::default());
    let windows = Windows { tree: tree.clone(), title: "Crew Chief V4 - 4.18" };
    assert_eq!(super::crewchief::get_list_profiles(&windows).unwrap(), ["AC"]);
    tree.calls.lock().unwrap().clear();
    assert_eq!(super::crewchief::activate_profile(&windows, Some("AC")).unwrap(), "OK");
    let calls = tree_calls(&tree);
    let actions: Vec<_> = calls
        .iter()
        .filter(|call| call.starts_with("click:") || call.starts_with("focus:game"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        actions,
        [
            "click:startApplicationButton",
            "focus:gameDefinitionList/#1",
            "click:gameDefinitionList/#1",
            "click:startApplicationButton"
        ]
    );
}
