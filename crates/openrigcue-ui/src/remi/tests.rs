//! The widget tree's semantics: rendering, change tracking, keys, texts, events.

use std::collections::HashMap;
use std::sync::Arc;

use openrigcue_model::native_value::LegacyValue;
use serde_json::{json, Value};

use super::classes::{Bound, Signature};
use super::gui::{cb, dispatch, dispatch_checked, parse_parameters, HasGui};
use super::*;

struct App {
    gui: Gui<App>,
    seen: Vec<Value>,
}

impl HasGui for App {
    fn gui(&mut self) -> &mut Gui<App> {
        &mut self.gui
    }

    fn class_event(
        &mut self,
        _: WidgetId,
        signature: &'static Signature,
        bound: &Bound,
    ) -> Option<Result<Vec<LegacyValue>, String>> {
        (signature.qualname == "OrcAction.onact")
            .then(|| Ok(bound.positional.iter().map(|text| LegacyValue::Str(format!("<{text}>"))).collect()))
    }

    fn app_method(&mut self, _: WidgetId, name: &str, parameters: &[(&str, &str)]) -> Option<Result<(), String>> {
        (name == "onpixelratio").then(|| {
            self.seen.push(json!(parameters.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>()));
            Ok(())
        })
    }
}

fn app() -> App {
    App { gui: Gui::new(Arc::new(Untranslated)), seen: Vec::new() }
}

/// Rendering: tag, attributes in insertion order, the `style` text, children in key order.
#[test]
fn renders_tags_attributes_styles_and_children() {
    let mut a = app();
    let g = &mut a.gui;
    let label = g.create("p", "Label");
    g.set_text(label, "a<b");
    g.set_style(label, "width", "150px");
    let row = g.create("div", "orc-region");
    g.set_attr(row, "aria-live", Some("polite"));
    g.set_attr(row, "hidden", None);
    g.append(row, label, "label");
    let id = g.identifier(row).to_owned();
    let lid = g.identifier(label).to_owned();
    g.set_root(row);
    assert_eq!(
        g.full_html(),
        format!(
            "<div id=\"{id}\" class=\"orc-region\" aria-live=\"polite\" hidden>\
             <p id=\"{lid}\" class=\"Label\" data-parent-widget=\"{id}\" style=\"width:150px\">a&lt;b</p></div>"
        )
    );
    g.set_identifier(row, "orc-main");
    assert_eq!(g.by_identifier("orc-main"), Some(row));
    assert_eq!(g.by_identifier(&id), None);
    assert!(g.attributes_html(row).starts_with("id=\"orc-main\" class=\"orc-region\""));
}

/// Connecting a listener sets the event's code; an event method's body runs before the listener, a name that
/// is no event of the class reaches nothing, and the body's own methods go to the application.
#[test]
fn events_reach_listeners() {
    let mut a = app();
    let action = a.gui.create("div", "OrcAction");
    a.gui.on(action, "onact", None, JsFlags::NONE, cb(|app: &mut App, _, args| app.seen.extend_from_slice(args)));
    let body = a.gui.create("body", "BODY");
    a.gui.on(
        body,
        "onload",
        Some(gui::JS_CALLBACK),
        JsFlags::NONE,
        cb(|app: &mut App, _, _| app.seen.push(json!("loaded"))),
    );
    let identifier = a.gui.identifier(body).to_owned();
    assert_eq!(a.gui.attr(body, "onload"), Some(format!("remi.sendCallback('{identifier}','onload');").as_str()));
    dispatch(&mut a, action, "onact", &parse_parameters("7|act=nav|9|arg=Games"));
    assert_eq!(a.seen, [json!("<nav>"), json!("<Games>"), json!("<>")]);
    a.seen.clear();
    dispatch(&mut a, body, "onload", &HashMap::new());
    dispatch(&mut a, action, "set_text", &parse_parameters("6|text=x"));
    dispatch(&mut a, body, "onpixelratio", &parse_parameters("13|pixel_ratio=2"));
    assert_eq!(a.seen, [json!("loaded"), json!(["pixel_ratio=2"])]);
    assert_eq!(
        dispatch_checked(&mut a, action, "onact", &HashMap::new()).unwrap_err(),
        "TypeError: OrcAction.onact() missing 1 required positional argument: 'act'"
    );
}
