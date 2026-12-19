//! Steam's own files and client, for any game's set-up: every Steam user's `localconfig.vdf` (its launch options,
//! edited in place), whether the Steam client runs, and closing and starting it. Steam keeps launch options in
//! memory and writes `localconfig.vdf` back while it runs, so nothing is written while a `steam` process exists.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use openrigcue_config::patch::SteamLibraries;

/// Why Steam's launch options were not written.
#[derive(Debug, thiserror::Error)]
pub enum SteamError {
    /// Steam would overwrite the launch options with its own copy.
    #[error("Steam is running")]
    SteamRunning,
    /// Steam was asked to exit and was still running when the wait ended.
    #[error("Steam did not close")]
    SteamDidNotClose,
    /// `localconfig.vdf` is not the text this module can edit safely; it is left untouched.
    #[error("{} could not be read as Steam's configuration", .0.display())]
    Unreadable(PathBuf),
    /// The file changed between reading and writing it; it is left as the other writer left it.
    #[error("{} changed while it was being configured", .0.display())]
    Changed(PathBuf),
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
}

/// An application of a Steam library (`steamapps/appmanifest_<id>.acf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub id: String,
    pub name: String,
    /// `steamapps/common/<installdir>` of its library.
    pub dir: PathBuf,
}

/// The installed applications of every Steam library, in library and manifest order.
pub(super) fn installed_apps(steam: &SteamLibraries) -> Vec<InstalledApp> {
    let mut apps = Vec::new();
    for library in &steam.library_folders {
        let steamapps = library.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        let mut manifests: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("appmanifest_") && name.ends_with(".acf"))
            })
            .collect();
        manifests.sort();
        for manifest in manifests {
            let Some(text) = fs::read(&manifest).ok().and_then(|bytes| String::from_utf8(bytes).ok()) else {
                continue;
            };
            let field = |key: &str| match lookup(&text, &["AppState", key]) {
                Lookup::Value { value, .. } => Some(value),
                _ => None,
            };
            let (Some(id), Some(installdir)) = (field("appid"), field("installdir")) else {
                continue;
            };
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || installdir.is_empty() {
                continue;
            }
            let dir = steamapps.join("common").join(installdir);
            if dir.is_dir() && !apps.iter().any(|known: &InstalledApp| known.id == id) {
                apps.push(InstalledApp { id, name: field("name").unwrap_or_default(), dir });
            }
        }
    }
    apps
}

/// A Steam name without case, punctuation or trademark signs.
pub(super) fn plain_name(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Writes `edit` of the app's launch options into every Steam user's `localconfig.vdf` whose options are not
/// `done` yet, keeping every other byte of the file. Nothing is written while Steam runs.
pub(super) fn write_launch_options(
    steam_root: &Path,
    proc_root: &Path,
    app: &str,
    done: impl Fn(&str) -> bool,
    edit: impl Fn(&str) -> String,
) -> Result<(), SteamError> {
    for path in user_configs(steam_root) {
        let bytes = fs::read(&path)?;
        let text = String::from_utf8(bytes.clone()).map_err(|_| SteamError::Unreadable(path.clone()))?;
        let options = match launch_options(&text, app) {
            Lookup::Value { value, .. } => value,
            Lookup::Missing { .. } => String::new(),
            Lookup::Malformed => return Err(SteamError::Unreadable(path)),
        };
        if done(&options) {
            continue;
        }
        if steam_running(proc_root) {
            return Err(SteamError::SteamRunning);
        }
        let changed =
            set_launch_options(&text, app, &edit(&options)).ok_or_else(|| SteamError::Unreadable(path.clone()))?;
        replace(proc_root, &path, &bytes, changed.as_bytes())?;
    }
    Ok(())
}

/// `edit` of the app's launch options as the first readable Steam user holds them: the line to paste while Steam
/// runs. `None` without a readable Steam user.
pub(super) fn edited_launch_options(steam_root: &Path, app: &str, edit: impl Fn(&str) -> String) -> Option<String> {
    user_configs(steam_root).into_iter().find_map(|path| {
        let text = String::from_utf8(fs::read(&path).ok()?).ok()?;
        let options = match launch_options(&text, app) {
            Lookup::Value { value, .. } => value,
            Lookup::Missing { .. } => String::new(),
            Lookup::Malformed => return None,
        };
        Some(edit(&options))
    })
}

/// Replaces `path` with `after` when it still holds `before`: the first change keeps the user's file as
/// `localconfigsrs_bck.vdf`, the new text is written next to the file and renamed over it.
fn replace(proc_root: &Path, path: &Path, before: &[u8], after: &[u8]) -> Result<(), SteamError> {
    let backup = path.with_file_name("localconfigsrs_bck.vdf");
    if !backup.exists() {
        fs::write(&backup, before)?;
    }
    let temporary = path.with_file_name("localconfig.vdf.openrigcue");
    fs::write(&temporary, after)?;
    let finish = || -> Result<(), SteamError> {
        fs::set_permissions(&temporary, fs::metadata(path)?.permissions())?;
        if steam_running(proc_root) {
            return Err(SteamError::SteamRunning);
        }
        if fs::read(path)? != before {
            return Err(SteamError::Changed(path.to_path_buf()));
        }
        Ok(fs::rename(&temporary, path)?)
    };
    finish().inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

/// `userdata/<account>/config/localconfig.vdf` of every Steam user of the installation, by account number.
pub(super) fn user_configs(steam_root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(steam_root.join("userdata")) else {
        return Vec::new();
    };
    let mut users: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let account: u64 = entry.file_name().to_str()?.parse().ok()?;
            Some((account, entry.path().join("config").join("localconfig.vdf")))
        })
        .filter(|(account, path)| *account != 0 && path.is_file())
        .collect();
    users.sort();
    users.into_iter().map(|(_, path)| path).collect()
}

/// Whether a Steam client is running: a live process named `steam` (a defunct one is not). An unreadable process
/// list counts as running, so that nothing is written blind.
pub(super) fn steam_running(proc_root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(proc_root) else {
        return true;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        entry.file_name().to_str().is_some_and(|name| name.bytes().all(|b| b.is_ascii_digit()))
            && fs::read_to_string(path.join("comm")).is_ok_and(|comm| comm.trim_end() == "steam")
            && !fs::read_to_string(path.join("stat"))
                .is_ok_and(|stat| stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')))
    })
}

/// The Steam command: `steam`, or `flatpak run <id>` when the Steam installation is a Flatpak one
/// (`~/.var/app/<id>/...`).
pub(super) fn steam_command(home: &Path, steam_root: &Path) -> Vec<String> {
    let flatpak = steam_root.strip_prefix(home.join(".var/app")).ok().and_then(|inside| inside.components().next());
    match flatpak {
        Some(app) => vec!["flatpak".into(), "run".into(), app.as_os_str().to_string_lossy().into_owned()],
        None => vec!["steam".into()],
    }
}

/// How long Steam gets to exit after it is asked to.
const STEAM_EXIT_WAIT: Duration = Duration::from_secs(60);

/// Closes and starts the Steam client, so the launch options can be written while Steam is not running.
#[derive(Debug, Clone)]
pub struct SteamControl {
    proc_root: PathBuf,
    command: Vec<String>,
}

impl SteamControl {
    pub(super) fn new(proc_root: PathBuf, command: Vec<String>) -> SteamControl {
        SteamControl { proc_root, command }
    }

    /// The command that starts Steam.
    pub fn command(&self) -> &[String] {
        &self.command
    }

    pub fn running(&self) -> bool {
        steam_running(&self.proc_root)
    }

    /// Asks Steam to exit (`steam -shutdown`) and waits until no Steam process is left.
    pub fn close(&self) -> Result<(), SteamError> {
        if !self.running() {
            return Ok(());
        }
        self.spawn(&["-shutdown"])?;
        let deadline = Instant::now() + STEAM_EXIT_WAIT;
        while self.running() {
            if Instant::now() >= deadline {
                return Err(SteamError::SteamDidNotClose);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    }

    /// Starts Steam again.
    pub fn start(&self) -> io::Result<()> {
        self.spawn(&[])
    }

    /// Runs the Steam command detached, outside this program's AppImage environment; a thread reaps it.
    fn spawn(&self, args: &[&str]) -> io::Result<()> {
        let mut command = Command::new(&self.command[0]);
        command.args(&self.command[1..]).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        host_environment(&mut command);
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// Removes what the AppImage's `AppRun` added to the environment, so a host program does not load its libraries.
fn host_environment(command: &mut Command) {
    let Some(appdir) = std::env::var_os("APPDIR").map(PathBuf::from) else {
        return;
    };
    for name in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
        command.env_remove(name);
    }
    if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH") {
        let kept: Vec<PathBuf> = std::env::split_paths(&paths).filter(|path| !path.starts_with(&appdir)).collect();
        if kept.is_empty() {
            command.env_remove("LD_LIBRARY_PATH");
        } else if let Ok(joined) = std::env::join_paths(kept) {
            command.env("LD_LIBRARY_PATH", joined);
        }
    }
}

// --- Valve KeyValues text, edited in place -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A key or value: its bytes in the text (quotes included) and its unescaped text.
    Word {
        start: usize,
        end: usize,
        value: String,
    },
    Open,
    /// A closing brace and its position.
    Close(usize),
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                out.push(Token::Open);
                i += 1;
            }
            b'}' => {
                out.push(Token::Close(i));
                i += 1;
            }
            b'"' => {
                let start = i;
                i += 1;
                let mut value = Vec::new();
                loop {
                    match *bytes.get(i)? {
                        b'\\' => {
                            match *bytes.get(i + 1)? {
                                b'n' => value.push(b'\n'),
                                b't' => value.push(b'\t'),
                                escaped @ (b'\\' | b'"') => value.push(escaped),
                                other => value.extend([b'\\', other]),
                            }
                            i += 2;
                        }
                        b'"' => {
                            i += 1;
                            break;
                        }
                        other => {
                            value.push(other);
                            i += 1;
                        }
                    }
                }
                out.push(Token::Word { start, end: i, value: String::from_utf8(value).ok()? });
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b if b.is_ascii_whitespace() => i += 1,
            _ => {
                let start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'{' | b'}' | b'"') {
                    i += 1;
                }
                out.push(Token::Word { start, end: i, value: text[start..i].to_owned() });
            }
        }
    }
    Some(out)
}

/// Where a key path leads in a KeyValues text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Lookup {
    /// The value and the bytes it occupies.
    Value { start: usize, end: usize, value: String },
    /// The last `missing` keys of the path do not exist; `close` is the closing brace of the deepest section that
    /// does.
    Missing { missing: usize, close: usize },
    /// Not KeyValues text, or the path's first key is not there.
    Malformed,
}

/// Finds `path` (keys compared without case, as Steam does; the first match at each level counts).
fn lookup(text: &str, path: &[&str]) -> Lookup {
    let Some(tokens) = tokens(text) else {
        return Lookup::Malformed;
    };
    let mut position = 0;
    match section(&tokens, &mut position, path, false) {
        Some((Some(found), _)) => found,
        _ => Lookup::Malformed,
    }
}

/// Reads the entries of one section; the result is what `path` found in it and the section's closing brace.
fn section(tokens: &[Token], position: &mut usize, path: &[&str], nested: bool) -> Option<(Option<Lookup>, usize)> {
    let mut found = None;
    loop {
        let token = tokens.get(*position);
        *position += 1;
        let key = match token {
            None => return (!nested).then_some((found, 0)),
            Some(Token::Close(at)) => return nested.then_some((found, *at)),
            Some(Token::Open) => return None,
            Some(Token::Word { value, .. }) => value,
        };
        let wanted = found.is_none() && path.first().is_some_and(|name| name.eq_ignore_ascii_case(key));
        let value = tokens.get(*position)?;
        *position += 1;
        match value {
            Token::Word { start, end, value } => {
                if wanted && path.len() == 1 {
                    found = Some(Lookup::Value { start: *start, end: *end, value: value.clone() });
                }
            }
            Token::Open => {
                let inner_path: &[&str] = if wanted && path.len() > 1 { &path[1..] } else { &[] };
                let (inner, close) = section(tokens, position, inner_path, true)?;
                if wanted && path.len() > 1 {
                    found = Some(inner.unwrap_or(Lookup::Missing { missing: path.len() - 1, close }));
                }
            }
            Token::Close(_) => return None,
        }
    }
}

fn launch_path(app: &str) -> [&str; 7] {
    ["UserLocalConfigStore", "Software", "Valve", "Steam", "apps", app, "LaunchOptions"]
}

/// `UserLocalConfigStore/Software/Valve/Steam/apps/<app>/LaunchOptions` of a `localconfig.vdf`.
pub(super) fn launch_options(text: &str, app: &str) -> Lookup {
    lookup(text, &launch_path(app))
}

fn escaped(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The text with the app's launch options set to `options`; every other byte stays. Missing sections of the path
/// are added in Steam's layout. `None` when the text cannot be edited safely.
fn set_launch_options(text: &str, app: &str, options: &str) -> Option<String> {
    let path = launch_path(app);
    match lookup(text, &path) {
        Lookup::Value { start, end, .. } => Some(format!("{}\"{}\"{}", &text[..start], escaped(options), &text[end..])),
        Lookup::Missing { missing, close } => {
            let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let depth = path.len() - missing;
            let mut added = String::new();
            for (offset, key) in path[depth..path.len() - 1].iter().enumerate() {
                let indent = "\t".repeat(depth + offset);
                added.push_str(&format!("{indent}\"{}\"{newline}{indent}{{{newline}", escaped(key)));
            }
            let indent = "\t".repeat(path.len() - 1);
            added.push_str(&format!("{indent}\"LaunchOptions\"\t\t\"{}\"{newline}", escaped(options)));
            for level in (depth..path.len() - 1).rev() {
                added.push_str(&format!("{}}}{newline}", "\t".repeat(level)));
            }
            // In front of the line that closes the section, when the brace has that line to itself.
            let line = text[..close].rfind('\n').map_or(0, |at| at + 1);
            let at = if text[line..close].bytes().all(|b| b == b'\t' || b == b' ') { line } else { close };
            Some(format!("{}{added}{}", &text[..at], &text[at..]))
        }
        Lookup::Malformed => None,
    }
}

/// A word of a launch-option line as a shell reads it: its bytes in the line and its unquoted text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Word {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) value: String,
}

pub(super) fn words(line: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut value = String::new();
        let mut end = line.len();
        let mut quote = None;
        while let Some(&(at, c)) = chars.peek() {
            match (quote, c) {
                (None, c) if c.is_whitespace() => {
                    end = at;
                    break;
                }
                (None, '\'' | '"') => quote = Some(c),
                (Some(open), c) if c == open => quote = None,
                (None | Some('"'), '\\') => {
                    chars.next();
                    match chars.peek() {
                        Some(&(_, next)) if quote.is_none() || matches!(next, '"' | '\\' | '$' | '`') => {
                            value.push(next);
                        }
                        Some(&(_, next)) => value.extend(['\\', next]),
                        None => {
                            value.push('\\');
                            break;
                        }
                    }
                }
                (_, c) => value.push(c),
            }
            chars.next();
        }
        out.push(Word { start, end, value });
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RUN: &str = "/home/u/.local/share/openrigcue/bridge/openrigcue-bridge-run";

    pub(crate) const LOCALCONFIG: &str = "\"UserLocalConfigStore\"\n{\n\t\"Broadcast\"\n\t{\n\t\t\"Permissions\"\t\t\"1\"\n\t}\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"244210\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1794000000\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"WINEDLLOVERRIDES=\\\"dinput8=n,b\\\" %command% -x\"\n\t\t\t\t\t}\n\t\t\t\t\t\"805550\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t\t\"LastPlayedTimesSyncTime\"\t\t\"7\"\n\t\t\t}\n\t\t}\n\t}\n\t\"WebStorage\"\n\t{\n\t\t\"x\"\t\t\"{\\\"a\\\":\\\"b}\\\"}\"\n\t}\n}\n";

    #[test]
    fn missing_key_and_missing_app_are_added_in_steams_layout() {
        let options = format!("{RUN} %command%");
        // The app's section exists without the key.
        assert!(matches!(launch_options(LOCALCONFIG, "805550"), Lookup::Missing { missing: 1, .. }));
        let changed = set_launch_options(LOCALCONFIG, "805550", &options).unwrap();
        assert_eq!(
            changed,
            LOCALCONFIG.replace(
                "\t\t\t\t\t\t\"LastPlayed\"\t\t\"1\"\n",
                &format!("\t\t\t\t\t\t\"LastPlayed\"\t\t\"1\"\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{options}\"\n")
            )
        );
        // No section for the app yet.
        assert!(matches!(launch_options(LOCALCONFIG, "1066890"), Lookup::Missing { missing: 2, .. }));
        let changed = set_launch_options(LOCALCONFIG, "1066890", &options).unwrap();
        let added = format!(
            "\t\t\t\t\t\"1066890\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{options}\"\n\t\t\t\t\t}}\n"
        );
        assert_eq!(
            changed,
            LOCALCONFIG.replace(
                "\t\t\t\t}\n\t\t\t\t\"LastPlayedTimesSyncTime\"",
                &format!("{added}\t\t\t\t}}\n\t\t\t\t\"LastPlayedTimesSyncTime\"")
            )
        );
        let Lookup::Value { value, .. } = launch_options(&changed, "1066890") else { panic!() };
        assert_eq!(value, options);
        // Keys match without case, as in Steam's own files ("Apps", "software").
        let cased = LOCALCONFIG.replace("\"apps\"", "\"Apps\"").replace("\"Software\"", "\"software\"");
        assert!(matches!(launch_options(&cased, "244210"), Lookup::Value { .. }));
    }

    pub(crate) fn fake_process(proc_root: &Path, pid: u32, comm: &str, state: char) {
        let dir = proc_root.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        fs::write(dir.join("stat"), format!("{pid} ({comm}) {state} 1 1 1")).unwrap();
    }

    /// The paste line keeps the options the game already has and puts the bridge in front of `%command%`; a
    /// Close and Apply: `-shutdown` is sent, the wait ends when the Steam process is gone, and Steam is started
    /// again. A fake `steam` program stands in for Steam, and a fake process list for `/proc`.
    #[test]
    fn steam_is_closed_and_started_again_through_its_own_command() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let proc_root = dir.path().join("proc");
        fake_process(&proc_root, 7449, "steam", 'S');
        let log = dir.path().join("calls");
        let program = dir.path().join("steam");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\necho \"[$*]\" >> '{log}'\n[ \"$1\" = -shutdown ] && sleep 0.3 && rm -r '{process}'\nexit 0\n",
                log = log.display(),
                process = proc_root.join("7449").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let control = SteamControl { proc_root, command: vec![program.to_string_lossy().into_owned()] };
        assert!(control.running());
        control.close().unwrap();
        assert!(!control.running());
        control.start().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read_to_string(&log).unwrap_or_default().lines().count() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(&log).unwrap(), "[-shutdown]\n[]\n");
    }
}
