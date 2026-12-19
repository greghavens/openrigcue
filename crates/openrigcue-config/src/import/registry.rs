//! Persistent launcher flags (`registry.db`), independent of resettable metadata.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use super::sqlitedict::{self, DbError};
use super::value::LegacyValue;

pub const FILE_NAME: &str = "registry.db";

static INITIALIZE: Mutex<()> = Mutex::new(());
static TEMPORARY_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] DbError),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
}

pub fn path(root: &Path) -> PathBuf {
    root.join(FILE_NAME)
}

/// Before the first upgrade write, selected reads still see the old metadata
/// table. Reading a disabled launcher flag must not initialize any files.
pub fn read_path(root: &Path) -> PathBuf {
    let independent = path(root);
    if independent.is_file() {
        independent
    } else {
        root.join("metadata.db")
    }
}

pub fn read_item(root: &Path, key: &str) -> Result<Option<LegacyValue>, DbError> {
    sqlitedict::read_item(&read_path(root), "registry", key)
}

pub fn set_item(root: &Path, key: &str, value: &LegacyValue) -> Result<(), Error> {
    prepare(root)?;
    sqlitedict::set_item(&path(root), "registry", key, value)?;
    Ok(())
}

/// Protect values in the older layout before the reset-file deletion. Corrupt
/// or inaccessible old metadata remains a handled registry-access failure.
pub fn migrate_legacy(root: &Path) -> Result<(), Error> {
    if !path(root).is_file() && root.join("metadata.db").is_file() {
        prepare(root)?;
    }
    Ok(())
}

fn prepare(root: &Path) -> Result<(), Error> {
    if path(root).is_file() {
        return Ok(());
    }
    let _guard = INITIALIZE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let destination = path(root);
    if destination.is_file() {
        return Ok(());
    }
    let temporary =
        root.join(format!(".registry-{}-{}.tmp", std::process::id(), TEMPORARY_ID.fetch_add(1, Ordering::Relaxed)));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|source| Error::Io { path: temporary.clone(), source })?;
    let cleanup = Temporary(temporary);
    sqlitedict::copy_encoded_table(&root.join("metadata.db"), &cleanup.0, "registry")?;
    publish(&cleanup.0, &destination)
}

fn publish(temporary: &Path, destination: &Path) -> Result<(), Error> {
    // Atomic create without replacement: another process may have completed
    // initialization and written live values while this snapshot was prepared.
    match std::fs::hard_link(temporary, destination) {
        Ok(()) => Ok(()),
        Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists && destination.is_file() => Ok(()),
        Err(source) => Err(Error::Io { path: destination.to_owned(), source }),
    }
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
