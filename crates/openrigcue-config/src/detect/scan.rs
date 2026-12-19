//! Which catalog games are running.

use super::game::WindowRule;
use super::snapshot::SystemSnapshot;
use crate::catalog::GameInfo;

/// Catalog id skipped when `CUSTOM_FEATURES.disable_rfpro` is set (rFpro shares `rFactor.exe` with rFactor 1).
const RFPRO: &str = "rfpro";

/// Catalog games whose window or process is in the snapshot, in catalog order (normally
/// `Catalog::builtin().games()`). A game is found by its window rule first, by its exact process name otherwise.
///
/// The dispatcher then tries the listeners of these games in this order
/// (`openrigcue_sources::derive::Dispatcher`).
pub fn running_games<'a>(catalog: &'a [GameInfo], snapshot: &SystemSnapshot, disable_rfpro: bool) -> Vec<&'a GameInfo> {
    catalog
        .iter()
        .filter(|game| !(disable_rfpro && game.id == RFPRO))
        .filter(|game| is_running(game, snapshot))
        .collect()
}

fn is_running(game: &GameInfo, snapshot: &SystemSnapshot) -> bool {
    let by_window = match (WindowRule::of(game), &snapshot.windows) {
        (Some(rule), Some(titles)) => rule.matches_any(titles),
        _ => false,
    };
    by_window || game.process_name.as_ref().is_some_and(|name| snapshot.processes.contains_key(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;

    fn snapshot(windows: Option<&[&str]>, processes: &[&str]) -> SystemSnapshot {
        SystemSnapshot {
            windows: windows.map(|list| list.iter().map(|title| title.to_string()).collect()),
            processes: processes.iter().map(|name| (name.to_string(), 1)).collect(),
        }
    }

    fn ids(found: Vec<&GameInfo>) -> Vec<&str> {
        found.into_iter().map(|game| game.id.as_str()).collect()
    }

    /// The scan walks the built-in catalog in declaration order; acs.exe finds ac.
    #[test]
    fn builtin_catalog() {
        let games = Catalog::builtin().games();
        let found = running_games(games, &snapshot(Some(&[]), &["acs.exe"]), false);
        assert!(ids(found).contains(&"ac"));
        assert!(running_games(games, &snapshot(Some(&[]), &[]), false).is_empty());
    }
}
