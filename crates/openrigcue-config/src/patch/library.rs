//! Embedded game configuration templates and OpenRigCue telemetry plugins.
//! Configuration actions read the embedded bytes directly, then copy or fill
//! in the files required by the selected game.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::text::{self, Encoding};

/// One library file: the name the patch modules ask for and its contents.
struct LibraryFile {
    name: &'static str,
    contents: &'static [u8],
    modified: u64,
}

macro_rules! library_bytes {
    ($name:literal) => {
        include_bytes!(concat!("builtin/", $name))
    };
    ($name:literal, $source:literal) => {
        include_bytes!(concat!("builtin/", $source))
    };
}

macro_rules! library {
    ($($name:literal $(from $source:literal)? => $modified:literal),* $(,)?) => {
        &[$(LibraryFile { name: $name, contents: library_bytes!($name $(, $source)?), modified: $modified }),*]
    };
}

/// Game-compatible filenames are kept when a game or an existing configuration
/// refers to them. DLLs are built from Rust; DCS scripts and Farming Simulator
/// scripts, descriptors and artwork are authored OpenRigCue assets:
/// - `SimConnect.xml` (FSX, Prepar3D v4/v5/v6, Flight Simulator 2020/2024), `UDP.ini` (Condor 2/3), `Game.ini`
///   (KartKraft), `ExtraConfig.xml` (The Crew 1/2), `telemetry.json` (V-Racer Hoverbike), `SRSExport.lua` (DCS
///   World, DCS World Beta hook), `Export.lua` (classic DCS export): templates with `^port^`.
/// - `wrc_srs.json` (EA Sports WRC), `CustomPluginVariables.JSON` (Le Mans Ultimate), `smc.cfg` (Warplanes WW1 /
///   Battles over Pacific): copied as they are.
/// - `SRS_Rfactor1.dll` (rFactor 1 and the games built on it), `rFactor2SharedMemoryMapPlugin64.dll` (rFactor 2,
///   Le Mans Ultimate), `ets2-telemetry.dll` (Euro Truck Simulator 2, American Truck Simulator;
///   `ets2-telemetry_32.dll` is also embedded), `Aerofly_FS_2_GamePlugin_Telemetry.dll`
///   (Aerofly FS 2), `FS19_TelemetryMod.zip` / `FS22_TelemetryMod.zip` / `FS25_TelemetryMod.zip` (Farming
///   Simulator 19/22/25): game-side telemetry plugins.
const FILES: &[LibraryFile] = library!(
    "SimConnect.xml" => 1781490864,
    "UDP.ini" => 1781490864,
    "Game.ini" => 1781490864,
    "ExtraConfig.xml" => 1781490864,
    "telemetry.json" => 1781490864,
    "SRSExport.lua" from "openrigcue-dcs-hook.lua" => 1781490864,
    "Export.lua" from "openrigcue-dcs-export.lua" => 1781490864,
    "wrc_srs.json" => 1781490864,
    "CustomPluginVariables.JSON" => 1781490864,
    "smc.cfg" => 1781490864,
    "SRS_Rfactor1.dll" => 1781490862,
    "rFactor2SharedMemoryMapPlugin64.dll" => 1781490862,
    "ets2-telemetry.dll" => 1781490862,
    "ets2-telemetry_32.dll" => 1781490862,
    "Aerofly_FS_2_GamePlugin_Telemetry.dll" => 1781490862,
    "FS19_TelemetryMod.zip" => 1781490864,
    "FS22_TelemetryMod.zip" => 1781490864,
    "FS25_TelemetryMod.zip" => 1781490864,
);

/// Where the patch modules read library files from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Library {
    /// The files built into OpenRigCue.
    Builtin,
    /// A folder holding the files (tests that need other library contents).
    #[cfg(test)]
    Folder(PathBuf),
}

/// The built-in library.
pub const BUILTIN: Library = Library::Builtin;

impl Library {
    /// The bytes of a library file; a file the library lacks is a not-found error.
    fn contents(&self, name: &str) -> io::Result<std::borrow::Cow<'static, [u8]>> {
        match self {
            Library::Builtin => file(name)
                .map(std::borrow::Cow::Borrowed)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no library file {name}"))),
            #[cfg(test)]
            Library::Folder(dir) => fs::read(dir.join(name)).map(std::borrow::Cow::Owned),
        }
    }

    /// The text of a library file in the given encoding.
    pub fn read_text(&self, name: &str, encoding: Encoding) -> io::Result<String> {
        text::decode_text(&self.contents(name)?, &display_path(name), encoding)
    }

    /// Copies a library file to `destination`: the library file is opened first (a missing one fails
    /// before the destination is touched), then the destination is created or emptied and written.
    pub fn copy_to(&self, name: &str, destination: &Path) -> io::Result<()> {
        let contents = self.contents(name)?;
        fs::write(destination, contents)
    }

    /// Shallow comparison of a game file with a library file: both are statted (errors fail), unequal unless both
    /// are regular files. Equal type/size/mtime signatures skip content reads; otherwise sizes and bytes decide.
    /// The embedded library records a UTC modification time per file.
    pub fn same_as(&self, game_file: &Path, name: &str) -> io::Result<bool> {
        match self {
            Library::Builtin => {
                let game = crate::filecmp::signature(game_file)?;
                let item = FILES
                    .iter()
                    .find(|file| file.name == name)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no library file {name}")))?;
                crate::filecmp::compare_embedded(game_file, game, name, item.contents, item.modified)
            }
            #[cfg(test)]
            Library::Folder(dir) => crate::filecmp::cmp(game_file, &dir.join(name), true),
        }
    }
}

/// The Windows-style path of a library file, for error messages.
fn display_path(name: &str) -> PathBuf {
    Path::new("libraries").join(name)
}

/// Contents of a built-in library file.
pub fn file(name: &str) -> Option<&'static [u8]> {
    FILES.iter().find(|file| file.name == name).map(|file| file.contents)
}

/// Names of the built-in library files.
pub fn file_names() -> impl Iterator<Item = &'static str> {
    FILES.iter().map(|file| file.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(name: &str) -> &'static str {
        std::str::from_utf8(file(name).unwrap()).unwrap()
    }

    /// Comparison against a library file: a missing game file is an error, so is a file the library
    /// lacks; a folder is not equal; otherwise size and bytes decide. Copying writes the library bytes.
    #[test]
    fn compare_and_copy() {
        let dir = crate::patch::testing::scratch("library-compare");
        let game_file = dir.join("FS25_TelemetryMod.zip");
        assert!(BUILTIN.same_as(&game_file, "FS25_TelemetryMod.zip").is_err());
        fs::write(&game_file, b"PK").unwrap();
        assert!(!BUILTIN.same_as(&game_file, "FS25_TelemetryMod.zip").unwrap());
        assert!(BUILTIN.same_as(&game_file, "unknown.dll").is_err());
        assert!(!BUILTIN.same_as(&dir, "FS25_TelemetryMod.zip").unwrap());
        BUILTIN.copy_to("FS25_TelemetryMod.zip", &game_file).unwrap();
        assert_eq!(fs::read(&game_file).unwrap(), file("FS25_TelemetryMod.zip").unwrap());
        assert!(BUILTIN.same_as(&game_file, "FS25_TelemetryMod.zip").unwrap());
        let mut changed = fs::read(&game_file).unwrap();
        changed[10] ^= 1;
        fs::write(&game_file, changed).unwrap();
        assert!(!BUILTIN.same_as(&game_file, "FS25_TelemetryMod.zip").unwrap());
        let missing = dir.join("not-written");
        assert!(BUILTIN.copy_to("unknown.dll", &missing).is_err());
        assert!(!missing.exists());
        assert_eq!(BUILTIN.read_text("UDP.ini", Encoding::Ansi).unwrap(), text("UDP.ini"));
    }
}
