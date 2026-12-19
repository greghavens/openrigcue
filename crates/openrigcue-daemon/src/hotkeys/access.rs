//! Which input devices are keyboards, for the keyboard reader.
//!
//! Devices are listed from `/dev/input/event*` and classified from sysfs (`/sys/class/input/<node>/device/name`,
//! `capabilities/key`, `capabilities/abs`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// `KEY_ESC` … `KEY_MAX` of the keyboard part of the key space (below `BTN_MISC`, 0x100).
const KEYBOARD_KEYS: std::ops::Range<u16> = 1..0x100;
/// `KEY_Q`, `KEY_A`, `KEY_Z`: a device with letter keys is a keyboard.
const LETTER_KEYS: [u16; 3] = [16, 30, 44];
/// Codes that mark mice, touchpads and pens (`BTN_LEFT`, `BTN_TOOL_PEN`, `BTN_TOUCH`).
const POINTER_KEYS: [u16; 3] = [0x110, 0x140, 0x14a];

/// What a device is, for the hotkeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// Letter keys: read for keyboard hotkeys.
    Keyboard,
    /// Other keys of the keyboard space (media keys, macro pads, power buttons): read for keyboard hotkeys.
    Keys,
    /// A joystick, gamepad, wheel or button box: its buttons are controller hotkeys.
    Controller,
    /// Anything else (mice, touchpads, switches): not used.
    Other,
}

impl DeviceKind {
    /// Whether the keyboard reader opens devices of this kind.
    pub fn has_keyboard_keys(self) -> bool {
        matches!(self, DeviceKind::Keyboard | DeviceKind::Keys)
    }
}

/// The joystick reader's controller test.
fn is_controller(keys: &BTreeSet<u16>, axes: &BTreeSet<u16>) -> bool {
    openrigcue_sources::api::joystick::evdev::is_controller(keys, axes)
}

/// Classifies a device by its key and absolute-axis codes.
pub fn classify(keys: &BTreeSet<u16>, axes: &BTreeSet<u16>) -> DeviceKind {
    if is_controller(keys, axes) {
        return DeviceKind::Controller;
    }
    if POINTER_KEYS.iter().any(|k| keys.contains(k)) {
        return DeviceKind::Other;
    }
    if LETTER_KEYS.iter().all(|k| keys.contains(k)) {
        DeviceKind::Keyboard
    } else if keys.range(KEYBOARD_KEYS).next().is_some() {
        DeviceKind::Keys
    } else {
        DeviceKind::Other
    }
}

/// A sysfs capability bitmap (`capabilities/key`): hexadecimal words of `BITS_PER_LONG` bits, most significant
/// word first.
pub fn parse_bitmap(text: &str) -> BTreeSet<u16> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let bits = usize::BITS as usize;
    let mut codes = BTreeSet::new();
    for (position, word) in words.iter().rev().enumerate() {
        let Ok(value) = u64::from_str_radix(word, 16) else { continue };
        for bit in 0..bits.min(64) {
            if value & (1 << bit) != 0 {
                if let Ok(code) = u16::try_from(position * bits + bit) {
                    codes.insert(code);
                }
            }
        }
    }
    codes
}

/// Where the devices and their sysfs descriptions are.
#[derive(Debug, Clone)]
pub struct InputRoots {
    pub dev: PathBuf,
    pub sys: PathBuf,
}

impl InputRoots {
    pub fn system() -> InputRoots {
        InputRoots { dev: PathBuf::from("/dev/input"), sys: PathBuf::from("/sys/class/input") }
    }
}

fn read_trimmed(path: &Path) -> String {
    std::fs::read_to_string(path).map(|t| t.trim().to_owned()).unwrap_or_default()
}

/// A device node's name and classification, from sysfs.
pub fn describe(roots: &InputRoots, node: &str) -> (String, DeviceKind) {
    let device = roots.sys.join(node).join("device");
    let keys = parse_bitmap(&read_trimmed(&device.join("capabilities/key")));
    let axes = parse_bitmap(&read_trimmed(&device.join("capabilities/abs")));
    (read_trimmed(&device.join("name")), classify(&keys, &axes))
}

/// The `event*` nodes, in number order.
pub fn event_nodes(roots: &InputRoots) -> Vec<String> {
    let mut nodes: Vec<(u32, String)> = std::fs::read_dir(&roots.dev)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let number = name.strip_prefix("event")?.parse().ok()?;
            Some((number, name))
        })
        .collect();
    nodes.sort();
    nodes.into_iter().map(|(_, name)| name).collect()
}

/// The nodes whose keys the keyboard reader reads, with their names.
pub fn keyboards(roots: &InputRoots) -> Vec<(PathBuf, String)> {
    event_nodes(roots)
        .into_iter()
        .filter_map(|node| {
            let (name, kind) = describe(roots, &node);
            kind.has_keyboard_keys().then(|| (roots.dev.join(&node), name))
        })
        .collect()
}
