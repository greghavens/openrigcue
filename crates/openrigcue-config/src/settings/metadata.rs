//! The raw tables of `metadata.db`, retained alongside their typed consumer views.

use std::collections::BTreeMap;
use std::path::Path;

use crate::import::migrate::LegacyState;
use crate::import::value::{Dict, LegacyValue};
use crate::import::{legacy_key_set, legacy_table, reconcile_detached, sqlitedict};
use crate::StoreError;

use super::Configuration;

pub const TABLES: [&str; 4] = ["shakers", "joystick", "game_config_notifications", "notifications"];

#[derive(Debug, Clone, Default)]
pub(crate) struct Metadata {
    original: BTreeMap<String, Dict>,
    projection: BTreeMap<String, Dict>,
}

impl Metadata {
    pub fn retain(&mut self, state: &LegacyState, configuration: &Configuration) {
        for (name, values) in [
            ("shakers", &state.shaker_layouts),
            ("joystick", &state.joysticks),
            ("game_config_notifications", &state.game_config_notifications),
            ("notifications", &state.notifications),
        ] {
            self.original.insert(name.to_owned(), values.clone());
            self.projection.insert(name.to_owned(), typed_table(configuration, name));
        }
    }

    pub fn table(&self, configuration: &Configuration, name: &str) -> Dict {
        let mut raw = LegacyValue::Dict(self.original.get(name).cloned().unwrap_or_default());
        let before = LegacyValue::Dict(self.projection.get(name).cloned().unwrap_or_default());
        // A stored row that is a shared object keeps what it holds: a typed edit of it is made in a copy.
        reconcile_detached(&mut raw, &before, &LegacyValue::Dict(typed_table(configuration, name)));
        let LegacyValue::Dict(table) = raw else { unreachable!("metadata table is a dictionary") };
        table
    }

    pub fn accept(&mut self, configuration: &Configuration, name: &str, committed: Dict) {
        self.original.insert(name.to_owned(), committed);
        self.projection.insert(name.to_owned(), typed_table(configuration, name));
    }
}

fn typed_table(configuration: &Configuration, name: &str) -> Dict {
    match name {
        "shakers" => legacy_table(&configuration.shaker_layouts.0),
        "joystick" => legacy_table(&configuration.joysticks.0),
        "game_config_notifications" => legacy_key_set(&configuration.dismissals.game_setup),
        "notifications" => legacy_key_set(&configuration.dismissals.notification_keys),
        _ => unreachable!("known metadata table"),
    }
}

/// Commits changed rows individually. SQL REPLACE moves each assigned row to the end;
/// untouched rows and unrelated metadata tables keep their order and values.
pub(super) fn commit_changes(path: &Path, name: &str, before: &Dict, after: &Dict) -> Result<Dict, StoreError> {
    let mut committed = before.clone();
    for key in before.str_keys() {
        if !after.contains(&key) {
            sqlitedict::delete_item(path, name, &key).map_err(|error| StoreError::parse(path, error))?;
            committed.remove(&key);
        }
    }
    for key in after.str_keys() {
        let value = after.get(&key).expect("table key");
        if !before.get(&key).is_some_and(|old| crate::import::unchanged_projection(old, value)) {
            sqlitedict::set_item(path, name, &key, value).map_err(|error| StoreError::parse(path, error))?;
            committed.remove(&key);
            committed.insert(key, value.clone());
        }
    }
    Ok(committed)
}
