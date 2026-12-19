//! The Proton bridge as part of a game's configuration.
//!
//! Some games publish telemetry through Windows shared memory or a named pipe.
//! Under Proton the game's Windows objects live inside its prefix, and
//! `openrigcue-bridge.exe` has to be started with the game. This module makes that part of the entry's ordinary
//! "config" action: the bridge files are copied to a stable folder the Steam runtime can see, and the game's
//! Steam launch options get `openrigcue-bridge-run` in front of `%command%`, with everything already in the
//! options kept.
//!
//! Only games whose listener reads a Windows section or pipe ([`BRIDGE_LISTENERS`]) and that are found in a
//! Steam library are touched. Steam keeps its launch options in memory and writes `localconfig.vdf` back while
//! it runs, so nothing is written while a `steam` process exists ([`BridgeError::SteamRunning`]).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use openrigcue_config::patch::{EntryKind, GameEntry, Patcher, SteamLibraries};

use super::steam::{
    self, launch_options, plain_name, steam_command, steam_running, user_configs, words, Lookup, SteamControl,
    SteamError,
};

/// The launch wrapper and the bridge it starts.
pub const BRIDGE_RUN: &str = "openrigcue-bridge-run";
pub const BRIDGE_EXE: &str = "openrigcue-bridge.exe";
/// The bridge files, wrapper first.
pub const BRIDGE_FILES: [&str; 2] = [BRIDGE_RUN, BRIDGE_EXE];

/// Listener keys whose listener opens a Windows section or serves a named pipe (the listeners of
/// `openrigcue-bridge`'s catalog; `fs` reads the `FMTelemetry` pipe).
pub const BRIDGE_LISTENERS: &[&str] = &[
    "ac",
    "acevo",
    "projectcars",
    "projectcars2",
    "automobilista2",
    "iracing",
    "gpbikes",
    "mxbikes",
    "kart",
    "wrs",
    "gtr",
    "gtr2",
    "gtl",
    "race07",
    "trucksim",
    "falconbms",
    "rre",
    "rf1",
    "rfpro",
    "rf2",
    "trackmania",
    "spacemonkey",
    "warplanes",
    "il2cliffs",
    "fs",
];

/// How a Games-page entry's game is recognised in a Steam library. Entries that install a plugin through Steam
/// are found through their plugin location and need no rule here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeGame {
    /// Games-page entry key.
    pub entry: &'static str,
    /// Catalog id of the game the entry stands for (its listener is one of [`BRIDGE_LISTENERS`]).
    pub catalog: &'static str,
    /// The game's executable (the catalog's `process_name`), looked for in the app's folder.
    pub exes: &'static [&'static str],
    /// Steam folder names (`installdir`).
    pub dirs: &'static [&'static str],
    /// Steam application names, compared without case or punctuation.
    pub names: &'static [&'static str],
}

const fn game(
    entry: &'static str,
    catalog: &'static str,
    exes: &'static [&'static str],
    dirs: &'static [&'static str],
    names: &'static [&'static str],
) -> BridgeGame {
    BridgeGame { entry, catalog, exes, dirs, names }
}

/// Every PC entry whose game needs the bridge under Proton.
pub const BRIDGE_GAMES: &[BridgeGame] = &[
    game("ac", "ac", &["acs.exe"], &[], &["Assetto Corsa"]),
    game("acc", "acc", &["acc.exe"], &[], &["Assetto Corsa Competizione"]),
    game("acevo", "acevo", &["AssettoCorsaEVO.exe"], &[], &["Assetto Corsa EVO"]),
    game("acrally", "acrally", &["acr.exe"], &[], &["Assetto Corsa Rally"]),
    game("automobilista2", "automobilista2", &["AMS2AVX.exe"], &[], &["Automobilista 2"]),
    game("projectcars", "projectcars", &["pCARS64.exe"], &[], &["Project CARS"]),
    game("projectcars2", "projectcars2", &["pCARS2AVX.exe"], &[], &["Project CARS 2"]),
    game("projectcars3", "projectcars3", &["pCARS3.exe"], &[], &["Project CARS 3"]),
    game("iracing", "iracing", &["iRacingSim64DX11.exe"], &[], &["iRacing"]),
    game("kart", "kart", &["kart.exe"], &[], &["Kart Racing Pro"]),
    game("mxbikes", "mxbikes", &["mxbikes.exe"], &[], &["MX Bikes"]),
    game("gpbikes", "gpbikes", &[], &[], &["GP Bikes"]),
    game("wrs", "wrs", &[], &[], &["World Racing Series"]),
    game("gtr", "gtr", &[], &[], &["GTR - FIA GT Racing Game"]),
    game("gtr2", "gtr2", &[], &[], &["GTR 2 - FIA GT Racing Game"]),
    game("gtl", "gtl", &[], &[], &["GT Legends"]),
    game("race07", "race07", &[], &[], &["RACE 07"]),
    game("raceinjection", "raceinjection", &[], &[], &["RACE Injection"]),
    game("volvo", "volvo", &[], &[], &["Volvo - The Game"]),
    game("wtcc", "wtcc", &["Race_Steam.exe"], &[], &[]),
    game("falconbms", "falconbms", &["Falcon BMS.exe"], &[], &[]),
    game("rre", "rre", &[], &[], &["RaceRoom Racing Experience"]),
    game("rrevo", "rrevo", &[], &[], &["RaceRoom EvO"]),
    game("trackmania2", "trackmania2", &["Trackmania2.exe"], &[], &[]),
    game("trackmaniaturbo", "trackmaniaturbo", &["TrackmaniaTurbo.exe"], &[], &["Trackmania Turbo"]),
    // `Launcher64.exe` is too common a file name to identify the game.
    game(
        "il2_cliffs",
        "il2_cliffs",
        &[],
        &[],
        &["IL-2 Sturmovik: Cliffs of Dover", "IL-2 Sturmovik: Cliffs of Dover Blitz Edition"],
    ),
    game("fs19", "fs19", &[], &[], &["Farming Simulator 19"]),
    game("fs22", "fs22", &[], &[], &["Farming Simulator 22"]),
    game("fs25", "fs25", &[], &[], &["Farming Simulator 25"]),
    // Found through their Steam plugin location.
    game("rf1", "rf1", &[], &[], &[]),
    game("rf1_demo", "rf1", &[], &[], &[]),
    game("automobilista", "automobilista", &[], &[], &[]),
    game("actc", "actc", &[], &[], &[]),
    game("arca", "arca", &[], &[], &[]),
    game("ftruck2013", "ftruck2013", &[], &[], &[]),
    game("gsc2012", "gsc2012", &[], &[], &[]),
    game("marcas", "marcas", &[], &[], &[]),
    game("simraceway", "simraceway", &[], &[], &[]),
    game("ats", "ats", &[], &[], &[]),
    game("ets", "ets", &[], &[], &[]),
    game("warplanes_ww1", "warplanes_ww1", &[], &[], &[]),
    game("warplanes_bop", "warplanes_bop", &[], &[], &[]),
    // The rFactor 2 plugin locations.
    game("rf2", "rf2", &[], &["rFactor 2"], &[]),
    game("lemans", "lemans", &[], &["Le Mans Ultimate"], &[]),
];

/// PC entries of bridge listeners that are not Steam games: nothing can be set up for them here.
/// `projectcarspro` is the arcade edition, `rfpro` the professional simulator, `spacemonkey` a telemetry
/// provider program rather than a game.
pub const NOT_STEAM_GAMES: &[&str] = &["projectcarspro", "rfpro", "spacemonkey"];

/// The bridge rule of a Games-page entry.
pub fn bridge_game(entry: &str) -> Option<&'static BridgeGame> {
    BRIDGE_GAMES.iter().find(|game| game.entry == entry)
}

/// Whether the game of a Games-page entry only sends telemetry when it is started through the bridge.
pub fn needs_bridge(entry: &str) -> bool {
    bridge_game(entry).is_some() || NOT_STEAM_GAMES.contains(&entry)
}

/// Where the bridge and its launch wrapper are for a game that a launcher other than Steam starts (what
/// `openrigcue bridge-path` prints).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeLaunch {
    /// `openrigcue-bridge.exe`.
    pub bridge: PathBuf,
    /// Whether `bridge` is there.
    pub bridge_present: bool,
    /// The launch wrapper.
    pub run: PathBuf,
}

impl BridgeLaunch {
    /// The launch option that starts the game through the wrapper.
    pub fn option(&self) -> String {
        format!("\"{}\" %command%", self.run.display())
    }
}

/// The bridge of the first folder of `candidates` that holds the launch wrapper, `None` when none does. With
/// `stable` (a program whose own folder changes on every start) the files are first copied there and those
/// copies are named.
pub fn bridge_launch(candidates: &[PathBuf], stable: Option<&Path>) -> io::Result<Option<BridgeLaunch>> {
    let Some(found) = candidates.iter().find(|dir| dir.join(BRIDGE_RUN).is_file()) else {
        return Ok(None);
    };
    let dir = match stable {
        Some(stable) => {
            install(found, stable)?;
            stable.to_path_buf()
        }
        None => found.canonicalize()?,
    };
    let bridge = dir.join(BRIDGE_EXE);
    Ok(Some(BridgeLaunch { bridge_present: bridge.is_file(), bridge, run: dir.join(BRIDGE_RUN) }))
}

/// Why the bridge part of a game's configuration was not applied.
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// Steam would overwrite the launch options with its own copy.
    #[error("Steam is running")]
    SteamRunning,
    /// Steam was asked to exit and was still running when the wait ended.
    #[error("Steam did not close")]
    SteamDidNotClose,
    #[error("the bridge files are missing")]
    FilesMissing,
    /// `localconfig.vdf` is not the text this module can edit safely; it is left untouched.
    #[error("{} could not be read as Steam's configuration", .0.display())]
    Unreadable(PathBuf),
    /// The file changed between reading and writing it; it is left as the other writer left it.
    #[error("{} changed while it was being configured", .0.display())]
    Changed(PathBuf),
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
}

impl From<SteamError> for BridgeError {
    fn from(error: SteamError) -> BridgeError {
        match error {
            SteamError::SteamRunning => BridgeError::SteamRunning,
            SteamError::SteamDidNotClose => BridgeError::SteamDidNotClose,
            SteamError::Unreadable(path) => BridgeError::Unreadable(path),
            SteamError::Changed(path) => BridgeError::Changed(path),
            SteamError::Io(error) => BridgeError::Io(error),
        }
    }
}

/// Where the bridge files come from and go to, and where running processes are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSetup {
    /// Folder holding the packaged bridge files, when one was found.
    source: Option<PathBuf>,
    /// The user's data folder (`$XDG_DATA_HOME`), which the Steam runtime container shows to the game.
    data: PathBuf,
    home: PathBuf,
    proc_root: PathBuf,
    enabled: bool,
}

impl BridgeSetup {
    /// The running program's bridge: its packaged files, the user's data folder and `/proc`.
    pub fn for_service(home: &Path) -> BridgeSetup {
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));
        BridgeSetup {
            source: packaged_dirs().into_iter().find(|dir| BRIDGE_FILES.iter().all(|name| dir.join(name).is_file())),
            data,
            home: home.to_path_buf(),
            proc_root: PathBuf::from("/proc"),
            enabled: true,
        }
    }

    /// No bridge set-up: every entry keeps its plain status and action.
    pub fn disabled(home: &Path) -> BridgeSetup {
        BridgeSetup {
            source: None,
            data: home.join(".local/share"),
            home: home.to_path_buf(),
            proc_root: PathBuf::from("/proc"),
            enabled: false,
        }
    }

    /// Explicit locations (tests and tools): `source` holds the packaged files, `data` stands for
    /// `$XDG_DATA_HOME`, `proc_root` for `/proc`.
    pub fn with_locations(home: &Path, source: Option<&Path>, data: &Path, proc_root: &Path) -> BridgeSetup {
        BridgeSetup {
            source: source.map(Path::to_path_buf),
            data: data.to_path_buf(),
            home: home.to_path_buf(),
            proc_root: proc_root.to_path_buf(),
            enabled: true,
        }
    }

    /// The stable folder the bridge files are copied to for a Steam installation. A Flatpak Steam only sees its
    /// own `~/.var/app/<id>` folder, so the files go there.
    fn deploy_dir(&self, steam_root: &Path) -> PathBuf {
        let flatpak_apps = self.home.join(".var/app");
        if let Ok(inside) = steam_root.strip_prefix(&flatpak_apps) {
            if let Some(app) = inside.components().next() {
                return flatpak_apps.join(app).join("data/openrigcue/bridge");
            }
        }
        self.data.join("openrigcue").join("bridge")
    }

    /// What is installed in Steam and how its launch options stand, read now. `None` when there is nothing this
    /// program could set up: no Steam, no Steam user, or no bridge files.
    pub fn view(&self, steam: Option<&SteamLibraries>) -> Option<SteamView> {
        if !self.enabled {
            return None;
        }
        let steam = steam?;
        let root = steam.library_folders.first()?;
        let deploy = self.deploy_dir(root);
        let deployed = BRIDGE_FILES.iter().all(|name| deploy.join(name).is_file());
        let current = match &self.source {
            Some(source) => BRIDGE_FILES.iter().all(|name| same_file(&source.join(name), &deploy.join(name))),
            None => deployed,
        };
        if self.source.is_none() && !deployed {
            return None;
        }
        let configs: Vec<LocalConfig> = user_configs(root)
            .into_iter()
            .map(|path| {
                let text = fs::read(&path).ok().and_then(|bytes| String::from_utf8(bytes).ok());
                LocalConfig { path, text }
            })
            .collect();
        if configs.is_empty() {
            return None;
        }
        Some(SteamView { apps: installed_apps(steam), configs, run: deploy.join(BRIDGE_RUN), current })
    }

    /// Brings a stable folder that already holds the bridge up to this program's files (after an update). A
    /// folder that was never set up is left alone, and Steam's own files are not touched.
    pub fn refresh(&self, steam: Option<&SteamLibraries>) {
        let (Some(source), Some(root)) = (&self.source, steam.and_then(|steam| steam.library_folders.first())) else {
            return;
        };
        let deploy = self.deploy_dir(root);
        if self.enabled && deploy.join(BRIDGE_RUN).is_file() {
            if let Err(error) = install(source, &deploy) {
                tracing::warn!(folder = %deploy.display(), %error, "updating the Proton bridge files failed");
            }
        }
    }

    /// The bridge of the running program for a launcher other than Steam ([`bridge_launch`]). Run from the
    /// AppImage, whose mount point changes on every start, the files are first copied to the user's data folder.
    /// `None` when the packaged files are not found, and for a set-up without bridge.
    pub fn launch(&self) -> io::Result<Option<BridgeLaunch>> {
        if !self.enabled {
            return Ok(None);
        }
        // Without a folder that holds both files, one that holds the wrapper alone still names where the
        // bridge belongs.
        let candidates = self.source.clone().map_or_else(packaged_dirs, |source| vec![source]);
        let stable = std::env::var_os("APPIMAGE").map(|_| self.data.join("openrigcue").join("bridge"));
        bridge_launch(&candidates, stable.as_deref())
    }

    /// Whether a Steam client is running: a process named `steam`. An unreadable process list counts as running,
    /// so that nothing is written blind.
    pub fn steam_running(&self) -> bool {
        steam_running(&self.proc_root)
    }

    /// The launch options the app gets from [`BridgeSetup::configure`]: what Steam holds now, with the wrapper in
    /// front of `%command%`. This is the line to paste while Steam runs. `None` without a readable Steam user.
    pub fn launch_options_for(&self, steam: &SteamLibraries, app: &SteamApp) -> Option<String> {
        let root = steam.library_folders.first()?;
        let run = self.deploy_dir(root).join(BRIDGE_RUN);
        steam::edited_launch_options(root, &app.id, |options| with_bridge(options, &run))
    }

    /// Control of the Steam client this set-up writes for, when Steam is installed.
    pub fn steam_control(&self, steam: Option<&SteamLibraries>) -> Option<SteamControl> {
        let root = steam?.library_folders.first()?;
        Some(SteamControl::new(self.proc_root.clone(), steam_command(&self.home, root)))
    }

    /// Copies the bridge files to their stable folder and puts the wrapper in front of `%command%` in the app's
    /// launch options of every Steam user, keeping what the options already hold. The files are copied whether or
    /// not Steam runs; the launch options are only written while it does not.
    pub fn configure(&self, steam: &SteamLibraries, app: &SteamApp) -> Result<(), BridgeError> {
        let root = steam.library_folders.first().ok_or(BridgeError::FilesMissing)?;
        let deploy = self.deploy_dir(root);
        match &self.source {
            Some(source) => install(source, &deploy)?,
            None if BRIDGE_FILES.iter().all(|name| deploy.join(name).is_file()) => {}
            None => return Err(BridgeError::FilesMissing),
        }
        let run = deploy.join(BRIDGE_RUN);
        steam::write_launch_options(
            root,
            &self.proc_root,
            &app.id,
            |options| wrapper_in(options, &run).is_some(),
            |options| with_bridge(options, &run),
        )?;
        Ok(())
    }
}

/// Folders searched for the packaged bridge files: `../lib/openrigcue` of this executable, its own folder, and
/// the AppImage's `usr/lib/openrigcue` and `usr/bin`.
pub fn packaged_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
        dirs.push(dir.join("../lib/openrigcue"));
        dirs.push(dir);
    }
    if let Some(appdir) = std::env::var_os("APPDIR").map(PathBuf::from) {
        dirs.push(appdir.join("usr/lib/openrigcue"));
        dirs.push(appdir.join("usr/bin"));
    }
    dirs
}

/// Copies the bridge files of `from` that differ into `to`, the wrapper executable.
pub fn install(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for name in BRIDGE_FILES {
        let source = from.join(name);
        let target = to.join(name);
        if source.is_file() && !same_file(&source, &target) {
            // Written beside the target and renamed, so a running game keeps the file it started with.
            let temporary = to.join(format!("{name}.new"));
            fs::copy(&source, &temporary)?;
            fs::rename(&temporary, &target)?;
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(left), Ok(right)) if left.len() == right.len() => {
            matches!((fs::read(a), fs::read(b)), (Ok(left), Ok(right)) if left == right)
        }
        _ => false,
    }
}

/// An application of a Steam library (`steamapps/appmanifest_<id>.acf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamApp {
    pub id: String,
    pub name: String,
    /// `steamapps/common/<installdir>` of its library.
    pub dir: PathBuf,
    /// The executables of [`BRIDGE_GAMES`] found in its folder.
    exes: Vec<&'static str>,
}

fn installed_apps(steam: &SteamLibraries) -> Vec<SteamApp> {
    steam::installed_apps(steam)
        .into_iter()
        .map(|app| SteamApp { exes: rule_executables(&app.dir), id: app.id, name: app.name, dir: app.dir })
        .collect()
}

/// One Steam user's `localconfig.vdf`; `text` is `None` when it could not be read as UTF-8 text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalConfig {
    path: PathBuf,
    text: Option<String>,
}

/// Steam's installed applications and launch options at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamView {
    apps: Vec<SteamApp>,
    configs: Vec<LocalConfig>,
    /// The wrapper in its stable folder.
    run: PathBuf,
    /// The stable folder holds the packaged files.
    current: bool,
}

impl SteamView {
    /// The Steam application of a Games-page entry: `None` for an entry that needs no bridge and for a game that
    /// is not in a Steam library.
    pub fn app_for(&self, entry: &GameEntry, steam: &SteamLibraries) -> Option<&SteamApp> {
        let rule = bridge_game(entry.key)?;
        if let EntryKind::Dll(Patcher::SteamPlugin(plugin)) | EntryKind::Config(Patcher::SteamPlugin(plugin)) =
            entry.kind
        {
            let found = steam.find_game(plugin.location)?;
            return self.apps.iter().find(|app| is_within(&found, &app.dir));
        }
        self.apps
            .iter()
            .find(|app| {
                app.dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| rule.dirs.iter().any(|dir| dir.eq_ignore_ascii_case(name)))
            })
            .or_else(|| self.apps.iter().find(|app| rule.exes.iter().any(|exe| app.exes.contains(exe))))
            .or_else(|| {
                self.apps.iter().find(|app| rule.names.iter().any(|name| plain_name(name) == plain_name(&app.name)))
            })
    }

    /// The bridge starts with the app: the stable folder is up to date and every Steam user's launch options run
    /// the wrapper in front of `%command%`.
    pub fn configured(&self, app: &SteamApp) -> bool {
        self.configs.iter().all(|config| {
            let Some(text) = &config.text else {
                return false;
            };
            let Lookup::Value { value, .. } = launch_options(text, &app.id) else {
                return false;
            };
            wrapper_in(&value, &self.run).is_some_and(|wrapper| wrapper != self.run || self.current)
        })
    }
}

/// `path` is `dir` or lies below it; Windows names are matched without case.
fn is_within(path: &Path, dir: &Path) -> bool {
    let (path, dir) = (path.to_string_lossy().to_lowercase(), dir.to_string_lossy().to_lowercase());
    path.strip_prefix(dir.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Directory entries looked at when searching an app's folder for a game executable.
const SEARCH_LIMIT: usize = 20_000;

/// The executables of [`BRIDGE_GAMES`] (whatever their case) in `dir` or up to two folders below it.
fn rule_executables(dir: &Path) -> Vec<&'static str> {
    let mut found = Vec::new();
    let mut seen = 0;
    let mut level = vec![dir.to_path_buf()];
    for _ in 0..3 {
        let mut next = Vec::new();
        for folder in &level {
            let Ok(entries) = fs::read_dir(folder) else {
                continue;
            };
            for entry in entries.flatten() {
                seen += 1;
                if seen > SEARCH_LIMIT {
                    return found;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    next.push(entry.path());
                    continue;
                }
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                let rule = BRIDGE_GAMES.iter().flat_map(|game| game.exes).find(|exe| exe.eq_ignore_ascii_case(name));
                if let Some(exe) = rule.filter(|exe| !found.contains(*exe)) {
                    found.push(*exe);
                }
            }
        }
        level = next;
    }
    found
}

// --- Launch options ------------------------------------------------------------------------------------------

fn is_wrapper(word: &str) -> bool {
    Path::new(word).file_name().is_some_and(|name| name == BRIDGE_RUN)
}

/// The wrapper the launch options start in front of `%command%`, when it is `run` or another existing file.
fn wrapper_in(options: &str, run: &Path) -> Option<PathBuf> {
    let words = words(options);
    let command = words.iter().position(|word| options[word.start..word.end].contains("%command%"))?;
    let wrapper = words[..command].iter().find(|word| is_wrapper(&word.value))?;
    let path = PathBuf::from(&wrapper.value);
    (path == run || path.is_file()).then_some(path)
}

fn shell_quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "_./+-@:,=".contains(c)) {
        return text.into_owned();
    }
    let mut quoted = String::from("\"");
    for c in text.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// The launch options with `run` in front of `%command%`. Everything else in the options stays as it is: words
/// in front of `%command%` (environment, other wrappers) still run first, and options without `%command%` are
/// the game's arguments, which Steam appends, so they follow `%command%`. An earlier wrapper word is replaced.
pub fn with_bridge(options: &str, run: &Path) -> String {
    let mut rest = String::new();
    let mut from = 0;
    for word in words(options).iter().filter(|word| is_wrapper(&word.value)) {
        rest.push_str(&options[from..word.start]);
        from = word.end + options[word.end..].len() - options[word.end..].trim_start().len();
    }
    rest.push_str(&options[from..]);
    let quoted = shell_quoted(run);
    match words(&rest).iter().find(|word| rest[word.start..word.end].contains("%command%")) {
        Some(command) => format!("{}{quoted} {}", &rest[..command.start], &rest[command.start..]),
        None if rest.trim().is_empty() => format!("{quoted} %command%"),
        None => format!("{quoted} %command% {}", rest.trim()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::steam::tests::{fake_process, LOCALCONFIG};

    /// The paste line keeps the options the game already has and puts the bridge in front of `%command%`; a
    /// defunct `steam` process does not count as Steam running.
    #[test]
    fn paste_line_keeps_existing_options_and_a_defunct_steam_is_not_running() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".local/share/Steam");
        let config = root.join("userdata/42/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("localconfig.vdf"), LOCALCONFIG).unwrap();
        let data = home.path().join(".local/share");
        let proc_root = home.path().join("proc");
        fake_process(&proc_root, 6727, "steam", 'Z');
        let setup = BridgeSetup::with_locations(home.path(), None, &data, &proc_root);
        let steam = SteamLibraries { search_roots: Vec::new(), library_folders: vec![root.clone()] };
        let app = SteamApp { id: "244210".into(), name: "Assetto Corsa".into(), dir: PathBuf::new(), exes: Vec::new() };
        let run = data.join("openrigcue/bridge").join(BRIDGE_RUN);
        assert_eq!(
            setup.launch_options_for(&steam, &app).unwrap(),
            format!("WINEDLLOVERRIDES=\"dinput8=n,b\" {} %command% -x", run.display())
        );
        assert!(!setup.steam_running(), "a defunct steam process is not Steam running");
        fake_process(&proc_root, 7449, "steam", 'S');
        assert!(setup.steam_running());
        let control = setup.steam_control(Some(&steam)).unwrap();
        assert_eq!(control.command(), ["steam"]);
    }
}
