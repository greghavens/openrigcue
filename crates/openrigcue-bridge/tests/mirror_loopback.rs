//! Loopback of the mirror format: what the bridge writes into /dev/shm/openrigcue is what
//! `openrigcue_sources::shared_memory::mapping::MappedView` reads. Each test mirrors into a directory of its own
//! under the system temporary directory, never into the real /dev/shm/openrigcue.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use openrigcue_bridge::event::{EventRelay, EventState, EventWait, EVENT_FILE_LEN};
use openrigcue_bridge::mirror::{Mirror, MirrorDir, SectionReader};
use openrigcue_bridge::plan::MirrorTarget;
use openrigcue_sources::shared_memory::mapping::{self, MappedView};

/// One fake section whose content the test changes between ticks, possibly held for OpenRigCue.
struct OneSection {
    bytes: Option<Vec<u8>>,
    held: bool,
}

impl SectionReader for OneSection {
    fn read(&mut self, _target: &MirrorTarget, buf: &mut Vec<u8>) -> bool {
        match &self.bytes {
            Some(bytes) => {
                buf.clone_from(bytes);
                true
            }
            None => false,
        }
    }

    fn is_held(&self, _name: &str) -> bool {
        self.held
    }
}

fn unique(tag: &str) -> &'static str {
    Box::leak(format!("Local\\openrigcue_bridge_{tag}_{}", std::process::id()).into_boxed_str())
}

/// The mirror directory of one test (standing in for /dev/shm/openrigcue), removed when dropped.
struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> TestDir {
        let dir = std::env::temp_dir().join(format!("openrigcue-bridge-loopback-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// Whether the mirror of `name` says the section is absent (missing or length 0: a listener's open fails).
    fn absent(&self, name: &str) -> bool {
        std::fs::metadata(mapping::mirror_path_in(self.path(), name)).map_or(true, |m| m.len() == 0)
    }

    fn open(&self, name: &str, size: usize) -> std::io::Result<MappedView> {
        MappedView::open_in(self.path(), name, size)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The Warplanes structure: six little-endian floats, 24 bytes.
fn ww1_frame(values: [f32; 6]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// A section nothing holds (opened afresh on every
/// poll) mirrored by the bridge reads back byte for byte. A reader that keeps its view sees each new copy; once the game
/// has gone the mirror is absent (length 0: the view's read fails with `NotFound`), and
/// when the game is back the same view sees the new frames.
#[test]
fn per_poll_section_reads_back_disappears_and_returns() {
    let name = unique("per_poll");
    let tmp = TestDir::new("per_poll");
    let target = MirrorTarget::sized(name, 24);
    let mut dir = MirrorDir::new(tmp.path());
    let mut mirror = Mirror::new(vec![target]);
    assert!(tmp.absent(name));

    let first = ww1_frame([1.5, -2.0, 3.25, 0.0, 9.0, -0.5]);
    let mut section = OneSection { bytes: Some(first.clone()), held: false };
    mirror.tick(&mut section, &mut dir);
    assert!(!tmp.absent(name));

    let mut view = tmp.open(name, 24).expect("mirror exists");
    assert_eq!(view.read().unwrap(), &first[..]);

    let second: Vec<u8> = (0..24).collect();
    section.bytes = Some(second.clone());
    mirror.tick(&mut section, &mut dir);
    assert_eq!(view.read().unwrap(), &second[..]);

    // A reader asking for more than the section holds gets the rest as zeros.
    let mut wide = tmp.open(name, 32).unwrap();
    assert_eq!(&wide.read().unwrap()[24..], &[0; 8]);

    // The game exits.
    section.bytes = None;
    mirror.tick(&mut section, &mut dir);
    assert!(tmp.absent(name));
    assert_eq!(view.read().unwrap_err().kind(), std::io::ErrorKind::NotFound);

    // The game restarts within the same bridge run.
    let third = ww1_frame([7.0; 6]);
    section.bytes = Some(third.clone());
    mirror.tick(&mut section, &mut dir);
    assert_eq!(view.read().unwrap(), &third[..]);
    mirror.finish(&section, &mut dir);
    assert!(tmp.absent(name));
    assert_eq!(view.read().unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

/// The iRacing event file reads back through MappedView and decodes to the bridge's state.
#[test]
fn event_file_reads_back_through_mapped_view() {
    let tmp = TestDir::new("irsdk_event");
    let event = unique("irsdk_event");
    let mut dir = MirrorDir::new(tmp.path());
    let mut relay = EventRelay::start(event, &mut dir);
    relay.observe(EventWait::Signalled, &mut dir);
    relay.observe(EventWait::Signalled, &mut dir);

    let mut view = tmp.open(event, EVENT_FILE_LEN).expect("event file exists");
    assert_eq!(EventState::decode(view.read().unwrap()), Some(EventState { open: true, signals: 2 }));
}
