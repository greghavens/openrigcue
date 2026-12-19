//! `[SHORTCUTS]`: keyboard and controller bindings of the hotkey actions.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::import::value::{str2bool, Dict, LegacyValue};

/// The bindings of one action: a hotkey string (`ctrl+shift+f1`) and a controller
/// button as `<joystick name>^<button>`. Empty means unbound.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Binding {
    pub keys: String,
    pub buttons: String,
}

/// All shortcut bindings, keyed by action name (the `config.ini` key without `_keys`/`_btns`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcuts {
    pub bindings: BTreeMap<String, Binding>,
    /// Wind mode switch skips "always on" (tpl 0).
    pub skip_power_wind_always_on: bool,
    pub skip_power_wind_auto: bool,
    pub skip_power_wind_off: bool,
    /// Joysticks the input layer ignores.
    pub ignore_joysticks: String,
    /// Every other key of the section, kept as written, such as keys with a trailing
    /// space (`ejection_seat_btns `). Only keys ending exactly in `_keys` or
    /// `_btns` are bindings, so these never trigger anything.
    pub other_keys: BTreeMap<String, String>,
}

impl Default for Shortcuts {
    /// The bindings of a fresh installation: the template's, then every action the migration steps
    /// add (effect, smoothing, belt, rumble, haptic, compensation … actions).
    fn default() -> Self {
        static DEFAULT: OnceLock<Shortcuts> = OnceLock::new();
        DEFAULT.get_or_init(|| crate::import::first_run().settings.shortcuts.clone()).clone()
    }
}

/// What `from_legacy` could not map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmappedShortcut {
    pub key: String,
    pub reason: String,
}

impl Shortcuts {
    pub fn binding(&self, action: &str) -> Option<&Binding> {
        self.bindings.get(action)
    }

    /// Converts the `config.ini` section. `<action>_keys` and `<action>_btns` pairs become bindings; any other
    /// key (such as one with a trailing space, `ejection_seat_btns `) is kept in
    /// [`Shortcuts::other_keys`] and binds nothing.
    pub fn from_legacy(section: &Dict) -> (Shortcuts, Vec<UnmappedShortcut>) {
        let mut shortcuts = Shortcuts {
            bindings: BTreeMap::new(),
            skip_power_wind_always_on: false,
            skip_power_wind_auto: false,
            skip_power_wind_off: false,
            ignore_joysticks: String::new(),
            other_keys: BTreeMap::new(),
        };
        let mut unmapped = Vec::new();
        for (key, value) in section.iter() {
            let key = key.to_text();
            let Some(text) = value.py_str() else {
                unmapped.push(UnmappedShortcut { key, reason: format!("{} is not a scalar", value.type_name()) });
                continue;
            };
            match key.as_str() {
                "skip_power_wind_always_on" | "skip_power_wind_auto" | "skip_power_wind_off" => {
                    let Some(flag) = legacy_flag(value) else {
                        unmapped.push(UnmappedShortcut { key, reason: format!("{text:?} is not a boolean") });
                        continue;
                    };
                    match key.as_str() {
                        "skip_power_wind_always_on" => shortcuts.skip_power_wind_always_on = flag,
                        "skip_power_wind_auto" => shortcuts.skip_power_wind_auto = flag,
                        _ => shortcuts.skip_power_wind_off = flag,
                    }
                }
                "ignore_joysticks" => shortcuts.ignore_joysticks = text,
                _ => {
                    if let Some(action) = key.strip_suffix("_keys") {
                        shortcuts.bindings.entry(action.to_owned()).or_default().keys = text;
                    } else if let Some(action) = key.strip_suffix("_btns") {
                        shortcuts.bindings.entry(action.to_owned()).or_default().buttons = text;
                    } else {
                        shortcuts.other_keys.insert(key, text);
                    }
                }
            }
        }
        (shortcuts, unmapped)
    }
}

/// `skip_power_wind_*` hold `'0'`/`'1'` (validation type `bool`).
fn legacy_flag(value: &LegacyValue) -> Option<bool> {
    match value {
        LegacyValue::Bool(b) => Some(*b),
        LegacyValue::Int(i) => Some(*i != 0),
        LegacyValue::Str(s) => str2bool(s),
        _ => None,
    }
}
