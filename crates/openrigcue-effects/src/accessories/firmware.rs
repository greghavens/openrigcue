//! Intellibox firmware flashing through avrdude.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use tracing::debug;

use super::link::Clock;

/// The fixed system location of the image (`/usr/local/bin/firmware/intellibox/intellibox.hex`).
/// [`installed_hex_path`] gives the location inside an application folder.
pub const DEFAULT_HEX_PATH: &str = "/usr/local/bin/firmware/intellibox/intellibox.hex";

/// The system avrdude program.
pub const AVRDUDE_PROGRAM: &str = "/usr/bin/avrdude";

/// The image inside an application folder (`firmware/intellibox/intellibox.hex`).
pub fn installed_hex_path(srs_app_path: &Path) -> PathBuf {
    srs_app_path.join("firmware").join("intellibox").join("intellibox.hex")
}

/// Find a packaged firmware root. Explicit user imports are selected by the caller
/// before this fallback. A missing image never selects another device's firmware.
pub fn bundled_firmware_root(appdir: Option<&Path>, executable: Option<&Path>, relative: &Path) -> Option<PathBuf> {
    appdir
        .map(|root| root.join("usr/bin"))
        .into_iter()
        .chain(executable.and_then(Path::parent).map(Path::to_path_buf))
        .find(|root| root.join(relative).is_file())
}

/// The avrdude configuration inside an application folder (`avr_helpers/avrdude.conf`).
pub fn installed_conf_path(srs_app_path: &Path) -> PathBuf {
    srs_app_path.join("avr_helpers").join("avrdude.conf")
}

/// The log avrdude writes and the flasher reads back
/// (`avrdude.log` in the documents folder).
pub fn log_path(srs_my_documents: &Path) -> PathBuf {
    srs_my_documents.join("avrdude.log")
}

/// The bootloader speed starts at 115200; after every attempt it alternates with 57600.
const INITIAL_BAUD_RATE: u32 = 115_200;

/// The status before the avrdude call; it stays so when the call fails outright.
const STATUS_UNSET: &str = "will_see_what_happens";

/// Result of one flashing attempt, by status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashOutcome {
    /// `'success'`.
    Success,
    /// `'wrong_baud_rate'`: the bootloader did not answer at this speed.
    WrongBaudRate,
    /// Any other status: `'access_denied'`, `'firmware_not_found'`, or `'will_see_what_happens'` when the
    /// avrdude call failed outright.
    Failed(String),
}

impl FlashOutcome {
    fn from_status(status: &str) -> FlashOutcome {
        match status {
            "success" => FlashOutcome::Success,
            "wrong_baud_rate" => FlashOutcome::WrongBaudRate,
            other => FlashOutcome::Failed(other.to_owned()),
        }
    }
}

/// One avrdude call: programmer `arduino`, part `atmega328p`, the given speed and port, writing the
/// image without erasing first (`-D`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvrdudeInvocation {
    pub programmer: &'static str,
    pub part: &'static str,
    pub baud_rate: String,
    pub port: String,
    pub hex: PathBuf,
    /// `-C`: the avrdude configuration file.
    pub conf: PathBuf,
    /// `-l`: the log the result is read from.
    pub log: PathBuf,
    /// Extra flags (`-D`: do not erase before writing).
    pub extra_flags: Vec<String>,
}

impl AvrdudeInvocation {
    /// The command line after the program (`-c`, `-b`, `-p`, `-P`, `-U flash:w:<abs>:i`, `-C`,
    /// `-l`, then the extra flags).
    pub fn arguments(&self) -> Vec<String> {
        let mut flags = vec![
            "-c".into(),
            self.programmer.into(),
            "-b".into(),
            self.baud_rate.clone(),
            "-p".into(),
            self.part.into(),
            "-P".into(),
            self.port.clone(),
            "-U".into(),
            format!("flash:w:{}:i", self.hex.display()),
            "-C".into(),
            self.conf.display().to_string(),
            "-l".into(),
            self.log.display().to_string(),
        ];
        flags.extend(self.extra_flags.iter().cloned());
        flags
    }
}

/// Runs avrdude: `Ok(status)` when a result was read, `Err` (with the error text) when the call
/// fails outright.
pub trait Avrdude {
    fn flash(&mut self, invocation: &AvrdudeInvocation) -> Result<String, String>;
}

/// The status a log line reports (tested after removing `.exe` from the line).
pub fn log_line_status(line: &str) -> Option<&'static str> {
    let line = line.replace(".exe", "");
    if line.contains("avrdude: stk500_recv(): programmer is not responding") {
        Some("wrong_baud_rate")
    } else if line.contains("avrdude: ser_open(): can") {
        Some("access_denied")
    } else if line.contains("avrdude: can't open input file") {
        Some("firmware_not_found")
    } else if line.contains("avrdude done.  Thank you") {
        Some("success")
    } else {
        None
    }
}

/// Runs the avrdude program ([`AVRDUDE_PROGRAM`]) and reads its result from the log.
#[derive(Debug, Clone)]
pub struct SystemAvrdude {
    program: PathBuf,
}

impl Default for SystemAvrdude {
    fn default() -> Self {
        let executable = std::env::current_exe().ok();
        let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
        let path = std::env::var_os("PATH").unwrap_or_default();
        SystemAvrdude {
            program: resolve_avrdude(appdir.as_deref(), executable.as_deref(), &path)
                .unwrap_or_else(|| PathBuf::from(AVRDUDE_PROGRAM)),
        }
    }
}

fn bundle_paths(appdir: Option<&Path>, executable: Option<&Path>, relative: &str) -> Vec<PathBuf> {
    appdir
        .map(|root| root.join("usr").join(relative))
        .into_iter()
        .chain(executable.and_then(Path::parent).and_then(Path::parent).map(|prefix| prefix.join(relative)))
        .collect()
}

fn executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Prefer the AppImage's matching native helper, then a normal system/PATH install.
pub fn resolve_avrdude(appdir: Option<&Path>, executable: Option<&Path>, path: &OsStr) -> Option<PathBuf> {
    bundle_paths(appdir, executable, "lib/openrigcue/avrdude")
        .into_iter()
        .chain(std::env::split_paths(path).map(|dir| dir.join("avrdude")))
        .find(|path| executable_file(path))
        .and_then(|path| std::path::absolute(path).ok())
}

/// Always pass -C explicitly; native helpers must not depend on a host /etc file.
pub fn bundled_avrdude_conf(appdir: Option<&Path>, executable: Option<&Path>) -> Option<PathBuf> {
    bundle_paths(appdir, executable, "share/openrigcue/avrdude.conf")
        .into_iter()
        .find(|path| path.is_file())
        .and_then(|path| std::path::absolute(path).ok())
}

impl SystemAvrdude {
    pub fn new(program: &Path) -> Self {
        SystemAvrdude { program: program.to_path_buf() }
    }
}

impl Avrdude for SystemAvrdude {
    /// Without the program the attempt fails with "avrdude not installed". Otherwise avrdude runs with
    /// the image's folder as working directory: the log is removed,
    /// avrdude started without waiting, then the log is read again and again (1 s apart while it cannot be
    /// opened) until a line reports a status; avrdude is then terminated, and 1 s later the log removed.
    /// An avrdude process which exits without a known result, or runs longer than two minutes,
    /// fails the attempt instead of leaving the serial-device scan stuck indefinitely.
    fn flash(&mut self, invocation: &AvrdudeInvocation) -> Result<String, String> {
        self.run(invocation, Duration::from_secs(1), Duration::from_secs(120))
    }
}

impl SystemAvrdude {
    fn run(&mut self, invocation: &AvrdudeInvocation, poll: Duration, limit: Duration) -> Result<String, String> {
        if !self.program.exists() {
            return Err("avrdude not installed".into());
        }
        let _ = std::fs::remove_file(&invocation.log);
        let mut command = Command::new(&self.program);
        command.args(invocation.arguments());
        if let Some(dir) = invocation.hex.parent() {
            command.current_dir(dir);
        }
        debug!("{} {}", self.program.display(), invocation.arguments().join(" "));
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let started = Instant::now();
        let status = loop {
            let text = std::fs::read_to_string(&invocation.log).unwrap_or_default();
            if let Some(status) = text.lines().find_map(log_line_status) {
                break Ok(status.to_owned());
            }
            match child.try_wait() {
                Ok(Some(exit)) => {
                    // The final log write may land between the read and try_wait.
                    let text = std::fs::read_to_string(&invocation.log).unwrap_or(text);
                    if let Some(status) = text.lines().find_map(log_line_status) {
                        break Ok(status.to_owned());
                    }
                    let detail = text.lines().last().unwrap_or("no result log");
                    break Err(format!("avrdude exited ({exit}): {detail}"));
                }
                Err(error) => break Err(error.to_string()),
                Ok(None) => {}
            }
            if started.elapsed() >= limit {
                break Err("avrdude update timed out".into());
            }
            std::thread::sleep(poll);
        };
        if child.kill().is_err() {
            debug!("cannot terminate");
        }
        let _ = child.wait();
        std::thread::sleep(poll);
        if let Err(e) = std::fs::remove_file(&invocation.log) {
            debug!("error while deleting file {e}");
        }
        status
    }
}

/// Flasher state that outlives a single attempt: the image, the avrdude configuration and the bootloader speed
/// to use next (toggled after every attempt).
#[derive(Debug, Clone)]
pub struct IntelliboxFlasher {
    hex: PathBuf,
    conf: PathBuf,
    installer: Option<PathBuf>,
    native_conf: Option<PathBuf>,
    baud_rate: u32,
}

impl IntelliboxFlasher {
    /// The flasher of the application installed at `srs_app_path` ([`installed_hex_path`],
    /// [`installed_conf_path`]).
    pub fn installed(srs_app_path: &Path) -> Self {
        IntelliboxFlasher {
            hex: installed_hex_path(srs_app_path),
            conf: installed_conf_path(srs_app_path),
            installer: None,
            native_conf: None,
            baud_rate: INITIAL_BAUD_RATE,
        }
    }

    /// The flasher for the image `hex`; the avrdude configuration is found
    /// relative to the application folder holding the image (`<app>/firmware/intellibox/intellibox.hex`,
    /// `<app>/avr_helpers/avrdude.conf`).
    pub fn new(hex: &Path) -> Self {
        let app = hex.ancestors().nth(3).unwrap_or(Path::new(""));
        IntelliboxFlasher {
            hex: hex.to_path_buf(),
            conf: installed_conf_path(app),
            installer: None,
            native_conf: None,
            baud_rate: INITIAL_BAUD_RATE,
        }
    }

    /// The approved import accepts an installed folder or the SRS installer.
    /// Installer files are read only when a mismatched device reaches flashing;
    /// only the image/configuration are extracted, never an executable.
    pub fn from_source(source: &Path, cache: &Path) -> Self {
        if !source.is_file() {
            return Self::installed(&std::path::absolute(source).unwrap_or_else(|_| source.to_path_buf()));
        }
        let cache = if cache.is_absolute() {
            cache.to_path_buf()
        } else {
            std::env::current_dir().map(|cwd| cwd.join(cache)).unwrap_or_else(|_| cache.to_path_buf())
        };
        let mut flasher = Self::installed(&cache);
        flasher.installer = Some(std::path::absolute(source).unwrap_or_else(|_| source.to_path_buf()));
        flasher
    }

    pub fn with_native_conf(mut self, path: Option<PathBuf>) -> Self {
        self.native_conf = path;
        self
    }

    fn prepare_import(&self) -> Result<PathBuf, String> {
        let Some(installer) = &self.installer else {
            return Ok(if self.conf.is_file() {
                self.conf.clone()
            } else {
                self.native_conf.clone().unwrap_or_else(|| self.conf.clone())
            });
        };
        use crate::shakers::nsis::NsisArchive;
        let archive = NsisArchive::open(std::fs::read(installer).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        // Resolve both before writing either; a partial archive never reaches avrdude.
        let hex = archive.read("firmware/intellibox/intellibox.hex").map_err(|error| error.to_string())?;
        let conf = match archive.read("avr_helpers/avrdude.conf") {
            Ok(conf) => Some(conf),
            Err(crate::shakers::nsis::NsisError::Missing(_)) if self.native_conf.is_some() => None,
            Err(error) => return Err(error.to_string()),
        };
        let config = if conf.is_some() {
            self.conf.clone()
        } else {
            self.native_conf.clone().expect("missing archive config requires native fallback")
        };
        let files = std::iter::once((&self.hex, hex)).chain(conf.map(|conf| (&self.conf, conf)));
        for (path, bytes) in files {
            if std::fs::read(path).ok().as_deref() == Some(bytes.as_slice()) {
                continue;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(path, bytes).map_err(|error| error.to_string())?;
        }
        Ok(config)
    }

    /// Flash the box on `port`, reporting the sidebar status texts as they change; `log` is avrdude's log
    /// ([`log_path`]).
    ///
    /// The sequence: `New Firmware Found`, then
    /// `Flashing new firmware` and one avrdude attempt at the current speed (an outright failure is logged and
    /// leaves the status `will_see_what_happens`); then the status/pause sequence for `success` (`Flashing completed`,
    /// 1.5 s, `Reconnecting`, 1.5 s), for `wrong_baud_rate` (`1/2 steps completed`, 2 s, `Reconnecting`, 1 s)
    /// or for any other status (the translated `Failed to flash firmware (` followed by the status and `)`, 1.5 s,
    /// `Trying again`, 1.5 s); finally the speed becomes 115200 when it was 57600, else 57600.
    pub fn flash(
        &mut self,
        port: &str,
        avrdude: &mut dyn Avrdude,
        log: &Path,
        clock: &dyn Clock,
        translate: &dyn Fn(&str) -> String,
        status: &mut dyn FnMut(&str),
    ) -> FlashOutcome {
        status("Firmware update available");
        debug!("Trying to flash firmware on the intellibox");
        status("Installing new firmware");
        let mut invocation = AvrdudeInvocation {
            programmer: "arduino",
            part: "atmega328p",
            baud_rate: self.baud_rate.to_string(),
            port: port.to_string(),
            hex: self.hex.clone(),
            conf: self.conf.clone(),
            log: log.to_path_buf(),
            extra_flags: vec!["-D".into()],
        };
        let flashed = match self.prepare_import().and_then(|conf| {
            invocation.conf = conf;
            avrdude.flash(&invocation)
        }) {
            Ok(flashed) => flashed,
            Err(e) => {
                debug!("error while trying to flash firmware{e}");
                STATUS_UNSET.to_owned()
            }
        };
        let outcome = FlashOutcome::from_status(&flashed);
        let secs = Duration::from_secs_f64;
        match &outcome {
            FlashOutcome::Success => {
                status("Firmware installation finished");
                clock.sleep(secs(1.5));
                status("Reconnecting");
                clock.sleep(secs(1.5));
            }
            FlashOutcome::WrongBaudRate => {
                status("Step 1 of 2 done");
                clock.sleep(secs(2.0));
                status("Reconnecting");
                clock.sleep(secs(1.0));
            }
            FlashOutcome::Failed(reason) => {
                status(&format!("{}{reason})", translate("Firmware could not be flashed (")));
                clock.sleep(secs(1.5));
                status("Retrying");
                clock.sleep(secs(1.5));
            }
        }
        self.baud_rate = if self.baud_rate == 57_600 { 115_200 } else { 57_600 };
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::super::link::fakes::ManualClock;
    use super::*;

    struct Scripted(Vec<Result<String, String>>, Vec<AvrdudeInvocation>);

    impl Avrdude for Scripted {
        fn flash(&mut self, invocation: &AvrdudeInvocation) -> Result<String, String> {
            self.1.push(invocation.clone());
            self.0.remove(0)
        }
    }

    fn statuses(results: &[&str]) -> Vec<Result<String, String>> {
        results.iter().map(|s| Ok((*s).to_owned())).collect()
    }

    /// Flashing: statuses and pauses of each branch, the alternating bootloader speed
    /// (115200 first) and the avrdude command line.
    #[test]
    fn flash_sequence_and_baud_toggle() {
        let clock = ManualClock::default();
        let mut runner = Scripted(statuses(&["access_denied", "success", "wrong_baud_rate"]), vec![]);
        let app = Path::new("/opt/srs");
        let mut flasher = IntelliboxFlasher::installed(app);
        let log = log_path(Path::new("/home/u/Documents/SimRacingStudio 2.0"));
        let mut seen = Vec::new();
        let english = |text: &str| text.to_owned();
        flasher.flash("/dev/ttyUSB3", &mut runner, &log, &clock, &english, &mut |s| seen.push(s.to_string()));
        assert_eq!(
            seen,
            vec![
                "Firmware update available",
                "Installing new firmware",
                "Firmware could not be flashed (access_denied)",
                "Retrying"
            ]
        );
        assert_eq!(clock.elapsed(), Duration::from_secs(3));
        seen.clear();
        flasher.flash("/dev/ttyUSB3", &mut runner, &log, &clock, &english, &mut |s| seen.push(s.to_string()));
        assert_eq!(&seen[2..], ["Firmware installation finished", "Reconnecting"]);
        assert_eq!(clock.elapsed(), Duration::from_secs(6));
        seen.clear();
        flasher.flash("/dev/ttyUSB3", &mut runner, &log, &clock, &english, &mut |s| seen.push(s.to_string()));
        assert_eq!(&seen[2..], ["Step 1 of 2 done", "Reconnecting"]);
        assert_eq!(clock.elapsed(), Duration::from_secs(9));
        let bauds: Vec<&str> = runner.1.iter().map(|i| i.baud_rate.as_str()).collect();
        assert_eq!(bauds, ["115200", "57600", "115200"]);
        assert_eq!(
            runner.1[0].arguments().join(" "),
            "-c arduino -b 115200 -p atmega328p -P /dev/ttyUSB3 -U flash:w:/opt/srs/firmware/intellibox/intellibox.hex:i \
             -C /opt/srs/avr_helpers/avrdude.conf -l /home/u/Documents/SimRacingStudio 2.0/avrdude.log -D"
        );
    }
}
