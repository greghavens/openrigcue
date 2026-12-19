//! The Games and Console pages: the game table with its status column, the "config" action that patches a game's
//! files, the UDP port and port-forwarding editor, the in-app instructions, and the game status for the
//! notifications.

use std::path::{Path, PathBuf};

use openrigcue_config::import::value::{Dict, LegacyValue};
use openrigcue_config::patch::library::BUILTIN;
use openrigcue_config::patch::{
    candidate_prefixes, game_status, EntryKind, GameEntry, GameStatus, ModulePorts, PatchContext, PatchError, PortKey,
    PortLookup, SteamLibraries, WinePrefix, GAME_ENTRIES,
};
use openrigcue_config::settings::{Dismissals, NetworkPorts};
use serde::Serialize;

#[cfg(test)]
pub(crate) mod bridge_tests;
pub mod proton_bridge;
pub mod steam;
pub mod steam_arguments;
#[cfg(test)]
mod steam_arguments_tests;

use proton_bridge::{BridgeError, BridgeSetup, SteamView};
use steam_arguments::{argument_game, ArgumentSetup, ArgumentTarget};

/// Status cell of one Games-page row (`not_installed`, `instructions`, `config`, `ready_to_play`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowStatus {
    NotInstalled,
    Instructions,
    /// Installed and openrigcue can configure it (the status button is enabled).
    Config,
    ReadyToPlay,
}

/// The page an entry is shown on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, Serialize)]
pub enum GamesPage {
    #[serde(rename = "PC")]
    Pc,
    Console,
}

/// The entry's own type, whatever the row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryType {
    ReadyToPlay,
    Instructions,
    Config,
    Dll,
}

impl EntryType {
    fn of(kind: &EntryKind) -> EntryType {
        match kind {
            EntryKind::ReadyToPlay => EntryType::ReadyToPlay,
            EntryKind::Instructions => EntryType::Instructions,
            EntryKind::Config(_) => EntryType::Config,
            EntryKind::Dll(_) => EntryType::Dll,
        }
    }
}

/// One row of the Games or Console page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GameRow {
    pub key: &'static str,
    pub name: &'static str,
    pub status: RowStatus,
    /// The entry's type, which the port dialog receives (its hint shows
    /// for `instructions` entries, on the Console page too).
    pub entry_type: EntryType,
    /// `NETWORK_PORT` key edited from the row, shown unless the game is not installed.
    pub port_key: Option<&'static str>,
    pub port: Option<u16>,
    /// The forwarding targets of `port_key`.
    pub forwarding: Vec<String>,
    /// The game only sends telemetry when it is started through the bridge (PC page): the row offers the
    /// launch steps for a launcher other than Steam.
    pub bridge: bool,
    /// OpenRigCue sets the game up through its Steam launch arguments, which name its port.
    pub steam_arguments: bool,
}

/// Why a Games-page action was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum GamesError {
    /// The "Game Running" alert of a status button click.
    #[error("A game is running, so OpenRigCue cannot set the game up. Close the game, then try again.")]
    GameRunning,
    /// The alert a port button click opens while a game runs.
    #[error("Game port settings are locked while a profile is in use. Exit the game, then try again")]
    PortWhileRunning,
    #[error("no Games-page entry {0:?}")]
    UnknownEntry(String),
    #[error("entry {0:?} has nothing to configure")]
    NothingToConfigure(String),
    #[error("entry {0:?} has no UDP port setting")]
    NoPort(String),
    /// The game's `NETWORK_PORT` value is missing or not an integer when the port modal opens.
    #[error("NETWORK_PORT has no key {0:?}")]
    MissingPort(String),
    /// The forwarding address entered is not a valid IP address.
    #[error("{0} is not a correctly formed IP address")]
    InvalidIp(String),
    #[error("Forwarding to this IP and Port is already set up")]
    DuplicateTarget,
    /// The entry's patch failed (the status button then reads "Error").
    #[error("configuring {0:?} failed")]
    PatchFailed(String),
    #[error(transparent)]
    Patch(#[from] PatchError),
    #[error("no instructions page {0:?}")]
    NoInstructions(String),
    /// The game's Steam launch options cannot be changed while Steam runs: it would write its own copy back.
    #[error("Steam is running, so OpenRigCue cannot set the game up. Close Steam, then try again.")]
    SteamRunning,
    /// Steam was asked to close for the set-up and did not.
    #[error("Steam did not close, so OpenRigCue cannot set the game up. Close Steam, then try again.")]
    SteamDidNotClose,
    /// The bridge part of the entry's configuration failed for another reason.
    #[error("configuring {0:?} failed: {1}")]
    Bridge(String, BridgeError),
    /// Writing the game's Steam launch options failed for another reason.
    #[error("setting the Steam launch options of {0:?} failed: {1}")]
    LaunchOptions(String, steam::SteamError),
}

/// Where the game-side patch modules look for games. Their templates and plugin files are the built-in library
/// ([`openrigcue_config::patch::library`]).
pub struct GameSetup {
    steam: Option<SteamLibraries>,
    prefixes: Vec<WinePrefix>,
    loaded_ports: ModulePorts,
    /// The Proton bridge part of a game's configuration ([`proton_bridge`]).
    bridge: BridgeSetup,
    /// The launch arguments of games that need them in Steam ([`steam_arguments`]).
    arguments: ArgumentSetup,
}

/// The configured ports as the patch modules look them up.
fn port_lookup(ports: &NetworkPorts) -> impl Fn(PortKey) -> Option<u16> + '_ {
    move |key: PortKey| ports.get(key.config_key())
}

/// The numeric port view, alongside the stored port text that the live templates read.
struct NativePatchPorts<'a> {
    numeric: &'a NetworkPorts,
    native: &'a Dict,
}

impl PortLookup for NativePatchPorts<'_> {
    fn port(&self, key: PortKey) -> Option<u16> {
        self.numeric.get(key.config_key())
    }

    fn port_text(&self, key: PortKey) -> Option<String> {
        self.native.get("NETWORK_PORT")?.as_dict()?.get(key.config_key())?.py_str()
    }

    fn port_value(&self, key: PortKey) -> Option<LegacyValue> {
        self.native.get("NETWORK_PORT")?.as_dict()?.get(key.config_key()).cloned()
    }
}

impl GameSetup {
    /// The patch modules as the application starts them: Steam under `home`, every prefix a game can live in
    /// (Proton prefixes of every Steam library, then `$WINEPREFIX`, `~/.wine`, Lutris, Heroic and Bottles
    /// prefixes), and every module's port loaded at start-up. A `[NETWORK_PORT]` key
    /// those modules need at start-up that is missing fails the start.
    pub fn start(home: &Path, ports: &dyn openrigcue_config::patch::PortLookup) -> Result<GameSetup, PatchError> {
        let loaded_ports = ModulePorts::imported(ports)?;
        let wine_prefix = std::env::var_os("WINEPREFIX").filter(|value| !value.is_empty()).map(PathBuf::from);
        let setup = Self::with_ports(home, wine_prefix.as_deref(), loaded_ports, BridgeSetup::for_service(home))
            .with_arguments(ArgumentSetup::for_service());
        // A bridge folder set up by an earlier version gets this version's files, so configured games stay
        // configured after an update.
        setup.bridge.refresh(setup.steam.as_ref());
        Ok(setup)
    }

    /// As [`GameSetup::start`], but a missing start-up port only fails the modules that read it, and
    /// `$WINEPREFIX` is not consulted (for callers that cannot stop on the error, and tests).
    pub fn discover(home: &Path, ports: &NetworkPorts) -> GameSetup {
        Self::with_ports(home, None, ModulePorts::at_startup(&port_lookup(ports)), BridgeSetup::disabled(home))
    }

    /// Where the games are, before the configuration is read: what the configuration migration step that
    /// re-patches DCS runs in ([`GameSetup::migration_context`]). Steam and the prefixes are found as in
    /// [`GameSetup::start`]; no port is loaded (the step reads the configuration being migrated).
    pub fn locate(home: &Path) -> GameSetup {
        let wine_prefix = std::env::var_os("WINEPREFIX").filter(|value| !value.is_empty()).map(PathBuf::from);
        let ports = ModulePorts::at_startup(&|_: PortKey| None);
        Self::with_ports(home, wine_prefix.as_deref(), ports, BridgeSetup::disabled(home))
    }

    /// Calls `f` with the patch context of [`GameSetup::locate`] (no configured port).
    pub fn migration_context<R>(&self, f: impl FnOnce(&PatchContext<'_>) -> R) -> R {
        let lookup = |_: PortKey| None;
        f(&self.context(&lookup))
    }

    fn with_ports(
        home: &Path,
        wine_prefix: Option<&Path>,
        loaded_ports: ModulePorts,
        bridge: BridgeSetup,
    ) -> GameSetup {
        let steam = SteamLibraries::discover(home);
        let prefixes = candidate_prefixes(home, steam.as_ref(), wine_prefix);
        GameSetup { steam, prefixes, loaded_ports, bridge, arguments: ArgumentSetup::disabled() }
    }

    /// The same set-up with another launch-argument set-up.
    pub fn with_arguments(mut self, arguments: ArgumentSetup) -> GameSetup {
        self.arguments = arguments;
        self
    }

    /// The Steam application and launch arguments of an entry that needs them, when OpenRigCue can set them.
    fn argument_target(&self, entry: &GameEntry, ports: &NetworkPorts) -> Option<ArgumentTarget> {
        let game = argument_game(entry.key).filter(|_| entry.platforms.pc)?;
        self.arguments.target(self.steam.as_ref(), game, ports.get(game.port_key)?)
    }

    /// The Steam launch options with the launch arguments of `key`'s game: the line to paste while Steam runs.
    /// `None` for a game that needs no launch arguments or that OpenRigCue cannot set them for.
    pub fn argument_launch_options(&self, key: &str, ports: &NetworkPorts) -> Option<String> {
        let target = self.argument_target(entry(key).ok()?, ports)?;
        self.arguments.launch_options(&target)
    }

    /// `game_status` of a game set up through its Steam launch arguments: not configured until every entry of it
    /// in Steam has them, then ready to play. A forced game counts as instructions.
    fn with_argument_status(&self, game: &str, forced: bool, ports: &NetworkPorts, status: GameStatus) -> GameStatus {
        if forced {
            return status;
        }
        let targets: Vec<ArgumentTarget> = GAME_ENTRIES
            .iter()
            .filter(|entry| entry.catalog_id() == game)
            .filter_map(|entry| self.argument_target(entry, ports))
            .collect();
        if targets.is_empty() {
            status
        } else if targets.iter().all(|target| self.arguments.configured(target)) {
            GameStatus::ReadyToPlay
        } else {
            GameStatus::NotPatched
        }
    }

    /// The "config" action of a game set up through its Steam launch arguments; `None` for any other entry.
    fn patch_arguments(&self, key: &str, game_running: bool, ports: &NetworkPorts) -> Option<Result<(), GamesError>> {
        let target = self.argument_target(entry(key).ok()?, ports)?;
        if game_running {
            return Some(Err(GamesError::GameRunning));
        }
        Some(self.arguments.configure(&target).map_err(|error| {
            tracing::warn!(game = key, %error, "setting the game's Steam launch options failed");
            match error {
                steam::SteamError::SteamRunning => GamesError::SteamRunning,
                other => GamesError::LaunchOptions(key.to_owned(), other),
            }
        }))
    }

    /// The same set-up with another bridge set-up (explicit locations).
    pub fn with_bridge(mut self, bridge: BridgeSetup) -> GameSetup {
        self.bridge = bridge;
        self
    }

    /// Steam's applications and launch options now, when this program can set the bridge up at all.
    fn bridge_view(&self) -> Option<SteamView> {
        self.bridge.view(self.steam.as_ref())
    }

    /// The Steam launch options that start `key`'s game with the bridge: the line to paste while Steam runs.
    /// `None` for a game that needs no bridge or is not installed in Steam.
    pub fn bridge_launch_options(&self, key: &str) -> Result<Option<String>, GamesError> {
        let entry = entry(key)?;
        let (Some(view), Some(steam)) = (self.bridge_view(), &self.steam) else {
            return Ok(None);
        };
        if !entry.platforms.pc {
            return Ok(None);
        }
        Ok(view.app_for(entry, steam).and_then(|app| self.bridge.launch_options_for(steam, app)))
    }

    /// Control of the Steam client, to close it for the set-up and start it again.
    pub fn steam_control(&self) -> Option<steam::SteamControl> {
        self.bridge.steam_control(self.steam.as_ref())
    }

    /// Whether `entry`'s game is in a Steam library and Steam does not start the bridge with it yet.
    fn bridge_pending(&self, view: Option<&SteamView>, entry: &GameEntry) -> bool {
        match (view, &self.steam) {
            (Some(view), Some(steam)) if entry.platforms.pc => {
                view.app_for(entry, steam).is_some_and(|app| !view.configured(app))
            }
            _ => false,
        }
    }

    /// `game_status` with the bridge: a game whose own configuration is in order, but which Steam does not start
    /// with the bridge, is not configured yet. A forced game counts as instructions.
    fn with_bridge_status(&self, game: &str, forced: bool, status: GameStatus) -> GameStatus {
        if forced || status == GameStatus::NotPatched {
            return status;
        }
        let entries: Vec<&GameEntry> = proton_bridge::BRIDGE_GAMES
            .iter()
            .filter(|rule| rule.catalog == game)
            .filter_map(|rule| GAME_ENTRIES.iter().find(|entry| entry.key == rule.entry))
            .collect();
        if entries.is_empty() {
            // Not a game of a bridge listener: Steam's files are not read for it.
            return status;
        }
        let view = self.bridge_view();
        if entries.iter().any(|entry| self.bridge_pending(view.as_ref(), entry)) {
            GameStatus::NotPatched
        } else {
            status
        }
    }

    pub fn steam(&self) -> Option<&SteamLibraries> {
        self.steam.as_ref()
    }

    /// Where the bridge is and how a launcher other than Steam starts a game through it
    /// ([`BridgeSetup::launch`]).
    pub fn bridge_launch(&self) -> std::io::Result<Option<proton_bridge::BridgeLaunch>> {
        self.bridge.launch()
    }

    fn context<'a>(&'a self, lookup: &'a dyn openrigcue_config::patch::PortLookup) -> PatchContext<'a> {
        PatchContext {
            prefixes: &self.prefixes,
            steam: self.steam.as_ref(),
            library: &BUILTIN,
            ports: lookup,
            loaded_ports: &self.loaded_ports,
        }
    }

    /// The status of `game`, for the notification logic.
    pub fn status(
        &self,
        game: &str,
        forced: bool,
        dismissals: &Dismissals,
        ports: &NetworkPorts,
    ) -> Result<GameStatus, PatchError> {
        self.status_with_notification_lookup(game, forced, ports, &|id| dismissals.setup_instructions_suppressed(id))
    }

    pub(crate) fn status_with_notification_lookup(
        &self,
        game: &str,
        forced: bool,
        ports: &NetworkPorts,
        acknowledged: &dyn Fn(&str) -> bool,
    ) -> Result<GameStatus, PatchError> {
        let lookup = port_lookup(ports);
        let context = self.context(&lookup);
        let status = self.with_bridge_status(game, forced, game_status(game, forced, acknowledged, &context)?);
        Ok(self.with_argument_status(game, forced, ports, status))
    }

    pub(crate) fn status_native(
        &self,
        game: &str,
        forced: bool,
        ports: &NetworkPorts,
        native: &Dict,
        acknowledged: &dyn Fn(&str) -> bool,
    ) -> Result<GameStatus, PatchError> {
        let lookup = NativePatchPorts { numeric: ports, native };
        let status =
            self.with_bridge_status(game, forced, game_status(game, forced, acknowledged, &self.context(&lookup))?);
        Ok(self.with_argument_status(game, forced, ports, status))
    }

    /// The rows of a table in which no entry failed (fixtures).
    #[cfg(test)]
    pub(crate) fn rows(
        &self,
        page: GamesPage,
        ports: &NetworkPorts,
        forwarding: &std::collections::BTreeMap<String, Vec<String>>,
    ) -> Vec<GameRow> {
        self.load_table(page, ports, forwarding).rows
    }

    /// Loads a page's table: the entries of the page ordered by upper-cased name with their status,
    /// then the `Total <mode>Games Support: <rows - 1>` log line. An installed or patched check that fails ends
    /// the loop at that entry with the rows already appended, and the error is returned instead of the log line.
    pub fn load_table(
        &self,
        page: GamesPage,
        ports: &NetworkPorts,
        forwarding: &std::collections::BTreeMap<String, Vec<String>>,
    ) -> GamesTable {
        let lookup = port_lookup(ports);
        self.load_table_with_lookup(page, ports, forwarding, &lookup)
    }

    /// [`GameSetup::load_table`] over the stored settings snapshot the application patches with.
    pub fn load_table_native(
        &self,
        page: GamesPage,
        ports: &NetworkPorts,
        forwarding: &std::collections::BTreeMap<String, Vec<String>>,
        native: &Dict,
    ) -> GamesTable {
        self.load_table_with_lookup(page, ports, forwarding, &NativePatchPorts { numeric: ports, native })
    }

    fn load_table_with_lookup(
        &self,
        page: GamesPage,
        ports: &NetworkPorts,
        forwarding: &std::collections::BTreeMap<String, Vec<String>>,
        lookup: &dyn PortLookup,
    ) -> GamesTable {
        let context = self.context(lookup);
        let mut entries: Vec<&GameEntry> = GAME_ENTRIES
            .iter()
            .filter(|e| match page {
                GamesPage::Pc => e.platforms.pc,
                GamesPage::Console => e.platforms.console,
            })
            .collect();
        entries.sort_by_key(|e| e.name.to_uppercase());
        let bridge = if page == GamesPage::Pc { self.bridge_view() } else { None };
        let mut rows = Vec::with_capacity(entries.len());
        for entry in entries {
            let status = row_status(entry, page, |patcher| {
                let env = context.environment_for(patcher);
                let installed = patcher.installed(&env);
                Ok((installed, patcher.patched(&env)?))
            });
            let status = match status {
                Ok(status) => status,
                Err(error) => return GamesTable { rows, error: Some((entry.key, error)) },
            };
            // Under Proton the game also has to start the bridge: until Steam does, the entry is to configure.
            let status = match status {
                RowStatus::ReadyToPlay | RowStatus::Instructions if self.bridge_pending(bridge.as_ref(), entry) => {
                    RowStatus::Config
                }
                status => status,
            };
            // A game whose telemetry needs Steam launch arguments is ready once they are set.
            let arguments = if page == GamesPage::Pc { self.argument_target(entry, ports) } else { None };
            let status = match &arguments {
                Some(target) if self.arguments.configured(target) => RowStatus::ReadyToPlay,
                Some(_) => RowStatus::Config,
                None => status,
            };
            let port_key = entry.port.filter(|_| status != RowStatus::NotInstalled);
            rows.push(GameRow {
                key: entry.key,
                name: entry.name,
                status,
                entry_type: EntryType::of(&entry.kind),
                port_key,
                port: port_key.and_then(|k| ports.get(k)),
                forwarding: port_key.and_then(|k| forwarding.get(k).cloned()).unwrap_or_default(),
                bridge: page == GamesPage::Pc && proton_bridge::needs_bridge(entry.key),
                steam_arguments: arguments.is_some(),
            });
        }
        let mode = match page {
            GamesPage::Pc => "PC",
            GamesPage::Console => "Console",
        };
        tracing::info!("Total {mode}Games Support: {}", rows.len() as i64 - 1);
        GamesTable { rows, error: None }
    }

    /// A status button click: refused while a game runs, else the entry is patched.
    pub fn patch(&self, key: &str, game_running: bool, ports: &NetworkPorts) -> Result<(), GamesError> {
        if let Some(result) = self.patch_arguments(key, game_running, ports) {
            return result;
        }
        self.patch_with_lookup(key, game_running, &port_lookup(ports))
    }

    pub fn patch_native(
        &self,
        key: &str,
        game_running: bool,
        ports: &NetworkPorts,
        native: &Dict,
    ) -> Result<(), GamesError> {
        if let Some(result) = self.patch_arguments(key, game_running, ports) {
            return result;
        }
        self.patch_with_lookup(key, game_running, &NativePatchPorts { numeric: ports, native })
    }

    fn patch_with_lookup(&self, key: &str, game_running: bool, lookup: &dyn PortLookup) -> Result<(), GamesError> {
        if game_running {
            return Err(GamesError::GameRunning);
        }
        let entry = entry(key)?;
        let view = self.bridge_view();
        let app = match (&view, &self.steam) {
            (Some(view), Some(steam)) if entry.platforms.pc => view.app_for(entry, steam),
            _ => None,
        };
        let context = self.context(lookup);
        match (entry.kind.patcher(), app) {
            (None, None) => return Err(GamesError::NothingToConfigure(key.to_owned())),
            (None, Some(_)) => {}
            // The game's own configuration is in order and only the bridge is missing: its files are not
            // written again.
            (Some(patcher), Some(_)) if patcher.patched(&context.environment_for(patcher))? => {}
            // A patch that reports failure and a patch that fails with an error both end in
            // "Error".
            (Some(patcher), _) => match patcher.patch(&context.environment_for(patcher)) {
                Ok(true) => {}
                Ok(false) => return Err(GamesError::PatchFailed(key.to_owned())),
                Err(error) => return Err(error.into()),
            },
        }
        match (app, &self.steam) {
            (Some(app), Some(steam)) => self.bridge.configure(steam, app).map_err(|error| {
                tracing::warn!(game = key, app = %app.id, %error, "setting up the Proton bridge failed");
                match error {
                    BridgeError::SteamRunning => GamesError::SteamRunning,
                    other => GamesError::Bridge(key.to_owned(), other),
                }
            }),
            _ => Ok(()),
        }
    }

    /// The patch that the port change confirmation runs after a port change of a `config` entry, when
    /// [`port_change_saves`] says the confirmation changes anything. Its result is
    /// ignored (the handler goes on to reload the table and show the restart alert); an error ends the handler.
    pub fn repatch_after_port_change(&self, key: &str, ports: &NetworkPorts) -> Result<(), GamesError> {
        self.repatch_with_lookup(key, &port_lookup(ports))
    }

    pub(crate) fn repatch_after_port_change_native(
        &self,
        key: &str,
        ports: &NetworkPorts,
        native: &Dict,
    ) -> Result<(), GamesError> {
        self.repatch_with_lookup(key, &NativePatchPorts { numeric: ports, native })
    }

    fn repatch_with_lookup(&self, key: &str, lookup: &dyn PortLookup) -> Result<(), GamesError> {
        let entry = entry(key)?;
        if let EntryKind::Config(patcher) = entry.kind {
            let context = self.context(lookup);
            patcher.patch(&context.environment_for(&patcher))?;
        }
        Ok(())
    }
}

/// What a table load left behind.
#[derive(Debug)]
pub struct GamesTable {
    /// The rows appended to the table.
    pub rows: Vec<GameRow>,
    /// The entry whose installed or patched check failed, and the error, when the loop ended early.
    pub error: Option<(&'static str, PatchError)>,
}

impl GamesTable {
    /// The error class name and message of the failure that ended the table load, where the error identifies
    /// them; `None` for a table without error and for an error that has no class name of its own.
    pub fn native_exception(&self, native_settings: &Dict) -> Option<(&'static str, String)> {
        let (game, error) = self.error.as_ref()?;
        // These sixteen entries read their game file whole, so a decoding error ends the load.
        // Forward only typed decoder sources; other errors keep the generic fallback.
        if matches!(
            *game,
            "condor"
                | "condor3"
                | "dcs"
                | "dcs_beta"
                | "fs2020_steam"
                | "fs2020_xbox"
                | "fs2024_steam"
                | "fs2024_xbox"
                | "fsx"
                | "kartkraft"
                | "p3d"
                | "p3d_v5"
                | "p3d_v6"
                | "thecrew"
                | "thecrew2"
                | "vracer"
        ) && matches!(error, PatchError::Io(_))
        {
            if let Some((class_name, message)) = error.native_exception() {
                return Some((class_name, message));
            }
        }
        // WRC converts its current port value to an integer before testing its config file.
        if *game == "wrc2023" && matches!(error, PatchError::PortInteger { .. }) {
            if let Some((class_name, message)) = error.native_exception() {
                return Some((class_name, message));
            }
        }
        // F1 2015's patched check reloads this port key before its guarded XML read.
        // Other modules can use previously loaded ports; MissingPort alone does
        // not identify their error class or a failed conversion.
        let port_key = match (game, error) {
            (&"f12015", PatchError::MissingPort(PortKey::F1)) => "f1",
            (&"wrc2023", PatchError::MissingPort(PortKey::Wrc2023)) => "wrc2023",
            _ => return None,
        };
        let key = match native_settings.get("NETWORK_PORT") {
            None => "NETWORK_PORT",
            Some(LegacyValue::Dict(section)) if !section.contains(port_key) => port_key,
            _ => return None,
        };
        Some(("KeyError", format!("'{key}'")))
    }

    /// The failure as the handler log names it (`<class>: <message>`). An error without a class name of its own
    /// is logged as `RuntimeError: <entry>: <error>`.
    pub fn raised(&self, native_settings: &Dict) -> Option<String> {
        let (game, error) = self.error.as_ref()?;
        Some(match self.native_exception(native_settings) {
            Some((class_name, message)) => format!("{class_name}: {message}"),
            None => format!("RuntimeError: {game}: {error}"),
        })
    }
}

/// The status column of a table row.
fn row_status(
    entry: &GameEntry,
    page: GamesPage,
    check: impl Fn(&openrigcue_config::patch::Patcher) -> Result<(bool, bool), PatchError>,
) -> Result<RowStatus, PatchError> {
    if page == GamesPage::Console {
        return Ok(if entry.key == "testmode" { RowStatus::ReadyToPlay } else { RowStatus::Instructions });
    }
    Ok(match &entry.kind {
        EntryKind::ReadyToPlay => RowStatus::ReadyToPlay,
        EntryKind::Instructions => RowStatus::Instructions,
        EntryKind::Config(patcher) | EntryKind::Dll(patcher) => {
            let (installed, patched) = check(patcher)?;
            if patched {
                RowStatus::ReadyToPlay
            } else if installed {
                RowStatus::Config
            } else {
                RowStatus::NotInstalled
            }
        }
    })
}

fn entry(key: &str) -> Result<&'static GameEntry, GamesError> {
    GAME_ENTRIES.iter().find(|e| e.key == key).ok_or_else(|| GamesError::UnknownEntry(key.to_owned()))
}

/// The `NETWORK_PORT` key a Games-page row's port button edits.
pub fn port_key(key: &str) -> Result<&'static str, GamesError> {
    entry(key)?.port.ok_or_else(|| GamesError::NoPort(key.to_owned()))
}

/// A port button click: with a game running the "Sorry game port settings cannot be changed…"
/// alert opens instead of the modal; otherwise the modal opens on the configured port
/// (an error for a missing key) and the configured forwarding list
/// (empty when `PORT_FORWARDING` lacks the key).
pub fn open_port_modal(
    port_key: &str,
    game_running: bool,
    ports: &NetworkPorts,
    forwarding: &std::collections::BTreeMap<String, Vec<String>>,
) -> Result<(u16, Vec<String>), GamesError> {
    if game_running {
        return Err(GamesError::PortWhileRunning);
    }
    let port = ports.get(port_key).ok_or_else(|| GamesError::MissingPort(port_key.to_owned()))?;
    Ok((port, forwarding.get(port_key).cloned().unwrap_or_default()))
}

/// Adds a forwarding target: the address must be a valid IP address ("`<text>` is not a
/// valid ip address"), then `<text>:<port>` is added unless the list already holds it ("This IP and
/// Port are already being forwarded").
pub fn add_port_assignment(list: &mut Vec<String>, ip: &str, port: u16) -> Result<(), GamesError> {
    if !is_python_ip_address(ip) {
        return Err(GamesError::InvalidIp(ip.to_owned()));
    }
    let forward_to = format!("{ip}:{port}");
    if list.contains(&forward_to) {
        return Err(GamesError::DuplicateTarget);
    }
    list.push(forward_to);
    Ok(())
}

/// Whether the port change confirmation sets the port and the list in memory, writes the `PORT_FORWARDING`
/// section of the file (the new `NETWORK_PORT` is not written), re-patches and asks for a restart: only when the
/// port differs from the configured one or the forwarding list differs from the configured one.
///
/// The modal edits the configured list itself (the same list object,
/// whenever the key exists), so with an existing key the forwarding comparison is always
/// equal and only a port change counts; without the key the edited list is compared with an empty one.
/// `current_port` is `None` when `NETWORK_PORT` lacks the key.
pub fn port_change_saves(
    new_port: u16,
    new_forwarding: &[String],
    current_port: Option<u16>,
    current_forwarding: Option<&[String]>,
) -> Option<bool> {
    let current_port = current_port?;
    let forwarding_changed = match current_forwarding {
        Some(_) => false,
        None => !new_forwarding.is_empty(),
    };
    Some(current_port != new_port || forwarding_changed)
}

/// Whether `text` is an IP address: a strict dotted-quad IPv4 address (no leading zeros), or an IPv6
/// address (`::` once, hextets of 1–4 hex digits, an embedded IPv4 tail, an optional `%zone`).
fn is_python_ip_address(text: &str) -> bool {
    is_python_ipv4(text) || is_python_ipv6(text)
}

fn is_python_ipv4(text: &str) -> bool {
    let octets: Vec<&str> = text.split('.').collect();
    octets.len() == 4
        && octets.iter().all(|octet| {
            !octet.is_empty()
                && octet.len() <= 3
                && octet.bytes().all(|b| b.is_ascii_digit())
                && !(octet.len() > 1 && octet.starts_with('0'))
                && octet.parse::<u16>().is_ok_and(|value| value <= 255)
        })
}

/// Whether `text` is an IPv6 address (no `/`; an optional scope after `%`).
fn is_python_ipv6(text: &str) -> bool {
    if text.contains('/') {
        return false;
    }
    let address = match text.split_once('%') {
        Some((address, scope)) => {
            if scope.is_empty() || scope.contains('%') {
                return false;
            }
            address
        }
        None => text,
    };
    if address.is_empty() {
        return false;
    }
    let mut parts: Vec<String> = address.split(':').map(str::to_owned).collect();
    if parts.len() < 3 {
        return false;
    }
    if parts.last().is_some_and(|last| last.contains('.')) {
        let tail = parts.pop().unwrap_or_default();
        if !is_python_ipv4(&tail) {
            return false;
        }
        parts.push("0".to_owned());
        parts.push("0".to_owned());
    }
    const HEXTETS: usize = 8;
    if parts.len() > HEXTETS + 1 {
        return false;
    }
    let inner = &parts[1..parts.len() - 1];
    let skips: Vec<usize> = inner.iter().enumerate().filter(|(_, p)| p.is_empty()).map(|(i, _)| i + 1).collect();
    if skips.len() > 1 {
        return false;
    }
    let (high, low) = match skips.first() {
        Some(&skip) => {
            let mut high = skip;
            let mut low = parts.len() - skip - 1;
            if parts[0].is_empty() {
                high -= 1;
                if high != 0 {
                    return false;
                }
            }
            if parts[parts.len() - 1].is_empty() {
                low -= 1;
                if low != 0 {
                    return false;
                }
            }
            if HEXTETS < high + low + 1 {
                return false;
            }
            (high, low)
        }
        None => {
            if parts.len() != HEXTETS || parts[0].is_empty() || parts[HEXTETS - 1].is_empty() {
                return false;
            }
            (parts.len(), 0)
        }
    };
    let hextet = |part: &String| !part.is_empty() && part.len() <= 4 && part.bytes().all(|b| b.is_ascii_hexdigit());
    parts[..high].iter().all(hextet) && parts[parts.len() - low..].iter().all(hextet)
}

/// A game's instructions: the built-in page `<name>[_console].html`
/// ([`crate::help_pages`]) with `^port^` replaced by the `NETWORK_PORT` of the derived listener key and `^ip^` by
/// the computer's address.
pub fn instructions(name: &str, console: bool, ports: &NetworkPorts, host_ip: &str) -> Result<String, GamesError> {
    instructions_with(name, console, host_ip, |key| ports.get(key).map(|port| port.to_string()))
}

/// The UI callback keeps the stored port text, including signs and leading zeroes.
pub fn instructions_native(
    name: &str,
    console: bool,
    host_ip: &str,
    native_port: impl FnOnce(&str) -> Option<LegacyValue>,
) -> Result<String, GamesError> {
    instructions_with(name, console, host_ip, |key| {
        native_port(key).map(|value| openrigcue_model::python_repr::str_value(&value))
    })
}

fn instructions_with(
    name: &str,
    console: bool,
    host_ip: &str,
    port: impl FnOnce(&str) -> Option<String>,
) -> Result<String, GamesError> {
    let file = if console { format!("{name}_console") } else { name.to_owned() };
    let page = crate::help_pages::page(&file).ok_or_else(|| GamesError::NoInstructions(file.clone()))?;
    let page = match port(&instructions_port_key(&file)) {
        Some(port) => page.replace("^port^", &port),
        None => page.to_owned(),
    };
    Ok(page.replace("^ip^", host_ip))
}

/// The `NETWORK_PORT` key of an instructions page: the page name up to its first `_`, with
/// the shared keys substituted (F1 2016/2017 → `f1`, the Forza titles → `forza`).
fn instructions_port_key(name: &str) -> String {
    let mut key = name.split('_').next().unwrap_or(name).to_owned();
    for (from, to) in [
        ("f12016", "f1"),
        ("f12017", "f1"),
        ("forzahorizon4", "forza"),
        ("forzahorizon5", "forza"),
        ("forzahorizon6", "forza"),
        ("forzamotorsports7", "forza"),
        ("forzamotorsports8", "forza"),
    ] {
        key = key.replace(from, to);
    }
    key
}

/// The computer's address: the local address of a UDP socket "connected" to 10.255.255.255:1, or `Unknown`.
pub fn host_ip() -> String {
    std::net::UdpSocket::bind(("0.0.0.0", 0))
        .and_then(|socket| {
            socket.connect(("10.255.255.255", 1))?;
            socket.local_addr()
        })
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|_| "Unknown".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The port confirmation checks nothing; the port button refuses while a game runs and needs the
    /// configured port; adding a forwarding target checks the address and duplicates.
    #[test]
    fn port_modal_rules() {
        // Confirm checks nothing but the row's port key.
        assert_eq!(port_key("dirt4").unwrap(), "dirt");
        assert!(matches!(port_key("acc"), Err(GamesError::NoPort(_))));
        assert!(matches!(port_key("nope"), Err(GamesError::UnknownEntry(_))));

        let ports = NetworkPorts::default();
        let mut forwarding = std::collections::BTreeMap::new();
        assert!(matches!(open_port_modal("dirt", true, &ports, &forwarding), Err(GamesError::PortWhileRunning)));
        assert_eq!(open_port_modal("dirt", false, &ports, &forwarding).unwrap(), (ports.get("dirt").unwrap(), vec![]));
        forwarding.insert("dirt".to_owned(), vec!["127.0.0.1:10000".to_owned()]);
        assert_eq!(open_port_modal("dirt", false, &ports, &forwarding).unwrap().1, ["127.0.0.1:10000"]);
        assert!(matches!(open_port_modal("missing", false, &ports, &forwarding), Err(GamesError::MissingPort(_))));

        let mut list = vec![];
        add_port_assignment(&mut list, "127.0.0.1", 10000).unwrap();
        add_port_assignment(&mut list, "::1", 5).unwrap();
        assert_eq!(list, ["127.0.0.1:10000", "::1:5"]);
        assert!(matches!(add_port_assignment(&mut list, "127.0.0.1", 10000), Err(GamesError::DuplicateTarget)));
        assert_eq!(
            add_port_assignment(&mut list, "01.2.3.4", 5).unwrap_err().to_string(),
            "01.2.3.4 is not a correctly formed IP address"
        );
        assert_eq!(list.len(), 2);
    }

    /// load_table: rows sorted by upper-cased name, console page lists only console entries.
    #[test]
    fn rows_are_sorted_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let setup = GameSetup::discover(tmp.path(), &NetworkPorts::default());
        let rows = setup.rows(GamesPage::Console, &NetworkPorts::default(), &Default::default());
        assert_eq!(rows.len(), 22);
        assert_eq!(rows[0].key, "testmode");
        let names: Vec<String> = rows.iter().map(|r| r.name.to_uppercase()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }
}
