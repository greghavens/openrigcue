//! PROSIMU platforms with PRS200 / PRS50 boards, optionally with Dyadic SCN6 traction-loss/surge axes.
//!
//! One driver type serves four variants, selected by the model's controller key:
//! `prs200` (Dyadic), `prs200_sv` (SV), `prs200_tl_surge` (traction loss and surge)
//! and `prs200_prs50` (PRS50).
//!
//! - [`board`]: PRS200 frames and the 19200 8N2 board ports.
//! - [`crc16`][]: CRC-16/XMODEM.
//! - [`reaction`]: the speed/acceleration ("reaction speed") profile and the start-up sends.

pub mod board;
pub mod crc16;
pub mod reaction;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use openrigcue_model::native_value::LegacyValue;
use tracing::{debug, warn};

use self::board::{BoardPorts, Prs200Board, SpeedLayout, SystemBoardPorts};
use self::reaction::{game_state, init_reaction_speed_live, Pair, ReactionSpeed, Style, IDLE};
use super::clock::{Clock, SystemClock};
use super::driver_support::{boolean_setting_error, CornerTravel, HostActivity};
use super::native::{self, NativeSetting};
use super::scn6::axis::{
    assigned_id, assigned_key, move_org, ports_repr, scan_records, wait_for_homing, ActuatorRecord, ScanModule, AXIS,
};
use super::scn6::tmbs::Command;
use super::{python, python_print};
use super::{
    ActuatorPositions, Controller, DriverFactory, LinkStatus, LiveSettings, ModelSpec, MotionContext, MotionDriver,
    MotionError, PyFrame,
};

/// The largest motor value of the PRS200 models (the TL position is scaled from this range).
const FULL_SCALE: f64 = 65536.0;
/// TL/surge stroke in Dyadic increments: the slot rescaled from 0..65536 to 0..10000, negated.
const DYADIC_STROKE: f64 = 10000.0;
/// Speed and acceleration of the Dyadic axes in these variants.
const DYADIC_SPEED: i64 = 5000;
const DYADIC_ACCEL: i64 = 80;
/// Homing mode sent to the Dyadic axes.
const DYADIC_HOMING_MODE: &str = "07";
/// Traction-loss slot.
const TL_SLOT: usize = 2;
/// A test frame lowers the corner actuators to this value while idle.
const IDLE_TEST_POSITION: i64 = 250;
/// A test frame centres the traction-loss slot to this value while idle (all variants except PRS50,
/// which sends 0).
const IDLE_TEST_TL_CENTRE: i64 = 32768;
/// The TL/surge variant's mapping: assignment option → motor slot (TL → 2, Surge → 5).
const TL_SURGE_SLOTS: [(i64, usize); 2] = [(0, 2), (1, 5)];
/// The PRS50 model whose second board drives TL and surge.
const SV_RK: &str = "T1000-6M SV RK";

/// Which variant of the PROSIMU driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prs200Module {
    Dyadic,
    Sv,
    TlSurge,
    Prs50,
}

impl Prs200Module {
    pub fn of(controller: Controller) -> Option<Self> {
        match controller {
            Controller::Prs200 => Some(Prs200Module::Dyadic),
            Controller::Prs200Sv => Some(Prs200Module::Sv),
            Controller::Prs200TlSurge => Some(Prs200Module::TlSurge),
            Controller::Prs200Prs50 => Some(Prs200Module::Prs50),
            _ => None,
        }
    }

    /// Whether the variant has Dyadic axes at all (PRS50 has none).
    fn has_dyadic(self) -> bool {
        self != Prs200Module::Prs50
    }

    /// The file name in the frames of the variant's errors.
    fn file(self) -> &'static str {
        match self {
            Prs200Module::Dyadic => "backend/controllers/prs200_dyadic.py",
            Prs200Module::Sv => "backend/controllers/prs200_dyadic_sv.py",
            Prs200Module::TlSurge => "backend/controllers/prs200_dyadic_tl_surge.py",
            Prs200Module::Prs50 => "backend/controllers/prs200_prs50.py",
        }
    }

    /// The frame of the variant's connect at `line`.
    fn connect_frame(self, line: u32) -> PyFrame {
        PyFrame::new(self.file(), "connect", line)
    }

    /// The frame lines of the steps of the variant's connect whose errors leave it.
    fn connect_lines(self) -> ConnectLines {
        match self {
            Prs200Module::Dyadic => ConnectLines {
                enable: [113, 120],
                tl_port: 238,
                second_port: 0,
                start_scan: 0,
                port: [270, 290],
                is_connected: [279, 299],
            },
            Prs200Module::Sv => ConnectLines {
                enable: [113, 120],
                tl_port: 238,
                second_port: 0,
                start_scan: 267,
                port: [271, 291],
                is_connected: [280, 300],
            },
            Prs200Module::TlSurge => ConnectLines {
                enable: [109, 118],
                tl_port: 242,
                second_port: 265,
                start_scan: 0,
                port: [278, 298],
                is_connected: [287, 307],
            },
            Prs200Module::Prs50 => ConnectLines {
                enable: [0, 0],
                tl_port: 0,
                second_port: 0,
                start_scan: 0,
                port: [106, 126],
                is_connected: [115, 135],
            },
        }
    }

    /// The frame lines of the steps of a stream frame (or a test frame) whose errors leave it.
    fn frame_lines(self, test: bool) -> FrameLines {
        let (function, [check_reaction_speed, enable, send_actuator_pos, stroke]) = match (self, test) {
            (Prs200Module::Dyadic, false) => ("send_stream", [487, 489, 490, 492]),
            (Prs200Module::Dyadic, true) => ("send_test", [526, 535, 536, 0]),
            (Prs200Module::Sv, false) => ("send_stream", [523, 525, 526, 528]),
            (Prs200Module::Sv, true) => ("send_test", [563, 572, 573, 0]),
            (Prs200Module::TlSurge, false) => ("send_stream", [545, 552, 553, 547]),
            (Prs200Module::TlSurge, true) => ("send_test", [581, 590, 591, 0]),
            (Prs200Module::Prs50, false) => ("send_stream", [302, 0, 0, 304]),
            (Prs200Module::Prs50, true) => ("send_test", [340, 0, 0, 0]),
        };
        FrameLines { function, check_reaction_speed, enable, send_actuator_pos, stroke }
    }

    /// The frame lines of the variant's reaction-speed check, its target calculation and the board's speed command.
    fn reaction_lines(self) -> ReactionLines {
        match self {
            Prs200Module::Dyadic => ReactionLines {
                reads: [[461, 463]; 2],
                calc_call: None,
                send: [477, 479],
                class_model: 76,
                class_write: 81,
            },
            Prs200Module::Sv => ReactionLines {
                reads: [[460, 462], [465, 467]],
                calc_call: Some(501),
                send: [513, 515],
                class_model: 76,
                class_write: 81,
            },
            Prs200Module::TlSurge => ReactionLines {
                reads: [[519, 521]; 2],
                calc_call: None,
                send: [535, 537],
                class_model: 0,
                class_write: 77,
            },
            Prs200Module::Prs50 => ReactionLines {
                reads: [[240, 242], [245, 247]],
                calc_call: Some(281),
                send: [292, 294],
                class_model: 69,
                class_write: 74,
            },
        }
    }

    /// A frame of the variant at `line` of `function`.
    fn at(self, function: &'static str, line: u32) -> PyFrame {
        PyFrame::new(self.file(), function, line)
    }

    /// The frame lines of the variant's position pass, velocity write and id lookup.
    fn axis_lines(self) -> AxisLines {
        match self {
            Prs200Module::Dyadic => AxisLines {
                invert: 341,
                write_first: 364,
                write_changed: 372,
                get_id: 0,
                mapping: 0,
                position_map: 376,
                write_velocity: 96,
            },
            Prs200Module::Sv => AxisLines {
                invert: 342,
                write_first: 365,
                write_changed: 373,
                get_id: 0,
                mapping: 0,
                position_map: 377,
                write_velocity: 96,
            },
            Prs200Module::TlSurge | Prs200Module::Prs50 => AxisLines {
                invert: 388,
                write_first: 413,
                write_changed: 420,
                get_id: 422,
                mapping: 428,
                position_map: 436,
                write_velocity: 92,
            },
        }
    }

    /// The variant as the shared SCN6 scan knows it; `None` for PRS50, which has no scan.
    fn scan_module(self) -> Option<ScanModule> {
        match self {
            Prs200Module::Dyadic => Some(ScanModule::Prs200),
            Prs200Module::Sv => Some(ScanModule::Prs200Sv),
            Prs200Module::TlSurge => Some(ScanModule::Prs200TlSurge),
            Prs200Module::Prs50 => None,
        }
    }

    /// The variant's SV model-name test, used by its speed layout and reaction profile.
    fn sv_listed(self, model: &str) -> bool {
        const SV: [&str; 4] = ["T1000-2M SV", "T1000-3M SV", "T1000-5M SV", "P5MP SV"];
        match self {
            Prs200Module::Sv | Prs200Module::Dyadic => SV.contains(&model),
            Prs200Module::Prs50 => SV.contains(&model) || model == SV_RK,
            Prs200Module::TlSurge => false,
        }
    }

    fn speed_layout(self, model: &str) -> SpeedLayout {
        if self.sv_listed(model) {
            SpeedLayout::AccelSpeedPairs
        } else {
            SpeedLayout::Mode4
        }
    }

    fn speed_layout_native(self, model: &Result<LegacyValue, String>) -> Result<SpeedLayout, MotionError> {
        if self == Prs200Module::TlSurge {
            return Ok(SpeedLayout::Mode4);
        }
        let model = model.as_ref().map_err(|detail| MotionError::Native(detail.clone()))?;
        Ok(self.speed_layout(model.as_str().unwrap_or("")))
    }

    fn reaction_style_native(self, model: &Result<LegacyValue, String>) -> Result<Style, MotionError> {
        if matches!(self, Prs200Module::Dyadic | Prs200Module::TlSurge) {
            return Ok(Style::Classic);
        }
        let model = model.as_ref().map_err(|detail| MotionError::Native(detail.clone()))?;
        Ok(self.reaction_style(model.as_str().unwrap_or("")))
    }

    /// Whether the variant treats a game without a running listener as idle.
    fn tests_listener(self) -> bool {
        matches!(self, Prs200Module::Dyadic | Prs200Module::TlSurge)
    }

    fn reaction_style(self, model: &str) -> Style {
        match self {
            Prs200Module::Dyadic | Prs200Module::TlSurge => Style::Classic,
            Prs200Module::Sv | Prs200Module::Prs50 => Style::Sv { sv_model: self.sv_listed(model) },
        }
    }

    /// The motion port keys of boards A and B.
    fn board_keys(self) -> [usize; 2] {
        match self {
            Prs200Module::TlSurge => [2, 3],
            _ => [1, 2],
        }
    }

    /// The traction-loss value of the idle test frame.
    fn idle_test_tl(self) -> i64 {
        match self {
            Prs200Module::Prs50 => 0,
            Prs200Module::Dyadic | Prs200Module::Sv | Prs200Module::TlSurge => IDLE_TEST_TL_CENTRE,
        }
    }

    /// Whether the reaction-speed check tests board A before sending to it. Only
    /// the SV variant does; the others send to board A unguarded, which is an error
    /// while board A is not open. Board B is tested in every variant.
    fn guards_board_a(self) -> bool {
        self == Prs200Module::Sv
    }
}

/// Frame lines of a variant's connect.
struct ConnectLines {
    /// The two reads of `PROSIMU.enable_dyatic_tl` as a boolean: the count adjustment and the scan test.
    enable: [u32; 2],
    /// The Dyadic TL port is set from the port of actuator record 0.
    tl_port: u32,
    /// Motion port entry 1 is set from the port of actuator record 1 (TL/surge variant).
    second_port: u32,
    /// The "start scan of the prs200a" line of the SV variant, which reads both port settings.
    start_scan: u32,
    /// The reads of `PROSIMU.prs200_com_port1` and `prs200_com_port2` inside the port loop.
    port: [u32; 2],
    /// The connection tests of boards A and B.
    is_connected: [u32; 2],
}

/// Frame lines of a variant's stream frame or test frame.
struct FrameLines {
    function: &'static str,
    /// The reaction-speed check, the first step of both.
    check_reaction_speed: u32,
    /// The test for more than one controller and an enabled Dyadic TL.
    enable: u32,
    /// The position pass of the Dyadic axes.
    send_actuator_pos: u32,
    /// The first read of the vertical stroke setting for the actuator positions.
    stroke: u32,
}

/// Frame lines of a variant's reaction-speed update.
struct ReactionLines {
    /// The two reads of the reaction speed setting in the order they are made, for a listed SV
    /// model and for any other: in the check itself, or in the target calculation for the
    /// variants that have one (called at `calc_call` of the check).
    reads: [[u32; 2]; 2],
    calc_call: Option<u32>,
    /// The speed command sends to board A and to board B.
    send: [u32; 2],
    /// The model setting read inside the board's speed command (0: the variant has none).
    class_model: u32,
    /// The serial write inside the board's speed command.
    class_write: u32,
}

/// Frame lines of a variant's position pass, and of the helpers it calls.
struct AxisLines {
    /// The read of `PROSIMU.invert_tl` as a boolean.
    invert: u32,
    /// The velocity write after the first lookup.
    write_first: u32,
    /// The velocity write of a changed pair.
    write_changed: u32,
    /// The id lookup of an actuator (TL/surge variant).
    get_id: u32,
    /// The motor slot looked up for the id.
    mapping: u32,
    /// The rescale of the slot from 0..65536 to 0..10000 in the position loop.
    position_map: u32,
    /// The protocol's velocity write inside the variant's velocity write.
    write_velocity: u32,
}

/// The frame line of the key's integer conversion inside the TL/surge variant's id lookup.
const TL_SURGE_GET_ID_INT: u32 = 339;

/// The error of a speed command to a board that was never opened.
const NO_BOARD: &str = "AttributeError: 'NoneType' object has no attribute 'send_speed_and_acceleration'";

fn board_a_missing() -> MotionError {
    MotionError::Native(NO_BOARD.into())
}

/// The port-not-open error of a write to a closed board's port.
fn board_closed() -> MotionError {
    MotionError::Link(crate::serial::LinkError::Io(std::io::Error::new(
        std::io::ErrorKind::NotConnected,
        "Attempting to use a port that is not open",
    )))
}

/// One PRS200 board slot (A or B): never opened, a board whose port was closed, or an open board.
#[derive(Default)]
enum BoardSlot {
    #[default]
    Empty,
    Closed,
    Open(Prs200Board),
}

impl BoardSlot {
    fn open(&mut self) -> Option<&mut Prs200Board> {
        match self {
            BoardSlot::Open(board) => Some(board),
            _ => None,
        }
    }

    /// A disconnect closes the port; the board stays in its slot.
    fn close(&mut self) {
        if !matches!(self, BoardSlot::Empty) {
            *self = BoardSlot::Closed;
        }
    }

    /// The speed command on the slot: a board never opened is an attribute error, a closed board
    /// the port-not-open error.
    fn send_speed(&mut self, layout: SpeedLayout, pair: Pair) -> Result<(), MotionError> {
        match self {
            BoardSlot::Open(board) => board.send_speed(layout, pair.speed, pair.accel),
            BoardSlot::Closed => Err(board_closed()),
            BoardSlot::Empty => Err(board_a_missing()),
        }
    }

    fn send_speed_current(
        &mut self,
        module: Prs200Module,
        settings: &LiveSettings<ProsimuSettings>,
        pair: Pair,
    ) -> Result<(), MotionError> {
        if matches!(self, BoardSlot::Empty) {
            return Err(board_a_missing());
        }
        // The speed command reads the model setting to pick the layout. (The
        // pairs computed here always fit a byte, so packing the frame cannot fail.)
        let lines = module.reaction_lines();
        let layout = module
            .speed_layout_native(&settings.get().model_now())
            .map_err(|e| e.in_frame(module.at("PRS200.send_speed_and_acceleration", lines.class_model)))?;
        // Its serial write: a closed board (or a write that times out) is a serial error with its own frame.
        let write = module.at("PRS200.send_speed_and_acceleration", lines.class_write);
        self.send_speed(layout, pair).map_err(|e| e.in_serial_call(super::SerialCall::Write, write))
    }
}

/// The two board slots, used by the frames and by the start-up threads.
#[derive(Default)]
struct Boards {
    a: BoardSlot,
    b: BoardSlot,
}

type SharedBoards = Arc<Mutex<Boards>>;

fn lock_boards(boards: &SharedBoards) -> MutexGuard<'_, Boards> {
    boards.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The body of one start-up thread; it is given the thread's clock.
pub type StartupJob = Box<dyn FnOnce(&mut dyn Clock) + Send>;

/// Starts a start-up thread (named `init_reaction_speed`).
pub type StartupSpawner = Box<dyn FnMut(StartupJob) + Send>;

/// The real spawner: a detached thread on the wall clock. Every connect starts one; an earlier one still
/// running goes on next to it.
fn spawn_startup_thread(job: StartupJob) {
    let spawned =
        std::thread::Builder::new().name("init_reaction_speed".into()).spawn(move || job(&mut SystemClock::default()));
    if let Err(e) = spawned {
        warn!("cannot start init_reaction_speed: {e}");
    }
}

/// The selected start-up branch's reaction-speed read. The thread's own start frames
/// are omitted, as in the daemon's thread formatter.
fn init_reaction_line(module: Prs200Module, style: Style, read: u32) -> u32 {
    let sv = matches!(style, Style::Sv { sv_model: true });
    let line = match module {
        Prs200Module::Dyadic => 420,
        Prs200Module::TlSurge => 478,
        Prs200Module::Sv => {
            if sv {
                427
            } else {
                430
            }
        }
        Prs200Module::Prs50 => {
            if sv {
                207
            } else {
                210
            }
        }
    };
    line + read.saturating_sub(1)
}

/// The reaction speed setting as the 64-bit float the rescale takes: the lookup and the integer
/// conversion fail at `frames`, the conversion of an integer too wide for a float inside the rescale's frame.
fn reaction_double(setting: &NativeSetting, frames: Vec<PyFrame>) -> Result<f64, MotionError> {
    let int = setting
        .clone()
        .map_err(MotionError::Native)
        .and_then(|raw| native::to_int(&raw))
        .map_err(|e| e.in_frames(frames.clone()))?;
    native::double(&int).map_err(|e| e.in_frame(native::FUNCTIONS_MAP).in_frames(frames))
}

fn init_reaction_failure(module: Prs200Module, line: u32, error: &MotionError) -> String {
    let source = match module {
        Prs200Module::Dyadic => "prs200_dyadic",
        Prs200Module::TlSurge => "prs200_dyadic_tl_surge",
        Prs200Module::Sv => "prs200_dyadic_sv",
        Prs200Module::Prs50 => "prs200_prs50",
    };
    let inner: String = error.frames().iter().map(PyFrame::text).collect();
    format!(
        "  File \"backend/controllers/{source}.py\", line {line}, in \
         backend.controllers.{source}.init_reaction_speed\n{inner}{error}\n"
    )
}

/// One start-up send: board A and (unless it was never opened) board B; an error of either is
/// handled on its own and printed as 'error writing speed and accel'; board A is called even when it is not open.
fn send_startup_pair(
    boards: &SharedBoards,
    module: Prs200Module,
    settings: &LiveSettings<ProsimuSettings>,
    pair: Pair,
) {
    let mut boards = lock_boards(boards);
    if boards.a.send_speed_current(module, settings, pair).is_err() {
        python_print(&["error writing speed and accel"]);
    }
    if !matches!(boards.b, BoardSlot::Empty) && boards.b.send_speed_current(module, settings, pair).is_err() {
        python_print(&["error writing speed and accel"]);
    }
}

/// The text of a raw setting value.
fn native_str(value: &LegacyValue) -> String {
    match value {
        LegacyValue::Str(text) => text.clone(),
        other => openrigcue_model::python_repr::repr(other),
    }
}

/// Whether a PROSIMU board model allows a change of the traction-loss direction.
fn allow_change_tl_dir(model: &str) -> bool {
    !matches!(model, "T1000-2M PRS200" | "T1000-2M SV" | "T1000AL-4M PRS200")
}

/// The `[PROSIMU]` and related settings, re-read on every call.
#[derive(Debug, Clone, PartialEq)]
pub struct ProsimuSettings {
    /// Where the settings are read live (the refreshed raw values are the fallback).
    pub runtime: super::driver_support::RuntimeReader,
    /// The current raw `[MOTIONBOX] model`, also read by workers left from earlier connections.
    pub model: Result<LegacyValue, String>,
    /// `prs200_com_port1` ("Vertical PRS200 / 50 Port").
    pub port1: Result<LegacyValue, String>,
    /// `prs200_com_port2` ("Horizontal PRS50 Port").
    pub port2: Result<LegacyValue, String>,
    /// `prs200_firmware` as an integer (default 3); a failed read is an error where the board is created.
    pub firmware: NativeSetting,
    /// `enable_dyatic_tl` (default yes).
    pub enable_dyadic_tl: Result<bool, String>,
    /// `invert_tl` (default no).
    pub invert_tl: Result<bool, String>,
    /// `[MOTIONBOX] reaction_speed` (slider 70..100).
    pub reaction_speed: NativeSetting,
    /// `[MOTION_COMPENSATION] vertical_actuators_stroke` (mm).
    pub vertical_stroke_mm: NativeSetting,
    /// The axis assignment (used by the TL/surge variant).
    pub axis_assignment: BTreeMap<String, String>,
}

impl Default for ProsimuSettings {
    fn default() -> Self {
        ProsimuSettings {
            runtime: Default::default(),
            model: Ok("None".into()),
            port1: Ok(LegacyValue::Str(String::new())),
            port2: Ok(LegacyValue::Str(String::new())),
            firmware: Ok(LegacyValue::Int(board::CRC_FIRMWARE)),
            enable_dyadic_tl: Ok(true),
            invert_tl: Ok(false),
            reaction_speed: Ok(LegacyValue::Int(70)),
            vertical_stroke_mm: Ok(LegacyValue::Int(0)),
            axis_assignment: BTreeMap::new(),
        }
    }
}

impl ProsimuSettings {
    /// `PROSIMU.enable_dyatic_tl` as a boolean, read at `frame`.
    fn dyadic_enabled(&self, frame: PyFrame) -> Result<bool, MotionError> {
        self.runtime
            .switch("PROSIMU", "enable_dyatic_tl", &self.enable_dyadic_tl)
            .map_err(|detail| boolean_setting_error(&detail, frame))
    }

    /// `MOTIONBOX.model` now.
    fn model_now(&self) -> NativeSetting {
        self.runtime.value("MOTIONBOX", "model", &self.model)
    }

    /// `PROSIMU.prs200_com_port1` now.
    fn port1_now(&self) -> NativeSetting {
        self.runtime.value("PROSIMU", "prs200_com_port1", &self.port1)
    }

    /// `PROSIMU.prs200_com_port2` now.
    fn port2_now(&self) -> NativeSetting {
        self.runtime.value("PROSIMU", "prs200_com_port2", &self.port2)
    }

    /// `PROSIMU.prs200_firmware` now.
    fn firmware_now(&self) -> NativeSetting {
        self.runtime.value("PROSIMU", "prs200_firmware", &self.firmware)
    }

    /// `MOTIONBOX.reaction_speed` now.
    fn reaction_now(&self) -> NativeSetting {
        self.runtime.value("MOTIONBOX", "reaction_speed", &self.reaction_speed)
    }

    /// `MOTION_COMPENSATION.vertical_actuators_stroke` now.
    fn stroke_now(&self) -> NativeSetting {
        self.runtime.value("MOTION_COMPENSATION", "vertical_actuators_stroke", &self.vertical_stroke_mm)
    }

    /// `PROSIMU.invert_tl` as a boolean now.
    fn invert_now(&self) -> Result<bool, String> {
        self.runtime.switch("PROSIMU", "invert_tl", &self.invert_tl)
    }
}

/// The PROSIMU driver in its four variants.
pub struct Prs200Driver {
    settings: LiveSettings<ProsimuSettings>,
    activity: LiveSettings<HostActivity>,
    board_ports: Box<dyn BoardPorts>,
    boards: SharedBoards,
    spawn_startup: StartupSpawner,
    /// The Dyadic actuator records, keyed by their position.
    dyadic: Vec<ActuatorRecord>,
    reaction: ReactionSpeed,
    /// The caller's list after the in-place edits of the last frame.
    edited: Option<Vec<i64>>,
    /// Whether the last frame wrote into the caller's list.
    wrote: bool,
    /// The model's controller count, which a connect lowers by one on every call while
    /// `enable_dyatic_tl` is off.
    controllers: BTreeMap<&'static str, i64>,
    assignment_ok: bool,
    /// The port of the Dyadic TL axis (default `''`).
    tl_port: LiveSettings<String>,
    travel: Option<CornerTravel>,
}

impl Prs200Driver {
    pub fn new(settings: LiveSettings<ProsimuSettings>, activity: LiveSettings<HostActivity>) -> Self {
        Self::with_board_ports(settings, activity, Box::new(SystemBoardPorts))
    }

    /// A driver opening its board ports through `boards` (tests).
    pub fn with_board_ports(
        settings: LiveSettings<ProsimuSettings>,
        activity: LiveSettings<HostActivity>,
        boards: Box<dyn BoardPorts>,
    ) -> Self {
        Prs200Driver {
            settings,
            activity,
            board_ports: boards,
            boards: SharedBoards::default(),
            spawn_startup: Box::new(spawn_startup_thread),
            dyadic: Vec::new(),
            reaction: ReactionSpeed::new(),
            edited: None,
            wrote: false,
            controllers: BTreeMap::new(),
            assignment_ok: false,
            tl_port: LiveSettings::default(),
            travel: None,
        }
    }

    /// The same driver starting its start-up threads through `spawner` (tests run them on a
    /// manual clock).
    pub fn with_startup_spawner(mut self, spawner: StartupSpawner) -> Self {
        self.spawn_startup = spawner;
        self
    }

    pub fn factory(settings: LiveSettings<ProsimuSettings>, activity: LiveSettings<HostActivity>) -> DriverFactory {
        Self::factory_with_tl_port(settings, activity, LiveSettings::default())
    }

    /// Every variant writes the same Dyadic TL port holder.
    pub fn with_tl_port_parameter(mut self, port: LiveSettings<String>) -> Self {
        self.tl_port = port;
        self
    }

    pub fn factory_with_tl_port(
        settings: LiveSettings<ProsimuSettings>,
        activity: LiveSettings<HostActivity>,
        port: LiveSettings<String>,
    ) -> DriverFactory {
        Box::new(move || {
            Box::new(Prs200Driver::new(settings.clone(), activity.clone()).with_tl_port_parameter(port.clone()))
        })
    }

    /// The axis assignment status.
    pub fn assignment_ok(&self) -> bool {
        self.assignment_ok
    }

    pub fn corner_travel(&self) -> Option<CornerTravel> {
        self.travel
    }

    /// The port of the Dyadic traction-loss axis found by the last TL scan, `""` when that scan found none
    /// or none ran yet (the Hardware page leaves this port out of the
    /// PRS200/VNM port lists).
    pub fn tl_port(&self) -> String {
        self.tl_port.get()
    }

    fn module(ctx: &MotionContext<'_>) -> Result<Prs200Module, MotionError> {
        Prs200Module::of(ctx.model.controller).ok_or(MotionError::NoDriver(ctx.model.controller.key()))
    }

    /// Disconnects: close both boards and drop the Dyadic axes.
    fn release(&mut self) {
        let mut boards = lock_boards(&self.boards);
        boards.a.close();
        boards.b.close();
        drop(boards);
        self.dyadic.clear();
    }

    /// Scan, power and home the Dyadic axes: the part of a connect that runs with more than one controller
    /// and an enabled Dyadic TL. `Ok(false)` is its early end: the scan left
    /// the port of record 0 empty, so 'something is wrong' is printed, 'Not connected' is stored
    /// with empty motion ports and the connect does not go on to the boards.
    ///
    /// An error ends the connect with what the steps before it stored: the records, and
    /// the Dyadic TL port once the scan itself completed.
    fn connect_dyadic(
        &mut self,
        module: Prs200Module,
        scan: ScanModule,
        slots: usize,
        ctx: &mut MotionContext<'_>,
    ) -> Result<bool, MotionError> {
        debug!("disconnect");
        self.release();
        // An empty record for key 0, or for every key below the controller count minus one
        // in the TL/surge variant.
        self.dyadic = (0..slots).map(|_| ActuatorRecord::default()).collect();
        scan_records(ctx.host, &mut self.dyadic, scan)?;
        let lines = module.connect_lines();
        let missing = |key: usize, line: u32| {
            move || MotionError::Native(format!("KeyError: {key}")).in_frame(module.connect_frame(line))
        };
        let tl_port = self.dyadic.first().ok_or_else(missing(0, lines.tl_port))?.com_port.clone();
        self.tl_port.set(tl_port.clone());
        if tl_port.is_empty() {
            python_print(&["something is wrong"]);
            ctx.link.status = LinkStatus::NotConnected;
            ctx.link.ports.clear();
            return Ok(false);
        }
        let clock = ctx.host.clock();
        if module == Prs200Module::TlSurge {
            // Every record, found or not.
            for record in &mut self.dyadic {
                move_org(record, DYADIC_HOMING_MODE, clock, scan)?;
            }
            for (key, record) in self.dyadic.iter_mut().enumerate() {
                wait_for_homing(record, key, clock, scan);
            }
            python_print(&["homing completed"]);
            ctx.link.ports.insert(0, tl_port);
            // Motion port entry 1 is the port of record 1.
            let second = self.dyadic.get(1).ok_or_else(missing(1, lines.second_port))?;
            ctx.link.ports.insert(1, second.com_port.clone());
            python_print(&["dyadic set", &ports_repr(&ctx.link.ports)]);
        } else {
            python_print(&["homing "]);
            move_org(&mut self.dyadic[0], DYADIC_HOMING_MODE, clock, scan)?;
            wait_for_homing(&mut self.dyadic[0], 0, clock, scan);
            python_print(&["homing completed"]);
            ctx.link.ports.insert(0, tl_port);
            python_print(&["dialytic set", &ports_repr(&ctx.link.ports)]);
        }
        Ok(true)
    }

    /// Open the boards whose configured port is among the system's ports. A board that fails to open
    /// is only logged; the connection test follows, unhandled, on whatever the slot
    /// holds: the new board, the board of an earlier connection (still open, or closed by a disconnect), or
    /// no board, whose attribute error ends the connect.
    fn connect_boards(&mut self, module: Prs200Module, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let [key_a, key_b] = module.board_keys();
        let lines = module.connect_lines();
        // A port setting is a plain lookup: its key error occurs at the frame line of the read.
        let lookup = |line: u32| move |detail: String| MotionError::Native(detail).in_frame(module.connect_frame(line));
        if module == Prs200Module::Sv {
            // SV variant: both port settings are read and logged before the enumeration, so a
            // missing key is an error here even when no port is listed.
            let settings = self.settings.get();
            let port1 = settings.port1_now().map_err(lookup(lines.start_scan))?;
            let port2 = settings.port2_now().map_err(lookup(lines.start_scan))?;
            debug!("start scan of the prs200a: {} prs200b: {}", native_str(&port1), native_str(&port2));
        }
        let mut boards = lock_boards(&self.boards);
        let Boards { a, b } = &mut *boards;
        for port in ctx.host.serial_ports_checked()? {
            for (first, key, slot, letter) in [(true, key_a, &mut *a, "a"), (false, key_b, &mut *b, "b")] {
                let side = usize::from(!first);
                let configured = if first { self.settings.get().port1_now() } else { self.settings.get().port2_now() }
                    .map_err(lookup(lines.port[side]))?;
                if configured.as_str() != Some(port.path.as_str()) {
                    continue;
                }
                // The Dyadic, TL/surge and PRS50 variants print these steps; the SV variant logs them
                // at debug level with the board's letter in the text.
                let sv = module == Prs200Module::Sv;
                let details = ctx.host.port_details(&port);
                if sv {
                    debug!(
                        "Trying to connect PRS200{letter} to {} {} {}",
                        port.path,
                        details.description,
                        details.hwid_text()
                    );
                } else {
                    python_print(&[
                        "Trying to connect PRS200 to",
                        &port.path,
                        &details.description,
                        details.hwid_text(),
                    ]);
                }
                // The firmware version setting is read and converted to an integer
                // before the port opens.
                let version = self
                    .settings
                    .get()
                    .firmware_now()
                    .map_err(MotionError::Native)
                    .and_then(|raw| native::to_bigint(&raw));
                let board = match version {
                    Ok(version) => self
                        .board_ports
                        .open(&port.path)
                        .map(|link| Prs200Board::new_native(link, &version))
                        .map_err(|error| python::link_error_str(&error)),
                    Err(error) => Err(error.python_str()),
                };
                match board {
                    Ok(board) => *slot = BoardSlot::Open(board),
                    Err(detail) if sv => {
                        debug!("Failed to instance PRS200{letter} in this com port {detail}")
                    }
                    Err(detail) => python_print(&["Failed to instance PRS200 in this com port", &detail]),
                }
                match slot {
                    BoardSlot::Open(_) => {
                        if sv {
                            debug!("prs200{letter} is connected");
                        } else {
                            python_print(&[&format!("prs200 {letter} is connected")]);
                        }
                        ctx.link.ports.insert(key, port.path.clone());
                    }
                    BoardSlot::Closed if sv => debug!("disconnecting {letter}"),
                    BoardSlot::Closed => python_print(&["disconnecting"]),
                    BoardSlot::Empty => {
                        return Err(MotionError::Native(
                            "AttributeError: 'NoneType' object has no attribute 'is_connected'".into(),
                        )
                        .in_frame(module.connect_frame(lines.is_connected[side])))
                    }
                }
            }
        }
        Ok(())
    }

    /// The reaction-speed check of a frame.
    fn update_speed(&mut self, module: Prs200Module, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let a = self.activity.get().live();
        let state = game_state(&a.game_running, &a.listener_running, a.motion_test_mode, module.tests_listener());
        let now = ctx.host.clock().now();
        let style = module.reaction_style(ctx.model.name);
        let mut boards = lock_boards(&self.boards);
        let Boards { a: board_a, b: board_b } = &mut *boards;
        // Each read of the reaction speed setting fails at its own frame line.
        let lines = module.reaction_lines();
        let profile = usize::from(!matches!(style, Style::Sv { sv_model: true }));
        let mut reads = 0;
        let settings = &self.settings;
        self.reaction.check_with(
            style,
            &state,
            || {
                let line = lines.reads[profile][reads.min(1)];
                reads += 1;
                let frames = match lines.calc_call {
                    Some(call) => vec![module.at(CHECK_REACTION_SPEED, call), module.at("calc_reaction_speed", line)],
                    None => vec![module.at(CHECK_REACTION_SPEED, line)],
                };
                reaction_double(&settings.get().reaction_now(), frames)
            },
            now,
            |pair| send_reaction_pair(module, settings, pair, board_a, board_b),
        )
    }

    /// Starts the start-up thread of a connect. The worker reads its current model at entry and
    /// after the five initial sends; each board send reads the current packet layout.
    fn start_init_reaction_speed(&mut self, module: Prs200Module) {
        let (boards, settings, activity) = (Arc::clone(&self.boards), self.settings.clone(), self.activity.clone());
        (self.spawn_startup)(Box::new(move |clock: &mut dyn Clock| {
            let current = || {
                let a = activity.get().live();
                game_state(&a.game_running, &a.listener_running, a.motion_test_mode, module.tests_listener())
            };
            let error_line = std::cell::Cell::new(0);
            let current_style = std::cell::Cell::new(Style::Classic);
            let mut model_read = 0;
            let mut reaction_read = 0;
            if let Err(error) = init_reaction_speed_live(
                clock,
                current,
                || {
                    model_read += 1;
                    error_line.set(match module {
                        Prs200Module::Sv => {
                            if model_read == 1 {
                                402
                            } else {
                                426
                            }
                        }
                        Prs200Module::Prs50 => {
                            if model_read == 1 {
                                182
                            } else {
                                206
                            }
                        }
                        Prs200Module::Dyadic | Prs200Module::TlSurge => 0,
                    });
                    let style = module.reaction_style_native(&settings.get().model_now())?;
                    current_style.set(style);
                    Ok(style)
                },
                || {
                    reaction_read += 1;
                    error_line.set(init_reaction_line(module, current_style.get(), reaction_read));
                    reaction_double(&settings.get().reaction_now(), Vec::new())
                },
                |pair| send_startup_pair(&boards, module, &settings, pair),
            ) {
                use std::io::Write;
                let _ = write!(
                    std::io::stderr().lock(),
                    "Exception in thread init_reaction_speed:\nTraceback (most recent call last):\n{}",
                    init_reaction_failure(module, error_line.get(), &error)
                );
            }
        }));
    }

    /// Whether the Dyadic axes are in use for this frame (more than one controller and an enabled Dyadic TL),
    /// tested at `frame`.
    fn dyadic_active(
        &self,
        module: Prs200Module,
        model: &str,
        s: &ProsimuSettings,
        frame: PyFrame,
    ) -> Result<bool, MotionError> {
        Ok(module.has_dyadic() && self.controllers.get(model).is_some_and(|&n| n > 1) && s.dyadic_enabled(frame)?)
    }

    /// The traction-loss inversion: when the model allows it and `PROSIMU.invert_tl` is on, slot 2 becomes
    /// 65536 minus itself. It is the first step of the position pass (at `frame`), written into the caller's list.
    fn tl_adjusted(
        motors: &mut LegacyValue,
        s: &ProsimuSettings,
        model: &str,
        frame: PyFrame,
    ) -> Result<bool, MotionError> {
        if allow_change_tl_dir(model) && s.invert_now().map_err(|detail| boolean_setting_error(&detail, frame))? {
            let value = native::item(motors, TL_SLOT).map_err(|e| e.in_frame(frame))?;
            let value = native::sub(&native::int(FULL_SCALE as i64), &value).map_err(|e| e.in_frame(frame))?;
            native::assign(motors, TL_SLOT, value).map_err(|e| e.in_frame(frame))?;
            return Ok(true);
        }
        Ok(false)
    }

    /// The position pass of the Dyadic and SV variants (one TL axis) and of
    /// the TL/surge variant (TL and surge axes chosen by the axis assignment).
    fn send_dyadic(
        &mut self,
        module: Prs200Module,
        motors: &LegacyValue,
        s: &ProsimuSettings,
        ctx: &mut MotionContext<'_>,
    ) -> Result<(), MotionError> {
        let clock = ctx.host.clock();
        let lines = module.axis_lines();
        let file = module.file();
        let at = |line: u32| PyFrame::new(file, "send_actuator_pos", line);
        let mut slots = Vec::with_capacity(self.dyadic.len());
        for actuator in &mut self.dyadic {
            let assigned = module != Prs200Module::TlSurge
                || assigned_key(&s.axis_assignment, &AXIS.to_string(), &actuator.sn).is_some();
            let (speed, accel) = if assigned { (DYADIC_SPEED, DYADIC_ACCEL) } else { (-1, -1) };
            if actuator.speed == -1 {
                actuator.speed = speed;
                if actuator.speed == -1 {
                    self.assignment_ok = false;
                    return Ok(());
                }
            }
            if actuator.accel == -1 {
                actuator.accel = accel;
                if actuator.accel == -1 {
                    self.assignment_ok = false;
                    return Ok(());
                }
                let (speed, accel) = (actuator.speed, actuator.accel);
                python_print(&["setting velocity to", &speed.to_string(), &accel.to_string()]);
                write_velocity(
                    actuator,
                    speed,
                    accel,
                    clock,
                    PyFrame::new(file, "write_velocity", lines.write_velocity),
                )
                .map_err(|e| e.through(at(lines.write_first)))?;
            } else if speed != actuator.speed || accel != actuator.accel {
                python_print(&["setting velocity", &actuator.speed.to_string(), &actuator.accel.to_string()]);
                write_velocity(
                    actuator,
                    speed,
                    accel,
                    clock,
                    PyFrame::new(file, "write_velocity", lines.write_velocity),
                )
                .map_err(|e| e.through(at(lines.write_changed)))?;
            }
            if module == Prs200Module::TlSurge {
                // A key that is not an integer fails inside the id lookup, called from this frame line.
                let id = assigned_id(&s.axis_assignment, &AXIS.to_string(), &actuator.sn)
                    .map_err(|e| e.in_frames([at(lines.get_id), PyFrame::new(file, "get_id", TL_SURGE_GET_ID_INT)]))?;
                if native::eq(&id, &native::int(-1))? {
                    self.assignment_ok = false;
                    return Ok(());
                }
                let mut found = None;
                for &(option, slot) in TL_SURGE_SLOTS.iter() {
                    if native::eq(&native::int(option), &id).map_err(|e| e.in_frame(at(lines.mapping)))? {
                        found = Some(slot);
                        break;
                    }
                }
                let slot = found.ok_or_else(|| {
                    MotionError::Native(format!("KeyError: {}", native::str_of(&id))).in_frame(at(lines.mapping))
                })?;
                slots.push(slot);
            }
        }
        self.assignment_ok = true;
        if module != Prs200Module::TlSurge {
            slots = vec![TL_SLOT];
        }
        for (actuator, slot) in self.dyadic.iter_mut().zip(slots) {
            let statement = at(lines.position_map);
            let value = native::item(motors, slot).map_err(|e| e.in_frame(statement))?;
            // The slot rescaled from 0..65536 to 0..10000, negated and truncated.
            let mapped = native::map([
                &value,
                &native::int(0),
                &native::int(FULL_SCALE as i64),
                &native::int(0),
                &native::int(DYADIC_STROKE as i64),
            ])
            .map_err(|e| e.in_frame(statement))?;
            let position = native::trunc_float(-mapped)?;
            let link = actuator.link("move_abs_integer")?;
            let packed = native::pack_i32(&position, true)
                .map_err(|e| e.in_frame(crate::motion::scn6::tmbs::MOVE_ABS_INTEGER_PACK))?;
            link.move_absolute(AXIS, i32::from_be_bytes(packed));
        }
        Ok(())
    }

    /// The two board frames of a stream or test frame; an error of either is ignored on its own: each
    /// reads its four slots, then the board's position frame reduces each to 16 bits.
    fn send_boards(&mut self, module: Prs200Module, motors: &LegacyValue, model: &str, motor_count: usize) {
        let a_frame: [Option<usize>; 4] = match module {
            Prs200Module::Dyadic | Prs200Module::Sv if self.controllers.get(model) == Some(&1) && motor_count == 3 => {
                [Some(1), Some(0), Some(2), None]
            }
            _ => [Some(1), Some(0), Some(3), Some(4)],
        };
        let b_frame = match module {
            Prs200Module::Prs50 if model == SV_RK => [Some(5), Some(5), Some(2), Some(5)],
            Prs200Module::Prs50 => [Some(1), Some(0), Some(2), Some(4)],
            _ => [Some(1), Some(0), Some(3), Some(4)],
        };
        let mut boards = lock_boards(&self.boards);
        let Boards { a, b } = &mut *boards;
        for (board, frame) in [(a, a_frame), (b, b_frame)] {
            let Some(board) = board.open() else {
                continue;
            };
            let values: Result<Vec<LegacyValue>, MotionError> =
                frame.iter().map(|slot| slot.map_or(Ok(native::int(0)), |slot| native::item(motors, slot))).collect();
            if let Ok(values) = values {
                let _ = board.send_position_native(&values);
            }
        }
    }

    /// The actuator positions of a stream frame at `frame`: four entries, each
    /// its slot rescaled from 0..65535 to 0..the vertical stroke setting as an integer, for
    /// front-left `m[1]`, front-right `m[0]`, rear-left `m[3]` and rear-right `m[4]`, assigned once all exist.
    fn publish_travel(&mut self, motors: &LegacyValue, frame: PyFrame) -> Result<(), MotionError> {
        let mut corners = [0.0; 4];
        for (corner, slot) in corners.iter_mut().zip([1, 0, 3, 4]) {
            let value = native::item(motors, slot).map_err(|e| e.in_frame(frame))?;
            let stroke = self
                .settings
                .get()
                .stroke_now()
                .map_err(MotionError::Native)
                .and_then(|raw| native::to_int(&raw))
                .map_err(|e| e.in_frame(frame))?;
            *corner = native::map([&value, &native::int(0), &native::int(65_535), &native::int(0), &stroke])
                .map_err(|e| e.in_frame(frame))?;
        }
        let [front_left, front_right, rear_left, rear_right] = corners;
        self.travel = Some(CornerTravel { front_left, front_right, rear_left, rear_right });
        Ok(())
    }

    /// Common body of a stream frame and a test frame, on the caller's list.
    ///
    /// The Dyadic and SV variants run the position pass before they build
    /// the actuator positions; the TL/surge variant builds them first and runs
    /// the position pass after it. An error of either step leaves the other undone.
    fn frame(&mut self, motors: &mut LegacyValue, test: bool, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let module = Self::module(ctx)?;
        let model = ctx.model.name;
        let lines = module.frame_lines(test);
        let at = |line: u32| PyFrame::new(module.file(), lines.function, line);
        self.update_speed(module, ctx).map_err(|e| e.through(at(lines.check_reaction_speed)))?;
        let s = self.settings.get();
        if test {
            let a = self.activity.get().live();
            if !a.motion_test_mode && a.game_running == IDLE {
                // The idle overrides are made in the caller's list.
                for slot in [0, 1, 3, 4] {
                    native::assign(motors, slot, native::int(IDLE_TEST_POSITION))?;
                    self.wrote = true;
                }
                native::assign(motors, TL_SLOT, native::int(module.idle_test_tl()))?;
            }
        }
        let travel_first = module == Prs200Module::TlSurge;
        if !test && travel_first {
            self.publish_travel(motors, at(lines.stroke))?;
        }
        if self.dyadic_active(module, model, &s, at(lines.enable))? {
            // The position pass: the TL inversion is made in the caller's list.
            let axis = PyFrame::new(module.file(), "send_actuator_pos", module.axis_lines().invert);
            let sent = Self::tl_adjusted(motors, &s, model, axis).and_then(|_| {
                // The `&[i64]` callers take the list as edited from here on.
                self.wrote = true;
                self.send_dyadic(module, motors, &s, ctx)
            });
            sent.map_err(|e| e.through(at(lines.send_actuator_pos)))?;
        } else {
            self.wrote = true;
        }
        if !test && !travel_first {
            self.publish_travel(motors, at(lines.stroke))?;
        }
        self.send_boards(module, motors, model, ctx.model.motors);
        Ok(())
    }

    /// An `&[i64]` frame through the dynamic-value path; the list as the path left it is the edited
    /// frame.
    fn frame_compat(&mut self, motors: &[i64], test: bool, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.wrote = false;
        let (result, list) = native::compat(motors, |list| self.frame(list, test, ctx));
        self.edited = self.wrote.then(|| native::edited_vec(&list, motors));
        result
    }
}

/// The board sends of the reaction-speed check: board A (unless the variant first tests whether it exists), then
/// board B when it exists. A closed board is an error; errors are not handled.
fn send_reaction_pair(
    module: Prs200Module,
    settings: &LiveSettings<ProsimuSettings>,
    pair: Pair,
    board_a: &mut BoardSlot,
    board_b: &mut BoardSlot,
) -> Result<(), MotionError> {
    // The frame line of the check an error passes; a send to a board that was never opened
    // fails at that line itself. A write on a closed board carries the serial frame; a system
    // error of the port keeps no frames.
    let lines = module.reaction_lines();
    let left_at = |side: usize| {
        let frame = module.at(CHECK_REACTION_SPEED, lines.send[side]);
        move |e: MotionError| match e {
            MotionError::Native(detail) if detail == NO_BOARD => MotionError::Native(detail).in_frame(frame),
            other => other.through(frame),
        }
    };
    if !(module.guards_board_a() && matches!(board_a, BoardSlot::Empty)) {
        board_a.send_speed_current(module, settings, pair).map_err(left_at(0))?;
    }
    if !matches!(board_b, BoardSlot::Empty) {
        board_b.send_speed_current(module, settings, pair).map_err(left_at(1))?;
    }
    Ok(())
}

const CHECK_REACTION_SPEED: &str = "check_reaction_speed";

/// Writes an actuator's velocity: one TMBS velocity write, then remember the values.
///
/// `frame` is the variant's velocity write at the line of its protocol call: a reply
/// that is not hexadecimal is a value error through it.
fn write_velocity(
    actuator: &mut ActuatorRecord,
    speed: i64,
    accel: i64,
    clock: &mut dyn super::clock::Clock,
    frame: PyFrame,
) -> Result<(), MotionError> {
    actuator
        .link("write_velocity")
        .map_err(|e| e.in_frame(frame))?
        .action(AXIS, &Command::Velocity { speed, accel }, clock)
        .map_err(|e| super::scn6::axis::uncaught(e).through(frame))?;
    actuator.speed = speed;
    actuator.accel = accel;
    Ok(())
}

impl MotionDriver for Prs200Driver {
    /// Connects: optional Dyadic axes first, then the boards on the
    /// configured ports; connected when every controller of the (possibly lowered) count was found.
    fn connect(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let module = Self::module(ctx)?;
        // The caller connects only while the motion switch is on and no motion error is set,
        // so the gate on those two values holds.
        debug!("starting");
        debug!("motion_switch is on and no error");
        let s = self.settings.get();
        let model = ctx.model.name;
        let lines = module.connect_lines();
        let disabled = module != Prs200Module::Prs50 && !s.dyadic_enabled(module.connect_frame(lines.enable[0]))?;
        let count = self.controllers.entry(model).or_insert(ctx.model.controllers as i64);
        if disabled {
            *count -= 1;
        }
        let count = *count;
        // Every variant logs the count, PRS50 included.
        debug!("number of controllers {count}");
        if let Some(scan) = module.scan_module() {
            if count > 1 && self.settings.get().dyadic_enabled(module.connect_frame(lines.enable[1]))? {
                let slots = match module {
                    Prs200Module::TlSurge => usize::try_from(count - 1).unwrap_or(0),
                    _ => 1,
                };
                if !self.connect_dyadic(module, scan, slots, ctx)? {
                    return Ok(());
                }
            }
        }
        self.connect_boards(module, ctx)?;
        if ctx.link.ports.len() as i64 != count {
            ctx.link.status = LinkStatus::NotConnected;
            ctx.link.ports.clear();
            return Ok(());
        }
        ctx.link.status = LinkStatus::Connected;
        self.start_init_reaction_speed(module);
        Ok(())
    }

    /// Disconnects: close the boards, drop the Dyadic records.
    fn disconnect(&mut self, _ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.release();
        Ok(())
    }

    fn send_stream(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.frame_compat(motors, false, ctx)
    }

    /// A stream frame on the caller's list.
    fn send_stream_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.frame(motors, false, ctx)
    }

    /// A test frame on the caller's list.
    fn send_test_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.frame(motors, true, ctx)
    }

    /// A test frame: while idle and not in test mode the corner actuators go to 250 and the TL slot
    /// to 32768 (PRS50: 0).
    fn send_test(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.frame_compat(motors, true, ctx)
    }

    fn actuators_position(&self) -> Option<ActuatorPositions> {
        self.travel.map(CornerTravel::to_positions)
    }

    /// The model's controller count as the last connect left it: lowered by one on every call while
    /// `enable_dyatic_tl` is off; the table value before the first call.
    fn actuators_travel(&self) -> Option<CornerTravel> {
        self.travel
    }

    fn take_edited_frame(&mut self) -> Option<Vec<i64>> {
        self.edited.take()
    }

    fn expected_controllers(&self, model: &ModelSpec) -> Option<i64> {
        self.controllers.get(model.name).copied()
    }

    /// The actuator records (the Dyadic TL axes), the axis assignment status and
    /// the Dyadic TL port as the Hardware page reads them.
    fn assignment(&self) -> Option<super::AxisAssignment> {
        Some(super::AxisAssignment {
            actuators: self
                .dyadic
                .iter()
                .enumerate()
                .map(|(key, record)| super::AssignableActuator {
                    key,
                    axis: record.axis.clone(),
                    com_port: record.com_port.clone(),
                    sn: record.sn.clone(),
                })
                .collect(),
            status: self.assignment_ok,
            tl_port: self.tl_port.get(),
        })
    }

    fn describe(&self) -> String {
        let boards = lock_boards(&self.boards);
        let ports: Vec<&str> = [&boards.a, &boards.b]
            .into_iter()
            .filter_map(|slot| match slot {
                BoardSlot::Open(board) => Some(board.port()),
                _ => None,
            })
            .chain(self.dyadic.iter().map(|record| record.com_port.as_str()).filter(|port| !port.is_empty()))
            .collect();
        format!("PROSIMU PRS200 on {}", ports.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::board::position_frame;
    use super::*;
    use crate::motion::driver_support::testing::{ftdi_port, ScriptedLink, Written};
    use crate::motion::scn6::axis::testing::{scn6_device, with_velocity};
    use crate::motion::scn6::tmbs::{pack, Command};
    use crate::motion::testing::FakeHost;
    use crate::motion::{motion_model, LinkState};
    use crate::serial::{Link, LinkError};
    use std::sync::{Arc, Mutex};

    const P1: &str = "/dev/ttyUSB5";
    const P2: &str = "/dev/ttyUSB6";
    const TL: &str = "/dev/ttyUSB3";
    const SURGE: &str = "/dev/ttyUSB4";

    /// Board ports: every write recorded per path; `fail_open` / `fail_writes` name paths that fail.
    #[derive(Default, Clone)]
    struct Boards {
        written: Arc<Mutex<BTreeMap<String, Written>>>,
        fail_open: Arc<Mutex<Vec<String>>>,
        fail_writes: Arc<Mutex<Vec<String>>>,
    }

    impl BoardPorts for Boards {
        fn open(&mut self, path: &str) -> Result<Box<dyn Link>, LinkError> {
            if self.fail_open.lock().unwrap().iter().any(|p| p == path) {
                return Err(LinkError::Io(std::io::Error::other("busy")));
            }
            let mut link = ScriptedLink::silent(path);
            link.fail_writes = self.fail_writes.lock().unwrap().iter().any(|p| p == path);
            self.written.lock().unwrap().insert(path.into(), link.written.clone());
            Ok(Box::new(link))
        }
    }

    impl Boards {
        fn written(&self, path: &str) -> Vec<Vec<u8>> {
            self.written.lock().unwrap().get(path).map(|w| w.lock().unwrap().clone()).unwrap_or_default()
        }
    }

    struct Rig {
        driver: Prs200Driver,
        host: FakeHost,
        link: LinkState,
        boards: Boards,
        settings: LiveSettings<ProsimuSettings>,
        model: &'static str,
    }

    impl Rig {
        fn new(model: &'static str, mut settings: ProsimuSettings) -> Self {
            let mut host = FakeHost::default();
            host.ports.push(ftdi_port(P1));
            host.ports.push(ftdi_port(P2));
            // One SCN6 per Dyadic slot of the model (the scan keeps the last match of a slot, see
            // `scan_with_one_slot_keeps_the_last_controller`).
            let scn6: &[(&str, u32)] = match model {
                "T1000-6M PRS200 RK" => &[(TL, 0x11), (SURGE, 0x22)],
                _ => &[(TL, 0x11)],
            };
            for &(path, sn) in scn6 {
                host.ports.push(ftdi_port(path));
                host = host.device(path, with_velocity(scn6_device(sn, 7), 5000, 80));
            }
            // Board ports answer nothing on TMBS: make them non-SCN6 for the Dyadic scan.
            let boards = Boards::default();
            settings.model = Ok(model.into());
            let settings = LiveSettings::new(settings);
            let activity = LiveSettings::new(HostActivity::default());
            // The start-up threads are never run.
            let driver = Prs200Driver::with_board_ports(settings.clone(), activity, Box::new(boards.clone()))
                .with_startup_spawner(Box::new(|_job| {}));
            Rig { driver, host, link: LinkState::default(), boards, settings, model }
        }
        fn call<R>(&mut self, f: impl FnOnce(&mut Prs200Driver, &mut MotionContext<'_>) -> R) -> R {
            let spec = motion_model(self.model, false).unwrap();
            let mut ctx = MotionContext { model: spec, link: &mut self.link, host: &mut self.host };
            f(&mut self.driver, &mut ctx)
        }
        fn connect(&mut self) {
            self.link.ports.clear();
            self.call(|d, ctx| d.connect(ctx)).unwrap();
        }
        fn try_stream(&mut self, motors: &[i64]) -> Result<(), MotionError> {
            self.call(|d, ctx| d.send_stream(motors, ctx))
        }
        fn stream(&mut self, motors: &[i64]) {
            self.try_stream(motors).unwrap();
        }
    }

    fn ports(port1: &str, port2: &str) -> ProsimuSettings {
        ProsimuSettings {
            port1: Ok(port1.into()),
            port2: Ok(port2.into()),
            vertical_stroke_mm: Ok(LegacyValue::Int(100)),
            ..ProsimuSettings::default()
        }
    }

    fn positions(frames: &[Vec<u8>]) -> Vec<Vec<u8>> {
        frames.iter().filter(|f| f[1] == 0x02).cloned().collect()
    }

    #[test]
    fn single_board_model_connects_on_its_port() {
        // T1000-2M PRS200: one controller → no Dyadic; PRS200 on prs200_com_port1, motion port entry 1.
        let mut rig = Rig::new("T1000-2M PRS200", ports(P1, ""));
        rig.connect();
        assert!(rig.link.is_connected());
        assert_eq!(rig.link.ports.get(&1).map(String::as_str), Some(P1));
        assert!(rig.host.log(TL).opens.is_empty());
    }

    #[test]
    fn tl_model_finds_the_dyadic_axis_and_homes_it_with_mode_07() {
        // T1000-3M PRS200 (2 controllers = PRS200 + TL): motion ports {0: TL, 1: PRS200}.
        let mut rig = Rig::new("T1000-3M PRS200", ports(P1, ""));
        assert_eq!(rig.driver.tl_port(), "");
        rig.connect();
        assert!(rig.link.is_connected());
        assert_eq!(rig.link.ports.get(&0).map(String::as_str), Some(TL));
        // The Dyadic TL port is the port of record 0.
        assert_eq!(rig.driver.tl_port(), TL);
        assert!(rig.host.log(TL).written().contains(&pack(0, "o0700000000")));
    }

    #[test]
    fn stream_routes_slots_to_board_channels() {
        // A stream frame: board A gets (m1, m0, m3, m4); 3-motor single board: (m1, m0, m2, 0).
        let mut rig = Rig::new("T1000-5M PRS200 (Upgrade)", ports(P1, P2));
        rig.settings.update(|s| s.enable_dyadic_tl = Ok(false));
        rig.connect(); // 3 → 2: PRS200 + PRS50
        assert!(rig.link.is_connected());
        let m = [100, 200, 300, 400, 500, 600];
        rig.stream(&m);
        let a = positions(&rig.boards.written(P1));
        assert_eq!(a.last().unwrap(), &position_frame(3, [200, 100, 400, 500]));
        let b = positions(&rig.boards.written(P2));
        assert_eq!(b.last().unwrap(), &position_frame(3, [200, 100, 400, 500]));
        // The actuator positions: FL m1, FR m0, RL m3, RR m4.
        let t = rig.driver.corner_travel().unwrap();
        assert!((t.front_left - 200.0 * 100.0 / 65535.0).abs() < 1e-9);
        assert!((t.rear_right - 500.0 * 100.0 / 65535.0).abs() < 1e-9);

        let mut rig = Rig::new("T1000-3M PRS200", ports(P1, ""));
        rig.settings.update(|s| s.enable_dyadic_tl = Ok(false));
        rig.connect(); // 2 → 1
        rig.stream(&m);
        let a = positions(&rig.boards.written(P1));
        assert_eq!(a.last().unwrap(), &position_frame(3, [200, 100, 300, 0]));
    }

    #[test]
    fn tl_axis_gets_velocity_once_then_negative_scaled_positions() {
        // The position pass: one velocity write (5000, 80); the position is m2 rescaled from 0..65536 to 0..10000, negated.
        let mut rig = Rig::new("T1000-3M PRS200", ports(P1, ""));
        rig.connect();
        rig.stream(&[0, 0, 32768, 0, 0, 0]);
        rig.stream(&[0, 0, 65535, 0, 0, 0]);
        let w = rig.host.log(TL).written();
        let velocity = pack(0, &Command::Velocity { speed: 5000, accel: 80 }.text());
        assert_eq!(w.iter().filter(|f| **f == velocity).count(), 1);
        assert!(w.contains(&pack(0, &Command::MoveAbsolute(-5000).text())));
        assert_eq!(w.last().unwrap(), &pack(0, &Command::MoveAbsolute(-9999).text()));
    }
}
