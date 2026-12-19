//! SMC3 controllers as used by DOF Reality platforms.
//!
//! Port scan and identification handshake (connect), the per-frame
//! position stream with automatic Kp updates (stream and test frames), disconnect, and the UDP mirror
//! used in debug mode. A 6-motor platform (H6, P6) has two boxes; the box's own `[v6d]` answer, not the
//! port order, decides which one is box 1 (left, frame `[A][B][C][Y]`) and box 2 (right, frame `[A][B][C]`).
//!
//! The position-feedback helpers in [`diagnostics`] and [`identify_port`] are for bring-up
//! tools; the driver itself never sends `[rd<motor>]`. They are opt-in and not used by [`MotionDriver`].

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use tracing::debug;

use super::clock::Clock;
use super::driver_support::boolean_setting_error;
use super::native::{self, NativeSetting};
use super::{
    python_print, ActuatorPositions, ControllerIdentity, DatagramSocket, DriverFactory, LinkStatus, LiveSettings,
    MotionContext, MotionDriver, MotionError, MotionHost, PyFrame,
};
use crate::discovery::{scan_may_probe, PortInfo};
use crate::serial::{Link, LinkError, OpenOptions};
use num_bigint::BigInt;
use openrigcue_model::native_value::LegacyValue;

pub const BAUD_RATE: u32 = 500_000;

/// The file name in the frames an error of this driver passes.
const SMC3_FILE: &str = "backend/controllers/smc3.py";

/// The frame for `function` and `line` in this driver's file.
const fn at(function: &'static str, line: u32) -> PyFrame {
    PyFrame::new(SMC3_FILE, function, line)
}

/// The error of a setting that cannot be read as a boolean at `frame`.
fn switch_error(frame: PyFrame) -> impl FnOnce(MotionError) -> MotionError {
    move |error| match error {
        MotionError::Native(detail) => boolean_setting_error(&detail, frame),
        other => other.in_frame(frame),
    }
}

/// Open `path` exclusively or shared, as [`Smc3Settings::exclusive_open`] says.
fn open_port(
    host: &mut dyn MotionHost,
    path: &str,
    options: &OpenOptions,
    exclusive: bool,
) -> Result<Box<dyn Link>, LinkError> {
    if exclusive {
        host.open_serial(path, options)
    } else {
        host.open_serial_shared(path, options)
    }
}

/// Sending sockets of the box-1 and box-2 debug mirror.
const MIRROR_SOCKETS: [DatagramSocket; 2] = [DatagramSocket("smc3-box1-mirror"), DatagramSocket("smc3-box2-mirror")];
/// The write timeout of the scanned ports.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
pub const DEFAULT_LEFT_DEBUG_PORT: u16 = 20017;
pub const DEFAULT_RIGHT_DEBUG_PORT: u16 = 20018;

/// Pause after every query and configuration write.
const COMMAND_PAUSE: Duration = Duration::from_millis(100);
/// Linux pre-connection reset: pause after the open–flush–close.
const PRE_RESET_PAUSE: Duration = Duration::from_millis(1500);
/// How long the `[ver]` probe of one port lasts at most.
const PROBE_WINDOW: Duration = Duration::from_secs(10);
/// First `[ver]` is sent this long after opening (the board resets on open).
const BOOT_DELAY: Duration = Duration::from_secs(2);
const RESEND_INTERVAL: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Give up on a port that sent more than this many bytes without any `[`.
const MAX_UNFRAMED_BYTES: usize = 128;
/// Lowest `[ver]` version accepted as an SMC3.
const MIN_VERSION: i64 = 100;
const DISCONNECT_PAUSE: Duration = Duration::from_secs(1);
/// Kp written = `[MOTIONBOX] reaction_speed` + 20 (SMC3 ×100 convention).
const KP_OFFSET: i64 = 20;
/// Ki written (0.01 in the ×100 convention).
const KI_VALUE: i64 = 1;
/// Models with this many motors use two boxes.
const TWO_BOX_MOTORS: usize = 6;

/// Frame scaling of a box: its controller resolution. Positions are scaled to 10 bit
/// only when it is exactly 10; any other value sends them unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Resolution(pub i64);

impl Resolution {
    pub const TEN_BIT: Resolution = Resolution(10);
    pub const TWELVE_BIT: Resolution = Resolution(12);

    fn scales_to_ten_bit(self) -> bool {
        self == Resolution::TEN_BIT
    }
}

/// Box 1 (left; motors 1–3 and the 4th channel `Y`) or box 2 (right; motors 4–6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BoxSlot {
    Left,
    Right,
}

impl BoxSlot {
    const BOTH: [BoxSlot; 2] = [BoxSlot::Left, BoxSlot::Right];

    /// Index in the motion ports and in the controller list.
    pub fn index(self) -> usize {
        match self {
            BoxSlot::Left => 0,
            BoxSlot::Right => 1,
        }
    }
}

/// Decoded `[ver]` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct VersionReply {
    /// Leading digit of a 4-digit value, else -1. It is published as the reported number of motors when the
    /// box also answers `[vmd]`.
    pub leading_digit: i64,
    /// Remaining three digits of a 4-digit value, the value itself when it has 3 digits, else -1.
    pub version: i64,
}

/// Pure encoding and decoding of SMC3 frames.
pub mod wire {
    use super::{at, BoxSlot, Resolution, VersionReply};
    use crate::motion::{native, MotionError};
    use openrigcue_model::native_value::LegacyValue;
    use tracing::debug;

    /// The frame of the two-byte big-endian packing in a single-value command.
    pub(super) const GEN_SMC3_COMMAND_TO_BYTES: crate::motion::PyFrame = at("gen_smc3_command", 83);
    /// The first packing line of the four-letter position command (`A`, `B`, `C`, `Y`) and of
    /// the three-letter one (`A`, `B`, `C`).
    const GEN_ABCY_FIRST_LINE: u32 = 113;
    const GEN_ABC_FIRST_LINE: u32 = 94;

    /// The overflow error of packing a value outside 0..=65535 into two unsigned bytes.
    pub(super) fn overflow(negative: bool) -> MotionError {
        MotionError::Native(
            if negative {
                "OverflowError: can't convert negative int to unsigned"
            } else {
                "OverflowError: int too big to convert"
            }
            .into(),
        )
    }

    /// Reply positions whose low byte the update test compares (1st, 2nd and 3rd frame).
    const GAIN_POSITIONS: [usize; 3] = [3, 8, 13];
    /// Low byte of the 4th reply frame (`p` / `i` channel), which the connect compares on its own.
    const FOURTH_GAIN_POSITION: usize = 18;

    /// `[<letter> hi lo]`; the value must fit 16 bits.
    pub fn frame(letter: u8, value: i64) -> Result<[u8; 5], MotionError> {
        let value16 = u16::try_from(value).map_err(|_| overflow(value < 0))?;
        let [hi, lo] = value16.to_be_bytes();
        Ok([b'[', letter, hi, lo, b']'])
    }

    /// The same value for every letter; a value
    /// that does not fit is an error in the loop.
    pub fn repeated(letters: &[u8], value: i64) -> Result<Vec<u8>, MotionError> {
        let mut out = Vec::with_capacity(letters.len() * 5);
        for &letter in letters {
            out.extend_from_slice(&frame(letter, value).map_err(|e| e.in_frame(GEN_SMC3_COMMAND_TO_BYTES))?);
        }
        Ok(out)
    }

    /// Position frames for `letters[i]` with `values[i]`, scaled to 10 bit for a 10-bit box:
    /// one packing line per
    /// letter, which is the frame of a value that does not fit.
    pub fn positions(letters: &[u8], values: &[i64], resolution: Resolution) -> Result<Vec<u8>, MotionError> {
        let (function, first_line) = if letters.contains(&b'Y') {
            ("gen_abcy_command", GEN_ABCY_FIRST_LINE)
        } else {
            ("gen_abc_command", GEN_ABC_FIRST_LINE)
        };
        let mut out = Vec::with_capacity(letters.len() * 5);
        for ((&letter, &value), line) in letters.iter().zip(values).zip(first_line..) {
            let sent = if resolution.scales_to_ten_bit() { to_ten_bit(value) } else { value };
            out.extend_from_slice(&frame(letter, sent).map_err(|e| e.in_frame(at(function, line)))?);
        }
        Ok(out)
    }

    /// The first line of the rescale from 0..4095 to 0..1023 in the four-letter position command
    /// and in the three-letter one, for a 10-bit box.
    const GEN_ABCY_FIRST_SCALE_LINE: u32 = 106;
    const GEN_ABC_FIRST_SCALE_LINE: u32 = 90;

    /// `[<letter> hi lo]` of a dynamic value, packed as two big-endian bytes.
    pub fn frame_native(letter: u8, value: &LegacyValue) -> Result<[u8; 5], MotionError> {
        let bytes = native::to_bytes(value, 2, true)?;
        Ok([b'[', letter, bytes[0], bytes[1], b']'])
    }

    /// The same dynamic value for every letter.
    pub fn repeated_native(letters: &[u8], value: &LegacyValue) -> Result<Vec<u8>, MotionError> {
        let mut out = Vec::with_capacity(letters.len() * 5);
        for &letter in letters {
            out.extend_from_slice(&frame_native(letter, value).map_err(|e| e.in_frame(GEN_SMC3_COMMAND_TO_BYTES))?);
        }
        Ok(out)
    }

    /// The position commands on dynamic values: for a 10-bit box every value is first rescaled
    /// (one line per value, all of them before any packing), then each is packed into
    /// two big-endian bytes on a line of its own.
    pub fn positions_native(
        letters: &[u8],
        values: &[LegacyValue],
        resolution: Resolution,
    ) -> Result<Vec<u8>, MotionError> {
        let (function, scale_line, first_line) = if letters.contains(&b'Y') {
            ("gen_abcy_command", GEN_ABCY_FIRST_SCALE_LINE, GEN_ABCY_FIRST_LINE)
        } else {
            ("gen_abc_command", GEN_ABC_FIRST_SCALE_LINE, GEN_ABC_FIRST_LINE)
        };
        let mut sent = values.to_vec();
        if resolution.scales_to_ten_bit() {
            for (value, line) in sent.iter_mut().zip(scale_line..) {
                *value = to_ten_bit_native(value).map_err(|e| e.in_frame(at(function, line)))?;
            }
        }
        let mut out = Vec::with_capacity(letters.len() * 5);
        for ((&letter, value), line) in letters.iter().zip(&sent).zip(first_line..) {
            out.extend_from_slice(&frame_native(letter, value).map_err(|e| e.in_frame(at(function, line)))?);
        }
        Ok(out)
    }

    /// A dynamic value rescaled from 0..4095 to 0..1023, truncated.
    pub fn to_ten_bit_native(value: &LegacyValue) -> Result<LegacyValue, MotionError> {
        let mapped = native::map([value, &native::int(0), &native::int(4095), &native::int(0), &native::int(1023)])?;
        native::trunc_float(mapped)
    }

    /// The linear rescale from 0..4095 clamped to 0..=1023, truncated: the scaling step of the position commands.
    pub fn to_ten_bit(value: i64) -> i64 {
        let (in_min, in_max, out_min, out_max) = (0.0, 4095.0, 0.0, 1023.0);
        let mapped = (value as f64 - in_min) * (out_max - out_min) / (in_max - in_min) + out_min;
        mapped.clamp(out_min, out_max) as i64
    }

    /// First `[..]` frame in `data` whose command byte is `command` (any frame for `None`). For `v` a trailing
    /// `4]` (12-bit DOF Reality firmware) belongs to the frame.
    pub fn find_reply(data: &[u8], command: Option<u8>) -> Option<&[u8]> {
        let mut start = 0;
        loop {
            let open = start + data.get(start..)?.iter().position(|&b| b == b'[')?;
            let close = open + 1 + data[open + 1..].iter().position(|&b| b == b']')?;
            let mut end = close + 1;
            if command == Some(b'v') && data.get(end..end + 2) == Some(b"4]") {
                end += 2;
            }
            let frame = &data[open..end];
            if command.is_none_or(|c| frame.get(1) == Some(&c)) {
                return Some(frame);
            }
            start = end;
        }
    }

    /// Decodes a `[ver]` reply: the bytes after the command byte
    /// are a big-endian number read as a decimal string.
    pub fn decode_version(frame: &[u8]) -> VersionReply {
        let unknown = VersionReply { leading_digit: -1, version: -1 };
        let inner = frame.get(1..).unwrap_or_default();
        let inner = match inner.strip_suffix(b"]4]") {
            Some(stripped) => stripped,
            None => &inner[..inner.len().saturating_sub(1)],
        };
        let value = inner.get(1..).unwrap_or_default();
        let significant: &[u8] = match value.iter().position(|&b| b != 0) {
            Some(first) => &value[first..],
            None => &[],
        };
        // Three or more significant bytes are ≥ 65536, i.e. at least 5 decimal digits.
        let number = match significant {
            [] => 0,
            [lo] => u16::from(*lo),
            [hi, lo] => u16::from_be_bytes([*hi, *lo]),
            _ => return unknown,
        };
        let digits = number.to_string();
        let parse = |s: &str| s.parse::<i64>().expect("decimal digits");
        match digits.len() {
            4 => VersionReply { leading_digit: parse(&digits[..1]), version: parse(&digits[1..]) },
            3 => VersionReply { leading_digit: -1, version: i64::from(number) },
            _ => unknown,
        }
    }

    /// 12 when the `[ver]` frame ends with the `]4]` marker, else 10.
    pub fn reply_resolution(frame: &[u8]) -> Resolution {
        if frame.ends_with(b"]4]") {
            Resolution::TWELVE_BIT
        } else {
            Resolution::TEN_BIT
        }
    }

    /// The part of `output` after its last `\n`.
    pub fn last_line(output: &[u8]) -> &[u8] {
        output.rsplit(|&b| b == b'\n').next().unwrap_or(output)
    }

    /// Model code from a `[vmd]` reply: the second-to-last byte of a last line starting with `[vm`.
    pub fn model_reply(output: &[u8]) -> Option<i64> {
        let line = last_line(output);
        line.starts_with(b"[vm").then(|| i64::from(line[line.len() - 2]))
    }

    /// Box from a `[v6d]` reply: last line exactly `[v\0'1']` (box 1) or `[v\0'2']` (box 2).
    pub fn box_reply(output: &[u8]) -> Option<BoxSlot> {
        match last_line(output) {
            b"[v\x001]" => Some(BoxSlot::Left),
            b"[v\x002]" => Some(BoxSlot::Right),
            _ => None,
        }
    }

    /// Whether a `[rd..]` gain reply must be rewritten: [`first_three_differ`], or the reply holds a 4th frame
    /// whose low byte differs from `expected`. The connect uses it for kp and ki of both boxes.
    pub fn gains_need_update(reply: &[u8], expected: i64, label: &str) -> bool {
        gains_need_update_wide(reply, &num_bigint::BigInt::from(expected), label)
    }

    pub(super) fn gains_need_update_wide(reply: &[u8], expected: &num_bigint::BigInt, label: &str) -> bool {
        first_three_differ_wide(reply, expected, label)
            || reply.get(FOURTH_GAIN_POSITION).is_some_and(|&low| num_bigint::BigInt::from(low) != *expected)
    }

    /// Whether the low byte of one of the first three frames of a `[rd..]` reply differs from `expected`. A reply
    /// too short to hold all three is "unknown" and does not ask for an update.
    pub fn first_three_differ(reply: &[u8], expected: i64, label: &str) -> bool {
        first_three_differ_wide(reply, &num_bigint::BigInt::from(expected), label)
    }

    fn first_three_differ_wide(reply: &[u8], expected: &num_bigint::BigInt, label: &str) -> bool {
        let missing: Vec<usize> = GAIN_POSITIONS.into_iter().filter(|&p| reply.len() <= p).collect();
        if !missing.is_empty() {
            debug!(
                "SMC3 {label} response too short, skipping parameter update | len={} | missing_positions={missing:?} | output={reply:02x?}",
                reply.len()
            );
            return false;
        }
        GAIN_POSITIONS.into_iter().any(|p| num_bigint::BigInt::from(reply[p]) != *expected)
    }
}

/// SMC3 / DOF Reality settings, re-read on every call.
#[derive(Debug, Clone, PartialEq)]
pub struct Smc3Settings {
    /// Where the settings are read live (the refreshed raw values are the fallback).
    pub runtime: super::driver_support::RuntimeReader,
    /// The values taken at start. An invalid port is still an integer; the error of sending to it is handled later.
    pub native_startup: Option<Result<NativeSmc3Startup, String>>,
    pub native_switches: Option<NativeSmc3Switches>,
    /// The raw `MOTIONBOX.reaction_speed` (converted to an integer where it is used).
    pub native_reaction_speed: Option<NativeSetting>,
    /// `[MOTIONBOX] enable_debug`: fake connection, frames go to the UDP mirror only.
    pub enable_debug: bool,
    /// `[MOTIONBOX] reaction_speed`.
    pub reaction_speed: i64,
    /// `[DOF REALITY] update_kp` ("Auto Set KI and KP").
    pub update_kp: bool,
    /// `[DOF REALITY] left_controller_com_port`; with `right_controller_com_port`, skips the scan when set.
    pub left_controller_com_port: String,
    pub right_controller_com_port: String,
    /// `[DOF REALITY] left_controller_resolution`, as written in the config (parsed as an integer, 10 when
    /// that fails).
    pub left_controller_resolution: String,
    pub right_controller_resolution: String,
    /// `[DOF REALITY] left_debug_port`; read once, when the driver is created.
    pub left_debug_port: u16,
    pub right_debug_port: u16,
    /// Whether the pre-connection reset (open, flush, close,
    /// 1.5 s) runs before every probe. Off by default.
    pub pre_connection_reset: bool,
    /// Whether ports open exclusively (the default); without the lock
    /// a port a live object holds opens again.
    pub exclusive_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSmc3Startup {
    pub debug_ports: [Option<u16>; 2],
    pub previous_kp: BigInt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSmc3Switches {
    pub enable_debug: Result<bool, String>,
    pub update_kp: Result<bool, String>,
}

impl Smc3Settings {
    /// The reaction speed setting as an integer plus 20, at any width.
    fn kp(&self) -> Result<BigInt, MotionError> {
        let reaction = match &self.native_reaction_speed {
            Some(native) => native::to_bigint(
                &self.runtime.value("MOTIONBOX", "reaction_speed", native).map_err(MotionError::Native)?,
            )?,
            None => BigInt::from(self.reaction_speed),
        };
        Ok(reaction + KP_OFFSET)
    }

    fn debug_enabled(&self) -> Result<bool, MotionError> {
        self.native_switches
            .as_ref()
            .map_or(Ok(self.enable_debug), |native| {
                self.runtime.switch("MOTIONBOX", "enable_debug", &native.enable_debug)
            })
            .map_err(MotionError::Native)
    }

    fn gains_enabled(&self) -> Result<bool, MotionError> {
        self.native_switches
            .as_ref()
            .map_or(Ok(self.update_kp), |native| self.runtime.switch("DOF REALITY", "update_kp", &native.update_kp))
            .map_err(MotionError::Native)
    }
}

impl Default for Smc3Settings {
    fn default() -> Self {
        Smc3Settings {
            runtime: Default::default(),
            native_startup: None,
            native_switches: None,
            native_reaction_speed: None,
            enable_debug: false,
            reaction_speed: 100,
            update_kp: true,
            left_controller_com_port: String::new(),
            right_controller_com_port: String::new(),
            left_controller_resolution: "10".into(),
            right_controller_resolution: "10".into(),
            left_debug_port: DEFAULT_LEFT_DEBUG_PORT,
            right_debug_port: DEFAULT_RIGHT_DEBUG_PORT,
            pre_connection_reset: false,
            exclusive_open: true,
        }
    }
}

/// A serial port object. Several holders can refer to the same object (a slot of the controller list and
/// the latest probe of a box); closing closes the port but the object stays referenced,
/// and the port is also closed when the last reference goes away.
struct SerialObject {
    port: String,
    /// `None` after the port was closed.
    link: Option<Box<dyn Link>>,
    /// Unparsed feedback replies (diagnostics only).
    inbox: Vec<u8>,
}

impl SerialObject {
    /// Any I/O on a closed port is the port-not-open error.
    fn link(&mut self) -> Result<&mut (dyn Link + 'static), LinkError> {
        self.link.as_deref_mut().ok_or_else(|| {
            LinkError::Io(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "Attempting to use a port that is not open",
            ))
        })
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), LinkError> {
        self.link()?.write_all(bytes)
    }

    /// Write, wait [`COMMAND_PAUSE`], return what arrived.
    fn query(&mut self, command: &[u8], clock: &mut dyn Clock) -> Result<Vec<u8>, LinkError> {
        self.write(command)?;
        clock.sleep(COMMAND_PAUSE);
        self.link()?.read_available()
    }

    /// Write, then wait [`COMMAND_PAUSE`].
    fn configure(&mut self, bytes: &[u8], clock: &mut dyn Clock) -> Result<(), LinkError> {
        self.write(bytes)?;
        clock.sleep(COMMAND_PAUSE);
        Ok(())
    }

    fn close(&mut self) {
        self.link = None;
    }

    fn is_open(&self) -> bool {
        self.link.is_some()
    }
}

/// A shared reference to a [`SerialObject`].
#[derive(Clone)]
struct Handle(Arc<Mutex<SerialObject>>);

impl Handle {
    fn new(port: &str, link: Box<dyn Link>) -> Self {
        Handle(Arc::new(Mutex::new(SerialObject { port: port.to_string(), link: Some(link), inbox: Vec::new() })))
    }

    fn get(&self) -> MutexGuard<'_, SerialObject> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn port(&self) -> String {
        self.get().port.clone()
    }
}

/// Which probe a decoded `[ver]` reply came from: the scan's first box or the second-box search. Each
/// updates its own frame resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeRole {
    First,
    Second,
}

impl ProbeRole {
    fn frame_index(self) -> usize {
        match self {
            ProbeRole::First => 0,
            ProbeRole::Second => 1,
        }
    }

    /// The holder the probe stores its object in (the latest first-box or second-box probe).
    fn global_name(self) -> &'static str {
        match self {
            ProbeRole::First => "first_controller",
            ProbeRole::Second => "second_controller",
        }
    }

    /// The word the second box's open-failure lines insert (`'SMC3 secondary open failed on ...'`).
    fn open_label(self) -> &'static str {
        match self {
            ProbeRole::First => "",
            ProbeRole::Second => "secondary ",
        }
    }
}

/// Outcome of the `[ver]` probe of one port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Accepted(VersionReply),
    /// Decoded version -1: "a smc3, but not the DOF Reality".
    NotDofReality,
    /// No usable reply, a version below 100, or an I/O error: "not the smc3".
    NotSmc3,
}

impl Verdict {
    fn of(reply: VersionReply) -> Verdict {
        if reply.version >= MIN_VERSION {
            Verdict::Accepted(reply)
        } else if reply.version == -1 {
            Verdict::NotDofReality
        } else {
            Verdict::NotSmc3
        }
    }
}

/// Read replies until a `[v..]` frame arrives, sending `[ver]` 1 s after opening and every 2 s after that
/// (flushing input first), for at most 10 s; give up early on more than 128 bytes without `[`.
/// The first box's loop logs each step with its time since
/// the open (`[smc3_ver] T+<seconds>`, two decimals); the second box's loop logs
/// nothing.
fn read_version_reply(
    link: &mut dyn Link,
    clock: &mut dyn Clock,
    role: ProbeRole,
) -> Result<Option<Vec<u8>>, LinkError> {
    let log = role == ProbeRole::First;
    let opened = clock.now();
    let elapsed = |clock: &dyn Clock| py::round2((clock.now() - opened).as_secs_f64());
    let deadline = opened + PROBE_WINDOW;
    let mut output = Vec::new();
    let mut last_sent: Option<Duration> = None;
    let mut sends = 0u32;
    while clock.now() < deadline {
        let chunk = link.read_available()?;
        if !chunk.is_empty() {
            if log {
                let more = match chunk.len().checked_sub(64) {
                    Some(extra) if extra > 0 => format!(" ...(+{extra} more bytes)"),
                    _ => String::new(),
                };
                debug!("[smc3_ver] T+{} rx: {}{more}", elapsed(clock), py::hex(&chunk[..chunk.len().min(64)]));
            }
            output.extend_from_slice(&chunk);
            if let Some(frame) = wire::find_reply(&output, Some(b'v')) {
                if log {
                    debug!("[smc3_ver] T+{} frame found: {}", elapsed(clock), py::hex(frame));
                }
                break;
            }
            if !output.contains(&b'[') && output.len() > MAX_UNFRAMED_BYTES {
                if log {
                    debug!(
                        "[smc3_ver] T+{} received {} bytes with no '[' framing, not an SMC3, abandoning port",
                        elapsed(clock),
                        output.len()
                    );
                }
                break;
            }
        }
        let now = clock.now();
        if last_sent.is_none_or(|t| now - t >= RESEND_INTERVAL) && now - opened >= BOOT_DELAY {
            link.clear_input()?;
            output.clear();
            link.write_all(b"[ver]")?;
            sends += 1;
            last_sent = Some(clock.now());
            if log {
                debug!("[smc3_ver] T+{} sent [ver] #{sends}", elapsed(clock));
            }
        }
        clock.sleep(POLL_INTERVAL);
    }
    if log {
        debug!("[smc3_ver] loop done T+{} ver_sends={sends} output={}", elapsed(clock), py::bytes_repr(&output));
    }
    Ok(wire::find_reply(&output, Some(b'v')).map(<[u8]>::to_vec))
}

/// Resolution of a manually configured port: the raw setting as an integer; any failure
/// of the lookup or the conversion is 10; an
/// integer beyond `i64` keeps its sign at the `i64` limit, which compares unequal to 10 as the integer does.
fn native_configured_resolution(setting: &Result<LegacyValue, String>) -> Resolution {
    let Ok(value) = setting else { return Resolution(10) };
    match value.py_integer() {
        Ok(integer) => Resolution(
            native::as_i64(&native::big(integer.clone())).unwrap_or(if integer.sign() == num_bigint::Sign::Minus {
                i64::MIN
            } else {
                i64::MAX
            }),
        ),
        Err(_) => Resolution(10),
    }
}

/// The DOF Reality / SMC3 driver: up to two boxes.
///
/// The controller list (box 1 / box 2) and the two latest-probe holders
/// refer to shared serial objects. A new connect keeps the objects of
/// an earlier connection; reopening a port that one of them still holds fails
/// because ports are opened exclusively, and the error paths then close
/// the object they name.
pub struct Smc3Driver {
    settings: LiveSettings<Smc3Settings>,
    /// UDP mirror targets of the box-1 and box-2 frames.
    debug_targets: [Option<SocketAddr>; 2],
    /// The controller list: index 0 = box 1, 1 = box 2.
    controller: [Option<Handle>; 2],
    /// The object of the latest first-box probe.
    first_controller: Option<Handle>,
    /// The object of the latest second-box probe.
    second_controller: Option<Handle>,
    /// Scaling of the box-1 and box-2 frames.
    frame_resolution: [Resolution; 2],
    /// Kp of the previous frame.
    previous_kp: BigInt,
    identity: ControllerIdentity,
    actuators_position: Option<ActuatorPositions>,
}

impl Smc3Driver {
    /// Create the driver; the debug ports and the starting Kp come from the current settings.
    pub fn new(settings: LiveSettings<Smc3Settings>) -> Self {
        let initial = settings.get();
        Self::starting_from(settings, &initial)
    }

    /// Registry factory. The debug ports and the starting Kp are taken now, at registration;
    /// the driver itself is created on first use.
    pub fn factory(settings: LiveSettings<Smc3Settings>) -> DriverFactory {
        let at_start = settings.get();
        Box::new(move || Box::new(Smc3Driver::starting_from(settings.clone(), &at_start)))
    }

    /// The driver's starting state: the two debug targets, the starting Kp,
    /// an empty controller list and resolutions of 10.
    fn starting_from(settings: LiveSettings<Smc3Settings>, initial: &Smc3Settings) -> Self {
        let debug_target = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let startup = initial.native_startup.as_ref().and_then(|startup| startup.as_ref().ok());
        Smc3Driver {
            debug_targets: startup.map_or_else(
                || [Some(debug_target(initial.left_debug_port)), Some(debug_target(initial.right_debug_port))],
                |startup| startup.debug_ports.map(|port| port.map(debug_target)),
            ),
            settings,
            controller: [None, None],
            first_controller: None,
            second_controller: None,
            frame_resolution: [Resolution::TEN_BIT; 2],
            previous_kp: startup
                .map_or_else(|| BigInt::from(initial.reaction_speed) + KP_OFFSET, |s| s.previous_kp.clone()),
            identity: ControllerIdentity::default(),
            actuators_position: None,
        }
    }

    /// Port of the object in slot `slot` of the controller list (open or closed), if any.
    pub fn port(&self, slot: BoxSlot) -> Option<String> {
        self.controller[slot.index()].as_ref().map(Handle::port)
    }

    /// Whether slot `slot` of the controller list holds an object whose port is open.
    pub fn is_open(&self, slot: BoxSlot) -> bool {
        self.controller[slot.index()].as_ref().is_some_and(|h| h.get().is_open())
    }

    /// Frame scaling currently used for the box-1 and box-2 frames.
    pub fn frame_resolution(&self) -> [Resolution; 2] {
        self.frame_resolution
    }

    /// The debug-mode branch of a connect.
    fn connect_debug(ctx: &mut MotionContext<'_>) {
        ctx.link.status = LinkStatus::Connected;
        ctx.link.ports.insert(0, "COMX".into());
        if ctx.model.motors > 3 {
            ctx.link.ports.insert(1, "COMY".into());
        }
    }

    /// Open the configured ports without probing. Returns `false` when no port is configured.
    /// Each port is opened at 500000 baud into its slot of the controller list; when that fails,
    /// the slot's motion port entry is removed, the slot's object (of an earlier connection, if any) is closed
    /// (errors ignored) and the connect ends. Afterwards every filled slot reports the configured port.
    fn open_configured_ports(&mut self, ctx: &mut MotionContext<'_>) -> Result<bool, MotionError> {
        let live = &self.settings;
        // Each access reads the `DOF REALITY` setting as it is now (the live tree when installed).
        let raw_port = |slot: BoxSlot| -> Result<LegacyValue, MotionError> {
            live.read(|s| {
                let (key, typed) = match slot {
                    BoxSlot::Left => ("left_controller_com_port", &s.left_controller_com_port),
                    BoxSlot::Right => ("right_controller_com_port", &s.right_controller_com_port),
                };
                s.runtime.value("DOF REALITY", key, &Ok(LegacyValue::Str(typed.clone()))).map_err(MotionError::Native)
            })
        };
        let is_set =
            |slot: BoxSlot| -> Result<bool, MotionError> { Ok(!native::eq(&raw_port(slot)?, &LegacyValue::from(""))?) };
        let port_of = |slot: BoxSlot| -> Result<String, MotionError> {
            let raw = raw_port(slot)?;
            Ok(raw.python_string().and_then(|text| text.scalar_string()).unwrap_or_else(|| native::str_of(&raw)))
        };
        let resolution_of = |slot: BoxSlot| {
            live.read(|s| {
                let (key, typed) = match slot {
                    BoxSlot::Left => ("left_controller_resolution", &s.left_controller_resolution),
                    BoxSlot::Right => ("right_controller_resolution", &s.right_controller_resolution),
                };
                native_configured_resolution(&s.runtime.value("DOF REALITY", key, &Ok(LegacyValue::Str(typed.clone()))))
            })
        };
        // Either port may be set (the right one is only read when the left one is empty).
        if !is_set(BoxSlot::Left)? && !is_set(BoxSlot::Right)? {
            return Ok(false);
        }
        let options = OpenOptions { baud_rate: BAUD_RATE, write_timeout: None };
        for slot in BoxSlot::BOTH {
            // The test whether the port is set is not handled; the open is: the port setting is read again
            // for the open at 500000 baud, and the resolution setting becomes 10 when it is not an integer.
            // A failed port read in the open takes the same path as a failed open, for both boxes.
            if !is_set(slot)? {
                continue;
            }
            let opened = port_of(slot).and_then(|port| {
                let exclusive = live.read(|s| s.exclusive_open);
                open_port(ctx.host, &port, &options, exclusive).map(|link| (port, link)).map_err(MotionError::from)
            });
            match opened {
                Ok((port, link)) => {
                    self.controller[slot.index()] = Some(Handle::new(&port, link));
                    self.frame_resolution[slot.index()] = resolution_of(slot);
                }
                Err(handled) => {
                    // The handling reads the port again for its message; an error there occurs while the first one
                    // is being handled.
                    let port = port_of(slot).map_err(|e| e.while_handling(handled))?;
                    debug!("Cannot open connection on the {port} port");
                    ctx.link.ports.remove(&slot.index());
                    if let Some(held) = &self.controller[slot.index()] {
                        held.get().close();
                    }
                    return Ok(true);
                }
            }
        }
        // Connected when any slot holds an object.
        if self.controller.iter().any(Option::is_some) {
            ctx.link.status = LinkStatus::Connected;
            for slot in BoxSlot::BOTH {
                if self.controller[slot.index()].is_some() {
                    ctx.link.ports.insert(slot.index(), port_of(slot)?);
                }
            }
        }
        Ok(true)
    }

    /// Scan every port for the box(es).
    fn scan(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let ports = ctx.host.serial_ports_checked()?;
        log_scan_start(&ports, ctx);
        for port in &ports {
            if !may_probe(&port.path, ctx.host) {
                continue;
            }
            let Some(first) = self.open_for_probe(port, ProbeRole::First, ctx.host) else {
                continue;
            };
            match self.probe(&first, ProbeRole::First, ctx.host) {
                Verdict::Accepted(reply) => {
                    if self.adopt_first_box(first, reply, ctx)? {
                        return Ok(());
                    }
                }
                verdict => {
                    log_rejection(verdict, ProbeRole::First);
                    first.get().close();
                }
            }
        }
        ctx.link.status = LinkStatus::NotConnectedAfterWriteError;
        Ok(())
    }

    /// Pre-connection reset (when enabled), then open `port` for probing and store it as
    /// the latest probe of its box. When the open fails, the object that holder still names (the
    /// previous probe's) is closed (the second box logs neither the
    /// port nor the open).
    fn open_for_probe(&mut self, port: &PortInfo, role: ProbeRole, host: &mut dyn MotionHost) -> Option<Handle> {
        let path = port.path.as_str();
        let (desc, hwid) = port_desc_hwid(port, host);
        if self.settings.read(|s| s.pre_connection_reset) {
            pre_reset(path, role, &self.settings, host);
        }
        if role == ProbeRole::First {
            debug!("trying to connect to: {path}");
            debug!("{path} {desc} {hwid}");
        }
        let options = OpenOptions { baud_rate: BAUD_RATE, write_timeout: Some(WRITE_TIMEOUT) };
        let exclusive = self.settings.read(|s| s.exclusive_open);
        let global = match role {
            ProbeRole::First => &mut self.first_controller,
            ProbeRole::Second => &mut self.second_controller,
        };
        match open_port(host, path, &options, exclusive) {
            Ok(link) => {
                if role == ProbeRole::First {
                    debug!("[smc3_ver] port opened: {path}");
                }
                let handle = Handle::new(path, link);
                *global = Some(handle.clone());
                Some(handle)
            }
            Err(e) => {
                let (repr, _, errno) = open_exception(path, &e);
                debug!(
                    "SMC3 {}open failed on {path} | desc={desc} | hwid={hwid} | error={repr} | errno={} | winerror=None",
                    role.open_label(),
                    or_none(errno)
                );
                match global {
                    Some(previous) => previous.get().close(),
                    None => debug!(
                        "SMC3 {}close after open failure failed on {path} | error=NameError(\"name '{}' is not defined\")",
                        role.open_label(),
                        role.global_name()
                    ),
                }
                None
            }
        }
    }

    /// `[ver]` probe; a decoded reply also sets the frame resolution of `role`. A failed probe closes the
    /// object (for the second box nothing is logged).
    fn probe(&mut self, open: &Handle, role: ProbeRole, host: &mut dyn MotionHost) -> Verdict {
        let mut object = open.get();
        let reply = object.link().and_then(|link| read_version_reply(link, host.clock(), role));
        // The message of the probe's error: the decoding error when no frame arrived,
        // else the port error.
        let failure = match reply {
            Ok(Some(frame)) => {
                let resolution = wire::reply_resolution(&frame);
                self.frame_resolution[role.frame_index()] = resolution;
                let name = match role {
                    ProbeRole::First => "first_controller_resolution",
                    ProbeRole::Second => "second_controller_resolution",
                };
                debug!("{name}: {}, output[ver]: {}", resolution.0, py::bytes_repr(&frame));
                return Verdict::of(wire::decode_version(&frame));
            }
            Ok(None) => "'bool' object is not subscriptable".to_string(),
            Err(e) => exception_text(&MotionError::from(e)),
        };
        if role == ProbeRole::First {
            debug!("[smc3_ver] exception: {failure}");
        }
        object.close();
        Verdict::NotSmc3
    }

    /// Identify an accepted first box, update its gains and place it; for two-box models also find the other
    /// box. Returns whether the platform is now connected.
    fn adopt_first_box(
        &mut self,
        first: Handle,
        reply: VersionReply,
        ctx: &mut MotionContext<'_>,
    ) -> Result<bool, MotionError> {
        let port = first.port();
        self.identity.version = Some(reply.version);
        debug!("SMC3 found on {port} port");
        let model_output = first.get().query(b"[vmd]", ctx.host.clock())?;
        let Some(model_id) = wire::model_reply(&model_output) else {
            self.identity.model_id = Some(ctx.model.id);
            self.identity.reported_motors = Some(ctx.model.motors as i64);
            self.place(BoxSlot::Left, first, ctx);
            ctx.link.status = LinkStatus::Connected;
            return Ok(true);
        };
        self.identity.model_id = Some(model_id);
        self.identity.reported_motors = Some(reply.leading_digit);
        log_version_text(&mut first.get(), ctx.host.clock());
        // The `update_kp` switch as a boolean, read now.
        if self.settings.read(Smc3Settings::gains_enabled).map_err(switch_error(at("connect", 410)))? {
            update_gains(&mut first.get(), &self.settings, ProbeRole::First, ctx.host.clock())?;
        }
        if ctx.model.motors != TWO_BOX_MOTORS {
            self.place(BoxSlot::Left, first, ctx);
            ctx.link.status = LinkStatus::Connected;
            return Ok(true);
        }
        let box_output = first.get().query(b"[v6d]", ctx.host.clock())?;
        let Some(slot) = wire::box_reply(&box_output) else {
            // Neither box 1 nor box 2; the scan goes on with the next port. The object stays
            // the latest first-box probe (open) until the next first-box probe replaces it.
            return Ok(false);
        };
        self.place(slot, first, ctx);
        self.find_second_box(&port, ctx)
    }

    /// Probe the other ports for the second box of a two-box platform; a box with an unknown number does not
    /// count and the search goes on.
    fn find_second_box(&mut self, first_port: &str, ctx: &mut MotionContext<'_>) -> Result<bool, MotionError> {
        for port in ctx.host.serial_ports_checked()? {
            if !may_probe(&port.path, ctx.host) || port.path == first_port {
                continue;
            }
            let Some(second) = self.open_for_probe(&port, ProbeRole::Second, ctx.host) else {
                continue;
            };
            match self.probe(&second, ProbeRole::Second, ctx.host) {
                Verdict::Accepted(_) => {
                    let box_output = second.get().query(b"[v6d]", ctx.host.clock())?;
                    // The `update_kp` switch as a boolean, read now.
                    if self.settings.read(Smc3Settings::gains_enabled).map_err(switch_error(at("connect", 567)))? {
                        update_gains(&mut second.get(), &self.settings, ProbeRole::Second, ctx.host.clock())?;
                    }
                    let Some(slot) = wire::box_reply(&box_output) else {
                        continue;
                    };
                    self.place(slot, second, ctx);
                    ctx.link.status = LinkStatus::Connected;
                    return Ok(true);
                }
                verdict => {
                    log_rejection(verdict, ProbeRole::Second);
                    second.get().close();
                }
            }
        }
        Ok(false)
    }

    /// Stores the object in its slot of the controller list and its port in the motion ports.
    fn place(&mut self, slot: BoxSlot, open: Handle, ctx: &mut MotionContext<'_>) {
        ctx.link.ports.insert(slot.index(), open.port());
        self.controller[slot.index()] = Some(open);
    }

    /// Box-1 frame `[A m0][B m1][C m2][Y m3]` and box-2 frame `[A m3][B m4][C m5]`, built at
    /// the two frame lines `lines` of `function`, each with its box's resolution.
    /// Each frame reads its slots in order before it is built; the first one is complete (or has failed)
    /// before the second reads the list.
    fn frames(
        &self,
        motors: &LegacyValue,
        function: &'static str,
        lines: [u32; 2],
    ) -> Result<[Vec<u8>; 2], MotionError> {
        let build = |letters: &[u8], range: std::ops::Range<usize>, resolution, line| {
            let frame = at(function, line);
            let values = range.map(|index| native::item(motors, index)).collect::<Result<Vec<_>, _>>();
            let values = values.map_err(|e| e.in_frame(frame))?;
            wire::positions_native(letters, &values, resolution).map_err(|e| e.in_frame(frame))
        };
        Ok([
            build(b"ABCY", 0..4, self.frame_resolution[0], lines[0])?,
            build(b"ABC", 3..6, self.frame_resolution[1], lines[1])?,
        ])
    }

    /// The UDP mirror on a frame of `i64`s; see [`debug_native`](Self::debug_native).
    pub fn debug(&self, motors: &[i64], host: &mut dyn MotionHost) -> Result<(), MotionError> {
        self.debug_native(&native::list_of(motors), host)
    }

    /// The UDP mirror: both frames as single datagrams to the two debug targets; a failed send is
    /// handled and changes nothing. Stream and test frames
    /// call it in debug mode, and the registry calls it on every frame while the Telemetry
    /// page's debug status is on.
    pub fn debug_native(&self, motors: &LegacyValue, host: &mut dyn MotionHost) -> Result<(), MotionError> {
        // The two frames, at their frame lines.
        let frames = self.frames(motors, "debug", [899, 900])?;
        for ((socket, target), frame) in MIRROR_SOCKETS.iter().zip(&self.debug_targets).zip(&frames) {
            if let Some(target) = target {
                let _ = host.send_datagram_from(*socket, *target, frame);
            }
        }
        Ok(())
    }

    /// Shared body of a stream frame and a test frame. A stream frame publishes the box-1 positions before the
    /// box-1 write; a test frame only after that write succeeded.
    fn stream(
        &mut self,
        motors: &LegacyValue,
        ctx: &mut MotionContext<'_>,
        on_failure: FailurePolicy,
    ) -> Result<(), MotionError> {
        let lines = on_failure.lines();
        let function = lines.function;
        // The debug switch as a boolean.
        if self.settings.read(Smc3Settings::debug_enabled).map_err(switch_error(at(function, lines.enable_debug)))? {
            // The UDP mirror of the frame.
            return self.debug_native(motors, ctx.host).map_err(|e| e.through(at(function, lines.debug_call)));
        }
        // A stream frame reads Kp (the integer reaction speed plus 20) before it builds the frames;
        // a test frame builds them first and reads Kp after.
        let read_kp = |settings: &LiveSettings<Smc3Settings>| {
            settings.read(Smc3Settings::kp).map_err(|e| e.in_frame(at(function, lines.reaction_speed)))
        };
        let (kp, frames) = match on_failure {
            FailurePolicy::KeepOpen => {
                let kp = read_kp(&self.settings)?;
                (kp, self.frames(motors, function, lines.frames)?)
            }
            FailurePolicy::CloseAll => {
                let frames = self.frames(motors, function, lines.frames)?;
                (read_kp(&self.settings)?, frames)
            }
        };
        let gain = native::big(kp.clone());
        for slot in BoxSlot::BOTH {
            let index = slot.index();
            let publishes = slot == BoxSlot::Left;
            let Some(open) = self.controller[index].clone() else {
                continue;
            };
            let settings = &self.settings;
            let previous_kp = self.previous_kp.clone();
            if publishes && on_failure == FailurePolicy::KeepOpen {
                // The published positions read their slots again when they are built.
                self.actuators_position = Some(commanded_positions(motors, at(function, lines.positions))?);
            }
            let mut object = open.get();
            let sent = object.write(&frames[index]).map_err(MotionError::from).and_then(|()| {
                if publishes && on_failure == FailurePolicy::CloseAll {
                    // After the box-1 write; its errors are handled with the write's.
                    self.actuators_position = Some(commanded_positions(motors, at(function, lines.positions))?);
                }
                // The `update_kp` switch as a boolean, read for each box.
                if settings.read(Smc3Settings::gains_enabled)? && previous_kp != kp {
                    push_gain(&mut object, &gain, ctx.host.clock())
                } else {
                    Ok(())
                }
            });
            if let Err(e) = sent {
                match on_failure {
                    // The failure is logged at debug level; a serial error has no error number
                    // to report, so both number fields print `None`.
                    FailurePolicy::KeepOpen => debug!(
                        "SMC3 send_stream failed on controller[{index}] | port={} | is_open={} | error={} | \
                         errno=None | winerror=None",
                        object.port,
                        if object.is_open() { "True" } else { "False" },
                        exception_repr(&e),
                    ),
                    // Nothing is printed for box 1; box 2 prints 'error sending test2' with the message.
                    FailurePolicy::CloseAll => {
                        if slot == BoxSlot::Right {
                            python_print(&["error sending test2", &exception_text(&e)]);
                        }
                    }
                }
                ctx.link.status = LinkStatus::NotConnectedAfterWriteError;
                if on_failure == FailurePolicy::CloseAll {
                    object.close();
                    self.controller = [None, None];
                }
            }
        }
        self.previous_kp = kp;
        Ok(())
    }
}

/// How a stream frame and a test frame differ: what a failed frame write does besides setting `NotConnected`, and
/// whether the actuator positions are published before or after the box-1 write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailurePolicy {
    /// A stream frame: keep the ports open; publish before the write.
    KeepOpen,
    /// A test frame: close the box and forget both; publish after a successful write.
    CloseAll,
}

/// The frame lines of the steps of a stream or test frame whose errors leave it.
struct StreamLines {
    function: &'static str,
    /// The read of the debug switch.
    enable_debug: u32,
    /// The UDP mirror.
    debug_call: u32,
    /// The read of Kp.
    reaction_speed: u32,
    /// The two position frames.
    frames: [u32; 2],
    /// The published actuator positions.
    positions: u32,
}

impl FailurePolicy {
    fn lines(self) -> StreamLines {
        match self {
            FailurePolicy::KeepOpen => StreamLines {
                function: "send_stream",
                enable_debug: 708,
                debug_call: 709,
                reaction_speed: 714,
                frames: [715, 716],
                positions: 721,
            },
            FailurePolicy::CloseAll => StreamLines {
                function: "send_test",
                enable_debug: 793,
                debug_call: 794,
                reaction_speed: 800,
                frames: [797, 798],
                positions: 807,
            },
        }
    }
}

/// The message alone of a failed frame write's error.
fn exception_text(e: &MotionError) -> String {
    let e = e.root();
    match e {
        MotionError::Link(LinkError::Io(io)) => io.to_string(),
        MotionError::Link(LinkError::Port(port)) => port.description.clone(),
        MotionError::Native(_) => e.python_str(),
        other => other.to_string(),
    }
}

/// The class-and-message form of that error: `SerialTimeoutException('Write timeout')` for a write that did
/// not finish in time, `PortNotOpenError(...)` for a closed object, `SerialException(...)` for any other port
/// error.
fn exception_repr(e: &MotionError) -> String {
    let e = e.root();
    let text = exception_text(e);
    if let MotionError::Native(detail) = e {
        if let Some((class, _)) = detail.split_once(": ") {
            if class == "KeyError" {
                return format!("{class}({text})");
            }
            return format!("{class}({})", super::python::str_repr(&text));
        }
    }
    let class = match e {
        MotionError::Link(LinkError::Io(io)) if io.kind() == std::io::ErrorKind::TimedOut => "SerialTimeoutException",
        MotionError::Link(LinkError::Io(io)) if io.kind() == std::io::ErrorKind::NotConnected => "PortNotOpenError",
        MotionError::Link(_) => "SerialException",
        _ => return text,
    };
    format!("{class}('{text}')")
}

fn may_probe(path: &str, host: &dyn MotionHost) -> bool {
    scan_may_probe(path, &host.allowed_com_ports(), &host.claimed_ports())
}

/// The text forms of the values the SMC3 driver logs.
mod py {
    /// The quoted form of text: single quotes unless the text holds a `'` and no `"`.
    pub fn str_repr(text: &str) -> String {
        let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
        let mut out = String::with_capacity(text.len() + 2);
        out.push(quote);
        for c in text.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c == quote => {
                    out.push('\\');
                    out.push(c);
                }
                c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push(quote);
        out
    }

    /// The printed form of a byte string (`b'…'`).
    pub fn bytes_repr(data: &[u8]) -> String {
        let quote = if data.contains(&b'\'') && !data.contains(&b'"') { b'"' } else { b'\'' };
        let mut out = String::with_capacity(data.len() + 3);
        out.push('b');
        out.push(char::from(quote));
        for &b in data {
            match b {
                b'\\' => out.push_str("\\\\"),
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                b if b == quote => {
                    out.push('\\');
                    out.push(char::from(b));
                }
                0x20..=0x7e => out.push(char::from(b)),
                b => out.push_str(&format!("\\x{b:02x}")),
            }
        }
        out.push(char::from(quote));
        out
    }

    /// Lower-case hexadecimal of the bytes.
    pub fn hex(data: &[u8]) -> String {
        data.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The seconds correctly rounded to two decimals, printed as a float ([`float`]).
    pub fn round2(seconds: f64) -> String {
        let rounded: f64 = format!("{seconds:.2}").parse().unwrap_or(seconds);
        float(rounded)
    }

    /// The text of a float: the shortest text that reads back the same value, with `.0` for whole numbers.
    pub fn float(value: f64) -> String {
        if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
            format!("{value:.1}")
        } else {
            format!("{value}")
        }
    }
}

/// The description and hardware id of the listing entry of `port`: the USB
/// interface/product description, location and subsystem-specific hardware identity.
fn port_desc_hwid(port: &PortInfo, host: &mut dyn MotionHost) -> (String, String) {
    let details = host.port_details(port);
    (details.description.clone(), details.hwid_text().to_owned())
}

/// The motion status as text.
fn status_text(status: LinkStatus) -> &'static str {
    match status {
        LinkStatus::Connected => "Connected",
        LinkStatus::NotConnected => "Not connected",
        LinkStatus::NotConnectedAfterWriteError => "Not Connected",
    }
}

/// The "SMC3 scan start" debug line of a connect: the `(device, description, hwid)`
/// tuples of the listed ports, the ports in use, the motion ports and
/// the motion status.
fn log_scan_start(ports: &[PortInfo], ctx: &mut MotionContext<'_>) {
    let listed: Vec<String> = ports
        .iter()
        .map(|port| {
            let details = ctx.host.port_details(port);
            let hwid = details.hwid.as_deref().map(py::str_repr).unwrap_or_else(|| "None".into());
            format!("({}, {}, {})", py::str_repr(&port.path), py::str_repr(&details.description), hwid)
        })
        .collect();
    let claimed = ctx.host.claimed_ports();
    let in_use: Vec<String> = [
        &claimed.motion_compensation,
        &claimed.belt,
        &claimed.hapticr,
        &claimed.intellibox,
        &claimed.iflag,
        &claimed.sim3d,
    ]
    .into_iter()
    .map(|port| py::str_repr(port.as_deref().unwrap_or("")))
    .collect();
    let com_ports: Vec<String> =
        ctx.link.ports.iter().map(|(slot, port)| format!("{slot}: {}", py::str_repr(port))).collect();
    debug!(
        "SMC3 scan start | ports=[{}] | ports_in_use=[{}] | motion_com_port={{{}}} | motion_status={}",
        listed.join(", "),
        in_use.join(", "),
        com_ports.join(", "),
        status_text(ctx.link.status)
    );
}

/// The error number of an OS error text (`strerror`), as a serial open error carries it.
fn errno_of(description: &str) -> Option<i32> {
    (1..=133).find(|&n| {
        let text = std::io::Error::from_raw_os_error(n).to_string();
        text.strip_suffix(&format!(" (os error {n})")).unwrap_or(&text) == description
    })
}

/// The error of a port that cannot be opened: `SerialException(errno,
/// "could not open port <path>: [Errno <n>] <strerror>: '<path>'")`. Returns its class-and-message form, its
/// message and its error number.
fn open_exception(path: &str, error: &LinkError) -> (String, String, Option<i32>) {
    let description = match error {
        LinkError::Open { source, .. } | LinkError::Port(source) => source.description.clone(),
        LinkError::Io(io) => {
            let text = io.to_string();
            match io.raw_os_error() {
                Some(n) => text.strip_suffix(&format!(" (os error {n})")).unwrap_or(&text).to_string(),
                None => text,
            }
        }
    };
    let errno = match error {
        LinkError::Io(io) => io.raw_os_error().or_else(|| errno_of(&description)),
        _ => errno_of(&description),
    };
    match errno {
        Some(n) => {
            let message = format!("could not open port {path}: [Errno {n}] {description}: {}", py::str_repr(path));
            (format!("SerialException({n}, {})", py::str_repr(&message)), format!("[Errno {n}] {message}"), Some(n))
        }
        None => {
            let message = format!("could not open port {path}: {description}");
            (format!("SerialException({})", py::str_repr(&message)), message, None)
        }
    }
}

/// The text of an optional value (`None` when absent).
fn or_none(value: Option<i32>) -> String {
    value.map_or_else(|| "None".to_string(), |n| n.to_string())
}

/// The rejection branches after a `[ver]` probe (of either box):
/// the reason, `'Trying to disconnect'` (not in the second box's "not the DOF Reality" branch), then
/// the close, which never fails here.
fn log_rejection(verdict: Verdict, role: ProbeRole) {
    match verdict {
        Verdict::NotDofReality => {
            debug!("This is a smc3, but it is not the DOF Reality disconnecting and trying next port");
            if role == ProbeRole::First {
                debug!("Trying to disconnect");
            }
        }
        _ => {
            debug!("This is not the smc3, disconnecting and trying next port");
            debug!("Trying to disconnect");
        }
    }
}

/// Open at 500000 baud, flush input, close, then wait 1.5 s: the pre-connection reset.
/// The first box logs it and its failure, the second box is silent.
fn pre_reset(path: &str, role: ProbeRole, settings: &LiveSettings<Smc3Settings>, host: &mut dyn MotionHost) {
    let first = role == ProbeRole::First;
    if first {
        debug!("Linux detected: Pre-connection reset for {path}");
    }
    let options = OpenOptions { baud_rate: BAUD_RATE, write_timeout: None };
    let exclusive = settings.read(|s| s.exclusive_open);
    let flushed = open_port(host, path, &options, exclusive)
        .map_err(|e| open_exception(path, &e).1)
        .and_then(|mut link| link.clear_input().map_err(|e| exception_text(&MotionError::from(e))));
    match flushed {
        Ok(()) => host.clock().sleep(PRE_RESET_PAUSE),
        Err(text) if first => debug!("Pre-reset failed (likely zombie port): {text}"),
        Err(_) => {}
    }
}

/// Ask for the DOF Reality version text and log its last line; errors are ignored
/// (the label and the raw bytes are two debug lines).
fn log_version_text(open: &mut SerialObject, clock: &mut dyn Clock) {
    if let Ok(output) = open.query(b"[v00]", clock) {
        debug!("first_controller - v00 output: ");
        debug!("{}", py::bytes_repr(wire::last_line(&output)));
    }
}

/// Read Kp and Ki of the four channels and rewrite them (then `[sav]`) when they differ from
/// the integer `MOTIONBOX.reaction_speed` plus 20 (read after the Kp reply) and 1: the gain update
/// of a connect.
fn update_gains(
    open: &mut SerialObject,
    settings: &LiveSettings<Smc3Settings>,
    role: ProbeRole,
    clock: &mut dyn Clock,
) -> Result<(), MotionError> {
    let label = |name: &str| match role {
        ProbeRole::First => name.to_string(),
        ProbeRole::Second => format!("secondary {name}"),
    };
    // The first box reads Kp on one frame line; the second box's read spans two, the setting lookup
    // and its integer conversion. The Kp command for the letters `DEFp` has a frame line of its own
    // for each box.
    let (lookup_line, int_line, command_line) = match role {
        ProbeRole::First => (420, 420, 428),
        ProbeRole::Second => (578, 577, 586),
    };
    let reply = open.query(b"[rdD][rdE][rdF][rdp]", clock)?;
    let kp = settings.read(Smc3Settings::kp).map_err(|e| {
        let line =
            if e.exception_line().is_some_and(|text| text.starts_with("KeyError")) { lookup_line } else { int_line };
        e.in_frame(at("connect", line))
    })?;
    if wire::gains_need_update_wide(&reply, &kp, &label("kp")) {
        open.configure(&gain_command(&native::big(kp)).map_err(|e| e.in_frame(at("connect", command_line)))?, clock)?;
        open.configure(b"[sav]", clock)?;
    }
    let reply = open.query(b"[rdG][rdH][rdI][rdi]", clock)?;
    if wire::gains_need_update(&reply, KI_VALUE, &label("ki")) {
        open.configure(&wire::repeated(b"GHIi", KI_VALUE)?, clock)?;
        open.configure(b"[sav]", clock)?;
    }
    Ok(())
}

/// Write Kp to the four channels, then `[sav]` (stream and test frames).
fn gain_command(kp: &LegacyValue) -> Result<Vec<u8>, MotionError> {
    wire::repeated_native(b"DEFp", kp)
}

fn push_gain(open: &mut SerialObject, kp: &LegacyValue, clock: &mut dyn Clock) -> Result<(), MotionError> {
    open.configure(&gain_command(kp)?, clock)?;
    open.configure(b"[sav]", clock)?;
    Ok(())
}

/// The published actuator positions (`front_left` … `m5`), built at
/// `statement`: ten entries, each reading its slot and rescaling it from 0..4095 to 0..1023, truncated
/// (whatever the box's resolution), assigned once all ten exist.
fn commanded_positions(motors: &LegacyValue, statement: PyFrame) -> Result<ActuatorPositions, MotionError> {
    const SCALE: PyFrame = at("_scale_for_resolution", 699);
    let mut values = [0i64; 10];
    for (value, slot) in values.iter_mut().zip([0, 1, 2, 3, 0, 1, 2, 3, 4, 5]) {
        let raw = native::item(motors, slot).map_err(|e| e.in_frame(statement))?;
        let scaled = wire::to_ten_bit_native(&raw).map_err(|e| e.in_frames([statement, SCALE]))?;
        *value = native::as_i64(&scaled).expect("a 10-bit rescale is in 0..=1023");
    }
    let [front_left, front_right, rear_left, rear_right, m0, m1, m2, m3, m4, m5] = values;
    Ok(ActuatorPositions { front_left, front_right, rear_left, rear_right, motors: [m0, m1, m2, m3, m4, m5] })
}

impl MotionDriver for Smc3Driver {
    /// Connects. Objects of an earlier connection are kept.
    fn connect(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        // The debug switch as a boolean; every other setting is read where it is used.
        if self.settings.read(Smc3Settings::debug_enabled).map_err(switch_error(at("connect", 209)))? {
            Self::connect_debug(ctx);
            return Ok(());
        }
        // No search for the `None` model; then store `'Not Connected'`.
        if ctx.model.name == "None" {
            ctx.link.status = LinkStatus::NotConnectedAfterWriteError;
            return Ok(());
        }
        if self.open_configured_ports(ctx)? {
            return Ok(());
        }
        self.scan(ctx)
    }

    /// Close the box(es) and wait 1 s: a 6-motor model closes both objects, any
    /// other model slot 0 only; both slots are then forgotten.
    fn disconnect(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let closing: &[usize] = if ctx.model.motors == TWO_BOX_MOTORS { &[0, 1] } else { &[0] };
        if closing.iter().any(|&i| self.controller[i].is_some()) {
            ctx.link.status = LinkStatus::NotConnectedAfterWriteError;
            for &i in closing {
                if let Some(open) = &self.controller[i] {
                    open.get().close();
                }
            }
            self.controller = [None, None];
        }
        ctx.host.clock().sleep(DISCONNECT_PAUSE);
        Ok(())
    }

    /// A stream frame.
    fn send_stream(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.stream(&native::list_of(motors), ctx, FailurePolicy::KeepOpen)
    }

    /// A test frame.
    fn send_test(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.stream(&native::list_of(motors), ctx, FailurePolicy::CloseAll)
    }

    /// A stream frame on the caller's list (which is never written).
    fn send_stream_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.stream(motors, ctx, FailurePolicy::KeepOpen)
    }

    /// A test frame on the caller's list.
    fn send_test_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.stream(motors, ctx, FailurePolicy::CloseAll)
    }

    /// The debug output of a frame: the UDP mirror.
    fn debug_native(&mut self, motors: &LegacyValue, host: &mut dyn MotionHost) -> Result<(), MotionError> {
        Smc3Driver::debug_native(self, motors, host)
    }

    fn actuators_position(&self) -> Option<ActuatorPositions> {
        self.actuators_position
    }

    /// What the last accepted box reported.
    fn identity(&self) -> Option<ControllerIdentity> {
        Some(self.identity)
    }

    fn describe(&self) -> String {
        let ports: Vec<String> = self.controller.iter().flatten().map(Handle::port).collect();
        if ports.is_empty() {
            "SMC3 (not connected)".into()
        } else {
            format!("SMC3 on {}", ports.join(", "))
        }
    }
}

/// What [`identify_port`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PortIdentity {
    pub version: VersionReply,
    pub resolution: Resolution,
    pub model_id: Option<i64>,
    pub box_slot: Option<BoxSlot>,
}

/// Bring-up helper: run the probe, `[vmd]` and `[v6d]` on one port and close it again,
/// opening it with the default settings: no pre-connection reset, exclusive open.
pub fn identify_port(path: &str, host: &mut dyn MotionHost) -> Result<PortIdentity, MotionError> {
    identify_port_with(path, &Smc3Settings::default(), host)
}

/// [`identify_port`] with the pre-connection reset and the open mode of `settings`.
pub fn identify_port_with(
    path: &str,
    settings: &Smc3Settings,
    host: &mut dyn MotionHost,
) -> Result<PortIdentity, MotionError> {
    if settings.pre_connection_reset {
        pre_reset(path, ProbeRole::First, &LiveSettings::new(settings.clone()), host);
    }
    let options = OpenOptions { baud_rate: BAUD_RATE, write_timeout: Some(WRITE_TIMEOUT) };
    let handle = Handle::new(path, open_port(host, path, &options, settings.exclusive_open)?);
    let mut open = handle.get();
    let frame = read_version_reply(open.link()?, host.clock(), ProbeRole::First)?
        .ok_or_else(|| MotionError::NotFound(path.to_string()))?;
    let model_output = open.query(b"[vmd]", host.clock())?;
    let box_output = open.query(b"[v6d]", host.clock())?;
    Ok(PortIdentity {
        version: wire::decode_version(&frame),
        resolution: wire::reply_resolution(&frame),
        model_id: wire::model_reply(&model_output),
        box_slot: wire::box_reply(&box_output),
    })
}

/// Position feedback (opt-in; the driver itself never reads positions back). The open SMC3
/// firmware answers `[rdA]` with `[A <feedback/4> <target/4>]`.
pub mod diagnostics {
    use super::{BoxSlot, SerialObject, Smc3Driver, COMMAND_PAUSE};
    use crate::motion::clock::Clock;
    use crate::motion::MotionError;

    /// Positions are reported on this scale.
    pub const FULL_SCALE: u32 = 4095;
    const MOTORS_PER_BOX: usize = 3;
    const INBOX_KEEP: usize = 64;

    fn to_full_scale(quarter: u8) -> u32 {
        u32::from(quarter) * 4 * FULL_SCALE / 1023
    }

    /// Latest `(feedback, target)` for motor `letter` in `data`, on the 0..=4095 scale.
    pub fn latest_feedback(data: &[u8], letter: u8) -> Option<(u32, u32)> {
        data.windows(5)
            .rev()
            .find(|w| w[0] == b'[' && w[1] == letter && w[4] == b']')
            .map(|w| (to_full_scale(w[2]), to_full_scale(w[3])))
    }

    fn feedback_request() -> Vec<u8> {
        b"ABC".iter().flat_map(|&l| [b'[', b'r', b'd', l, b']']).collect()
    }

    /// Actuator index of motor `motor` (0..3) of the box in `slot`; box 2 starts at actuator 3.
    fn actuator(slot: BoxSlot, motor: usize) -> usize {
        slot.index() * MOTORS_PER_BOX + motor
    }

    impl Smc3Driver {
        /// Ask every open box for the feedback of its motors without waiting.
        pub fn request_feedback(&mut self) -> Result<(), MotionError> {
            for open in self.controller.iter().flatten() {
                open.get().write(&feedback_request())?;
            }
            Ok(())
        }

        /// Latest `(feedback, target)` per actuator received so far.
        pub fn collect_feedback(&mut self, actuators: usize) -> Result<Vec<Option<(u32, u32)>>, MotionError> {
            let mut out = vec![None; actuators];
            for slot in BoxSlot::BOTH {
                let Some(handle) = &self.controller[slot.index()] else {
                    continue;
                };
                let mut open = handle.get();
                let fresh = open.link()?.read_available()?;
                open.inbox.extend_from_slice(&fresh);
                for (motor, &letter) in b"ABC".iter().enumerate() {
                    if let Some(cell) = out.get_mut(actuator(slot, motor)) {
                        *cell = latest_feedback(&open.inbox, letter);
                    }
                }
                let keep_from = open.inbox.len().saturating_sub(INBOX_KEEP);
                open.inbox.drain(..keep_from);
            }
            Ok(out)
        }

        /// Measured positions of all actuators, when every one of them answered.
        pub fn read_positions(
            &mut self,
            actuators: usize,
            clock: &mut dyn Clock,
        ) -> Result<Option<Vec<u32>>, MotionError> {
            let mut out = vec![None; actuators];
            for slot in BoxSlot::BOTH {
                let Some(handle) = &self.controller[slot.index()] else {
                    continue;
                };
                let reply = query_fresh(&mut handle.get(), clock)?;
                for (motor, &letter) in b"ABC".iter().enumerate() {
                    if let Some(cell) = out.get_mut(actuator(slot, motor)) {
                        *cell = latest_feedback(&reply, letter).map(|(position, _)| position);
                    }
                }
            }
            Ok(out.into_iter().collect())
        }
    }

    fn query_fresh(open: &mut SerialObject, clock: &mut dyn Clock) -> Result<Vec<u8>, MotionError> {
        open.link()?.clear_input()?;
        open.write(&feedback_request())?;
        clock.sleep(COMMAND_PAUSE);
        Ok(open.link()?.read_available()?)
    }
}

#[cfg(test)]
mod tests {
    use super::wire::*;
    use super::*;
    use crate::motion::testing::{Device, FakeHost};
    use crate::motion::{motion_model, LinkState};
    use crate::serial::{Link, LinkError, OpenOptions};

    const VER_12_BIT: &[u8] = b"[v\x00\xd2]4]";
    const VER_10_BIT: &[u8] = b"[v\x00\xd2]";

    fn gains(value: u8) -> Vec<u8> {
        repeated(b"DEFp", i64::from(value)).unwrap()
    }

    fn ki(value: u8) -> Vec<u8> {
        repeated(b"GHIi", i64::from(value)).unwrap()
    }

    /// A DOF Reality box: version reply, model code, box number, gains already at kp 120 / ki 1.
    fn dof_box(version: &[u8], model: u8, number: Option<u8>) -> Device {
        let mut replies = vec![
            (b"[ver]".to_vec(), version.to_vec()),
            (b"[vmd]".to_vec(), vec![b'[', b'v', b'm', model, b']']),
            (b"[v00]".to_vec(), b"name_hex:UP6\nID_MODEL=6 v6d=1".to_vec()),
            (b"[rdD][rdE][rdF][rdp]".to_vec(), gains(120)),
            (b"[rdG][rdH][rdI][rdi]".to_vec(), ki(1)),
        ];
        if let Some(n) = number {
            replies.push((b"[v6d]".to_vec(), vec![b'[', b'v', 0, b'0' + n, b']']));
        }
        Device { replies, ..Device::default() }
    }

    fn driver(settings: Smc3Settings) -> Smc3Driver {
        Smc3Driver::new(LiveSettings::new(settings))
    }

    fn connect(driver: &mut Smc3Driver, host: &mut FakeHost, model: &str) -> LinkState {
        let mut link = LinkState::default();
        let spec = motion_model(model, false).unwrap();
        driver.connect(&mut MotionContext { model: spec, link: &mut link, host }).unwrap();
        link
    }

    fn stream(
        driver: &mut Smc3Driver,
        host: &mut FakeHost,
        link: &mut LinkState,
        motors: &[i64],
    ) -> Result<(), MotionError> {
        let spec = motion_model("P3", false).unwrap();
        driver.send_stream(motors, &mut MotionContext { model: spec, link, host })
    }

    fn writes(host: &mut FakeHost, path: &str) -> Vec<Vec<u8>> {
        host.log(path).written()
    }

    /// Connect: a single 12-bit DOF box with matching gains.
    #[test]
    fn single_box_handshake_sequence() {
        let mut host = FakeHost::with_ports(&["/dev/ttyUSB1"]).device("/dev/ttyUSB1", dof_box(VER_12_BIT, 1, None));
        let mut d = driver(Smc3Settings::default());
        let link = connect(&mut d, &mut host, "P3");
        assert_eq!(link.status, LinkStatus::Connected);
        assert_eq!(link.ports.len(), 1);
        assert_eq!(
            writes(&mut host, "/dev/ttyUSB1"),
            [&b"[ver]"[..], b"[vmd]", b"[v00]", b"[rdD][rdE][rdF][rdp]", b"[rdG][rdH][rdI][rdi]"]
        );
        assert_eq!(
            d.identity().unwrap(),
            ControllerIdentity { version: Some(210), model_id: Some(1), reported_motors: Some(-1) }
        );
        assert_eq!(d.frame_resolution()[0], Resolution::TWELVE_BIT);
    }

    /// connect: the box number decides the slot, not the port order; box 2 needs no [vmd].
    #[test]
    fn two_box_rig_assigns_slots_by_box_number() {
        let mut host = FakeHost::with_ports(&["/dev/ttyUSB1", "/dev/ttyUSB2"])
            .device("/dev/ttyUSB1", dof_box(VER_10_BIT, 6, Some(2)))
            .device("/dev/ttyUSB2", dof_box(VER_10_BIT, 6, Some(1)));
        let mut d = driver(Smc3Settings::default());
        let mut link = connect(&mut d, &mut host, "P6");
        assert!(link.is_connected());
        assert_eq!(link.ports[&0], "/dev/ttyUSB2");
        assert_eq!(link.ports[&1], "/dev/ttyUSB1");
        assert_eq!(
            writes(&mut host, "/dev/ttyUSB2"),
            [&b"[ver]"[..], b"[v6d]", b"[rdD][rdE][rdF][rdp]", b"[rdG][rdH][rdI][rdi]"]
        );
        assert_eq!(writes(&mut host, "/dev/ttyUSB1").last().unwrap(), b"[v6d]");

        stream(&mut d, &mut host, &mut link, &[100, 200, 300, 400, 500, 600, 0, 0, 0, 0, 0, 0]).unwrap();
        let left = writes(&mut host, "/dev/ttyUSB2").pop().unwrap();
        let right = writes(&mut host, "/dev/ttyUSB1").pop().unwrap();
        let expected_left = positions(b"ABCY", &[100, 200, 300, 400], Resolution::TEN_BIT).unwrap();
        assert_eq!(left, expected_left);
        assert_eq!(left.len(), 20);
        assert_eq!(right, positions(b"ABC", &[400, 500, 600], Resolution::TEN_BIT).unwrap());
    }

    /// The starting Kp with a stream frame: a reaction speed changed after start-up
    /// but before the first frame is pushed with that frame. Runs through the registry.
    #[test]
    fn registry_drives_smc3_and_pushes_kp_changed_since_start() {
        use crate::motion::{ConnectPassInputs, DriverEnvironment, DriverKind, MotionRegistry};
        let settings = LiveSettings::new(Smc3Settings::default());
        let mut registry = MotionRegistry::new(DriverEnvironment::srs_linux());
        registry.register(DriverKind::Smc3, Smc3Driver::factory(settings.clone()));
        settings.update(|s| s.reaction_speed = 70);
        let mut device = dof_box(VER_10_BIT, 1, None);
        device.replies[3].1 = gains(90);
        let mut host = FakeHost::with_ports(&["/dev/ttyUSB1"]).device("/dev/ttyUSB1", device);
        let inputs = ConnectPassInputs { model: "P3", motion_switch_on: true, auto_search: true, enable_debug: false };
        registry.connect_pass(&inputs, &mut host);
        assert!(registry.link().is_connected());
        assert_eq!(
            registry.identity("P3").unwrap().model_id,
            Some(1),
            "parameters['motion_id'] reachable through the registry"
        );
        host.log("/dev/ttyUSB1").writes.clear();
        registry.send_stream("P3", &[2048; 12], &mut host).unwrap();
        let w = writes(&mut host, "/dev/ttyUSB1");
        assert_eq!(w.len(), 3);
        assert_eq!(w[1], gains(90));
        assert_eq!(registry.actuators_position("P3").unwrap().motors[0], 511);
    }

    /// A host whose ports open exclusively, like the
    /// serialport crate's TIOCEXCL on Linux: a port cannot be opened again while an earlier link to it is alive.
    struct ExclusiveHost {
        inner: FakeHost,
        held: Arc<Mutex<Vec<String>>>,
        /// Opens refused because the port was held.
        refused: Vec<String>,
        /// Every write of every link fails while set (a box that stopped answering).
        writes_fail: Arc<Mutex<bool>>,
    }

    struct ExclusiveLink {
        inner: Box<dyn Link>,
        path: String,
        held: Arc<Mutex<Vec<String>>>,
        writes_fail: Arc<Mutex<bool>>,
    }

    impl Drop for ExclusiveLink {
        fn drop(&mut self) {
            let mut held = self.held.lock().unwrap();
            if let Some(i) = held.iter().position(|p| *p == self.path) {
                held.remove(i);
            }
        }
    }

    impl Link for ExclusiveLink {
        fn write_all(&mut self, bytes: &[u8]) -> Result<(), LinkError> {
            if *self.writes_fail.lock().unwrap() {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "Write timeout").into());
            }
            self.inner.write_all(bytes)
        }
        fn read_available(&mut self) -> Result<Vec<u8>, LinkError> {
            self.inner.read_available()
        }
        fn clear_input(&mut self) -> Result<(), LinkError> {
            self.inner.clear_input()
        }
        fn name(&self) -> &str {
            self.inner.name()
        }
    }

    impl ExclusiveHost {
        fn new(inner: FakeHost) -> Self {
            ExclusiveHost { inner, held: Arc::default(), refused: Vec::new(), writes_fail: Arc::default() }
        }

        fn is_held(&self, path: &str) -> bool {
            self.held.lock().unwrap().iter().any(|p| p == path)
        }
    }

    impl MotionHost for ExclusiveHost {
        fn clock(&mut self) -> &mut dyn Clock {
            self.inner.clock()
        }
        fn serial_ports(&mut self) -> Vec<PortInfo> {
            self.inner.serial_ports()
        }
        fn open_serial(&mut self, path: &str, options: &OpenOptions) -> Result<Box<dyn Link>, LinkError> {
            if self.is_held(path) {
                self.refused.push(path.to_string());
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "Access is denied.").into());
            }
            let inner = self.inner.open_serial(path, options)?;
            self.held.lock().unwrap().push(path.to_string());
            Ok(Box::new(ExclusiveLink {
                inner,
                path: path.to_string(),
                held: Arc::clone(&self.held),
                writes_fail: Arc::clone(&self.writes_fail),
            }))
        }
        /// A shared open: no lock, so it neither checks nor takes the hold.
        fn open_serial_shared(&mut self, path: &str, options: &OpenOptions) -> Result<Box<dyn Link>, LinkError> {
            let inner = self.inner.open_serial_shared(path, options)?;
            Ok(Box::new(ExclusiveLink {
                inner,
                path: String::new(),
                held: Arc::clone(&self.held),
                writes_fail: Arc::clone(&self.writes_fail),
            }))
        }
        fn claimed_ports(&self) -> crate::discovery::ClaimedPorts {
            self.inner.claimed_ports()
        }
        fn allowed_com_ports(&self) -> String {
            self.inner.allowed_com_ports()
        }
        fn send_datagram(&mut self, target: SocketAddr, payload: &[u8]) -> std::io::Result<()> {
            self.inner.send_datagram(target, payload)
        }
    }

    fn connect_on(driver: &mut Smc3Driver, host: &mut dyn MotionHost, model: &str, link: &mut LinkState) {
        let spec = motion_model(model, false).unwrap();
        driver.connect(&mut MotionContext { model: spec, link, host }).unwrap();
    }

    fn stream_on(driver: &mut Smc3Driver, host: &mut dyn MotionHost, model: &str, link: &mut LinkState) {
        let spec = motion_model(model, false).unwrap();
        driver.send_stream(&[2048; 12], &mut MotionContext { model: spec, link, host }).unwrap();
    }

    /// A stream frame keeps the object of slot 0 after a failed write; the next connect cannot reopen the held
    /// port, so it closes the latest first-box probe — the same object — and the pass ends `Not
    /// Connected`; the pass after that opens the port again and connects.
    #[test]
    fn connect_l311_l324_held_port_reconnects_on_the_second_pass() {
        let mut host = ExclusiveHost::new(
            FakeHost::with_ports(&["/dev/ttyUSB1"]).device("/dev/ttyUSB1", dof_box(VER_10_BIT, 1, None)),
        );
        let mut d = driver(Smc3Settings::default());
        let mut link = LinkState::default();
        connect_on(&mut d, &mut host, "P3", &mut link);
        assert!(link.is_connected());
        *host.writes_fail.lock().unwrap() = true;
        stream_on(&mut d, &mut host, "P3", &mut link);
        assert_eq!(link.status, LinkStatus::NotConnectedAfterWriteError);
        assert!(d.is_open(BoxSlot::Left), "send_stream does not close the port");

        *host.writes_fail.lock().unwrap() = false;
        let mut link = LinkState::default();
        connect_on(&mut d, &mut host, "P3", &mut link);
        assert_eq!(link.status, LinkStatus::NotConnectedAfterWriteError);
        assert_eq!(host.refused, ["/dev/ttyUSB1"]);
        assert!(!d.is_open(BoxSlot::Left), "L324 closed the held object");
        assert_eq!(d.port(BoxSlot::Left).as_deref(), Some("/dev/ttyUSB1"), "controller[0] still names it");

        let mut link = LinkState::default();
        connect_on(&mut d, &mut host, "P3", &mut link);
        assert!(link.is_connected());
        assert!(d.is_open(BoxSlot::Left));
    }
}
