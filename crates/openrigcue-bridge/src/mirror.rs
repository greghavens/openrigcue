//! Copying sections into Linux mirror files.
//!
//! Mirror format (read by `openrigcue_sources::shared_memory::mapping::MappedView`): one regular file per section in
//! [`crate::paths::MIRROR_DIR`], named by [`crate::paths::mirror_file_name`], holding the section's bytes from
//! offset 0. Every copy rewrites the whole file in place with one positional write, and a mirror file, once
//! created, is never removed or replaced, so a reader that keeps the file open always sees the latest copy, also
//! across game restarts and bridge runs.
//!
//! **A missing or empty (length 0) mirror means the section does not exist**: a listener's open of it fails.
//! A section disappears with the game unless something still holds it: its mirror is then truncated to length 0
//! and refilled in place when the section appears again. A section the bridge holds for OpenRigCue (the
//! application's own mapping objects, see [`crate::control`]) stays alive with the game's last frame, and so does
//! its mirror.
//!
//! A target with a data-ready event also gets an event file (see [`crate::event`]).

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::PathBuf;

use crate::paths::mirror_file_name;
use crate::plan::MirrorTarget;

/// Access to the live sections (Win32 inside Wine; fakes in tests).
pub trait SectionReader {
    /// Copy the current bytes of `target` into `buf` (resized to the mapped view), or return `false` when the
    /// section does not exist or none of the target's sizes can be mapped. This is the snapshot a
    /// listener takes per poll: open the named mapping, map a view and copy it.
    /// A section OpenRigCue holds is copied from the handle the bridge keeps for it.
    fn read(&mut self, target: &MirrorTarget, buf: &mut Vec<u8>) -> bool;

    /// Whether the bridge holds `name` for OpenRigCue (its mirror is never marked absent).
    fn is_held(&self, name: &str) -> bool;
}

/// The directory of mirror files, with the files currently being written kept open.
pub struct MirrorDir {
    dir: PathBuf,
    open: HashMap<String, File>,
}

impl MirrorDir {
    pub fn new(dir: impl Into<PathBuf>) -> MirrorDir {
        MirrorDir { dir: dir.into(), open: HashMap::new() }
    }

    pub fn path_of(&self, windows_name: &str) -> PathBuf {
        self.dir.join(mirror_file_name(windows_name))
    }

    /// Write `bytes` as the whole content of the mirror of `windows_name`, creating it if needed.
    pub fn publish(&mut self, windows_name: &str, bytes: &[u8]) -> io::Result<()> {
        let file = match self.open.entry(windows_name.to_owned()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                fs::create_dir_all(&self.dir)?;
                let path = self.dir.join(mirror_file_name(windows_name));
                entry.insert(OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?)
            }
        };
        let len = bytes.len() as u64;
        if file.metadata()?.len() > len {
            file.set_len(len)?;
        }
        write_all_at(file, bytes)
    }

    /// The current content of the mirror of `windows_name`, or `None` when there is none.
    pub fn last_copy(&self, windows_name: &str) -> io::Result<Option<Vec<u8>>> {
        let mut bytes = Vec::new();
        match File::open(self.path_of(windows_name)) {
            Ok(mut file) => file.read_to_end(&mut bytes).map(|_| Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Mark the section of `windows_name` absent: truncate its mirror to length 0, keeping the file (and so the
    /// inode readers hold open) for the next [`MirrorDir::publish`]. A missing mirror is left missing.
    pub fn withdraw(&mut self, windows_name: &str) -> io::Result<()> {
        if let Some(file) = self.open.get(windows_name) {
            return file.set_len(0);
        }
        match OpenOptions::new().write(true).open(self.path_of(windows_name)) {
            Ok(file) => file.set_len(0),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(unix)]
fn write_all_at(file: &File, bytes: &[u8]) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, 0)
}

#[cfg(windows)]
fn write_all_at(file: &File, bytes: &[u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < bytes.len() {
        match file.seek_write(&bytes[done..], done as u64)? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            n => done += n,
        }
    }
    Ok(())
}

struct TargetState {
    target: MirrorTarget,
    present: bool,
}

/// The mirroring loop body: every target is read on every tick.
pub struct Mirror {
    targets: Vec<TargetState>,
    buf: Vec<u8>,
}

impl Mirror {
    pub fn new(targets: Vec<MirrorTarget>) -> Mirror {
        Mirror {
            targets: targets.into_iter().map(|target| TargetState { target, present: false }).collect(),
            buf: Vec::new(),
        }
    }

    /// Mirror `name` from now on (a section OpenRigCue holds or creates, which may lie outside the plan), with
    /// `size` among its view sizes.
    pub fn ensure(&mut self, name: &str, size: usize) {
        match self.targets.iter_mut().find(|state| state.target.name == name) {
            Some(state) => state.target.add_size(size),
            None => self.targets.push(TargetState { target: MirrorTarget::sized(name, size), present: false }),
        }
    }

    /// Start a run over what earlier runs left in `dir`: every mirror of `names` (every section any listener
    /// reads, also those outside this run's plan: a run that was killed may have mirrored another game's) is
    /// marked absent. The sections OpenRigCue's listeners hold are created again from the content OpenRigCue
    /// kept, and mirrored as soon as they are held.
    pub fn prepare(&mut self, dir: &mut MirrorDir, names: &[&str]) {
        for &name in names {
            log_failure("clear stale mirror", name, dir.withdraw(name));
        }
    }

    /// One mirroring pass.
    pub fn tick(&mut self, reader: &mut impl SectionReader, dir: &mut MirrorDir) {
        for index in 0..self.targets.len() {
            self.copy(index, reader, dir);
        }
    }

    /// Copy `name` now (after a hold, or after its data-ready event was signalled).
    pub fn refresh(&mut self, name: &str, reader: &mut impl SectionReader, dir: &mut MirrorDir) {
        if let Some(index) = self.targets.iter().position(|state| state.target.name == name) {
            self.copy(index, reader, dir);
        }
    }

    /// Whether `name` was found by its last copy.
    pub fn is_present(&self, name: &str) -> bool {
        self.targets.iter().any(|state| state.target.name == name && state.present)
    }

    fn copy(&mut self, index: usize, reader: &mut impl SectionReader, dir: &mut MirrorDir) {
        let state = &mut self.targets[index];
        let name = state.target.name.as_str();
        if reader.read(&state.target, &mut self.buf) {
            if !state.present {
                tracing::debug!(section = name, bytes = self.buf.len(), "section found, mirroring");
            }
            state.present = true;
            log_failure("write mirror", name, dir.publish(name, &self.buf));
        } else if state.present && !reader.is_held(name) {
            state.present = false;
            tracing::debug!(section = name, "section gone, marking its mirror absent");
            log_failure("withdraw mirror", name, dir.withdraw(name));
        }
    }

    /// End the run: the sections the prefix had disappear with it, so their mirrors are marked absent. The
    /// mirrors of sections OpenRigCue holds keep their last copy, which OpenRigCue takes as the content of its
    /// object once the control connection ends.
    pub fn finish(&mut self, reader: &impl SectionReader, dir: &mut MirrorDir) {
        for state in self.targets.iter_mut().filter(|s| s.present) {
            if reader.is_held(&state.target.name) {
                continue;
            }
            state.present = false;
            log_failure("withdraw mirror", &state.target.name, dir.withdraw(&state.target.name));
        }
    }
}

fn log_failure(action: &str, section: &str, result: io::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(section, %error, "{action} failed");
    }
}
