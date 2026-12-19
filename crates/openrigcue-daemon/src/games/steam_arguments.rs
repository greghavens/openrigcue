//! Steam games whose telemetry is switched on by arguments in their launch options: NoLimits 2 only starts its
//! telemetry server when it is started with `--telemetry --telemetryport=<port>`. The arguments are added to the
//! game's launch options of every Steam user ([`steam`]), keeping everything else the options hold.

use std::path::{Path, PathBuf};

use openrigcue_config::patch::SteamLibraries;

use super::steam::{self, plain_name, words, Lookup, SteamError};

/// A Steam game whose telemetry needs arguments in its launch options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArgumentGame {
    /// Games-page entry key.
    pub entry: &'static str,
    /// Steam application names, compared without case or punctuation.
    names: &'static [&'static str],
    /// The `NETWORK_PORT` key of the port the arguments name.
    pub port_key: &'static str,
    /// The arguments, with `{port}` standing for the port.
    arguments: &'static str,
}

impl ArgumentGame {
    /// The arguments for `port`.
    pub fn arguments(&self, port: u16) -> String {
        self.arguments.replace("{port}", &port.to_string())
    }
}

/// Every PC entry whose telemetry needs arguments in the game's Steam launch options.
pub const ARGUMENT_GAMES: &[ArgumentGame] = &[ArgumentGame {
    entry: "nl2_steam",
    names: &["NoLimits 2 Roller Coaster Simulation"],
    port_key: "nl2",
    arguments: "--telemetry --telemetryport={port}",
}];

/// The argument game of a Games-page entry.
pub fn argument_game(entry: &str) -> Option<&'static ArgumentGame> {
    ARGUMENT_GAMES.iter().find(|game| game.entry == entry)
}

/// A game in a Steam library and the arguments its launch options need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentTarget {
    steam_root: PathBuf,
    app: String,
    arguments: String,
}

/// Where running processes are listed, and whether launch options are set up at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentSetup {
    proc_root: PathBuf,
    enabled: bool,
}

impl ArgumentSetup {
    /// The running program's set-up: `/proc`.
    pub fn for_service() -> ArgumentSetup {
        ArgumentSetup { proc_root: PathBuf::from("/proc"), enabled: true }
    }

    /// No set-up: every entry keeps its plain status and action.
    pub fn disabled() -> ArgumentSetup {
        ArgumentSetup { proc_root: PathBuf::from("/proc"), enabled: false }
    }

    /// An explicit process list (tests), standing for `/proc`.
    pub fn with_proc_root(proc_root: &Path) -> ArgumentSetup {
        ArgumentSetup { proc_root: proc_root.to_path_buf(), enabled: true }
    }

    /// The game's application in Steam and its arguments for `port`. `None` when the set-up is disabled, the game
    /// is not in a Steam library, or Steam has no user whose launch options could hold them.
    pub fn target(&self, steam: Option<&SteamLibraries>, game: &ArgumentGame, port: u16) -> Option<ArgumentTarget> {
        let steam = steam.filter(|_| self.enabled)?;
        let steam_root = steam.library_folders.first()?;
        if steam::user_configs(steam_root).is_empty() {
            return None;
        }
        let app = steam::installed_apps(steam)
            .into_iter()
            .find(|app| game.names.iter().any(|name| plain_name(name) == plain_name(&app.name)))?;
        Some(ArgumentTarget { steam_root: steam_root.clone(), app: app.id, arguments: game.arguments(port) })
    }

    /// Every Steam user's launch options of the game already hold its arguments.
    pub fn configured(&self, target: &ArgumentTarget) -> bool {
        steam::user_configs(&target.steam_root).iter().all(|path| {
            let Some(text) = std::fs::read(path).ok().and_then(|bytes| String::from_utf8(bytes).ok()) else {
                return false;
            };
            matches!(steam::launch_options(&text, &target.app), Lookup::Value { value, .. }
                if has_arguments(&value, &target.arguments))
        })
    }

    /// The launch options [`ArgumentSetup::configure`] writes: the line to paste while Steam runs.
    pub fn launch_options(&self, target: &ArgumentTarget) -> Option<String> {
        steam::edited_launch_options(&target.steam_root, &target.app, |options| {
            with_arguments(options, &target.arguments)
        })
    }

    /// Adds the arguments to the game's launch options of every Steam user. Written only while Steam does not run.
    pub fn configure(&self, target: &ArgumentTarget) -> Result<(), SteamError> {
        steam::write_launch_options(
            &target.steam_root,
            &self.proc_root,
            &target.app,
            |options| has_arguments(options, &target.arguments),
            |options| with_arguments(options, &target.arguments),
        )
    }
}

/// The flag of an argument: `--telemetryport` of `--telemetryport=15151`.
fn flag(argument: &str) -> &str {
    argument.split_once('=').map_or(argument, |(flag, _)| flag)
}

/// Whether the launch options hold every one of `arguments`, with the same values.
fn has_arguments(options: &str, arguments: &str) -> bool {
    let present = words(options);
    arguments.split_whitespace().all(|argument| present.iter().any(|word| word.value == argument))
}

/// The launch options with `arguments` at the end, where Steam passes them to the game. Earlier words with the
/// same flags (an old port) are removed; everything else stays as it is.
fn with_arguments(options: &str, arguments: &str) -> String {
    let flags: Vec<&str> = arguments.split_whitespace().map(flag).collect();
    let mut kept = String::new();
    let mut from = 0;
    for word in words(options).iter().filter(|word| flags.contains(&flag(&word.value))) {
        kept.push_str(&options[from..word.start]);
        from = word.end + options[word.end..].len() - options[word.end..].trim_start().len();
    }
    kept.push_str(&options[from..]);
    match kept.trim_end() {
        "" => arguments.to_owned(),
        kept => format!("{kept} {arguments}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arguments go last, after `%command%` and the game's own arguments; an earlier port is replaced.
    #[test]
    fn arguments_are_added_once_and_an_old_port_is_replaced() {
        let arguments = "--telemetry --telemetryport=15151";
        assert_eq!(with_arguments("", arguments), arguments);
        assert_eq!(
            with_arguments("gamemoderun %command% -x", arguments),
            format!("gamemoderun %command% -x {arguments}")
        );
        assert_eq!(
            with_arguments("%command% --telemetry --telemetryport=9 -x", arguments),
            format!("%command% -x {arguments}")
        );
        assert!(has_arguments(&with_arguments("-novid", arguments), arguments));
        assert!(!has_arguments("--telemetry --telemetryport=9", arguments));
    }
}
