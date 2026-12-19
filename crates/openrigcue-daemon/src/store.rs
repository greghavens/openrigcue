//! The configuration the service runs with (`config.ini`, `profile.db` and `metadata.db`), kept in
//! memory, changed by the UI and written on Save.

mod launcher;
mod metadata;

use std::sync::{Arc, Mutex};

use openrigcue_config::import::migrate::Platform;
use openrigcue_config::settings::paths::ConfigDir;
use openrigcue_config::settings::{Configuration, Dismissals, JoystickProfiles, Opened, Settings, StartFailure};
use openrigcue_config::StoreError;
use openrigcue_model::native_value::LegacyValue;

pub type ProfileRows =
    Box<dyn Iterator<Item = Result<(String, openrigcue_config::import::value::LegacyValue), StoreError>> + Send>;
pub type MetadataKeys = Box<dyn Iterator<Item = Result<String, StoreError>> + Send>;

/// What the start of the configuration found, for the UI's first main-loop pass: whether this is a first
/// installation (the UI then opens Setup -> Hardware) and whether the stored files were reset
/// (the UI then shows a message box).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct StartInfo {
    pub first_installation: bool,
    /// Why the stored files were reset (the launcher's `reset.txt`); `None` when the start used them.
    pub reset: Option<String>,
}

/// The configuration and where it is stored.
///
/// Setting changes apply in memory at once and reach disk on Save; the notification tables of
/// `metadata.db` are autocommitted, so dismissals are written as they change. `revision` counts in-memory changes
/// so the loops that cache derived settings know when to rebuild them.
#[derive(Debug)]
pub struct ConfigStore {
    dir: Option<ConfigDir>,
    config: Configuration,
    revision: u64,
    /// `--original-platform`, whose first-run configuration [`ConfigStore::persist_first_run`] writes.
    platform: Platform,
    /// Taken once by the UI ([`ConfigStore::take_start_info`]).
    start: Option<StartInfo>,
    profile_db: Option<openrigcue_config::import::sqlitedict::PendingTable>,
    profile_views_dirty: bool,
    metadata_db: Mutex<std::collections::BTreeMap<String, Arc<openrigcue_config::import::sqlitedict::AutocommitTable>>>,
    /// Startup/first persistence completed. Removing config.ini later must not
    /// turn an existing session back into a first-run snapshot writer.
    disk_initialized: Mutex<bool>,
    /// The published live settings tree, distinct from detached file/typed views.
    native_settings: Mutex<Option<(LegacyValue, LegacyValue, u64)>>,
}

impl ConfigStore {
    /// Loads the stored configuration, or the first-run
    /// configuration when there is none yet (the templates with every migration applied).
    ///
    /// A plain read that writes nothing (tests); the service starts through [`ConfigStore::open`].
    pub fn load(dir: ConfigDir) -> Result<ConfigStore, StoreError> {
        let disk_initialized = dir.settings_file().is_file();
        let config = Configuration::load(&dir)?;
        Ok(ConfigStore {
            dir: Some(dir),
            config,
            revision: 0,
            platform: Platform::Windows,
            start: None,
            profile_db: None,
            profile_views_dirty: true,
            metadata_db: Mutex::new(std::collections::BTreeMap::new()),
            disk_initialized: Mutex::new(disk_initialized),
            native_settings: Mutex::new(None),
        })
    }

    /// The start of the application (through
    /// [`Configuration::open_for`]): missing files are filled from the built-in templates and written, the
    /// template chain runs when settings are missing, and the start checks run. Under the Windows rules a
    /// failed start resets the files (the result says why); under the Linux rules the failure is returned and the
    /// service does not start.
    ///
    /// `patch` is where the migration step that re-patches DCS looks for the game; without it the step is skipped.
    pub fn open(
        dir: ConfigDir,
        platform: Platform,
        patch: Option<&openrigcue_config::patch::PatchContext<'_>>,
    ) -> Result<ConfigStore, StartFailure> {
        let (Opened { configuration, first_installation, reset }, databases) =
            Configuration::open_runtime_session(&dir, platform, patch)?;
        Ok(ConfigStore {
            dir: Some(dir),
            config: configuration,
            revision: 0,
            platform,
            start: Some(StartInfo { first_installation, reset }),
            profile_db: databases.profile,
            profile_views_dirty: true,
            metadata_db: Mutex::new(
                databases.metadata.into_iter().map(|(name, database)| (name, Arc::new(database))).collect(),
            ),
            disk_initialized: Mutex::new(true),
            native_settings: Mutex::new(None),
        })
    }

    pub(crate) fn port_cache_database(
        &self,
    ) -> Result<Arc<openrigcue_config::import::sqlitedict::AutocommitTable>, StoreError> {
        self.metadata_database("cache")?.ok_or_else(|| StoreError::Parse {
            path: self.dir.as_ref().map_or_else(|| "metadata.db".into(), ConfigDir::metadata_file),
            message: "runtime cache dictionary is unavailable".into(),
        })
    }

    /// A store that never writes (tests, dry runs).
    pub fn in_memory(config: Configuration) -> ConfigStore {
        ConfigStore {
            dir: None,
            config,
            revision: 0,
            platform: Platform::Windows,
            start: None,
            profile_db: None,
            profile_views_dirty: true,
            metadata_db: Mutex::new(std::collections::BTreeMap::new()),
            disk_initialized: Mutex::new(false),
            native_settings: Mutex::new(None),
        }
    }

    /// Whether this start created the configuration.
    pub(crate) fn first_installation(&self) -> bool {
        self.start.as_ref().is_some_and(|start| start.first_installation)
    }

    /// What the start found, once: the first UI main-loop pass acts on it (the window starts once per run).
    pub fn take_start_info(&mut self) -> StartInfo {
        self.start.take().unwrap_or_default()
    }

    pub fn config(&self) -> &Configuration {
        &self.config
    }

    /// One row of the profile table: decode only the requested row, from the current
    /// transaction when it is open. Memory-only stores retain their fixture view.
    pub fn profile_row(&self, key: &str) -> Result<Option<openrigcue_config::import::value::LegacyValue>, StoreError> {
        if let Some(table) = &self.profile_db {
            return table.get(key).map_err(|error| {
                StoreError::database(
                    &self.dir.as_ref().expect("disk table has a directory").profiles_file(),
                    "select_one",
                    error,
                )
            });
        }
        if let Some(dir) = &self.dir {
            let path = dir.profiles_file();
            if self.native_files_initialized() && path.exists() {
                return openrigcue_config::import::sqlitedict::read_item(&path, "unnamed", key)
                    .map_err(|error| StoreError::database(&path, "select_one", error));
            }
        }
        Ok(self.config.profiles.native_table().get(key).cloned())
    }

    /// A local edit starts with the selected row's current database value;
    /// reading it does not reorder the cached snapshot.
    pub fn config_with_profile_row(&self, key: &str) -> Result<Configuration, StoreError> {
        let row = self.profile_row(key)?;
        let mut changed = self.config.clone();
        changed.profiles.synchronize_native();
        changed.profiles.refresh_native_game(key, row);
        Ok(changed)
    }

    /// Every row of the profile table: keep statement order and decode each value only
    /// when requested, so a later decode failure retains earlier assignments.
    pub fn profile_rows(&self) -> Result<ProfileRows, StoreError> {
        if let Some(table) = &self.profile_db {
            let path = self.dir.as_ref().expect("disk table has a directory").profiles_file();
            return Self::database_profile_rows(path, table.rows());
        }
        if let Some(dir) = &self.dir {
            let path = dir.profiles_file();
            if self.native_files_initialized() && path.exists() {
                let rows = openrigcue_config::import::sqlitedict::read_rows(&path, "unnamed");
                return Self::database_profile_rows(path, rows);
            }
        }
        let rows: Vec<_> =
            self.config.profiles.native_table().iter().map(|(key, value)| Ok((key.to_text(), value.clone()))).collect();
        Ok(Box::new(rows.into_iter()))
    }

    fn database_profile_rows(
        path: std::path::PathBuf,
        rows: Result<openrigcue_config::import::sqlitedict::Rows, openrigcue_config::import::sqlitedict::DbError>,
    ) -> Result<ProfileRows, StoreError> {
        let rows = rows.map_err(|error| StoreError::database(&path, "select", error))?;
        Ok(Box::new(rows.map(move |row| row.map_err(|error| StoreError::database(&path, "select", error)))))
    }

    pub fn profile_manager_entries<'a>(
        &self,
        catalog: &'a openrigcue_config::catalog::Catalog,
        platform: Platform,
    ) -> Result<Vec<openrigcue_config::profiles::ManagerEntry<'a>>, openrigcue_config::profiles::ProfileError> {
        openrigcue_config::profiles::ProfileStore::manager_entries_from_lookup(catalog, platform, |key| {
            self.profile_row(key).map_err(|error| openrigcue_config::profiles::ProfileError::Native(error.to_string()))
        })
    }

    pub fn settings(&self) -> &Settings {
        &self.config.settings
    }

    /// The live settings tree. Repeated reads return the same root
    /// and section handles; accepted setting assignments update those nodes
    /// before publishing the store revision. `Settings::native_snapshot` is
    /// intentionally a detached file/typed view and cannot supply this alias.
    pub fn native_settings_tree(&self) -> LegacyValue {
        let _operation = openrigcue_model::native_object::native_operation();
        let mut live = self.native_settings.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((value, _, revision)) = live.as_ref() {
            if *revision == self.revision {
                return value.clone();
            }
        }
        let after = LegacyValue::Dict(self.config.settings.native_snapshot());
        if let Some((value, before, revision)) = &mut *live {
            openrigcue_config::import::reconcile(value, before, &after);
            *before = after;
            *revision = self.revision;
            value.clone()
        } else {
            let value = LegacyValue::Object(openrigcue_model::native_value::NativeObject::new(after.clone()));
            *live = Some((value.clone(), after, self.revision));
            value
        }
    }

    pub fn dir(&self) -> Option<&ConfigDir> {
        self.dir.as_ref()
    }

    /// Number of in-memory changes so far.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Change the configuration in memory.
    pub fn update<R>(&mut self, change: impl FnOnce(&mut Configuration) -> R) -> R {
        let result = change(&mut self.config);
        self.revision += 1;
        let _live = self.native_settings_tree();
        self.profile_views_dirty = true;
        result
    }

    /// Replace the global settings in memory.
    pub fn replace_settings(&mut self, mut settings: Settings) {
        settings.retain_source(&self.config.settings);
        self.update(|config| config.settings = settings);
    }

    /// Explicit settings/launcher-flag snapshot save. UI callbacks use
    /// write_settings_native; neither path rewrites profile/metadata snapshots.
    pub fn save(&self) -> Result<(), StoreError> {
        match &self.dir {
            Some(dir) => {
                self.persist_first_run()?;
                self.config.settings.save(&dir.settings_file())
            }
            None => Ok(()),
        }
    }

    /// A settings write logs its own write errors. UI callers
    /// continue translating, updating flags and completing Save afterward.
    pub(crate) fn write_settings_native(&self) {
        let Some(dir) = &self.dir else { return };
        if let Err(error) =
            self.persist_first_run().and_then(|()| self.config.settings.write_ini_only(&dir.settings_file()))
        {
            tracing::error!(%error, "error while saving config file in the config_helpers");
        }
    }

    /// Changes one setting in memory and in the stored settings file only (the rest of the file stays as it
    /// is on disk): the file is read, one key is set and the file is written back. The Stand By notice's "Do
    /// not display this message again" uses it.
    pub fn write_setting(&mut self, change: impl Fn(&mut Settings)) -> Result<(), StoreError> {
        self.update(|config| change(&mut config.settings));
        let Some(dir) = &self.dir else { return Ok(()) };
        self.persist_first_run()?;
        let path = dir.settings_file();
        let mut stored = Settings::load_ini_only(&path)?;
        change(&mut stored);
        stored.write_ini_only(&path)
    }

    /// Assign through the required section of the live tree in memory, then in a fresh read of the stored file.
    pub fn write_native_setting(&mut self, section_name: &str, key: &str, value: &LegacyValue) -> Result<(), String> {
        fn assign(settings: &mut Settings, section_name: &str, key: &str, value: &LegacyValue) -> Result<(), String> {
            let root = LegacyValue::Dict(settings.native_snapshot());
            let mut section = root.item_owned(section_name).map_err(|detail| format!("KeyError: {detail}"))?;
            section.assign_item(key, value.clone()).map_err(|detail| format!("TypeError: {detail}"))?;
            settings.edit_native(|raw| {
                raw.insert(section_name, section);
            });
            Ok(())
        }
        let mut updated = self.config.settings.clone();
        assign(&mut updated, section_name, key, value)?;
        self.update(|configuration| configuration.settings = updated);
        let Some(dir) = &self.dir else { return Ok(()) };
        self.persist_first_run().map_err(|error| error.to_string())?;
        let path = dir.settings_file();
        let mut stored = Settings::load_ini_for_native_edit(&path).map_err(|error| error.to_string())?;
        assign(&mut stored, section_name, key, value)?;
        stored.write_ini_only(&path).map_err(|error| error.to_string())
    }

    /// The port change confirmation's write: the stored settings file is read again, its `PORT_FORWARDING`
    /// section is replaced by the one in memory, and the file is written back. Nothing else of memory reaches
    /// disk (`NETWORK_PORT` changes only in memory).
    pub fn write_port_forwarding(&self) -> Result<(), StoreError> {
        let Some(dir) = &self.dir else { return Ok(()) };
        self.persist_first_run()?;
        let path = dir.settings_file();
        let mut stored = Settings::load_ini_for_native_edit(&path)?;
        // The live tree is iterated, so an absent section is not inserted and a present
        // section is copied with its stored value kinds rather than the lenient typed port-forwarding view.
        if let Some(forwarding) = self.config.settings.native_snapshot().get("PORT_FORWARDING").cloned() {
            stored.edit_native(|raw| raw.insert("PORT_FORWARDING", forwarding));
        }
        stored.write_ini_only(&path)
    }

    /// Before the first single-file write to a folder that was never saved, writes the stored state whole.
    ///
    /// A folder is complete when `config.ini`,
    /// `profile.db` and `metadata.db` are all on disk, so that a later autocommit or settings write of one of
    /// them never stands alone. Nothing is written until a change, and [`Configuration::load`] takes the
    /// first-run configuration while settings are missing, ignoring any companion file. So the first
    /// single-file write first stores the tunes, speaker layouts, joystick profiles and notification tables as
    /// they are in memory (each of them is written at once on every change) and the first-run settings (the
    /// first-run `config.ini` holds the defaults until Save or a language change); `config.ini` is
    /// written last and marks the folder complete. Completion belongs to the
    /// session: later INI deletion never reseeds its profile/metadata databases.
    pub fn persist_first_run(&self) -> Result<(), StoreError> {
        let Some(dir) = &self.dir else { return Ok(()) };
        let mut initialized = self.disk_initialized.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *initialized {
            return Ok(());
        }
        if dir.settings_file().exists() {
            *initialized = true;
            return Ok(());
        }
        let mut stored = self.config.clone();
        stored.settings = Configuration::first_run_for(self.platform).settings;
        stored.save(dir)?;
        *initialized = true;
        Ok(())
    }

    fn native_files_initialized(&self) -> bool {
        *self.disk_initialized.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
            || self.dir.as_ref().is_some_and(|dir| dir.settings_file().is_file())
    }

    /// The no-restart API fixture can keep using the replacement first-run
    /// store after factory reset; a real restart constructs a new store.
    pub(crate) fn reset_disk_initialization(&mut self) {
        *self.disk_initialized.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        // The no-restart fixture explicitly begins a replacement session.
        // Normal close retains its table handles.
        self.profile_db = None;
        self.metadata_db.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        self.profile_views_dirty = true;
    }

    /// Assigns games in order, then commits the entire open profile transaction. Earlier pending imports are
    /// included. A deferred SQL error can be delivered before enqueueing the
    /// commit or after that commit persists earlier successful assignments.
    pub fn commit_games<'a>(
        &mut self,
        games: impl IntoIterator<Item = &'a str>,
        mut changed: Configuration,
    ) -> Result<(), StoreError> {
        let values = changed.profiles.native_table();
        for game in games {
            self.stage_game_row(game, values.get(game).cloned())?;
        }
        changed.profiles = self.config.profiles.clone();
        self.config = changed;
        self.revision += 1;
        let _live = self.native_settings_tree();
        self.profile_views_dirty = false;
        self.commit_profiles()
    }

    /// Assigns (or deletes) one profile table row without commit. The producer
    /// queues the SQL, then updates its cached projection. Reads of the stored row
    /// use the worker, whose next boundary delivers any deferred failure.
    pub fn stage_game_row(
        &mut self,
        key: &str,
        value: Option<openrigcue_config::import::value::LegacyValue>,
    ) -> Result<(), StoreError> {
        if let Some(dir) = &self.dir {
            self.persist_first_run()?;
            let path = dir.profiles_file();
            if self.profile_db.is_none() {
                self.profile_db = Some(
                    openrigcue_config::import::sqlitedict::PendingTable::open(&path, "unnamed")
                        .map_err(|error| StoreError::database(&path, "execute", error))?,
                );
            }
            self.profile_db.as_ref().expect("opened above").assign(key, value.as_ref()).map_err(|error| {
                StoreError::database(&path, if value.is_some() { "execute" } else { "select_one" }, error)
            })?;
        }
        if self.profile_views_dirty {
            self.config.profiles.synchronize_native();
            self.profile_views_dirty = false;
        }
        self.config.profiles.accept_native_game(key, value);
        self.revision += 1;
        Ok(())
    }

    /// Commits the profile table: every earlier assignment on the connection reaches disk together.
    pub fn commit_profiles(&self) -> Result<(), StoreError> {
        if let Some(table) = &self.profile_db {
            table.commit().map_err(|error| {
                StoreError::database(
                    &self.dir.as_ref().expect("disk table has a directory").profiles_file(),
                    "commit",
                    error,
                )
            })?;
        }
        Ok(())
    }

    /// Closes the database before reset/exit, discarding uncommitted changes.
    pub(crate) fn close_profile_database(&mut self) {
        if self.profile_db.is_none() && self.native_files_initialized() {
            self.profile_db = self.dir.as_ref().map(|dir| {
                openrigcue_config::import::sqlitedict::PendingTable::closed_handle(&dir.profiles_file(), "unnamed")
            });
        }
        if let Some(table) = &self.profile_db {
            if let Err(error) = table.close() {
                // The caller logs this failure. The connection
                // is retained when a normal close fails; do not force-drop it.
                tracing::debug!(%error, "Profile database close raised");
                return;
            }
        }
        self.profile_views_dirty = true;
    }

    /// [`ConfigStore::commit_games`] for one game.
    pub fn commit_game(&mut self, game: &str, changed: Configuration) -> Result<(), StoreError> {
        self.commit_games([game], changed)
    }

    /// Store `changed` as the configuration once its speaker layouts are written: the speaker layout table
    /// is autocommitted, so a duplicate, a removal and the profile Save's
    /// layout assignment are committed at once. On a write failure the
    /// configuration in memory is left unchanged.
    pub fn commit_layouts(&mut self, mut changed: Configuration) -> Result<(), StoreError> {
        if let Some(dir) = &self.dir {
            self.persist_first_run()?;
            changed.commit_metadata(dir, "shakers", &self.config)?;
        }
        self.update(|config| *config = changed);
        Ok(())
    }

    /// Replace the joystick profiles and write them at once (the joystick table is autocommitted). On a
    /// write failure the profiles in memory are left unchanged.
    pub fn replace_joysticks(&mut self, profiles: JoystickProfiles) -> Result<(), StoreError> {
        let mut changed = self.config.clone();
        changed.joysticks = profiles;
        if let Some(dir) = &self.dir {
            self.persist_first_run()?;
            changed.commit_metadata(dir, "joystick", &self.config)?;
        }
        self.update(|config| *config = changed);
        Ok(())
    }

    /// One autocommit assignment/deletion in the stored joystick table. An assignment always performs
    /// REPLACE, including an equal value, so an existing row moves to the end of the table's iteration order.
    pub fn set_joystick_entry(
        &mut self,
        key: &str,
        value: Option<openrigcue_config::import::value::LegacyValue>,
    ) -> Result<(), StoreError> {
        if !self.assign_joystick_entry(key, value)? {
            let path =
                self.dir.as_ref().map_or_else(|| std::path::PathBuf::from("metadata.db"), |dir| dir.metadata_file());
            return Err(StoreError::Parse { path, message: format!("KeyError: {key:?}") });
        }
        Ok(())
    }

    pub fn delete_joystick_entry(&mut self, key: &str) -> Result<bool, StoreError> {
        self.assign_joystick_entry(key, None)
    }

    /// Change the notification tables and write them at once (autocommit). The change is applied to
    /// a copy that replaces the tables in memory only once it is on disk, so on a write failure memory and disk
    /// still agree and the next identical change writes again (a row whose commit failed is not kept).
    pub fn update_dismissals(&mut self, change: impl FnOnce(&mut Dismissals)) -> Result<(), StoreError> {
        let mut dismissals = self.config.dismissals.clone();
        change(&mut dismissals);
        if dismissals == self.config.dismissals {
            return Ok(());
        }
        let mut changed = self.config.clone();
        changed.dismissals = dismissals;
        if let Some(dir) = &self.dir {
            self.persist_first_run()?;
            changed.commit_metadata(dir, "game_config_notifications", &self.config)?;
            changed.commit_metadata(dir, "notifications", &self.config)?;
        }
        self.update(|config| *config = changed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings are only written on Save: in-memory changes do not touch disk until `save`.
    #[test]
    fn changes_stay_in_memory_until_save() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = ConfigDir::at(tmp.path().join("openrigcue"));
        let mut store = ConfigStore::load(dir.clone()).unwrap();
        store.update(|c| c.settings.app.web_ui_port = 40000);
        assert_eq!(store.revision(), 1);
        assert!(!dir.settings_file().exists());
        store.save().unwrap();
        let reloaded = ConfigStore::load(dir).unwrap();
        assert_eq!(reloaded.settings().app.web_ui_port, 40000);
    }

    /// metadata.db tables are autocommit: a dismissal is written immediately, an unchanged set is not.
    #[test]
    fn dismissals_are_written_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = ConfigDir::at(tmp.path().join("openrigcue"));
        let mut store = ConfigStore::load(dir.clone()).unwrap();
        store.update_dismissals(|d| d.record_telemetry_received("dirt")).unwrap();
        assert!(dir.metadata_file().exists());
        let revision = store.revision();
        store.update_dismissals(|d| d.record_telemetry_received("dirt")).unwrap();
        assert_eq!(store.revision(), revision);
        let back = Configuration::load(&dir).unwrap().dismissals;
        assert!(back.setup_instructions_suppressed("dirt"));
    }

    /// A store on a fresh folder (nothing written yet) whose first write is `write`; returns the folder.
    fn first_write_on_fresh_folder(write: impl FnOnce(&mut ConfigStore)) -> (tempfile::TempDir, ConfigDir) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = ConfigDir::at(tmp.path().join("openrigcue"));
        let mut store = ConfigStore::load(dir.clone()).unwrap();
        assert!(!dir.root().exists());
        write(&mut store);
        (tmp, dir)
    }

    /// The folder after a first single-file write holds the whole configuration: the first-run settings and
    /// every companion file, so the next start loads them instead of starting over.
    fn assert_complete_folder(dir: &ConfigDir) {
        assert!(dir.settings_file().exists());
        assert!(dir.metadata_file().exists());
        assert_eq!(
            openrigcue_config::import::sqlitedict::read_table(&dir.profiles_file(), "unnamed").unwrap().len(),
            Configuration::first_run().profiles.native_table().len()
        );
        let leftovers: Vec<_> = std::fs::read_dir(dir.root())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// First tune commit (`commit_game` alone) on a never-saved folder survives a restart; the other games keep
    /// their first-run tunes.
    #[test]
    fn first_game_save_on_a_fresh_folder_survives_a_restart() {
        let first_run = Configuration::first_run();
        let (game, tune) = first_run.profiles.games().next().map(|(g, t)| (g.to_owned(), t.clone())).unwrap();
        let mut edited = tune.clone();
        edited.gear_shift_perc = tune.gear_shift_perc + 1.5;
        let (_tmp, dir) = first_write_on_fresh_folder(|store| {
            let mut changed = store.config().clone();
            changed.profiles.insert(&game, edited.clone());
            store.commit_game(&game, changed).unwrap();
        });
        assert_complete_folder(&dir);
        let restarted = ConfigStore::load(dir).unwrap();
        assert_eq!(restarted.config().profiles.get(&game), Some(&edited));
        let others = |c: &Configuration| {
            c.profiles.games().filter(|(g, _)| *g != game).map(|(g, t)| (g.to_owned(), t.clone())).collect::<Vec<_>>()
        };
        assert_eq!(others(restarted.config()), others(&first_run));
    }
}
