//! PROSIMU "T1000-2M/3M SCN6 Dyadic" platforms: one Dyadic SCN6 servo controller per actuator.
//!
//! The driver has two variants: the current one, and the previous-generation one used
//! when `[PROSIMU] use_scn6_legacy` is on.
//! Both talk TMBS ([`tmbs`]). The vendor's `TMBSCOM0.dll` is not used.
//!
//! - [`tmbs`]: the TMBS frame, commands and replies.
//! - [`axis`]: scan, power-on and homing of one SCN6 (shared with the PROSIMU traction-loss axes).
//! - [`DyadicDriver`]: the driver in its two variants.

pub mod axis;
pub mod tmbs;

use std::collections::BTreeMap;
use std::time::Duration;

use tracing::debug;

use self::axis::{
    assigned_id, assigned_key, move_org, scan_records, wait_for_homing, zfill2, ActuatorRecord, ScanModule, AXIS,
};
use self::tmbs::Command;
use super::clock::Clock;
use super::driver_support::{map_clamped, py_int};
use super::native;
use super::{DriverFactory, LinkStatus, LiveSettings, MotionContext, MotionDriver, MotionError, PyFrame};
use openrigcue_model::native_value::LegacyValue;

/// Which of the two variants of the SCN6 driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DyadicVariant {
    /// The current variant (default, `use_scn6_legacy = no`).
    Current,
    /// The previous-generation variant (`use_scn6_legacy = yes`).
    Previous,
}

/// Settings the driver reads on every call.
#[derive(Debug, Clone, PartialEq)]
pub struct DyadicSettings {
    /// Where the settings are read live (the refreshed values are the fallback).
    pub runtime: crate::motion::driver_support::RuntimeReader,
    /// `[PROSIMU] invert_tl`.
    pub invert_tl: bool,
    /// `[MOTIONBOX] reaction_speed` (slider 70..100).
    pub reaction_speed: i64,
    /// The raw `MOTIONBOX.reaction_speed` that the speed and acceleration lookups convert to an integer; `None`
    /// uses [`reaction_speed`](Self::reaction_speed).
    pub native_reaction_speed: Option<native::NativeSetting>,
    /// `[PROSIMU] post_homing_speed` (default 500).
    pub post_homing_speed: i64,
    /// `[PROSIMU] post_homing_speed_timeout` in seconds (default 5).
    pub post_homing_speed_timeout: i64,
    /// `[SIMTECHREVOLUTION] scn6_speed` / `scn6_acceleration`. These keys have no default; the current variant
    /// reads and converts them on the first frame. Failures are retained until that read is reached.
    pub simtech_scn6_speed: native::NativeSetting,
    pub simtech_scn6_acceleration: native::NativeSetting,
    /// The axis assignment: assignment-option index → `"<axis>,<serial>"`.
    pub axis_assignment: BTreeMap<String, String>,
}

impl Default for DyadicSettings {
    fn default() -> Self {
        DyadicSettings {
            runtime: Default::default(),
            invert_tl: false,
            reaction_speed: 70,
            native_reaction_speed: None,
            post_homing_speed: 500,
            post_homing_speed_timeout: 5,
            simtech_scn6_speed: Err("KeyError: 'scn6_speed'".into()),
            simtech_scn6_acceleration: Err("KeyError: 'scn6_acceleration'".into()),
            axis_assignment: BTreeMap::new(),
        }
    }
}

/// The SCN6 Dyadic models of the model table, with the per-model fields the driver reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScnModel {
    /// Whether the model allows a change of the traction-loss direction.
    allow_change_tl_dir: bool,
}

impl ScnModel {
    fn of(name: &str) -> Result<Self, MotionError> {
        match name {
            "T1000-2M SCN6 Dyadic" => Ok(ScnModel { allow_change_tl_dir: false }),
            "T1000-3M SCN6 Dyadic" => Ok(ScnModel { allow_change_tl_dir: true }),
            other => Err(MotionError::UnknownModel(other.to_string())),
        }
    }
}

/// Frame lines of a variant's frame path.
struct FrameLines {
    /// The position pass inside a stream frame and a test frame.
    send_stream: u32,
    send_test: u32,
    /// The `SIMTECHREVOLUTION.scn6_speed` and `scn6_acceleration` settings as integers (current variant).
    speed_setting: u32,
    accel_setting: u32,
    /// The velocity write after the first lookup (current variant) and the one for a changed pair.
    write_first: u32,
    write_changed: u32,
    /// The id lookup of an actuator, and the integer conversion of its key inside the lookup.
    get_id: u32,
    get_id_int: u32,
    /// The protocol's velocity write inside the driver's velocity write.
    write_velocity: u32,
    /// The slot read of the position: negated for homing pattern 7, else
    /// subtracted from the maximum.
    reversed_position: u32,
    position: u32,
    /// The absolute move of an actuator's interface.
    position_call: u32,
    /// The traction-loss slot multiplied by its direction.
    tl_direction: u32,
}

/// The frame line of the initial velocity write in the previous variant's connect.
const INITIAL_VELOCITY_LINE: u32 = 225;

/// Assignment-option index of the traction-loss actuator.
const TL_ASSIGNMENT_KEY: &str = "2";
/// The traction-loss slot whose sign `invert_tl` flips.
const TL_SLOT: usize = 2;
/// Speed and acceleration of the traction-loss actuator.
const TL_SPEED: i64 = 5000;
const TL_ACCEL: i64 = 80;
/// The current variant's acceleration uses a fixed 5 s window and 100 after homing.
const POST_HOMING_ACCEL_WINDOW_S: u64 = 5;
const POST_HOMING_ACCEL: i64 = 100;
/// Homing pattern whose actuators take `-value` instead of the maximum minus the value.
const REVERSED_HOMING_PATTERN: i64 = 7;
/// The previous variant writes a velocity 11 times.
const PREVIOUS_VELOCITY_WRITES: usize = 11;
/// Seconds per day: the seconds since homing drop whole days.
const DAY_S: u64 = 86_400;

/// The Dyadic SCN6 driver.
pub struct DyadicDriver {
    variant: DyadicVariant,
    settings: LiveSettings<DyadicSettings>,
    /// The actuator records, keyed by position.
    actuators: Vec<ActuatorRecord>,
    /// When homing completed, as a clock reading.
    homing_completed: Option<Duration>,
    /// The axis assignment status.
    assignment_ok: bool,
    /// The caller's list after its traction-loss slot was multiplied by the direction (in place).
    edited: Option<Vec<i64>>,
    /// Whether the last `&[i64]` frame had its TL slot written.
    wrote: bool,
}

impl DyadicDriver {
    pub fn new(variant: DyadicVariant, settings: LiveSettings<DyadicSettings>) -> Self {
        DyadicDriver {
            variant,
            settings,
            actuators: Vec::new(),
            homing_completed: None,
            assignment_ok: false,
            edited: None,
            wrote: false,
        }
    }

    pub fn factory(variant: DyadicVariant, settings: LiveSettings<DyadicSettings>) -> DriverFactory {
        Box::new(move || Box::new(DyadicDriver::new(variant, settings.clone())))
    }

    /// The axis assignment status after the last frame.
    pub fn assignment_ok(&self) -> bool {
        self.assignment_ok
    }

    /// Serial numbers of the connected actuators, in actuator order (for the axis-assignment dialog).
    pub fn serial_numbers(&self) -> Vec<String> {
        self.actuators.iter().map(|a| a.sn.clone()).collect()
    }

    /// Whole seconds since homing completed, without whole days.
    fn seconds_since_homing(&self, clock: &dyn Clock) -> Result<u64, MotionError> {
        let done = self.homing_completed.ok_or_else(|| MotionError::Protocol("homing_completed is None".into()))?;
        Ok(clock.now().saturating_sub(done).as_secs() % DAY_S)
    }

    /// The speed of an actuator, `-1` when it has no assignment.
    fn speed_for(&self, s: &DyadicSettings, serial: &str, clock: &dyn Clock) -> Result<i64, MotionError> {
        let elapsed = self.seconds_since_homing(clock)?;
        if (elapsed as i64) < s.post_homing_speed_timeout {
            // The previous variant logs the post-homing speed (the message has two spaces before the
            // value). The current variant logs nothing here.
            if self.variant == DyadicVariant::Previous {
                debug!("returning post_homing speed to  {}", s.post_homing_speed);
            }
            return Ok(s.post_homing_speed);
        }
        Ok(match assigned_key(&s.axis_assignment, &AXIS.to_string(), serial) {
            Some(TL_ASSIGNMENT_KEY) => TL_SPEED,
            Some(_) => reaction_speed_map(s, 5000, 10000)?,
            None => -1,
        })
    }

    /// The acceleration of an actuator: a fixed 5 s post-homing window in the current variant, the configured
    /// window in the previous one.
    fn accel_for(&self, s: &DyadicSettings, serial: &str, clock: &dyn Clock) -> Result<i64, MotionError> {
        let elapsed = self.seconds_since_homing(clock)?;
        let window = match self.variant {
            DyadicVariant::Current => POST_HOMING_ACCEL_WINDOW_S as i64,
            DyadicVariant::Previous => s.post_homing_speed_timeout,
        };
        if (elapsed as i64) < window {
            // The previous variant logs the post-homing acceleration.
            if self.variant == DyadicVariant::Previous {
                debug!("returning post_homing accel to  {POST_HOMING_ACCEL}");
            }
            return Ok(POST_HOMING_ACCEL);
        }
        Ok(match assigned_key(&s.axis_assignment, &AXIS.to_string(), serial) {
            Some(TL_ASSIGNMENT_KEY) => TL_ACCEL,
            Some(_) => reaction_speed_map(s, 80, 250)?,
            None => -1,
        })
    }

    /// The scan variant whose text and frame lines this driver uses.
    fn module(&self) -> ScanModule {
        match self.variant {
            DyadicVariant::Current => ScanModule::Dyadic,
            DyadicVariant::Previous => ScanModule::DyadicPrevious,
        }
    }

    /// A frame of the driver's `function` at `line`.
    fn at(&self, function: &'static str, line: u32) -> PyFrame {
        PyFrame::new(self.module().file(), function, line)
    }

    /// Frame lines of the steps of the frame path whose errors leave it.
    fn lines(&self) -> FrameLines {
        match self.variant {
            DyadicVariant::Current => FrameLines {
                send_stream: 404,
                send_test: 407,
                speed_setting: 334,
                accel_setting: 347,
                write_first: 359,
                write_changed: 366,
                get_id: 368,
                get_id_int: 237,
                write_velocity: 20,
                reversed_position: 381,
                position: 383,
                position_call: 385,
                tl_direction: 326,
            },
            DyadicVariant::Previous => FrameLines {
                send_stream: 354,
                send_test: 357,
                speed_setting: 0,
                accel_setting: 0,
                write_first: 0,
                write_changed: 336,
                get_id: 323,
                get_id_int: 247,
                write_velocity: 27,
                reversed_position: 344,
                position: 346,
                position_call: 348,
                tl_direction: 319,
            },
        }
    }

    /// The assignment id of actuator `index` in the position pass; a key that is not an integer fails inside
    /// the lookup's frame.
    fn assigned_id(&self, s: &DyadicSettings, index: usize) -> Result<LegacyValue, MotionError> {
        let lines = self.lines();
        let record = &self.actuators[index];
        assigned_id(&s.axis_assignment, &record.axis, &record.sn)
            .map_err(|e| e.in_frames([self.at("send_actuator_pos", lines.get_id), self.at("get_id", lines.get_id_int)]))
    }

    /// Write the velocity of actuator `index` and remember it
    /// (one write in the current variant, eleven in the previous one). A reply that is not hexadecimal is a
    /// value error through this frame; the caller adds the frame of its own step.
    fn write_velocity(
        &mut self,
        index: usize,
        speed: i64,
        accel: i64,
        clock: &mut dyn Clock,
    ) -> Result<(), MotionError> {
        let writes = match self.variant {
            DyadicVariant::Current => 1,
            DyadicVariant::Previous => PREVIOUS_VELOCITY_WRITES,
        };
        let frame = self.at("write_velocity", self.lines().write_velocity);
        let actuator = &mut self.actuators[index];
        if self.variant == DyadicVariant::Previous {
            debug!("setting actuator new velocity {} {speed} {accel}", actuator.com_port);
        }
        for _ in 0..writes {
            let status = actuator
                .link("write_velocity")
                .map_err(|e| e.in_frame(frame))?
                .action(AXIS, &Command::Velocity { speed, accel }, clock)
                .map_err(|e| self::axis::uncaught(e).through(frame))?;
            if self.variant == DyadicVariant::Previous {
                debug!("status of the velocity sent the actuator {}", if status { "True" } else { "False" });
            }
        }
        actuator.speed = speed;
        actuator.accel = accel;
        Ok(())
    }

    /// The two sibling blocks at the head of the current variant's position loop: one for a speed still `-1`
    /// and one for an acceleration still `-1`. Each requires its `[SIMTECHREVOLUTION]` key (the values only
    /// apply to the SimTech manufacturer) and then takes the actuator's speed or acceleration; a `-1` ends the
    /// frame. The first velocity write
    /// belongs to the acceleration block, so an acceleration resolved on a later frame than the speed
    /// is written with the speed stored earlier. Returns `false` when either lookup gave `-1`.
    fn unset_velocity(&mut self, index: usize, s: &DyadicSettings, clock: &mut dyn Clock) -> Result<bool, MotionError> {
        let serial = self.actuators[index].sn.clone();
        let lines = self.lines();
        let file = self.module().file();
        if self.actuators[index].speed == -1 {
            int_setting(&s.runtime.value("SIMTECHREVOLUTION", "scn6_speed", &s.simtech_scn6_speed))
                .map_err(|e| e.in_frame(PyFrame::new(file, "send_actuator_pos", lines.speed_setting)))?;
            self.actuators[index].speed = self.speed_for(s, &serial, clock)?;
            if self.actuators[index].speed == -1 {
                return Ok(false);
            }
        }
        if self.actuators[index].accel == -1 {
            int_setting(&s.runtime.value("SIMTECHREVOLUTION", "scn6_acceleration", &s.simtech_scn6_acceleration))
                .map_err(|e| e.in_frame(PyFrame::new(file, "send_actuator_pos", lines.accel_setting)))?;
            self.actuators[index].accel = self.accel_for(s, &serial, clock)?;
            if self.actuators[index].accel == -1 {
                return Ok(false);
            }
            let (speed, accel) = (self.actuators[index].speed, self.actuators[index].accel);
            let statement = self.at("send_actuator_pos", lines.write_first);
            self.write_velocity(index, speed, accel, clock).map_err(|e| e.through(statement))?;
        }
        Ok(true)
    }

    /// The position pass of the current variant. Returns the assignment status.
    fn send_current(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<bool, MotionError> {
        let s = self.settings.get();
        let tl_frame = self.at("send_actuator_pos", self.lines().tl_direction);
        apply_tl_direction(motors, &s, ctx.model.name, tl_frame)?;
        self.wrote = true;
        let mut ids = Vec::with_capacity(self.actuators.len());
        for index in 0..self.actuators.len() {
            let serial = self.actuators[index].sn.clone();
            if !self.unset_velocity(index, &s, ctx.host.clock())? {
                return Ok(false);
            }
            // The new speed and acceleration are read on every frame and written when either differs
            // from the stored pair (right after the block above they are the values just stored).
            let speed = self.speed_for(&s, &serial, ctx.host.clock())?;
            let accel = self.accel_for(&s, &serial, ctx.host.clock())?;
            let actuator = &self.actuators[index];
            if accel != actuator.accel || speed != actuator.speed {
                let statement = self.at("send_actuator_pos", self.lines().write_changed);
                self.write_velocity(index, speed, accel, ctx.host.clock()).map_err(|e| e.through(statement))?;
            }
            let id = self.assigned_id(&s, index)?;
            if native::eq(&id, &native::int(-1))? {
                return Ok(false);
            }
            ids.push((index, id));
        }
        self.move_all(&ids, motors, ctx)?;
        Ok(true)
    }

    /// The position pass of the previous variant (only while connected).
    fn send_previous(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<bool, MotionError> {
        if !ctx.link.is_connected() {
            return Ok(self.assignment_ok);
        }
        let s = self.settings.get();
        let tl_frame = self.at("send_actuator_pos", self.lines().tl_direction);
        apply_tl_direction(motors, &s, ctx.model.name, tl_frame)?;
        self.wrote = true;
        let mut ids = Vec::with_capacity(self.actuators.len());
        for index in 0..self.actuators.len() {
            let serial = self.actuators[index].sn.clone();
            let id = self.assigned_id(&s, index)?;
            if native::eq(&id, &native::int(-1))? {
                return Ok(false);
            }
            let speed = self.speed_for(&s, &serial, ctx.host.clock())?;
            let accel = self.accel_for(&s, &serial, ctx.host.clock())?;
            let actuator = &self.actuators[index];
            if speed != actuator.speed || accel != actuator.accel {
                // The changed velocity is logged with the key of the actuator record.
                debug!("setting the velocity  {index} to {speed} {accel}");
                let statement = self.at("send_actuator_pos", self.lines().write_changed);
                self.write_velocity(index, speed, accel, ctx.host.clock()).map_err(|e| e.through(statement))?;
            }
            ids.push((index, id));
        }
        self.move_all(&ids, motors, ctx)?;
        Ok(true)
    }

    /// Position commands: the slot negated for homing pattern 7, otherwise the maximum minus the slot,
    /// at any width; the absolute move packs the position as a big-endian signed 32-bit integer.
    fn move_all(
        &mut self,
        ids: &[(usize, LegacyValue)],
        motors: &LegacyValue,
        ctx: &mut MotionContext<'_>,
    ) -> Result<(), MotionError> {
        let lines = self.lines();
        for (index, id) in ids {
            let index = *index;
            let reversed = self.actuators[index].homing_pattern == Some(REVERSED_HOMING_PATTERN);
            let line = if reversed { lines.reversed_position } else { lines.position };
            let statement = self.at("send_actuator_pos", line);
            // The slot of the id: a negative id (an assignment key edited by hand) indexes from the end of the
            // list; one outside the list is an index error at the branch's frame line.
            let value = native::item_at(motors, id).map_err(|e| e.in_frame(statement))?;
            let position = if reversed {
                native::mul(&value, &native::int(-1))
            } else {
                native::sub(&native::int(ctx.model.max_motor_abs), &value)
            }
            .map_err(|e| e.in_frame(statement))?;
            let frame = self.at("send_actuator_pos", lines.position_call);
            let link = self.actuators[index].link("move_abs_integer").map_err(|e| e.in_frame(frame))?;
            let packed =
                native::pack_i32(&position, true).map_err(|e| e.in_frames([frame, tmbs::MOVE_ABS_INTEGER_PACK]))?;
            link.move_absolute(AXIS, i32::from_be_bytes(packed));
        }
        Ok(())
    }

    fn send_actuator_pos(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let ok = match self.variant {
            DyadicVariant::Current => self.send_current(motors, ctx)?,
            DyadicVariant::Previous => self.send_previous(motors, ctx)?,
        };
        self.assignment_ok = ok;
        Ok(())
    }

    /// An `&[i64]` frame through the dynamic-value path; the list as the path left it is the edited
    /// frame.
    fn send_compat(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>, call: u32) -> Result<(), MotionError> {
        self.wrote = false;
        let (result, list) = native::compat(motors, |list| self.send_actuator_pos(list, ctx));
        if self.wrote {
            self.edited = Some(native::edited_vec(&list, motors));
        }
        result
            .map_err(|e| e.through(self.at(if call == 0 { "send_stream" } else { "send_test" }, self.call_line(call))))
    }

    fn call_line(&self, call: u32) -> u32 {
        if call == 0 {
            self.lines().send_stream
        } else {
            self.lines().send_test
        }
    }
}

/// The reaction speed rescaled from 70..100 to `out_min..out_max` and truncated: an integer of any width, then
/// the 64-bit float the rescale takes.
fn reaction_speed_map(s: &DyadicSettings, out_min: i64, out_max: i64) -> Result<i64, MotionError> {
    let x = match &s.native_reaction_speed {
        Some(raw) => native::double(&int_setting(&s.runtime.value("MOTIONBOX", "reaction_speed", raw))?)?,
        None => s.reaction_speed as f64,
    };
    Ok(py_int(map_clamped(x, 70.0, 100.0, out_min as f64, out_max as f64)))
}

/// A raw setting as an integer, at any width.
fn int_setting(setting: &native::NativeSetting) -> Result<LegacyValue, MotionError> {
    native::to_int(&setting.clone().map_err(MotionError::Native)?)
}

/// Multiplies the traction-loss slot by its direction (current variant), unconditionally: the direction is
/// `-1` when the model allows
/// a change of direction and `invert_tl` is on, else `1`. The product is written into the caller's list.
fn apply_tl_direction(
    motors: &mut LegacyValue,
    s: &DyadicSettings,
    model: &str,
    statement: PyFrame,
) -> Result<(), MotionError> {
    // `PROSIMU.invert_tl` as a boolean, read only when the model allows a change of direction.
    let invert = || s.runtime.switch("PROSIMU", "invert_tl", &Ok(s.invert_tl)).map_err(MotionError::Native);
    let tl_dir =
        if ScnModel::of(model)?.allow_change_tl_dir && invert().map_err(|e| e.in_frame(statement))? { -1 } else { 1 };
    let value = native::item(motors, TL_SLOT).map_err(|e| e.in_frame(statement))?;
    let value = native::mul(&value, &native::int(tl_dir)).map_err(|e| e.in_frame(statement))?;
    native::assign(motors, TL_SLOT, value).map_err(|e| e.in_frame(statement))
}

impl MotionDriver for DyadicDriver {
    /// Find one SCN6 per controller slot, home them, then report the ports.
    fn connect(&mut self, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        ScnModel::of(ctx.model.name)?;
        let module = match self.variant {
            DyadicVariant::Current => ScanModule::Dyadic,
            DyadicVariant::Previous => ScanModule::DyadicPrevious,
        };
        // The caller connects only while the motion switch is on (1) and no motion error is set
        // (False): the previous variant, which formats its first line from
        // those two values, logs `1 False`.
        match self.variant {
            DyadicVariant::Current => debug!("trying to connect"),
            DyadicVariant::Previous => debug!("trying to connect 1 False"),
        }
        debug!("pass checks: switch is on, no motion errors");
        debug!("nbr_controllers that I need to find {}", ctx.model.controllers);
        debug!("disconnect from all controllers");
        self.actuators.clear();
        // One empty record per controller.
        debug!("create actuator_dict");
        self.actuators = (0..ctx.model.controllers).map(|_| ActuatorRecord::default()).collect();
        scan_records(ctx.host, &mut self.actuators, module)?;
        // All ports found: no record is left with an empty `com_port`.
        let all_connected = self.actuators.iter().all(|record| !record.com_port.is_empty());
        debug!("all_ports connected {}", if all_connected { "True" } else { "False" });
        if !all_connected {
            debug!("setting motion status as NOT Connected");
            ctx.link.status = LinkStatus::NotConnected;
            ctx.link.ports.clear();
            return Ok(());
        }
        let clock = ctx.host.clock();
        for actuator in &mut self.actuators {
            // The homing pattern as text of at least two digits.
            let pattern =
                actuator.homing_pattern.ok_or_else(|| MotionError::Native("KeyError: 'homing_pattern'".into()))?;
            let mode = zfill2(pattern);
            debug!("seting move org to {mode}");
            move_org(actuator, &mode, clock, module)?;
        }
        for (key, actuator) in self.actuators.iter_mut().enumerate() {
            wait_for_homing(actuator, key, clock, module);
        }
        debug!("setting motion status as Connected");
        if self.variant == DyadicVariant::Current {
            ctx.link.status = LinkStatus::Connected;
        }
        self.homing_completed = Some(clock.now());
        if self.variant == DyadicVariant::Previous {
            let s = self.settings.get();
            for index in 0..self.actuators.len() {
                let serial = self.actuators[index].sn.clone();
                // The initial velocity is logged with the actuator's speed and acceleration.
                let speed = self.speed_for(&s, &serial, ctx.host.clock())?;
                let accel = self.accel_for(&s, &serial, ctx.host.clock())?;
                debug!("setting the initial velocity of {index} to {speed} {accel}");
                // The velocity write looks both up again.
                let speed = self.speed_for(&s, &serial, ctx.host.clock())?;
                let accel = self.accel_for(&s, &serial, ctx.host.clock())?;
                let statement = module.connect_frame(INITIAL_VELOCITY_LINE);
                self.write_velocity(index, speed, accel, ctx.host.clock()).map_err(|e| e.through(statement))?;
            }
            ctx.link.status = LinkStatus::Connected;
        }
        debug!("Setting the actuator com ports");
        for (index, actuator) in self.actuators.iter().enumerate() {
            ctx.link.ports.insert(index, actuator.com_port.clone());
        }
        Ok(())
    }

    /// The actuator records are emptied: the interfaces are dropped (closing their ports).
    fn disconnect(&mut self, _ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.actuators.clear();
        Ok(())
    }

    fn send_stream(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.send_compat(motors, ctx, 0)
    }

    fn send_test(&mut self, motors: &[i64], ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        self.send_compat(motors, ctx, 1)
    }

    /// A stream frame: the position pass on the caller's list.
    fn send_stream_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let call = self.at("send_stream", self.lines().send_stream);
        self.send_actuator_pos(motors, ctx).map_err(|e| e.through(call))
    }

    fn send_test_native(&mut self, motors: &mut LegacyValue, ctx: &mut MotionContext<'_>) -> Result<(), MotionError> {
        let call = self.at("send_test", self.lines().send_test);
        self.send_actuator_pos(motors, ctx).map_err(|e| e.through(call))
    }

    /// The actuator records and the axis assignment status as the Hardware page reads them.
    fn assignment(&self) -> Option<super::AxisAssignment> {
        Some(super::AxisAssignment {
            actuators: self
                .actuators
                .iter()
                .enumerate()
                .map(|(key, a)| super::AssignableActuator {
                    key,
                    axis: a.axis.clone(),
                    com_port: a.com_port.clone(),
                    sn: a.sn.clone(),
                })
                .collect(),
            status: self.assignment_ok,
            tl_port: String::new(),
        })
    }

    fn take_edited_frame(&mut self) -> Option<Vec<i64>> {
        self.edited.take()
    }

    fn describe(&self) -> String {
        let ports: Vec<&str> = self.actuators.iter().map(|a| a.com_port.as_str()).collect();
        format!("Dyadic SCN6 ({:?}) on {}", self.variant, ports.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::axis::testing::{scn6_device, with_velocity};
    use super::tmbs::{pack, Command};
    use super::*;
    use crate::motion::driver_support::testing::ftdi_port;
    use crate::motion::testing::FakeHost;
    use crate::motion::{motion_model, LinkState};

    const A: &str = "/dev/ttyUSB3";
    const B: &str = "/dev/ttyUSB4";

    struct Rig {
        driver: DyadicDriver,
        host: FakeHost,
        link: LinkState,
        settings: LiveSettings<DyadicSettings>,
        model: &'static str,
    }

    impl Rig {
        fn new(variant: DyadicVariant, model: &'static str, pattern: u32) -> Self {
            let mut host = FakeHost::default();
            for (path, sn) in [(A, 0x11u32), (B, 0x22)] {
                host.ports.push(ftdi_port(path));
                let device = with_velocity(with_velocity(scn6_device(sn, pattern), 500, 100), 5000, 80);
                host = host.device(path, device);
            }
            let mut s = DyadicSettings::default();
            s.axis_assignment.insert("0".into(), "0,00000022".into());
            s.axis_assignment.insert("2".into(), "0,00000011".into());
            let settings = LiveSettings::new(s);
            Rig {
                driver: DyadicDriver::new(variant, settings.clone()),
                host,
                link: LinkState::default(),
                settings,
                model,
            }
        }
        fn call<R>(&mut self, f: impl FnOnce(&mut DyadicDriver, &mut MotionContext<'_>) -> R) -> R {
            let spec = motion_model(self.model, false).unwrap();
            let mut ctx = MotionContext { model: spec, link: &mut self.link, host: &mut self.host };
            f(&mut self.driver, &mut ctx)
        }
        fn connect(&mut self) {
            self.call(|d, ctx| d.connect(ctx)).unwrap();
        }
        fn stream(&mut self, motors: &[i64]) -> Result<(), MotionError> {
            self.call(|d, ctx| d.send_stream(motors, ctx))
        }
        fn writes(&mut self, path: &str) -> Vec<Vec<u8>> {
            self.host.log(path).written()
        }
    }

    #[test]
    fn connect_homes_every_actuator_and_reports_ports() {
        // Connect: all ports found → homing with the two-digit homing pattern, poll, Connected,
        // the motion port of each index set.
        let mut rig = Rig::new(DyadicVariant::Current, "T1000-2M SCN6 Dyadic", 7);
        rig.connect();
        assert!(rig.link.is_connected());
        // Records outer, ports inner, last match wins: actuator 0 ends on B, actuator 1 re-opens A.
        assert_eq!(rig.link.ports.get(&0).map(String::as_str), Some(B));
        assert_eq!(rig.link.ports.get(&1).map(String::as_str), Some(A));
        assert!(rig.writes(A).contains(&pack(0, "o0700000000")));
        assert!(rig.writes(B).contains(&pack(0, "o0700000000")));
        assert_eq!(rig.driver.serial_numbers(), ["00000022", "00000011"]);
        assert_eq!(rig.host.log(A).opens.len(), 2);
        assert_eq!(rig.host.log(B).opens.len(), 1);
    }

    #[test]
    fn stream_writes_post_homing_velocity_then_positions() {
        // The speed within post_homing_speed_timeout → post_homing_speed (500); the acceleration within 5 s → 100.
        // homing pattern 7 → the position is the negated slot.
        let mut rig = Rig::new(DyadicVariant::Current, "T1000-2M SCN6 Dyadic", 7);
        rig.settings.update(|s| {
            s.simtech_scn6_speed = Ok(LegacyValue::Int(5000));
            s.simtech_scn6_acceleration = Ok(LegacyValue::Int(80));
        });
        rig.connect();
        rig.stream(&[1000, 2000, 3000]).unwrap();
        assert!(rig.driver.assignment_ok());
        let b = rig.writes(B);
        assert!(b.contains(&pack(0, &Command::Velocity { speed: 500, accel: 100 }.text())));
        // B has serial 22 → key '0' → slot 0 = 1000 → -1000.
        assert_eq!(b.last().unwrap(), &pack(0, &Command::MoveAbsolute(-1000).text()));
        // A has serial 11 → key '2' → slot 2 = 3000 → -3000.
        assert_eq!(rig.writes(A).last().unwrap(), &pack(0, &Command::MoveAbsolute(-3000).text()));
    }
}
