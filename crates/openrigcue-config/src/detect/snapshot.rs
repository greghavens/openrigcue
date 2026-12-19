//! The once-per-second snapshot of open windows and running processes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use super::processes::running_processes;
use crate::catalog::GameInfo;

/// Pause between two snapshots.
pub const SNAPSHOT_PERIOD: Duration = Duration::from_secs(1);

/// Open window titles and running processes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemSnapshot {
    /// Window titles; `None` until the first snapshot (window matching is disabled until then).
    pub windows: Option<Vec<String>>,
    /// Executable base name → pid.
    pub processes: HashMap<String, u32>,
}

/// Source of top-level window titles.
pub trait WindowTitles {
    /// Titles of the visible top-level windows, in any order.
    fn titles(&mut self) -> Vec<String>;
}

/// No window system available: no titles, detection relies on process names.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoWindowTitles;

impl WindowTitles for NoWindowTitles {
    fn titles(&mut self) -> Vec<String> {
        Vec::new()
    }
}

/// Takes snapshots from a title source and a `/proc` tree.
pub struct Snapshotter<T: WindowTitles> {
    titles: T,
    proc_root: PathBuf,
}

impl<T: WindowTitles> Snapshotter<T> {
    /// A snapshotter reading processes from `proc_root` (normally `/proc`).
    pub fn new(titles: T, proc_root: PathBuf) -> Self {
        Snapshotter { titles, proc_root }
    }

    /// One snapshot. With a forced game the window list is only that game's catalog
    /// window name (empty when the id is unknown or has no window name); processes are always enumerated, so a
    /// running game earlier in catalog order is still found first.
    pub fn take(&mut self, forced_game: Option<&str>, catalog: &[GameInfo]) -> SystemSnapshot {
        self.take_with_windows(forced_game, catalog, |_| {})
    }

    /// Publish the window-list assignment before process enumeration starts.
    pub fn take_with_windows(
        &mut self,
        forced_game: Option<&str>,
        catalog: &[GameInfo],
        publish_windows: impl FnOnce(&[String]),
    ) -> SystemSnapshot {
        let (windows, processes) = self.take_staged(forced_game, catalog, publish_windows, running_processes);
        SystemSnapshot { windows: Some(windows), processes }
    }

    fn take_staged<P>(
        &mut self,
        forced_game: Option<&str>,
        catalog: &[GameInfo],
        publish_windows: impl FnOnce(&[String]),
        processes: impl FnOnce(&std::path::Path) -> P,
    ) -> (Vec<String>, P) {
        let windows = match forced_game {
            None => self.titles.titles(),
            Some(id) => forced_window(catalog, id),
        };
        publish_windows(&windows);
        let processes = processes(&self.proc_root);
        (windows, processes)
    }
}

fn forced_window(catalog: &[GameInfo], id: &str) -> Vec<String> {
    match catalog.iter().find(|game| game.id == id).and_then(|game| game.window_name.as_ref()) {
        Some(title) => vec![title.clone()],
        None => {
            tracing::error!(game = id, "error opened window");
            Vec::new()
        }
    }
}
