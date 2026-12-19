//! Joystick motion: a joystick or wheel drives the rig directly (listener `joy`).
//!
//! A profile assigns controller inputs to seven controls (pitch front/back, roll left/right, yaw left/right,
//! speed). A mapping thread maps the controller state of the latest input pass
//! into deflections of -10..10 (speed 0..100) on its own period, and the channel getters read
//! the current deflections. Production controller state comes from [`JoystickInputs`], fed by SDL2
//! ([`sdl`]) on the joystick polling worker. The evdev reader remains a compatibility helper.

pub mod evdev;
pub mod page;
mod raw;
pub mod sdl;

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use openrigcue_model::native_value::LegacyValue;
use openrigcue_model::Telemetry;

use crate::udp_flight::clear_listener_channels;
use crate::udp_flight::python::{map_range, parse_int_text, PyInt};
use crate::{Source, SourceError};

/// Listener id.
pub const ID: &str = "joy";

/// Full-scale controller values (SDL's signed 16-bit axis range).
pub(crate) const AXIS_MIN: f64 = -32768.0;
pub(crate) const AXIS_MAX: f64 = 32767.0;
/// Value a button press writes, unscaled.
const BUTTON_PRESSED: f64 = 32767.0;
/// Published speed never drops below this.
const MIN_SPEED: f64 = 2.0;
/// Engine sound: speed 0..100 maps to 0..10900 rpm, at least 401; `max_rpm` is fixed.
const RPM_AT_FULL_SPEED: f64 = 10900.0;
const MIN_RPM: f64 = 401.0;
const MAX_RPM: f64 = 11000.0;
/// Speed deflection range.
const SPEED_RANGE: f64 = 100.0;

/// The profile keys the mapping tables know (`front`, `back`, `left`, `right`, `rotate_left`,
/// `rotate_right`, `speed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum JoystickControl {
    PitchFront,
    PitchBack,
    RollLeft,
    RollRight,
    YawLeft,
    YawRight,
    Speed,
}

impl JoystickControl {
    /// The control a profile key names; `None` for any other key,
    /// which the mapping tables never match.
    pub fn from_profile_key(key: &str) -> Option<Self> {
        Some(match key {
            "front" => JoystickControl::PitchFront,
            "back" => JoystickControl::PitchBack,
            "left" => JoystickControl::RollLeft,
            "right" => JoystickControl::RollRight,
            "rotate_left" => JoystickControl::YawLeft,
            "rotate_right" => JoystickControl::YawRight,
            "speed" => JoystickControl::Speed,
            _ => return None,
        })
    }
}

/// The assignment `type`, as far as the mapping pass tests it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    /// `'button'`: button events drive the control.
    Button,
    /// `'axis >'`: the positive half (dual-axis mode).
    AxisPositive,
    /// `'axis <'`: the negative half (dual-axis mode).
    AxisNegative,
    /// Any other text (the Joystick page also stores `'axis'`): no type test matches, so only single-axis mode
    /// reads the input.
    Other,
}

impl InputKind {
    /// Exact-string match of the stored `type`.
    pub fn from_stored(text: &str) -> Self {
        match text {
            "button" => InputKind::Button,
            "axis >" => InputKind::AxisPositive,
            "axis <" => InputKind::AxisNegative,
            _ => InputKind::Other,
        }
    }
}

/// The assignment `mode`, as far as the mapping pass tests it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisMode {
    /// `'Single Axis'`: the full axis travel spans the control's range.
    Single,
    /// `'Dual Axis'`: one half of the axis drives the control.
    Dual,
    /// Any other text: axis values are ignored (button events still apply).
    Other,
}

impl AxisMode {
    /// Exact-string match of the stored `mode`.
    pub fn from_stored(text: &str) -> Self {
        match text {
            "Single Axis" => AxisMode::Single,
            "Dual Axis" => AxisMode::Dual,
            _ => AxisMode::Other,
        }
    }
}

/// A stored assignment whose `trigger` is not an integer: reaching it ends the mapping thread.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("joystick assignment {key:?}: trigger {trigger:?} is not an integer")]
pub struct InvalidTrigger {
    pub key: String,
    pub trigger: String,
}

/// One profile entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoystickAssignment {
    pub control: JoystickControl,
    /// Controller name as the input backend reports it.
    pub device: String,
    pub kind: InputKind,
    /// Axis or button index on that controller (`trigger`).
    pub index: u32,
    pub mode: AxisMode,
    /// Negate a single-axis value before mapping (`invert_axis`).
    pub invert: bool,
}

impl JoystickAssignment {
    /// Converts a stored profile entry (`joystick`, `type`, `trigger`, `mode`,
    /// `invert_axis`) with the string semantics of the mapping pass.
    ///
    /// `Ok(None)` for an entry that can never act: a key the mapping tables do not know, or a trigger no input
    /// index equals (negative or beyond `u32`). An unknown `type` or `mode` is kept (see [`InputKind::Other`],
    /// [`AxisMode::Other`]): the other half of the entry still works. A non-integer trigger is an error.
    pub fn from_stored(
        key: &str,
        joystick: &str,
        kind: &str,
        trigger: &str,
        mode: &str,
        invert_axis: bool,
    ) -> Result<Option<Self>, InvalidTrigger> {
        let index = match parse_int_text(trigger) {
            Some(PyInt::Small(value)) => u32::try_from(value).ok(),
            Some(PyInt::Large) => None,
            None => return Err(InvalidTrigger { key: key.to_owned(), trigger: trigger.to_owned() }),
        };
        let (Some(control), Some(index)) = (JoystickControl::from_profile_key(key), index) else {
            return Ok(None);
        };
        Ok(Some(JoystickAssignment {
            control,
            device: joystick.to_owned(),
            kind: InputKind::from_stored(kind),
            index,
            mode: AxisMode::from_stored(mode),
            invert: invert_axis,
        }))
    }
}

/// A named set of assignments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JoystickProfile {
    pub name: String,
    pub assignments: Vec<JoystickAssignment>,
}

/// Shared settings read by the independent mapping thread at the start of each pass.
#[derive(Debug, Clone, PartialEq)]
pub struct JoystickRuntime {
    pub enabled: bool,
    pub name: String,
    pub profile: Option<openrigcue_config::import::value::LegacyValue>,
}

/// Selected SQLite lookup for the enabled mapping pass. Status/poll refreshes
/// read only shared settings, so they cannot decode a profile or consume its SQL error.
type ProfileLookup =
    Arc<dyn Fn(&str) -> Result<Option<openrigcue_config::import::value::LegacyValue>, String> + Send + Sync>;
type FeatureLookup = Arc<dyn Fn(&str) -> Option<LegacyValue> + Send + Sync>;

/// Access to live shared settings, with an optional canonical mapping-time dictionary.
#[derive(Clone)]
pub struct JoystickRuntimeReader {
    globals: Arc<dyn Fn() -> JoystickRuntime + Send + Sync>,
    profile_lookup: Option<ProfileLookup>,
    feature_lookup: Option<FeatureLookup>,
}

impl JoystickRuntimeReader {
    pub fn new(read: impl Fn() -> JoystickRuntime + Send + Sync + 'static) -> Self {
        Self { globals: Arc::new(read), profile_lookup: None, feature_lookup: None }
    }

    pub fn with_profile_lookup(
        read: impl Fn() -> JoystickRuntime + Send + Sync + 'static,
        profile: impl Fn(&str) -> Result<Option<openrigcue_config::import::value::LegacyValue>, String>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self { globals: Arc::new(read), profile_lookup: Some(Arc::new(profile)), feature_lookup: None }
    }

    /// Required CUSTOM_FEATURES values, read only by the relevant channel getter.
    pub fn with_feature_lookup(mut self, read: impl Fn(&str) -> Option<LegacyValue> + Send + Sync + 'static) -> Self {
        self.feature_lookup = Some(Arc::new(read));
        self
    }

    /// Outer None retains numeric options; Some(None) is a failed required lookup.
    pub fn read_feature(&self, key: &str) -> Option<Option<LegacyValue>> {
        self.feature_lookup.as_ref().map(|read| read(key))
    }
}

impl std::fmt::Debug for JoystickRuntimeReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("JoystickRuntimeReader")
    }
}

/// Behaviour switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoystickOptions {
    /// Publish roll as lateral acceleration too (`CUSTOM_FEATURES.sway_when_roll_joy`).
    pub sway_when_roll: bool,
    /// Publish pitch as longitudinal acceleration too (`CUSTOM_FEATURES.surge_when_pitch_joy`).
    pub surge_when_pitch: bool,
    /// Whether the numeric compatibility replay reads pitch as an angle. Typed dispatch updates stored pitch
    /// when it actually requests `pitch`; requesting `pitch_rate` does not perform that mutation.
    pub pitch_read_as_angle: bool,
}

impl Default for JoystickOptions {
    fn default() -> Self {
        JoystickOptions { sway_when_roll: false, surge_when_pitch: false, pitch_read_as_angle: true }
    }
}

/// Current state of one controller.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerState {
    /// Axis index → value in -32768..=32767.
    pub axes: BTreeMap<u32, i32>,
    /// Button index → latest press (`true`) or release since the last poll.
    pub button_events: BTreeMap<u32, bool>,
}

/// One controller's published input pass: current axes
/// and the latest value of each button that sent an event during that SDL pass.
/// The older direct injection helpers can retain button values between passes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerView {
    /// Axis index → value in -32768..=32767.
    pub axes: BTreeMap<u32, i32>,
    /// Button index → pressed by its last event.
    pub buttons: BTreeMap<u32, bool>,
}

/// Button events not yet taken by one reader, by controller name.
type PendingEvents = BTreeMap<String, BTreeMap<u32, bool>>;

/// One controller event, as the SDL event queue delivers it
/// (`SDL_JOYDEVICEADDED`, `SDL_JOYDEVICEREMOVED`, `SDL_JOYAXISMOTION`, `SDL_JOYHATMOTION`, `SDL_JOYBUTTONDOWN/UP`),
/// plus other events whose instance lookup succeeds and reaches the common shortcut tail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoystickEvent {
    Added { controller: String },
    Removed { controller: String },
    Axis { controller: String, index: u32, value: i32 },
    Hat { controller: String, index: u32 },
    Button { controller: String, index: u32, pressed: bool },
    Other { controller: String },
}

/// Longest backlog of one event stream; later events are dropped, as SDL drops events once its queue holds
/// `SDL_MAX_QUEUED_EVENTS` (65535).
const MAX_QUEUED_EVENTS: usize = 65_535;

#[derive(Debug, Default)]
struct InputState {
    enumeration: u64,
    initial_axes: BTreeMap<String, BTreeMap<u32, i32>>,
    last_axes: BTreeMap<String, BTreeMap<u32, i32>>,
    native_joysticks: Option<serde_json::Map<String, serde_json::Value>>,
    controllers: BTreeMap<String, ControllerView>,
    /// Connected devices by name, in connection order; a name appears once per device.
    devices: Vec<String>,
    /// Every reader's pending button events; a dropped reader is forgotten at the next event.
    readers: Vec<Weak<Mutex<PendingEvents>>>,
    /// Every ordered stream's pending events; a dropped stream is forgotten at the next event.
    streams: Vec<Weak<Mutex<Vec<JoystickEvent>>>>,
}

impl InputState {
    fn publish(&mut self, event: JoystickEvent) {
        self.streams.retain(|stream| match stream.upgrade() {
            Some(pending) => {
                let mut pending = pending.lock().unwrap_or_else(PoisonError::into_inner);
                if pending.len() < MAX_QUEUED_EVENTS {
                    pending.push(event.clone());
                }
                true
            }
            None => false,
        });
    }
}

/// Controller states by controller name, shared between an input backend and the readers (the joystick listener,
/// the 4D recorder, the Joystick page).
#[derive(Debug, Clone, Default)]
pub struct JoystickInputs {
    state: Arc<Mutex<InputState>>,
}

impl JoystickInputs {
    fn lock(&self) -> std::sync::MutexGuard<'_, InputState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records a device the backend opened, before any of its events.
    pub fn connect(&self, controller: &str) {
        let mut state = self.lock();
        state.enumeration = state.enumeration.wrapping_add(1);
        state.initial_axes = state.controllers.iter().map(|(name, view)| (name.clone(), view.axes.clone())).collect();
        state.devices.push(controller.to_owned());
        state.publish(JoystickEvent::Added { controller: controller.to_owned() });
    }

    /// Records the current value of an axis.
    pub fn set_axis(&self, controller: &str, index: u32, value: i32) {
        let mut state = self.lock();
        state.initial_axes.entry(controller.to_owned()).or_default().entry(index).or_insert(value);
        state.controllers.entry(controller.to_owned()).or_default().axes.insert(index, value);
    }

    /// Records an axis movement the device reported: the value, plus an event for the ordered streams.
    pub fn axis_event(&self, controller: &str, index: u32, value: i32) {
        let mut state = self.lock();
        state.last_axes.entry(controller.to_owned()).or_default().insert(index, value);
        state.controllers.entry(controller.to_owned()).or_default().axes.insert(index, value);
        state.publish(JoystickEvent::Axis { controller: controller.to_owned(), index, value });
    }

    /// Records a hat movement (an event for the ordered streams only; hats are not axes here, as in SDL).
    pub fn hat_event(&self, controller: &str, index: u32) {
        self.lock().publish(JoystickEvent::Hat { controller: controller.to_owned(), index });
    }

    /// Records a button press or release.
    pub fn button_event(&self, controller: &str, index: u32, pressed: bool) {
        let mut state = self.lock();
        state.controllers.entry(controller.to_owned()).or_default().buttons.insert(index, pressed);
        state.readers.retain(|reader| match reader.upgrade() {
            Some(pending) => {
                lock_pending(&pending).entry(controller.to_owned()).or_default().insert(index, pressed);
                true
            }
            None => false,
        });
        state.publish(JoystickEvent::Button { controller: controller.to_owned(), index, pressed });
    }

    /// Forgets a device that was unplugged; its state goes once no device of that name is left.
    pub fn remove(&self, controller: &str) {
        let mut state = self.lock();
        state.enumeration = state.enumeration.wrapping_add(1);
        if let Some(position) = state.devices.iter().position(|name| name == controller) {
            state.devices.remove(position);
        }
        if !state.devices.iter().any(|name| name == controller) {
            state.controllers.remove(controller);
        }
        state.publish(JoystickEvent::Removed { controller: controller.to_owned() });
    }

    /// The connected devices by name, in connection order.
    pub fn devices(&self) -> Vec<String> {
        self.lock().devices.clone()
    }

    /// The current state of every controller.
    pub fn snapshot(&self) -> BTreeMap<String, ControllerView> {
        self.lock().controllers.clone()
    }

    /// The state read by the Joystick page. An enumeration changes the opaque handle identity even
    /// when the same named controller returns, as each enumeration opens a new SDL_Joystick.
    pub fn page_snapshot(&self) -> serde_json::Value {
        use serde_json::{json, Map, Value};
        let state = self.lock();
        let mut joysticks = Map::new();
        for (index, name) in state.devices.iter().enumerate() {
            let axes = state.controllers.get(name).map(|v| v.axes.len()).unwrap_or(0);
            joysticks.insert(
                name.clone(),
                json!({
                    "name": name, "joystick": state.enumeration, "num_axis": axes, "index": index,
                    "initial_axis_value": state.initial_axes.get(name),
                }),
            );
        }
        let values: Map<String, Value> = state
            .controllers
            .iter()
            .map(|(name, view)| (name.clone(), json!({"button": view.buttons, "axis": view.axes})))
            .collect();
        let last: Map<String, Value> =
            state.last_axes.iter().map(|(name, axes)| (name.clone(), json!({"axis": axes}))).collect();
        json!({"joysticks": state.native_joysticks.as_ref().unwrap_or(&joysticks), "state": values, "last_state": last})
    }

    pub fn clear_last_state(&self) {
        self.lock().last_axes.clear();
    }

    /// A reader that receives every button event from now on.
    pub fn reader(&self) -> JoystickReader {
        let pending = Arc::new(Mutex::new(PendingEvents::new()));
        self.lock().readers.push(Arc::downgrade(&pending));
        JoystickReader { inputs: self.clone(), pending }
    }

    /// A stream that receives every event from now on, in order (used by the hotkey runtime).
    pub fn events(&self) -> JoystickEvents {
        let pending = Arc::new(Mutex::new(Vec::new()));
        self.lock().streams.push(Arc::downgrade(&pending));
        JoystickEvents { pending }
    }
}

/// An ordered event stream of [`JoystickInputs`].
#[derive(Debug)]
pub struct JoystickEvents {
    pending: Arc<Mutex<Vec<JoystickEvent>>>,
}

impl JoystickEvents {
    /// The events since the last call, oldest first.
    pub fn take(&self) -> Vec<JoystickEvent> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn lock_pending(pending: &Mutex<PendingEvents>) -> std::sync::MutexGuard<'_, PendingEvents> {
    pending.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One consumer of the inputs. SDL readers see the latest shared pass;
/// older direct injection helpers retain their pending-event compatibility queue.
#[derive(Debug)]
pub struct JoystickReader {
    inputs: JoystickInputs,
    pending: Arc<Mutex<PendingEvents>>,
}

impl JoystickReader {
    /// Current axes and the SDL pass's buttons (or queued direct-injection events).
    pub fn take(&self) -> BTreeMap<String, ControllerState> {
        let mut events = std::mem::take(&mut *lock_pending(&self.pending));
        let state = self.inputs.lock();
        let native = state.native_joysticks.is_some();
        let mut controllers: BTreeMap<String, ControllerState> = state
            .controllers
            .iter()
            .map(|(name, view)| {
                let button_events = if native { view.buttons.clone() } else { events.remove(name).unwrap_or_default() };
                (name.clone(), ControllerState { axes: view.axes.clone(), button_events })
            })
            .collect();
        if !native {
            for (name, button_events) in events {
                controllers.entry(name).or_default().button_events = button_events;
            }
        }
        controllers
    }
}

/// Range and sign of one control in a mapping table (dual-axis or single-axis).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ControlRange {
    pub(crate) min: f64,
    pub(crate) max: f64,
    pub(crate) reverse: bool,
}

const fn range(min: f64, max: f64, reverse: bool) -> ControlRange {
    ControlRange { min, max, reverse }
}

impl JoystickControl {
    /// The control's dual-axis mapping.
    pub(crate) fn dual_range(self) -> ControlRange {
        match self {
            JoystickControl::PitchFront => range(-10.0, 0.0, true),
            JoystickControl::PitchBack => range(0.0, 10.0, true),
            JoystickControl::RollLeft => range(-10.0, 0.0, false),
            JoystickControl::RollRight => range(0.0, 10.0, false),
            JoystickControl::YawLeft => range(-10.0, 0.0, false),
            JoystickControl::YawRight => range(0.0, 10.0, false),
            JoystickControl::Speed => range(0.0, SPEED_RANGE, false),
        }
    }

    /// The control's single-axis mapping.
    pub(crate) fn single_range(self) -> ControlRange {
        match self {
            JoystickControl::PitchFront => range(0.0, 10.0, false),
            JoystickControl::PitchBack => range(0.0, 10.0, true),
            JoystickControl::RollLeft => range(0.0, 10.0, true),
            JoystickControl::RollRight => range(0.0, 10.0, false),
            JoystickControl::YawLeft => range(0.0, 10.0, true),
            JoystickControl::YawRight => range(0.0, 10.0, false),
            JoystickControl::Speed => range(0.0, SPEED_RANGE, false),
        }
    }
}

/// The value of every control (0 until first set).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Deflections {
    pitch_front: f64,
    pitch_back: f64,
    roll_left: f64,
    roll_right: f64,
    yaw_left: f64,
    yaw_right: f64,
    speed: f64,
    /// Axis mapping returns floats; defaults, button writes and opposite-half resets are integers.
    float_slots: u8,
    /// A zero-valued assignment still makes the telemetry dictionary nonempty.
    written: bool,
}

impl Deflections {
    fn bit(control: JoystickControl) -> u8 {
        1 << match control {
            JoystickControl::PitchFront => 0,
            JoystickControl::PitchBack => 1,
            JoystickControl::RollLeft => 2,
            JoystickControl::RollRight => 3,
            JoystickControl::YawLeft => 4,
            JoystickControl::YawRight => 5,
            JoystickControl::Speed => 6,
        }
    }

    fn value(&self, control: JoystickControl) -> f64 {
        match control {
            JoystickControl::PitchFront => self.pitch_front,
            JoystickControl::PitchBack => self.pitch_back,
            JoystickControl::RollLeft => self.roll_left,
            JoystickControl::RollRight => self.roll_right,
            JoystickControl::YawLeft => self.yaw_left,
            JoystickControl::YawRight => self.yaw_right,
            JoystickControl::Speed => self.speed,
        }
    }

    fn native_value(&self, control: JoystickControl) -> LegacyValue {
        let value = self.value(control);
        if self.float_slots & Self::bit(control) != 0 {
            LegacyValue::Float(value)
        } else {
            LegacyValue::Int(value as i64)
        }
    }

    fn dominant_native(&self, first: JoystickControl, second: JoystickControl) -> LegacyValue {
        self.native_value(if self.value(first).abs() > self.value(second).abs() { first } else { second })
    }

    fn store(&mut self, control: JoystickControl, value: f64, float: bool) {
        self.written = true;
        *self.slot(control) = value;
        if float {
            self.float_slots |= Self::bit(control);
        } else {
            self.float_slots &= !Self::bit(control);
        }
    }

    fn slot(&mut self, control: JoystickControl) -> &mut f64 {
        match control {
            JoystickControl::PitchFront => &mut self.pitch_front,
            JoystickControl::PitchBack => &mut self.pitch_back,
            JoystickControl::RollLeft => &mut self.roll_left,
            JoystickControl::RollRight => &mut self.roll_right,
            JoystickControl::YawLeft => &mut self.yaw_left,
            JoystickControl::YawRight => &mut self.yaw_right,
            JoystickControl::Speed => &mut self.speed,
        }
    }

    /// Maps an axis value into the control's range, negated for reversed controls.
    fn set_mapped(&mut self, control: JoystickControl, range: ControlRange, value: f64, in_min: f64, in_max: f64) {
        let mapped = map_range(value, in_min, in_max, range.min, range.max);
        self.store(control, if range.reverse { -mapped } else { mapped }, true);
    }

    /// One assignment's mapping pass over a controller's state: its button event
    /// first, then its axis.
    fn apply(&mut self, assignment: &JoystickAssignment, state: &ControllerState) {
        if let (Some(&pressed), InputKind::Button) = (state.button_events.get(&assignment.index), assignment.kind) {
            self.apply_button(assignment.control, pressed);
        }
        let Some(&raw) = state.axes.get(&assignment.index) else {
            return;
        };
        self.apply_axis(assignment, raw);
    }

    fn apply_button(&mut self, control: JoystickControl, pressed: bool) {
        self.store(control, if pressed { BUTTON_PRESSED } else { 0.0 }, false);
    }

    fn apply_axis(&mut self, assignment: &JoystickAssignment, raw: i32) {
        let control = assignment.control;
        let value = f64::from(raw);
        match (assignment.mode, assignment.kind) {
            (AxisMode::Single, _) => {
                let value = if assignment.invert { -value } else { value };
                self.set_mapped(control, control.single_range(), value, AXIS_MIN, AXIS_MAX);
            }
            (AxisMode::Dual, InputKind::AxisPositive) if value > 0.0 => {
                self.set_mapped(control, control.dual_range(), value, 0.0, AXIS_MAX);
            }
            (AxisMode::Dual, InputKind::AxisNegative) if value < 0.0 => {
                self.set_mapped(control, control.dual_range(), value, AXIS_MIN, 0.0);
            }
            (AxisMode::Dual, InputKind::AxisPositive) if value < 0.0 => self.store(control, 0.0, false),
            (AxisMode::Dual, InputKind::AxisNegative) if value > 0.0 => self.store(control, 0.0, false),
            (AxisMode::Dual, _) | (AxisMode::Other, _) => {}
        }
    }

    /// The deflection with the larger magnitude; the second wins a tie.
    fn dominant(a: f64, b: f64) -> f64 {
        if a.abs() > b.abs() {
            a
        } else {
            b
        }
    }

    fn pitch(&self) -> f64 {
        -Self::dominant(self.pitch_front, self.pitch_back)
    }

    fn roll(&self) -> f64 {
        Self::dominant(self.roll_left, self.roll_right)
    }

    fn yaw(&self) -> f64 {
        Self::dominant(self.yaw_left, self.yaw_right)
    }
}

fn negate_native_number(value: LegacyValue) -> LegacyValue {
    match value {
        LegacyValue::Int(value) => LegacyValue::Int(-value),
        LegacyValue::Float(value) => LegacyValue::Float(-value),
        _ => unreachable!("joystick deflections contain only mapped floats and button integers"),
    }
}

/// Wheels a suspension channel is published for, by the signs of roll and pitch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Corner {
    LeftFront,
    RightFront,
    LeftRear,
    RightRear,
}

pub(crate) fn loaded_corners(roll: f64, pitch: f64) -> &'static [Corner] {
    use std::cmp::Ordering::{Equal, Greater, Less};
    use Corner::*;
    let sign = |x: f64| {
        if x > 0.0 {
            Greater
        } else if x < 0.0 {
            Less
        } else {
            Equal
        }
    };
    match (sign(roll), sign(pitch)) {
        (Greater, Greater) => &[RightRear],
        (Greater, Less) => &[RightFront],
        (Less, Greater) => &[LeftRear],
        (Less, Less) => &[LeftFront],
        (Equal, Equal) => &[],
        (Equal, Less) => &[LeftFront, RightFront],
        (Equal, Greater) => &[LeftRear, RightRear],
        (Greater, Equal) => &[RightFront, RightRear],
        (Less, Equal) => &[LeftFront, LeftRear],
    }
}

/// The suspension value: `(roll² + pitch²) / 10` for the loaded wheels, 0 for the others.
fn suspension(corner: Corner, roll: f64, pitch: f64) -> f64 {
    if loaded_corners(roll, pitch).contains(&corner) {
        (roll * roll + pitch * pitch) / 10.0
    } else {
        0.0
    }
}

/// One stored profile entry as the Joystick page saves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredJoystickEntry<'a> {
    pub key: &'a str,
    pub joystick: &'a str,
    pub kind: &'a str,
    pub trigger: &'a str,
    pub mode: &'a str,
    pub invert_axis: bool,
}

/// One entry of the active profile as the mapping pass walks it.
#[derive(Debug, Clone, PartialEq)]
enum MappingStep {
    Assign(JoystickAssignment),
    /// An entry whose trigger is not an integer: once its controller is connected, reaching it
    /// ends the mapping thread.
    TriggerRaises {
        device: String,
        error: InvalidTrigger,
    },
}

fn steps_of(profile: &JoystickProfile) -> Vec<MappingStep> {
    profile.assignments.iter().cloned().map(MappingStep::Assign).collect()
}

/// Pass periods of the two joystick threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoystickTiming {
    /// Pause after one input pass (the button events of the pass and every axis
    /// into the shared state).
    pub input_pass: Duration,
    /// Pause after one mapping pass over the profile.
    pub mapping_pass: Duration,
    /// Pause of the mapping thread while the joystick listener is off.
    pub mapping_idle: Duration,
}

impl JoystickTiming {
    pub const WINDOWS: JoystickTiming = JoystickTiming {
        input_pass: Duration::from_millis(10),
        mapping_pass: Duration::from_millis(10),
        mapping_idle: Duration::from_secs(2),
    };
    pub const LINUX: JoystickTiming = JoystickTiming {
        input_pass: Duration::from_millis(25),
        mapping_pass: Duration::from_millis(25),
        mapping_idle: Duration::from_secs(2),
    };
}

impl Default for JoystickTiming {
    fn default() -> Self {
        JoystickTiming::WINDOWS
    }
}

/// The state the mapping thread writes and the channel getters read.
#[derive(Debug, Default)]
struct Mapper {
    /// The joystick switch.
    enabled: bool,
    /// The selected profile, re-read on every pass.
    steps: Vec<MappingStep>,
    /// Canonical profile, including missing/null/malformed values. The mapping pass performs its lookups
    /// only as it reaches them, rather than validating the whole profile in advance.
    raw_profile: Option<(String, Option<openrigcue_config::import::value::LegacyValue>)>,
    /// The control deflections.
    deflections: Deflections,
    /// The mapping thread ended on an error; nothing is mapped until the application restarts.
    ended: bool,
}

/// What the two threads and the source share.
#[derive(Debug, Default)]
struct JoyShared {
    stop: Mutex<bool>,
    wake: Condvar,
    /// The controller state of the latest input pass.
    pass: Mutex<BTreeMap<String, ControllerState>>,
    mapper: Mutex<Mapper>,
    runtime: Mutex<Option<JoystickRuntimeReader>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl JoyShared {
    fn refresh_runtime(&self) -> Option<String> {
        let reader = lock(&self.runtime).clone()?;
        let runtime = (reader.globals)();
        let mut mapper = lock(&self.mapper);
        mapper.enabled = runtime.enabled;
        mapper.raw_profile = Some((runtime.name.clone(), runtime.profile));
        Some(runtime.name)
    }

    /// Sleeps for `duration`; `false` once the source is dropped.
    fn sleep(&self, duration: Duration) -> bool {
        let stop = lock(&self.stop);
        let (stop, _) =
            self.wake.wait_timeout_while(stop, duration, |stop| !*stop).unwrap_or_else(PoisonError::into_inner);
        !*stop
    }

    fn shut_down(&self) {
        *lock(&self.stop) = true;
        self.wake.notify_all();
    }

    /// One input pass: the shared state becomes every axis plus this pass's button events.
    fn input_pass(&self, reader: &JoystickReader) {
        *lock(&self.pass) = reader.take();
    }

    /// One enabled mapping pass. Dictionary/field errors end the thread before
    /// subsequent writes; a database read happens before the input-state snapshot.
    fn mapping_pass(&self) -> bool {
        let lookup = lock(&self.runtime).as_ref().and_then(|reader| reader.profile_lookup.clone());
        let stored = lookup.map(|lookup| {
            let name = lock(&self.mapper).raw_profile.as_ref().map(|(name, _)| name.clone()).unwrap_or_default();
            let value = lookup(&name);
            (name, value)
        });
        let mut mapper = lock(&self.mapper);
        if let Some((name, result)) = stored {
            match result {
                Ok(profile) => mapper.raw_profile = Some((name, profile)),
                Err(error) => {
                    tracing::warn!(%error,"joystick mapping thread ended (update_joystick_state)");
                    mapper.ended = true;
                    return false;
                }
            }
        }
        let pass = lock(&self.pass).clone();
        let Mapper { steps, raw_profile, deflections, .. } = &mut *mapper;
        if let Some((name, profile)) = raw_profile {
            return match raw::apply(name, profile.as_ref(), &pass, deflections) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, "joystick mapping thread ended (update_joystick_state)");
                    mapper.ended = true;
                    false
                }
            };
        }
        for step in steps.iter() {
            match step {
                MappingStep::Assign(assignment) => {
                    if let Some(state) = pass.get(&assignment.device) {
                        deflections.apply(assignment, state);
                    }
                }
                MappingStep::TriggerRaises { device, error } if pass.contains_key(device) => {
                    tracing::warn!(%error, "joystick mapping thread ended (update_joystick_state)");
                    mapper.ended = true;
                    return false;
                }
                MappingStep::TriggerRaises { .. } => {}
            }
        }
        true
    }

    /// The input thread.
    fn run_input(&self, reader: JoystickReader, period: Duration) {
        loop {
            self.input_pass(&reader);
            if !self.sleep(period) {
                return;
            }
        }
    }

    /// The mapping thread.
    fn run_mapping(&self, timing: JoystickTiming) {
        loop {
            self.refresh_runtime();
            let enabled = lock(&self.mapper).enabled;
            let pause = if enabled {
                if !self.mapping_pass() {
                    return;
                }
                timing.mapping_pass
            } else {
                timing.mapping_idle
            };
            if !self.sleep(pause) {
                return;
            }
        }
    }
}

/// The joystick listener: the mapping thread and the input thread
/// run on their own periods ([`JoystickTiming`]); the channel getters read the deflections they left.
pub struct JoystickSource {
    shared: Arc<JoyShared>,
    threads: Vec<JoinHandle<()>>,
    profile_name: String,
    options: JoystickOptions,
    /// Roll and pitch as last stored by a channel read, which the suspension
    /// channels use.
    stored_roll: Mutex<f64>,
    stored_pitch: Mutex<f64>,
    /// The car name, written by an enabled poll and removed by a disabled one.
    received_profile_name: Option<String>,
    /// Tests drive the two passes themselves ([`JoystickSource::step`]).
    #[cfg(test)]
    reader: Option<JoystickReader>,
}

impl JoystickSource {
    /// Starts the input and mapping threads with the default periods.
    pub fn new(profile: JoystickProfile, options: JoystickOptions, inputs: JoystickInputs) -> Self {
        Self::with_timing(profile, options, inputs, JoystickTiming::default())
    }

    /// Like [`JoystickSource::new`] with the given thread periods.
    pub fn with_timing(
        profile: JoystickProfile,
        options: JoystickOptions,
        inputs: JoystickInputs,
        timing: JoystickTiming,
    ) -> Self {
        let mut source = Self::without_threads(profile, options);
        let reader = inputs.reader();
        let input = Arc::clone(&source.shared);
        let mapping = Arc::clone(&source.shared);
        let spawned = [
            std::thread::Builder::new()
                .name("hookAxis".into())
                .spawn(move || input.run_input(reader, timing.input_pass)),
            std::thread::Builder::new().name("threadJoy".into()).spawn(move || mapping.run_mapping(timing)),
        ];
        for thread in spawned {
            match thread {
                Ok(handle) => source.threads.push(handle),
                Err(error) => tracing::warn!(%error, "joystick: cannot start a thread"),
            }
        }
        source
    }

    fn without_threads(profile: JoystickProfile, options: JoystickOptions) -> Self {
        let shared = Arc::new(JoyShared::default());
        lock(&shared.mapper).steps = steps_of(&profile);
        JoystickSource {
            shared,
            threads: Vec::new(),
            profile_name: profile.name,
            options,
            stored_roll: Mutex::new(0.0),
            stored_pitch: Mutex::new(0.0),
            received_profile_name: None,
            #[cfg(test)]
            reader: None,
        }
    }

    /// A source without threads whose passes the test runs with [`JoystickSource::step`].
    #[cfg(test)]
    fn stepped(profile: JoystickProfile, options: JoystickOptions, inputs: &JoystickInputs) -> Self {
        let mut source = Self::without_threads(profile, options);
        source.reader = Some(inputs.reader());
        source
    }

    /// One input pass, then one mapping pass if the switch is on (tests).
    #[cfg(test)]
    fn step(&self) {
        self.shared.refresh_runtime();
        if let Some(reader) = &self.reader {
            self.shared.input_pass(reader);
        }
        if lock(&self.shared.mapper).enabled && !lock(&self.shared.mapper).ended {
            self.shared.mapping_pass();
        }
    }

    /// Switches joystick motion on or off (the "joystick switch" shortcut).
    pub fn set_enabled(&mut self, enabled: bool) {
        lock(&self.shared.mapper).enabled = enabled;
    }

    /// Connects the mapping thread to the live configuration, selected profile and joystick switch.
    pub fn set_runtime_reader(&mut self, reader: JoystickRuntimeReader) {
        *lock(&self.shared.runtime) = Some(reader);
        self.refresh_runtime();
    }

    /// Refreshes from the live shared settings when connected; false for callers using the explicit setters.
    pub fn refresh_runtime(&mut self) -> bool {
        match self.shared.refresh_runtime() {
            Some(name) => {
                self.profile_name = name;
                true
            }
            None => false,
        }
    }

    /// Replaces the active profile; it is re-read on every mapping pass, so edits apply at once.
    pub fn set_profile(&mut self, profile: JoystickProfile) {
        let mut mapper = lock(&self.shared.mapper);
        mapper.raw_profile = None;
        mapper.steps = steps_of(&profile);
        self.profile_name = profile.name;
    }

    /// Selects the actual stored value. `None` means the table has no such key; LegacyValue::None means a
    /// present profile whose stored value is none. Invalid fields fail at first use in the mapping thread.
    pub fn set_raw_profile(&mut self, name: &str, profile: Option<openrigcue_config::import::value::LegacyValue>) {
        lock(&self.shared.mapper).raw_profile = Some((name.to_owned(), profile));
        self.profile_name = name.to_owned();
    }

    /// Replaces the active profile with its stored entries in profile order, keeping an entry whose trigger is
    /// not an integer at its place: when the mapping pass reaches it while its controller is connected,
    /// the mapping thread ends.
    pub fn set_stored_profile<'a>(&mut self, name: &str, entries: impl IntoIterator<Item = StoredJoystickEntry<'a>>) {
        let steps = entries
            .into_iter()
            .filter_map(|e| {
                match JoystickAssignment::from_stored(e.key, e.joystick, e.kind, e.trigger, e.mode, e.invert_axis) {
                    Ok(assignment) => assignment.map(MappingStep::Assign),
                    Err(error) => Some(MappingStep::TriggerRaises { device: e.joystick.to_owned(), error }),
                }
            })
            .collect();
        let mut mapper = lock(&self.shared.mapper);
        mapper.raw_profile = None;
        mapper.steps = steps;
        self.profile_name = name.to_owned();
    }

    /// Replaces the options; they are read on every channel read.
    pub fn set_options(&mut self, options: JoystickOptions) {
        self.options = options;
    }

    /// Whether the mapping thread ended on an entry whose trigger is not an integer.
    pub fn mapping_ended(&self) -> bool {
        lock(&self.shared.mapper).ended
    }

    /// Numeric compatibility replay. Typed dispatch performs actual getter calls against current deflections.
    fn write(&mut self, d: Deflections, t: &mut Telemetry) {
        let (roll, pitch) = (d.roll(), d.pitch());
        t.speed = if d.speed < MIN_SPEED { MIN_SPEED } else { d.speed };
        if self.options.sway_when_roll {
            *lock(&self.stored_roll) = roll;
            t.lateral_acceleration = roll;
        }
        if self.options.surge_when_pitch {
            *lock(&self.stored_pitch) = pitch;
            t.longitudinal_acceleration = -pitch;
        }
        t.max_rpm = MAX_RPM;
        let rpm = map_range(d.speed, 0.0, SPEED_RANGE, 0.0, RPM_AT_FULL_SPEED);
        t.rpm = if rpm < MIN_RPM { MIN_RPM } else { rpm };
        let (stored_roll, stored_pitch) = (*lock(&self.stored_roll), *lock(&self.stored_pitch));
        t.suspension_travel_lf = suspension(Corner::LeftFront, stored_roll, stored_pitch);
        t.suspension_travel_lr = suspension(Corner::LeftRear, stored_roll, stored_pitch);
        t.suspension_travel_rf = suspension(Corner::RightFront, stored_roll, stored_pitch);
        t.suspension_travel_rr = suspension(Corner::RightRear, stored_roll, stored_pitch);
        *lock(&self.stored_roll) = roll;
        t.steering_wheel_angle = roll;
        t.yaw = d.yaw();
        if self.options.pitch_read_as_angle {
            *lock(&self.stored_pitch) = pitch;
        }
        t.pitch = pitch;
        t.roll = roll;
        t.vehicle.clone_from(&self.profile_name);
    }
}

impl JoystickSource {
    fn native_answer(&self, name: &str) -> Option<LegacyValue> {
        use JoystickControl::{PitchBack, PitchFront, RollLeft, RollRight, Speed, YawLeft, YawRight};
        use LegacyValue::{Float, Int, Str};
        if self.received_profile_name.is_none() && !lock(&self.shared.mapper).deflections.written {
            return Some(Int(0));
        }
        let acceleration_enabled = match name {
            "lateral_acceleration" => self.native_feature("sway_when_roll_joy", self.options.sway_when_roll)?,
            "longitudinal_acceleration" => {
                self.native_feature("surge_when_pitch_joy", self.options.surge_when_pitch)?
            }
            _ => false,
        };
        // Settings reads precede the current deflection reads.
        let d = lock(&self.shared.mapper).deflections;
        let read_roll = || {
            let value = d.dominant_native(RollLeft, RollRight);
            *lock(&self.stored_roll) = value.number().expect("numeric deflection");
            value
        };
        let read_pitch = || {
            let value = negate_native_number(d.dominant_native(PitchFront, PitchBack));
            *lock(&self.stored_pitch) = value.number().expect("numeric deflection");
            value
        };
        Some(match name {
            "roll" | "steering_wheel_angle" => read_roll(),
            "pitch" => read_pitch(),
            "yaw" => d.dominant_native(YawLeft, YawRight),
            "lateral_acceleration" if acceleration_enabled => read_roll(),
            "longitudinal_acceleration" if acceleration_enabled => negate_native_number(read_pitch()),
            "speed" => {
                if d.speed < MIN_SPEED {
                    Int(MIN_SPEED as i64)
                } else {
                    d.native_value(Speed)
                }
            }
            "rpm" => {
                let rpm = map_range(d.speed, 0.0, SPEED_RANGE, 0.0, RPM_AT_FULL_SPEED);
                if rpm < MIN_RPM {
                    Int(MIN_RPM as i64)
                } else {
                    Float(rpm)
                }
            }
            "max_rpm" => Int(MAX_RPM as i64),
            "car_name" => self.received_profile_name.as_ref().map_or(Int(0), |name| Str(name.clone())),
            "pitch_front" => d.native_value(PitchFront),
            "pitch_back" => d.native_value(PitchBack),
            "roll_left" => d.native_value(RollLeft),
            "roll_right" => d.native_value(RollRight),
            "yaw_left" => d.native_value(YawLeft),
            "yaw_right" => d.native_value(YawRight),
            "suspension_travel_lf" | "suspension_travel_rf" | "suspension_travel_lr" | "suspension_travel_rr" => {
                let corner = match name {
                    "suspension_travel_lf" => Corner::LeftFront,
                    "suspension_travel_rf" => Corner::RightFront,
                    "suspension_travel_lr" => Corner::LeftRear,
                    _ => Corner::RightRear,
                };
                let (roll, pitch) = (*lock(&self.stored_roll), *lock(&self.stored_pitch));
                if loaded_corners(roll, pitch).contains(&corner) {
                    Float(suspension(corner, roll, pitch))
                } else {
                    Int(0)
                }
            }
            _ => Int(0),
        })
    }

    fn native_feature(&self, key: &str, fallback: bool) -> Option<bool> {
        let reader = lock(&self.shared.runtime).clone();
        match reader.and_then(|reader| reader.read_feature(key)) {
            None => Some(fallback),
            Some(value) => match value? {
                LegacyValue::Bool(value) => Some(value),
                value => openrigcue_model::native_value::str2bool(
                    &openrigcue_model::python_repr::str_native(&value).ok()?.scalar_string()?,
                ),
            },
        }
    }
}

impl Drop for JoystickSource {
    fn drop(&mut self) {
        self.shared.shut_down();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Source for JoystickSource {
    fn native_channel(&self, name: &str) -> Option<LegacyValue> {
        self.native_answer(name)
    }

    fn read_native(&self, name: &str) -> crate::NativeRead {
        self.native_answer(name).map_or(crate::NativeRead::Raised, crate::NativeRead::Value)
    }

    fn id(&self) -> &'static str {
        ID
    }

    /// The listener's status is the joystick switch.
    fn is_running(&mut self) -> Result<bool, SourceError> {
        self.refresh_runtime();
        Ok(lock(&self.shared.mapper).enabled)
    }

    /// A poll stores the current profile name, or clears the listener's dictionary when disabled.
    fn receive_native(&mut self, _telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        self.refresh_runtime();
        let mut mapper = lock(&self.shared.mapper);
        if !mapper.enabled {
            mapper.deflections = Deflections::default();
            *lock(&self.stored_roll) = 0.0;
            *lock(&self.stored_pitch) = 0.0;
            self.received_profile_name = None;
            return Ok(false);
        }
        self.received_profile_name = Some(self.profile_name.clone());
        Ok(true)
    }

    fn poll(&mut self, telemetry: &mut Telemetry) -> Result<bool, SourceError> {
        if !self.receive_native(telemetry)? {
            return Ok(false);
        }
        let deflections = lock(&self.shared.mapper).deflections;
        clear_listener_channels(telemetry);
        self.write(deflections, telemetry);
        telemetry.clear_nan();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAD: &str = "Wheel";

    fn assignment(control: JoystickControl, kind: InputKind, index: u32, mode: AxisMode) -> JoystickAssignment {
        JoystickAssignment { control, device: PAD.into(), kind, index, mode, invert: false }
    }

    fn source(assignments: Vec<JoystickAssignment>, options: JoystickOptions) -> (JoystickSource, JoystickInputs) {
        let inputs = JoystickInputs::default();
        let mut source =
            JoystickSource::stepped(JoystickProfile { name: "Default".into(), assignments }, options, &inputs);
        source.set_enabled(true);
        (source, inputs)
    }

    /// One input pass, one mapping pass, then the dispatcher's tick.
    fn poll(source: &mut JoystickSource) -> Telemetry {
        source.step();
        let mut t = Telemetry::off();
        assert!(source.poll(&mut t).unwrap());
        t
    }

    #[test]
    fn check_status_follows_the_switch() {
        let (mut s, _) = source(vec![], JoystickOptions::default());
        assert!(s.is_running().unwrap());
        s.set_enabled(false);
        assert!(!s.is_running().unwrap());
        assert!(!s.poll(&mut Telemetry::off()).unwrap());
    }

    #[test]
    fn update_joystick_state_dual_axis_halves() {
        use JoystickControl::*;
        let (mut s, inputs) = source(
            vec![
                assignment(RollLeft, InputKind::AxisNegative, 0, AxisMode::Dual),
                assignment(RollRight, InputKind::AxisPositive, 0, AxisMode::Dual),
            ],
            JoystickOptions::default(),
        );
        inputs.set_axis(PAD, 0, -32768);
        let t = poll(&mut s);
        assert_eq!((t.roll, t.steering_wheel_angle), (-10.0, -10.0));
        inputs.set_axis(PAD, 0, 32767);
        assert_eq!(poll(&mut s).roll, 10.0, "left half reset to 0, right half full");
        inputs.set_axis(PAD, 0, 0);
        assert_eq!(poll(&mut s).roll, 10.0, "a centred axis updates neither half");
    }

    #[test]
    fn update_joystick_state_single_axis_with_invert_and_reverse() {
        use JoystickControl::*;
        let mut front = assignment(PitchFront, InputKind::Other, 1, AxisMode::Single);
        front.invert = true;
        let (mut s, inputs) =
            source(vec![front, assignment(Speed, InputKind::Other, 2, AxisMode::Single)], JoystickOptions::default());
        inputs.set_axis(PAD, 1, -32768);
        inputs.set_axis(PAD, 2, 32767);
        let t = poll(&mut s);
        assert_eq!(t.pitch, -10.0, "inverted full axis maps to 10, published as -pitch_front");
        assert_eq!((t.speed, t.rpm), (100.0, 10900.0));
        let mut back = assignment(PitchBack, InputKind::Other, 1, AxisMode::Single);
        back.invert = false;
        let (mut s, inputs) = source(vec![back], JoystickOptions::default());
        inputs.set_axis(PAD, 1, 32767);
        assert_eq!(poll(&mut s).pitch, 10.0, "pitch_back is reversed (-10) and published negated");
    }

    /// The device list has one entry per connected device; the state goes with the last device of that name.
    #[test]
    fn devices_follow_connect_and_remove() {
        let inputs = JoystickInputs::default();
        inputs.connect(PAD);
        inputs.connect(PAD);
        inputs.connect("Pedals");
        inputs.set_axis(PAD, 0, 1);
        assert_eq!(inputs.devices(), [PAD, PAD, "Pedals"]);
        inputs.remove(PAD);
        assert!(inputs.snapshot().contains_key(PAD), "one Wheel is still connected");
        inputs.remove(PAD);
        assert!(!inputs.snapshot().contains_key(PAD));
        assert_eq!(inputs.devices(), ["Pedals"]);
    }
}

#[cfg(test)]
#[path = "joystick/storage_tests.rs"]
mod storage_tests;
