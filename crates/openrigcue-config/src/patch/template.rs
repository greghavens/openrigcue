//! Settings files replaced by a library template with `^port^` filled in: KartKraft, The Crew 1/2, V-Racer,
//! Condor 2/3, FSX / MSFS 2020 / MSFS 2024 / Prepar3D, DCS.

use std::fs;
use std::path::PathBuf;

use super::env::{PatchEnvironment, PortKey, UserFolder, UserPath};
use super::files::backup_path;
use super::text::{self, Encoding, Newline};
use super::winpath;
use super::PatchError;

/// Placeholder replaced by the configured port.
const PORT_PLACEHOLDER: &str = "^port^";

/// Where the game keeps its settings folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallDir {
    /// A folder below a Windows user folder.
    User(UserPath),
    /// The `InstallDir` value of an `HKEY_CURRENT_USER` registry key.
    Registry { key: &'static str, value: &'static str },
}

/// What `installed()` checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstalledWhen {
    InstallDirExists,
    SettingsFileExists,
}

/// When missing folders between the install folder and the settings file are created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateFolders {
    Never,
    /// Before the backup (DCS: `Scripts`, then `Scripts\Hooks`).
    BeforeBackup,
    /// After the move and the template read, just before writing (classic DCS export; a failure is an error).
    BeforeWrite,
}

/// One template-based settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemplateGame {
    pub install_dir: InstallDir,
    /// Folders between the install folder and the file (Windows separators, may be empty).
    pub settings_dir: &'static str,
    pub file: &'static str,
    /// Template file of the asset library.
    pub template: &'static str,
    pub port: PortKey,
    /// Encoding of the settings file, and of the template when `patched()` reads it.
    pub encoding: Encoding,
    /// Encoding `patch()` reads the template with (differs from `encoding` only for `dcsbeta`).
    pub patch_template_encoding: Encoding,
    pub installed_when: InstalledWhen,
    pub create_folders: CreateFolders,
}

impl TemplateGame {
    fn install_dir(&self, env: &PatchEnvironment<'_>) -> Option<PathBuf> {
        let prefix = env.prefix?;
        match self.install_dir {
            InstallDir::User(path) => Some(path.resolve(prefix)),
            InstallDir::Registry { key, value } => prefix.unix_path(prefix.hive().string_value(key, value)?),
        }
    }

    fn settings_file(&self, env: &PatchEnvironment<'_>) -> Option<PathBuf> {
        let dir = winpath::resolve(&self.install_dir(env)?, self.settings_dir);
        Some(winpath::resolve(&dir, self.file))
    }

    /// `installed()` of the module.
    pub fn installed(&self, env: &PatchEnvironment<'_>) -> bool {
        match self.installed_when {
            InstalledWhen::InstallDirExists => self.install_dir(env).is_some_and(|dir| dir.is_dir()),
            InstalledWhen::SettingsFileExists => self.settings_file(env).is_some_and(|file| file.is_file()),
        }
    }

    /// The settings file exists and its text equals the filled-in template (read in text mode).
    pub fn patched(&self, env: &PatchEnvironment<'_>) -> Result<bool, PatchError> {
        let Some(file) = self.settings_file(env).filter(|file| file.is_file()) else {
            return Ok(false);
        };
        let current = text::read_text(&file, self.encoding)?;
        Ok(current == self.filled_template(env, self.encoding)?)
    }

    /// Moves the current file to its backup and writes the filled-in template. `Ok(false)` for
    /// a failed folder creation (`dcs`, `dcsbeta`), move or write; a template that cannot be read is an error.
    pub fn patch(&self, env: &PatchEnvironment<'_>) -> Result<bool, PatchError> {
        let file = self.settings_file(env).ok_or(PatchError::NotInstalled)?;
        if self.create_folders == CreateFolders::BeforeBackup && self.create_settings_dirs(env).is_err() {
            return Ok(false);
        }
        if file.is_file() && fs::rename(&file, backup_path(&file, self.file)).is_err() {
            return Ok(false);
        }
        // The template is read after the move: a failure here leaves the game's file moved aside.
        let content = self.filled_template(env, self.patch_template_encoding)?;
        if self.create_folders == CreateFolders::BeforeWrite {
            self.create_settings_dirs(env)?;
        }
        // Written under the module's own file name, whatever the case of the file just moved aside.
        let file = self.settings_file(env).ok_or(PatchError::NotInstalled)?;
        Ok(text::write_text(&file, &content, self.encoding, Newline::Windows).is_ok())
    }

    fn filled_template(&self, env: &PatchEnvironment<'_>, encoding: Encoding) -> Result<String, PatchError> {
        let template = env.library.read_text(self.template, encoding)?;
        // These sixteen modules substitute the port's raw text, after the whole read.
        // The migration-only Export.lua and other templates substitute the numeric port.
        let port = if LIVE_TEXT_PORT_GAMES.contains(self) {
            env.port_text(self.port)?
        } else {
            env.port(self.port)?.to_string()
        };
        Ok(template.replace(PORT_PLACEHOLDER, &port))
    }

    /// One folder creation per missing level.
    fn create_settings_dirs(&self, env: &PatchEnvironment<'_>) -> Result<(), PatchError> {
        let mut dir = self.install_dir(env).ok_or(PatchError::NotInstalled)?;
        for part in winpath::components(self.settings_dir) {
            dir = winpath::resolve(&dir, part);
            if !dir.is_dir() {
                fs::create_dir(&dir)?;
            }
        }
        Ok(())
    }
}

const fn user(
    folder: UserFolder,
    dir: &'static str,
    file: &'static str,
    template: &'static str,
    port: PortKey,
    installed_when: InstalledWhen,
) -> TemplateGame {
    TemplateGame {
        install_dir: InstallDir::User(UserPath::new(folder, dir)),
        settings_dir: "",
        file,
        template,
        port,
        encoding: Encoding::Ansi,
        patch_template_encoding: Encoding::Ansi,
        installed_when,
        create_folders: CreateFolders::Never,
    }
}

const fn simconnect(folder: UserFolder, dir: &'static str, port: PortKey) -> TemplateGame {
    user(folder, dir, "SimConnect.xml", "SimConnect.xml", port, InstalledWhen::InstallDirExists)
}

const fn condor(key: &'static str) -> TemplateGame {
    TemplateGame {
        install_dir: InstallDir::Registry { key, value: "InstallDir" },
        settings_dir: "Settings",
        file: "UDP.ini",
        template: "UDP.ini",
        port: PortKey::Condor,
        encoding: Encoding::Ansi,
        patch_template_encoding: Encoding::Ansi,
        installed_when: InstalledWhen::SettingsFileExists,
        create_folders: CreateFolders::Never,
    }
}

const fn dcs(dir: &'static str, encoding: Encoding, patch_template_encoding: Encoding) -> TemplateGame {
    TemplateGame {
        install_dir: InstallDir::User(UserPath::new(UserFolder::Profile, dir)),
        settings_dir: "Scripts\\Hooks",
        file: "SRSExport.lua",
        template: "SRSExport.lua",
        port: PortKey::Dcs,
        encoding,
        patch_template_encoding,
        installed_when: InstalledWhen::InstallDirExists,
        create_folders: CreateFolders::BeforeBackup,
    }
}

pub const KARTKRAFT: TemplateGame = user(
    UserFolder::LocalAppData,
    "project_k\\Saved\\Config\\WindowsNoEditor",
    "Game.ini",
    "Game.ini",
    PortKey::KartKraft,
    InstalledWhen::InstallDirExists,
);
pub const THE_CREW: TemplateGame = user(
    UserFolder::Documents,
    "The Crew",
    "ExtraConfig.xml",
    "ExtraConfig.xml",
    PortKey::TheCrew,
    InstalledWhen::InstallDirExists,
);
pub const THE_CREW_2: TemplateGame = user(
    UserFolder::Documents,
    "The Crew 2",
    "ExtraConfig.xml",
    "ExtraConfig.xml",
    PortKey::TheCrew,
    InstalledWhen::InstallDirExists,
);
pub const VRACER: TemplateGame = user(
    UserFolder::AppDataParent,
    "LocalLow\\VertexBreakers\\vracer_hoverbike",
    "telemetry.json",
    "telemetry.json",
    PortKey::VRacer,
    InstalledWhen::InstallDirExists,
);
/// The registry path has a doubled backslash.
pub const CONDOR2: TemplateGame = condor("Software\\\\Condor2");
pub const CONDOR3: TemplateGame = condor("Software\\\\Condor3");
pub const FSX: TemplateGame = simconnect(UserFolder::Profile, "APPDATA\\Roaming\\Microsoft\\FSX", PortKey::Fsx);
pub const FS2020_STEAM: TemplateGame =
    simconnect(UserFolder::Profile, "APPDATA\\Roaming\\Microsoft Flight Simulator", PortKey::Fsx);
pub const FS2020_STORE: TemplateGame =
    simconnect(UserFolder::LocalAppData, "Packages\\Microsoft.FlightSimulator_8wekyb3d8bbwe\\LocalCache", PortKey::Fsx);
pub const FS2024_STEAM: TemplateGame =
    simconnect(UserFolder::Profile, "APPDATA\\Roaming\\Microsoft Flight Simulator 2024", PortKey::Fsx);
pub const FS2024_STORE: TemplateGame = simconnect(
    UserFolder::Profile,
    "APPDATA\\Local\\Packages\\Microsoft.Limitless_8wekyb3d8bbwe\\LocalCache",
    PortKey::Fsx,
);
pub const P3D_V4: TemplateGame = simconnect(UserFolder::AppData, "Lockheed Martin\\Prepar3D v4", PortKey::P3d);
pub const P3D_V5: TemplateGame = simconnect(UserFolder::AppData, "Lockheed Martin\\Prepar3D v5", PortKey::P3d);
pub const P3D_V6: TemplateGame =
    simconnect(UserFolder::Profile, "APPDATA\\Roaming\\Lockheed Martin\\Prepar3D v6", PortKey::P3d);
pub const DCS: TemplateGame = dcs("Saved Games\\DCS", Encoding::Ansi, Encoding::Ansi);
/// DCS Beta: `patch()` reads the template in the ANSI code page and writes UTF-8; `patched()` reads both as UTF-8.
pub const DCS_BETA: TemplateGame = dcs("Saved Games\\DCS.openbeta", Encoding::Utf8, Encoding::Ansi);
/// Classic DCS export (not on the Games page; used by configuration migration v214).
pub const DCS_LEGACY: TemplateGame = TemplateGame {
    install_dir: InstallDir::User(UserPath::new(UserFolder::Profile, "Saved Games\\DCS")),
    settings_dir: "Scripts",
    file: "Export.lua",
    template: "Export.lua",
    port: PortKey::Dcs,
    encoding: Encoding::Utf8,
    patch_template_encoding: Encoding::Utf8,
    installed_when: InstalledWhen::InstallDirExists,
    create_folders: CreateFolders::BeforeWrite,
};

/// The modules that substitute raw port text: the Game.ini, ExtraConfig.xml, telemetry.json, UDP.ini,
/// SimConnect.xml and SRSExport.lua users. The list is explicit; other modules are not included.
const LIVE_TEXT_PORT_GAMES: [TemplateGame; 16] = [
    KARTKRAFT,
    THE_CREW,
    THE_CREW_2,
    VRACER,
    CONDOR2,
    CONDOR3,
    FSX,
    FS2020_STEAM,
    FS2020_STORE,
    FS2024_STEAM,
    FS2024_STORE,
    P3D_V4,
    P3D_V5,
    P3D_V6,
    DCS,
    DCS_BETA,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::library::{Library, BUILTIN};
    use crate::patch::prefix::WinePrefix;
    use crate::patch::testing::{no_module_ports, ports, prefix_fixture};

    /// Template modules read the configured port on every call; they never consult loaded module ports.
    fn environment<'a>(
        prefix: &'a WinePrefix,
        library: &'a Library,
        lookup: &'a dyn super::super::env::PortLookup,
    ) -> PatchEnvironment<'a> {
        PatchEnvironment { prefix: Some(prefix), steam: None, library, ports: lookup, loaded_ports: no_module_ports() }
    }

    /// Every template module with OpenRigCue's built-in library and no SRS installation: the game file is the
    /// filled-in built-in template (CRLF on disk), the old file is the `srs_bck` backup, and `patched()` holds.
    #[test]
    fn builtin_library_patches_every_template_game() {
        let library = BUILTIN;
        let games = [
            KARTKRAFT,
            THE_CREW,
            THE_CREW_2,
            VRACER,
            FSX,
            FS2020_STEAM,
            FS2020_STORE,
            FS2024_STEAM,
            FS2024_STORE,
            P3D_V4,
            P3D_V5,
            P3D_V6,
            DCS,
            DCS_BETA,
            DCS_LEGACY,
        ];
        for (index, game) in games.iter().enumerate() {
            let prefix = prefix_fixture(&format!("tpl-builtin-{index}"));
            let lookup = ports(4321);
            let env = environment(&prefix, &library, &lookup);
            let InstallDir::User(dir) = game.install_dir else { unreachable!() };
            fs::create_dir_all(dir.resolve(&prefix)).unwrap();
            assert!(game.installed(&env), "{}", game.file);
            assert!(!game.patched(&env).unwrap(), "{}", game.file);
            game.patch(&env).unwrap();
            assert!(game.patched(&env).unwrap(), "{}", game.file);
            let file = game.settings_file(&env).unwrap();
            let written = fs::read_to_string(&file).unwrap();
            let builtin = std::str::from_utf8(crate::patch::library::file(game.template).unwrap()).unwrap();
            assert_eq!(written, builtin.replace("^port^", "4321").replace('\n', "\r\n"), "{}", game.file);
            game.patch(&env).unwrap();
            let backup = backup_path(&file, game.file);
            assert_eq!(fs::read_to_string(backup).unwrap(), written, "{}", game.file);
        }
    }
}
