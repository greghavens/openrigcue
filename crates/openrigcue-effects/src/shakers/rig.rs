//! The per-frame shaker effect engine: telemetry in, sample starts/stops and engine-sound
//! parameters out.

use std::collections::HashSet;

use openrigcue_model::native_value::LegacyValue;
use openrigcue_model::Telemetry;

use super::layout::{Effect, Group, PerGroup, PerSpeaker, GROUP_COUNT};
use super::levels::{engine_fade, native_engine_levels, GroupLevels};
use super::samples::{SampleFolder, SampleKey};
use super::suspension::{max_velocity, road_bump_sample_checked, suspension_sample_checked, AxleTravel};
use super::tables::{self, lookup, map_clamped, map_upper_clamped, py_round};
use super::tuning::{DspError, EngineType, NativeDspSettings, NativeEngineSelector, ShakeboxConfig, ShakerTuning};

/// One value per wheel.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WheelValues {
    pub lf: f64,
    pub lr: f64,
    pub rf: f64,
    pub rr: f64,
}

/// The telemetry the shaker engine reads, in the shared telemetry units.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ShakeInput {
    pub speed_kmh: f64,
    pub rpm: f64,
    pub max_rpm: f64,
    /// Harmonized gear.
    pub gear: f64,
    pub suspension_travel: WheelValues,
    pub suspension_velocity: WheelValues,
    pub wheel_slip: WheelValues,
    pub rumble_pitch: WheelValues,
    pub lateral_acceleration: f64,
    pub vertical_acceleration: f64,
    pub longitudinal_acceleration: f64,
    pub lateral_velocity: f64,
    pub canopy: f64,
    pub afterburner: f64,
    pub landing_gear_left: f64,
    pub landing_gear_nose: f64,
    pub landing_gear_right: f64,
    pub cannon_firing: f64,
    pub missile_firing: f64,
    pub abs_lock: f64,
    pub touchdown_left: f64,
    pub touchdown_nose: f64,
    pub touchdown_right: f64,
    pub turbulence: f64,
}

impl ShakeInput {
    /// The channels the shaker loop passes to the rig, with NaN read as 0.
    ///
    /// The motion pass replaces every NaN of the shared telemetry by 0, so
    /// the rig sees 0 where a game wrote NaN.
    pub fn from_telemetry(t: &Telemetry) -> ShakeInput {
        ShakeInput {
            speed_kmh: zero_nan(t.speed_kmh),
            rpm: zero_nan(t.rpm),
            max_rpm: zero_nan(t.max_rpm),
            gear: zero_nan(t.harmonized_gear),
            suspension_travel: WheelValues {
                lf: zero_nan(t.suspension_travel_lf),
                lr: zero_nan(t.suspension_travel_lr),
                rf: zero_nan(t.suspension_travel_rf),
                rr: zero_nan(t.suspension_travel_rr),
            },
            suspension_velocity: WheelValues {
                lf: zero_nan(t.suspension_velocity_lf),
                lr: zero_nan(t.suspension_velocity_lr),
                rf: zero_nan(t.suspension_velocity_rf),
                rr: zero_nan(t.suspension_velocity_rr),
            },
            wheel_slip: WheelValues {
                lf: zero_nan(t.wheel_slip_lf),
                lr: zero_nan(t.wheel_slip_lr),
                rf: zero_nan(t.wheel_slip_rf),
                rr: zero_nan(t.wheel_slip_rr),
            },
            rumble_pitch: WheelValues {
                lf: zero_nan(t.rumble_pitch_lf),
                lr: zero_nan(t.rumble_pitch_lr),
                rf: zero_nan(t.rumble_pitch_rf),
                rr: zero_nan(t.rumble_pitch_rr),
            },
            lateral_acceleration: zero_nan(t.lateral_acceleration),
            vertical_acceleration: zero_nan(t.vertical_acceleration),
            longitudinal_acceleration: zero_nan(t.longitudinal_acceleration),
            lateral_velocity: zero_nan(t.lateral_velocity),
            canopy: zero_nan(t.canopy),
            afterburner: zero_nan(t.afterburner),
            landing_gear_left: zero_nan(t.landing_gear_left),
            landing_gear_nose: zero_nan(t.landing_gear_nose),
            landing_gear_right: zero_nan(t.landing_gear_right),
            cannon_firing: zero_nan(t.cannon_firing),
            missile_firing: zero_nan(t.missile_firing),
            abs_lock: zero_nan(t.abs_lock),
            touchdown_left: zero_nan(t.touchdown_left),
            touchdown_nose: zero_nan(t.touchdown_nose),
            touchdown_right: zero_nan(t.touchdown_right),
            turbulence: zero_nan(t.turbulence),
        }
    }
}

/// 0 for NaN, `v` otherwise.
fn zero_nan(v: f64) -> f64 {
    if v.is_nan() {
        0.0
    } else {
        v
    }
}

/// A playback slot. Starting a slot replaces what it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Voice {
    Transmission,
    LandingGearLeft,
    LandingGearNose,
    LandingGearRight,
    Turbulence,
    TouchdownLeft,
    TouchdownNose,
    TouchdownRight,
    Missile,
    AbsLock,
    Cannon,
    Canopy,
    Afterburner,
    Impact,
    Lateral,
    TractionLoss,
    Brake,
    Accel,
    WheelSlipLf,
    WheelSlipRf,
    WheelSlipLr,
    WheelSlipRr,
    SuspensionLf,
    SuspensionRf,
    SuspensionLr,
    SuspensionRr,
    RoadBump,
    /// The speaker-test tone.
    SpeakerTest,
    /// Internal key for another playing channel of a replaced sound.
    Detached(u64),
}

impl Voice {
    /// Every voice the inactive branch stops.
    pub const RIG: [Voice; 27] = [
        Voice::RoadBump,
        Voice::Transmission,
        Voice::Canopy,
        Voice::Cannon,
        Voice::AbsLock,
        Voice::Missile,
        Voice::Afterburner,
        Voice::Turbulence,
        Voice::LandingGearLeft,
        Voice::LandingGearNose,
        Voice::LandingGearRight,
        Voice::TouchdownLeft,
        Voice::TouchdownNose,
        Voice::TouchdownRight,
        Voice::SuspensionLf,
        Voice::SuspensionLr,
        Voice::SuspensionRf,
        Voice::SuspensionRr,
        Voice::WheelSlipLf,
        Voice::WheelSlipLr,
        Voice::WheelSlipRf,
        Voice::WheelSlipRr,
        Voice::Impact,
        Voice::Accel,
        Voice::Brake,
        Voice::Lateral,
        Voice::TractionLoss,
    ];
}

/// How many times a started sample plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plays {
    /// A plain sound: one pass.
    Once,
    /// A loop count of `n`: `n + 1` passes.
    Repeat(u32),
    /// A looping sound with loop count -1 (set explicitly, or by default).
    Forever,
}

/// The effect low-pass (a multiband EQ whose filter A is a 12 dB low-pass).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LowPass {
    pub cutoff_hz: f64,
    /// `shaker_resonance`, used as the filter's Q.
    pub q: f64,
}

impl Default for LowPass {
    fn default() -> Self {
        // The multiband EQ's default frequency and Q. A failed
        // first setter leaves the later parameter at its default.
        Self { cutoff_hz: 8_000.0, q: f64::from(f32::from_bits(0x3f34_fdf4)) }
    }
}

/// Every active frame sets the filter type, frequency and Q, including when the
/// filter is disabled. Keep the float arguments until their individual calls.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FilterSettings {
    pub low_pass: bool,
    pub parameters: LowPass,
}

/// Deferred results fail differently: a speaker-level failure is handled, a pitch failure ends the frame.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeEngineParameters {
    pub levels: Result<PerSpeaker, DspError>,
    pub pitch: Result<f64, DspError>,
}

/// Engine-sound parameters (also the FMOD Studio event parameters).
#[derive(Debug, Clone, PartialEq)]
pub struct EngineCommand {
    /// The instance that plays; the other one is paused. `None`: `shaker_engine_type` names no
    /// instance; the engine block pauses 'O' and then fails on the
    /// instance lookup.
    pub engine_type: Option<EngineType>,
    pub native_engine_selector: Option<NativeEngineSelector>,
    pub native_parameters: Option<Box<NativeEngineParameters>>,
    /// `rpm` parameter, 0..10000 (rpm normalised to max rpm).
    pub rpm: f64,
    /// `load` parameter (always 1).
    pub load: f64,
    /// `fl, fr, ce, sub, sl, sr` parameters; `None` leaves the previous ones (the
    /// level computation failed).
    pub speaker_levels: Option<PerSpeaker>,
    /// `pitch` parameter.
    pub pitch: f64,
}

/// One playback instruction produced by a frame.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Release the voice (hard stop).
    Stop(Voice),
    /// Replace whatever the voice plays with `sample` through `group`.
    Start {
        voice: Voice,
        sample: SampleKey,
        plays: Plays,
        group: Group,
    },
    /// Ordered DSP settings per group, indexed by [`Group::index`].
    Filters(Box<PerGroup<FilterSettings>>),
    NativeFilters(Box<PerGroup<NativeDspSettings>>),
    /// One group in the live, ordered DSP loop.
    NativeGroupFilter {
        group: Group,
        settings: NativeDspSettings,
    },
    /// One DSP operation, with its argument read at this stage.
    NativeDspStep {
        group: Group,
        update: DspUpdate,
    },
    /// An arithmetic failure reached at this point; preceding actions have already run.
    TractionFailure(DspError),
    SuspensionFailure(DspError),
    /// Drive the engine sound.
    Engine(EngineCommand),
    /// Pause both engine instances.
    PauseEngines,
    PauseEngine(EngineType),
    /// Submit the frame's engine commands (the Studio update).
    EngineUpdate,
}

/// Whether a frame does anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RigStatus {
    /// No sound card selected or output not initialised: the frame is skipped entirely.
    Disabled,
    /// No game running or shaker switch off: everything stops.
    Idle,
    /// Effects run.
    Active,
}

impl RigStatus {
    /// The activation tests at the top of a frame.
    pub fn evaluate(output_ready: bool, game_running: bool, shakers_switch_on: bool) -> RigStatus {
        if !output_ready {
            RigStatus::Disabled
        } else if !game_running || !shakers_switch_on {
            RigStatus::Idle
        } else {
            RigStatus::Active
        }
    }
}

/// Everything a frame reads besides the telemetry.
#[derive(Debug, Clone, Copy)]
pub struct FrameContext<'a> {
    pub status: RigStatus,
    pub tuning: &'a ShakerTuning,
    pub config: &'a ShakeboxConfig,
    pub levels: &'a GroupLevels,
    /// The tune's traction-loss maximum (`max_telemetry_vars.traction_loss`).
    pub max_traction_loss: f64,
    /// Raw numerator for the max-field arithmetic; canned frames use their float.
    pub native_lateral_velocity: Option<&'a LegacyValue>,
}

/// The individual calls, in order, inside each channel-group DSP update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DspStage {
    Remove,
    Type,
    Frequency,
    Q,
    Attach,
}
impl DspStage {
    pub const ALL: [Self; 5] = [Self::Remove, Self::Type, Self::Frequency, Self::Q, Self::Attach];
}

#[derive(Debug, Clone, PartialEq)]
pub enum DspUpdate {
    Remove,
    Type(Result<i32, DspError>),
    Frequency(Result<f64, DspError>),
    Q(Result<f64, DspError>),
    Attach,
}

/// Remembered fields used by later calls, in their late assignment order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryField {
    Gear,
    Afterburner,
    TouchdownLeft,
    TouchdownNose,
    TouchdownRight,
    Suspension(usize),
    WheelSlip(usize),
    RoadBump,
    Travel(usize),
}
impl MemoryField {
    pub const ALL: [Self; 18] = [
        Self::Gear,
        Self::Afterburner,
        Self::TouchdownLeft,
        Self::TouchdownNose,
        Self::TouchdownRight,
        Self::Suspension(0),
        Self::Suspension(2),
        Self::Suspension(1),
        Self::Suspension(3),
        Self::WheelSlip(0),
        Self::WheelSlip(2),
        Self::WheelSlip(1),
        Self::WheelSlip(3),
        Self::RoadBump,
        Self::Travel(0),
        Self::Travel(2),
        Self::Travel(1),
        Self::Travel(3),
    ];
}

/// Points between effect operations where another application thread can run.
/// Pure callers may still use [`ShakeRig::frame`]; production advances these with live settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStage {
    /// Read the effect branch.
    SoundPrepare(Voice),
    /// Release the captured sound.
    /// Read the held sound again to capture the one to release after the branch.
    SoundReleaseLookup,
    SoundRelease,
    /// Clear the held sound after a successful release.
    SoundClear,
    /// Create a sound and hold it; no channel plays yet.
    SoundCreate,
    /// Apply an explicit loop count if this effect branch has one.
    SoundLoops,
    FilterGroup(Group, DspStage),
    Gear,
    LandingGearRight,
    Turbulence,
    LandingGearLeft,
    LandingGearNose,
    TouchdownRight,
    TouchdownLeft,
    TouchdownNose,
    Missile,
    AbsLock,
    Cannon,
    Canopy,
    Afterburner,
    Impact,
    Lateral,
    Traction,
    Brake,
    Acceleration,
    WheelSlip(usize),
    Suspension(usize),
    RoadBump,
    EngineBegin,
    EngineSelect,
    EngineCheckPaused,
    EngineResume,
    EngineRpm,
    EngineLoad,
    EngineSpeaker(usize),
    EnginePitch,
    /// The Studio update after the engine block or after the inactive branch's
    /// pauses.
    EngineUpdate,
    Commit(MemoryField),
    IdlePause(EngineType),
    IdleStop(Voice),
    IdleReset(usize),
}

impl FrameStage {
    pub(super) fn explicit_loop_count(voice: Voice, plays: Plays) -> bool {
        match plays {
            Plays::Once => false,
            Plays::Repeat(_) => true,
            Plays::Forever => !matches!(
                voice,
                Voice::WheelSlipLf
                    | Voice::WheelSlipRf
                    | Voice::WheelSlipLr
                    | Voice::WheelSlipRr
                    | Voice::SuspensionLf
                    | Voice::SuspensionRf
                    | Voice::SuspensionLr
                    | Voice::SuspensionRr
                    | Voice::RoadBump
            ),
        }
    }

    pub(super) fn sound_stage(voice: Voice, idle: bool) -> Self {
        use FrameStage::*;
        if idle {
            return IdleStop(voice);
        }
        match voice {
            Voice::Transmission => Gear,
            Voice::LandingGearRight => LandingGearRight,
            Voice::Turbulence => Turbulence,
            Voice::LandingGearLeft => LandingGearLeft,
            Voice::LandingGearNose => LandingGearNose,
            Voice::TouchdownRight => TouchdownRight,
            Voice::TouchdownLeft => TouchdownLeft,
            Voice::TouchdownNose => TouchdownNose,
            Voice::Missile => Missile,
            Voice::AbsLock => AbsLock,
            Voice::Cannon => Cannon,
            Voice::Canopy => Canopy,
            Voice::Afterburner => Afterburner,
            Voice::Impact => Impact,
            Voice::Lateral => Lateral,
            Voice::TractionLoss => Traction,
            Voice::Brake => Brake,
            Voice::Accel => Acceleration,
            Voice::WheelSlipLf => WheelSlip(0),
            Voice::WheelSlipRf => WheelSlip(1),
            Voice::WheelSlipLr => WheelSlip(2),
            Voice::WheelSlipRr => WheelSlip(3),
            Voice::SuspensionLf => Suspension(0),
            Voice::SuspensionRf => Suspension(1),
            Voice::SuspensionLr => Suspension(2),
            Voice::SuspensionRr => Suspension(3),
            Voice::RoadBump => RoadBump,
            _ => unreachable!("only rig Sound slots have stages"),
        }
    }
    pub(super) fn sound_voice(self) -> Option<Voice> {
        use FrameStage::*;
        Some(match self {
            Gear => Voice::Transmission,
            LandingGearRight => Voice::LandingGearRight,
            Turbulence => Voice::Turbulence,
            LandingGearLeft => Voice::LandingGearLeft,
            LandingGearNose => Voice::LandingGearNose,
            TouchdownRight => Voice::TouchdownRight,
            TouchdownLeft => Voice::TouchdownLeft,
            TouchdownNose => Voice::TouchdownNose,
            Missile => Voice::Missile,
            AbsLock => Voice::AbsLock,
            Cannon => Voice::Cannon,
            Canopy => Voice::Canopy,
            Afterburner => Voice::Afterburner,
            Impact => Voice::Impact,
            Lateral => Voice::Lateral,
            Traction => Voice::TractionLoss,
            Brake => Voice::Brake,
            Acceleration => Voice::Accel,
            WheelSlip(k) => [Voice::WheelSlipLf, Voice::WheelSlipRf, Voice::WheelSlipLr, Voice::WheelSlipRr][k],
            Suspension(k) => [Voice::SuspensionLf, Voice::SuspensionRf, Voice::SuspensionLr, Voice::SuspensionRr][k],
            RoadBump => Voice::RoadBump,
            IdleStop(voice) => voice,
            _ => return None,
        })
    }
}

impl FrameStage {
    pub fn for_status(status: RigStatus) -> Vec<Self> {
        use FrameStage::*;
        match status {
            RigStatus::Disabled => Vec::new(),
            RigStatus::Idle => [IdlePause(EngineType::Original), IdlePause(EngineType::Enhanced), EngineUpdate]
                .into_iter()
                .chain(Voice::RIG.into_iter().map(IdleStop))
                .chain([0, 2, 1, 3].map(IdleReset))
                .collect(),
            RigStatus::Active => Group::ALL
                .into_iter()
                .flat_map(|group| DspStage::ALL.map(|step| FilterGroup(group, step)))
                .chain([
                    Gear,
                    LandingGearRight,
                    Turbulence,
                    LandingGearLeft,
                    LandingGearNose,
                    TouchdownRight,
                    TouchdownLeft,
                    TouchdownNose,
                    Missile,
                    AbsLock,
                    Cannon,
                    Canopy,
                    Afterburner,
                    Impact,
                    Lateral,
                    Traction,
                    Brake,
                    Acceleration,
                    WheelSlip(0),
                    WheelSlip(1),
                    WheelSlip(2),
                    WheelSlip(3),
                    Suspension(0),
                    Suspension(1),
                    Suspension(2),
                    Suspension(3),
                    RoadBump,
                    EngineBegin,
                    EngineSelect,
                    EngineCheckPaused,
                    EngineResume,
                    EngineRpm,
                    EngineLoad,
                    EngineSpeaker(0),
                    EngineSpeaker(1),
                    EngineSpeaker(2),
                    EngineSpeaker(3),
                    EngineSpeaker(4),
                    EngineSpeaker(5),
                    EnginePitch,
                    EngineUpdate,
                ])
                .chain(MemoryField::ALL.map(Commit))
                .collect(),
        }
    }
}

/// Per-call results remain local until the late previous-value assignments.
#[derive(Debug)]
pub struct LiveFrame {
    pub status: RigStatus,
    wheel_slip: [Option<i64>; 4],
    suspension: [Option<i64>; 4],
    road_bump: Option<i64>,
}
impl LiveFrame {
    pub fn new(status: RigStatus) -> Self {
        Self { status, wheel_slip: [None; 4], suspension: [None; 4], road_bump: None }
    }
}

/// Values remembered from the previous frame.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Previous {
    gear: f64,
    afterburner: f64,
    touchdown_left: f64,
    touchdown_nose: f64,
    touchdown_right: f64,
    wheel_slip_file: [i64; 4],
    suspension_file: [i64; 4],
    road_bump_file: i64,
    suspension_travel: WheelValues,
}

/// The previous gear before the first frame: -10;
/// every other previous value starts at 0.
const INITIAL_PREVIOUS_GEAR: f64 = -10.0;

impl Default for Previous {
    /// The previous values before the first frame.
    fn default() -> Self {
        Previous {
            gear: INITIAL_PREVIOUS_GEAR,
            afterburner: 0.0,
            touchdown_left: 0.0,
            touchdown_nose: 0.0,
            touchdown_right: 0.0,
            wheel_slip_file: [0; 4],
            suspension_file: [0; 4],
            road_bump_file: 0,
            suspension_travel: WheelValues::default(),
        }
    }
}

fn get_wheel(value: &WheelValues, k: usize) -> f64 {
    match k {
        0 => value.lf,
        1 => value.rf,
        2 => value.lr,
        3 => value.rr,
        _ => unreachable!("known corner"),
    }
}
fn set_wheel(value: &mut WheelValues, k: usize, next: f64) {
    match k {
        0 => value.lf = next,
        1 => value.rf = next,
        2 => value.lr = next,
        3 => value.rr = next,
        _ => unreachable!("known corner"),
    }
}

/// The shaker effect engine with its frame-to-frame state.
#[derive(Debug, Default, Clone)]
pub struct ShakeRig {
    previous: Previous,
    /// Voices whose sample object exists.
    held: HashSet<Voice>,
}

impl ShakeRig {
    pub(super) fn set_held(&mut self, voice: Voice, held: bool) {
        if held {
            self.held.insert(voice);
        } else {
            self.held.remove(&voice);
        }
    }

    pub(super) fn prepare_live_actions(
        &mut self,
        input: &ShakeInput,
        ctx: &FrameContext,
        frame: &mut LiveFrame,
        stage: FrameStage,
    ) -> Vec<Action> {
        let held = self.held.clone();
        let actions = self.advance_live_frame(input, ctx, frame, stage);
        self.held = held;
        actions
    }

    pub fn new() -> ShakeRig {
        ShakeRig::default()
    }

    /// Run one frame.
    pub fn frame(&mut self, input: &ShakeInput, ctx: &FrameContext) -> Vec<Action> {
        let mut out = Vec::new();
        match ctx.status {
            RigStatus::Disabled => {}
            RigStatus::Idle => self.idle(&mut out),
            RigStatus::Active => self.active(input, ctx, &mut out),
        }
        out
    }

    /// Run one stage against the settings currently visible to this call.
    /// Previous-file results commit at the end; held sample objects change with each operation.
    pub fn advance_live_frame(
        &mut self,
        i: &ShakeInput,
        ctx: &FrameContext,
        frame: &mut LiveFrame,
        stage: FrameStage,
    ) -> Vec<Action> {
        use FrameStage::*;
        let mut out = Vec::new();
        let error = match stage {
            SoundPrepare(_) | SoundReleaseLookup | SoundRelease | SoundClear | SoundCreate | SoundLoops => Ok(()),
            FilterGroup(group, stage) => {
                let native = ctx.tuning.native_dsp.as_ref().map(|settings| &settings[group.index()]);
                let typed = ctx.tuning.effect(group.effect());
                let update = match stage {
                    DspStage::Remove => DspUpdate::Remove,
                    DspStage::Type => {
                        DspUpdate::Type(native.map_or_else(|| Ok(i32::from(typed.low_pass)), |s| s.filter_type.clone()))
                    }
                    DspStage::Frequency => {
                        DspUpdate::Frequency(native.map_or_else(|| Ok(typed.cutoff_hz), |s| s.cutoff_hz.clone()))
                    }
                    DspStage::Q => DspUpdate::Q(native.map_or_else(|| Ok(typed.resonance), |s| s.q.clone())),
                    DspStage::Attach => DspUpdate::Attach,
                };
                out.push(Action::NativeDspStep { group, update });
                Ok(())
            }
            Gear => {
                self.gear(i, &mut out);
                Ok(())
            }
            LandingGearRight => {
                self.travel_range(
                    i.landing_gear_right,
                    Voice::LandingGearRight,
                    Group::LandingGearRight,
                    SampleFolder::LandingGear,
                    &mut out,
                );
                Ok(())
            }
            Turbulence => {
                if i.turbulence < 1.0 {
                    self.stop(Voice::Turbulence, &mut out)
                } else {
                    self.hold(
                        Voice::Turbulence,
                        SampleKey::new(SampleFolder::Turbulence, 0),
                        Group::Turbulence,
                        &mut out,
                    )
                };
                Ok(())
            }
            LandingGearLeft => {
                self.travel_range(
                    i.landing_gear_left,
                    Voice::LandingGearLeft,
                    Group::LandingGearLeft,
                    SampleFolder::LandingGear,
                    &mut out,
                );
                Ok(())
            }
            LandingGearNose => {
                self.travel_range(
                    i.landing_gear_nose,
                    Voice::LandingGearNose,
                    Group::LandingGearNose,
                    SampleFolder::LandingGear,
                    &mut out,
                );
                Ok(())
            }
            TouchdownRight => {
                self.touchdown(
                    i.touchdown_right,
                    self.previous.touchdown_right,
                    Voice::TouchdownRight,
                    Group::TouchdownRight,
                    &mut out,
                );
                Ok(())
            }
            TouchdownLeft => {
                self.touchdown(
                    i.touchdown_left,
                    self.previous.touchdown_left,
                    Voice::TouchdownLeft,
                    Group::TouchdownLeft,
                    &mut out,
                );
                Ok(())
            }
            TouchdownNose => {
                self.touchdown(
                    i.touchdown_nose,
                    self.previous.touchdown_nose,
                    Voice::TouchdownNose,
                    Group::TouchdownNose,
                    &mut out,
                );
                Ok(())
            }
            Missile => {
                self.while_nonzero(
                    i.missile_firing,
                    Voice::Missile,
                    SampleKey::new(SampleFolder::CannonFiring, 0),
                    Group::MissileFiring,
                    &mut out,
                );
                Ok(())
            }
            AbsLock => {
                self.while_nonzero(
                    i.abs_lock,
                    Voice::AbsLock,
                    SampleKey::new(SampleFolder::Suspension, 5),
                    Group::AbsLock,
                    &mut out,
                );
                Ok(())
            }
            Cannon => {
                self.while_nonzero(
                    i.cannon_firing,
                    Voice::Cannon,
                    SampleKey::new(SampleFolder::MissileFiring, 0),
                    Group::CannonFiring,
                    &mut out,
                );
                Ok(())
            }
            Canopy => {
                self.travel_range(i.canopy, Voice::Canopy, Group::Canopy, SampleFolder::Canopy, &mut out);
                Ok(())
            }
            Afterburner => {
                self.afterburner(i.afterburner, &mut out);
                Ok(())
            }
            Impact => {
                self.pulse(
                    lookup(&tables::IMPACT, i.longitudinal_acceleration),
                    Voice::Impact,
                    Group::Impact,
                    &mut out,
                );
                Ok(())
            }
            Lateral => {
                let group = if i.lateral_acceleration < 0.0 { Group::LatLeft } else { Group::LatRight };
                self.pulse(lookup(&tables::LATERAL, i.lateral_acceleration.abs()), Voice::Lateral, group, &mut out);
                Ok(())
            }
            Traction => self.live_traction(i, ctx, &mut out),
            Brake => {
                self.pulse(
                    lookup(&tables::BRAKE, i.longitudinal_acceleration),
                    Voice::Brake,
                    Self::live_side_group(i, Group::BrakeRf, Group::BrakeLf, Group::Brake),
                    &mut out,
                );
                Ok(())
            }
            Acceleration => {
                self.pulse(
                    lookup(&tables::ACCEL, i.longitudinal_acceleration),
                    Voice::Accel,
                    Self::live_side_group(i, Group::AccelRr, Group::AccelLr, Group::Accel),
                    &mut out,
                );
                Ok(())
            }
            WheelSlip(k) => {
                let (value, voice, group) = [
                    (i.wheel_slip.lf, Voice::WheelSlipLf, Group::WheelSlipLf),
                    (i.wheel_slip.rf, Voice::WheelSlipRf, Group::WheelSlipRf),
                    (i.wheel_slip.lr, Voice::WheelSlipLr, Group::WheelSlipLr),
                    (i.wheel_slip.rr, Voice::WheelSlipRr, Group::WheelSlipRr),
                ][k];
                let file = lookup(&tables::WHEEL_SLIP, value);
                self.level_loop(file, self.previous.wheel_slip_file[k], voice, group, &mut out);
                frame.wheel_slip[k] = Some(file);
                Ok(())
            }
            Suspension(k) => self.live_suspension(i, ctx, k, &mut out).map(|file| frame.suspension[k] = Some(file)),
            RoadBump => road_bump_sample_checked(
                i.vertical_acceleration,
                max_velocity([
                    i.suspension_velocity.lf,
                    i.suspension_velocity.lr,
                    i.suspension_velocity.rf,
                    i.suspension_velocity.rr,
                ]),
                ctx.config,
                ctx.tuning.native_suspension.as_deref(),
            )
            .map(|file| {
                self.level_loop(file, self.previous.road_bump_file, Voice::RoadBump, Group::RoadBump, &mut out);
                frame.road_bump = Some(file)
            }),
            EngineBegin | EngineSelect | EngineCheckPaused | EngineResume | EngineRpm | EngineLoad
            | EngineSpeaker(_) | EnginePitch => Ok(()),
            EngineUpdate => {
                out.push(Action::EngineUpdate);
                Ok(())
            }
            Commit(field) => {
                match field {
                    MemoryField::Gear => self.previous.gear = i.gear,
                    MemoryField::Afterburner => self.previous.afterburner = i.afterburner,
                    MemoryField::TouchdownLeft => self.previous.touchdown_left = i.touchdown_left,
                    MemoryField::TouchdownNose => self.previous.touchdown_nose = i.touchdown_nose,
                    MemoryField::TouchdownRight => self.previous.touchdown_right = i.touchdown_right,
                    MemoryField::Suspension(k) => {
                        if let Some(value) = frame.suspension[k] {
                            self.previous.suspension_file[k] = value;
                        }
                    }
                    MemoryField::WheelSlip(k) => {
                        if let Some(value) = frame.wheel_slip[k] {
                            self.previous.wheel_slip_file[k] = value;
                        }
                    }
                    MemoryField::RoadBump => {
                        if let Some(value) = frame.road_bump {
                            self.previous.road_bump_file = value;
                        }
                    }
                    MemoryField::Travel(k) => {
                        set_wheel(&mut self.previous.suspension_travel, k, get_wheel(&i.suspension_travel, k))
                    }
                }
                Ok(())
            }
            IdlePause(instance) => {
                out.push(Action::PauseEngine(instance));
                Ok(())
            }
            IdleStop(voice) => {
                self.stop(voice, &mut out);
                Ok(())
            }
            IdleReset(k) => {
                set_wheel(&mut self.previous.suspension_travel, k, 0.0);
                Ok(())
            }
        };
        if let Err(error) = error {
            out.push(if stage == Traction { Action::TractionFailure(error) } else { Action::SuspensionFailure(error) });
        }
        out
    }

    fn live_side_group(i: &ShakeInput, right: Group, left: Group, both: Group) -> Group {
        if i.lateral_acceleration > 3.0 {
            right
        } else if i.lateral_acceleration < -3.0 {
            left
        } else {
            both
        }
    }

    fn live_traction(&mut self, i: &ShakeInput, ctx: &FrameContext, out: &mut Vec<Action>) -> Result<(), DspError> {
        let tl = match &ctx.tuning.native_traction_max {
            Some(maximum) => native_traction_loss_percent(
                ctx.native_lateral_velocity.unwrap_or(&LegacyValue::Float(i.lateral_velocity)),
                maximum.as_ref().map_err(Clone::clone)?,
            )?,
            None => traction_loss_percent(i.lateral_velocity, ctx.max_traction_loss),
        };
        self.pulse(
            lookup(&tables::TRACTION_LOSS_REAR, tl.abs()),
            Voice::TractionLoss,
            if tl < 0.0 { Group::TractionLossLeft } else { Group::TractionLossRight },
            out,
        );
        Ok(())
    }

    fn live_suspension(
        &mut self,
        i: &ShakeInput,
        ctx: &FrameContext,
        k: usize,
        out: &mut Vec<Action>,
    ) -> Result<i64, DspError> {
        let st = i.suspension_travel;
        let prev = self.previous.suspension_travel;
        let sv = i.suspension_velocity;
        let rp = i.rumble_pitch;
        let (axle, velocity, rumble, voice, group) = [
            (
                AxleTravel { current: st.lf, previous: prev.lf, side_current: st.rf, side_previous: prev.rf },
                sv.lf,
                rp.lf,
                Voice::SuspensionLf,
                Group::SuspensionLf,
            ),
            (
                AxleTravel { current: st.rf, previous: prev.rf, side_current: st.lf, side_previous: prev.lf },
                sv.rf,
                rp.rf,
                Voice::SuspensionRf,
                Group::SuspensionRf,
            ),
            (
                AxleTravel { current: st.lr, previous: prev.lr, side_current: st.rr, side_previous: prev.rr },
                sv.lr,
                rp.lr,
                Voice::SuspensionLr,
                Group::SuspensionLr,
            ),
            (
                AxleTravel { current: st.rr, previous: prev.rr, side_current: st.lr, side_previous: prev.lr },
                sv.rr,
                rp.rr,
                Voice::SuspensionRr,
                Group::SuspensionRr,
            ),
        ][k];
        let file = suspension_sample_checked(
            axle,
            velocity,
            rumble,
            i.rpm,
            i.speed_kmh,
            ctx.config,
            ctx.tuning.native_suspension.as_deref(),
        )?;
        self.level_loop(file, self.previous.suspension_file[k], voice, group, out);
        Ok(file)
    }

    fn stop(&mut self, voice: Voice, out: &mut Vec<Action>) {
        if self.held.remove(&voice) {
            out.push(Action::Stop(voice));
        }
    }

    fn start(&mut self, voice: Voice, sample: SampleKey, plays: Plays, group: Group, out: &mut Vec<Action>) {
        self.stop(voice, out);
        self.held.insert(voice);
        out.push(Action::Start { voice, sample, plays, group });
    }

    /// Start a looping sample unless the voice already holds one.
    fn hold(&mut self, voice: Voice, sample: SampleKey, group: Group, out: &mut Vec<Action>) {
        if !self.held.contains(&voice) {
            self.start(voice, sample, Plays::Forever, group, out);
        }
    }

    /// The inactive branch: pause the engine, stop every voice, forget the travel history.
    fn idle(&mut self, out: &mut Vec<Action>) {
        out.push(Action::PauseEngines);
        out.push(Action::EngineUpdate);
        for voice in Voice::RIG {
            self.stop(voice, out);
        }
        self.previous.suspension_travel = WheelValues::default();
    }

    fn active(&mut self, i: &ShakeInput, ctx: &FrameContext, out: &mut Vec<Action>) {
        out.push(match &ctx.tuning.native_dsp {
            Some(settings) => Action::NativeFilters(settings.clone()),
            None => Action::Filters(Box::new(filters(ctx))),
        });
        self.gear(i, out);
        self.travel_range(
            i.landing_gear_right,
            Voice::LandingGearRight,
            Group::LandingGearRight,
            SampleFolder::LandingGear,
            out,
        );
        if i.turbulence < 1.0 {
            self.stop(Voice::Turbulence, out);
        } else {
            self.hold(Voice::Turbulence, SampleKey::new(SampleFolder::Turbulence, 0), Group::Turbulence, out);
        }
        self.travel_range(
            i.landing_gear_left,
            Voice::LandingGearLeft,
            Group::LandingGearLeft,
            SampleFolder::LandingGear,
            out,
        );
        self.travel_range(
            i.landing_gear_nose,
            Voice::LandingGearNose,
            Group::LandingGearNose,
            SampleFolder::LandingGear,
            out,
        );
        self.touchdown(
            i.touchdown_right,
            self.previous.touchdown_right,
            Voice::TouchdownRight,
            Group::TouchdownRight,
            out,
        );
        self.touchdown(i.touchdown_left, self.previous.touchdown_left, Voice::TouchdownLeft, Group::TouchdownLeft, out);
        self.touchdown(i.touchdown_nose, self.previous.touchdown_nose, Voice::TouchdownNose, Group::TouchdownNose, out);
        // The folders are crossed: the missile plays sounds/cannon_firing and vice versa.
        self.while_nonzero(
            i.missile_firing,
            Voice::Missile,
            SampleKey::new(SampleFolder::CannonFiring, 0),
            Group::MissileFiring,
            out,
        );
        self.while_nonzero(
            i.abs_lock,
            Voice::AbsLock,
            SampleKey::new(SampleFolder::Suspension, 5),
            Group::AbsLock,
            out,
        );
        self.while_nonzero(
            i.cannon_firing,
            Voice::Cannon,
            SampleKey::new(SampleFolder::MissileFiring, 0),
            Group::CannonFiring,
            out,
        );
        self.travel_range(i.canopy, Voice::Canopy, Group::Canopy, SampleFolder::Canopy, out);
        self.afterburner(i.afterburner, out);
        if let Err(error) = self.impacts(i, ctx, out) {
            out.push(Action::TractionFailure(error));
            return;
        }
        if let Err(error) = self.wheels(i, ctx, out).and_then(|()| self.road_bump(i, ctx, out)) {
            out.push(Action::SuspensionFailure(error));
            return;
        }
        out.push(Action::Engine(engine_command(i, ctx)));
        out.push(Action::EngineUpdate);
        self.remember(i);
    }

    /// Gear change thump: one pass of transmission/1 on a change to a gear other than 0.
    fn gear(&mut self, i: &ShakeInput, out: &mut Vec<Action>) {
        if self.previous.gear != i.gear && i.gear != 0.0 {
            self.start(
                Voice::Transmission,
                SampleKey::new(SampleFolder::Transmission, 1),
                Plays::Once,
                Group::Gear,
                out,
            );
        }
    }

    /// Landing gear and canopy: loop while the position is between 0.15 and 0.85 (moving).
    fn travel_range(&mut self, position: f64, voice: Voice, group: Group, folder: SampleFolder, out: &mut Vec<Action>) {
        if position < 0.15 || position > 0.85 {
            self.stop(voice, out);
        } else {
            self.hold(voice, SampleKey::new(folder, 0), group, out);
        }
    }

    /// Touchdown: a per-frame jump of 50 or more restarts suspension/4..6 (the jump 50..60 mapped to 4..6).
    fn touchdown(&mut self, value: f64, previous: f64, voice: Voice, group: Group, out: &mut Vec<Action>) {
        let diff = (value - previous).abs();
        if diff < 50.0 {
            self.stop(voice, out);
        } else {
            let n = map_clamped(diff, 50.0, 60.0, 4.0, 6.0).trunc() as u8;
            self.start(voice, SampleKey::new(SampleFolder::Suspension, n), Plays::Forever, group, out);
        }
    }

    /// Missile, ABS and cannon: loop while the value is non-zero.
    fn while_nonzero(&mut self, value: f64, voice: Voice, sample: SampleKey, group: Group, out: &mut Vec<Action>) {
        if value == 0.0 {
            self.stop(voice, out);
        } else {
            self.hold(voice, sample, group, out);
        }
    }

    /// Afterburner: on a change, loop when it became 1, stop otherwise.
    fn afterburner(&mut self, value: f64, out: &mut Vec<Action>) {
        if value != self.previous.afterburner {
            if value == 1.0 {
                self.start(
                    Voice::Afterburner,
                    SampleKey::new(SampleFolder::Afterburner, 0),
                    Plays::Forever,
                    Group::Afterburner,
                    out,
                );
            } else {
                self.stop(Voice::Afterburner, out);
            }
        }
    }

    /// Impact, lateral G, rear traction loss, deceleration and acceleration: a positive sample
    /// restarts every frame and plays three times.
    fn impacts(&mut self, i: &ShakeInput, ctx: &FrameContext, out: &mut Vec<Action>) -> Result<(), DspError> {
        let impact = lookup(&tables::IMPACT, i.longitudinal_acceleration);
        self.pulse(impact, Voice::Impact, Group::Impact, out);

        let lat = lookup(&tables::LATERAL, i.lateral_acceleration.abs());
        let lat_group = if i.lateral_acceleration < 0.0 { Group::LatLeft } else { Group::LatRight };
        self.pulse(lat, Voice::Lateral, lat_group, out);

        self.live_traction(i, ctx, out)?;

        let brake = lookup(&tables::BRAKE, i.longitudinal_acceleration);
        self.pulse(brake, Voice::Brake, Self::live_side_group(i, Group::BrakeRf, Group::BrakeLf, Group::Brake), out);
        let accel = lookup(&tables::ACCEL, i.longitudinal_acceleration);
        self.pulse(accel, Voice::Accel, Self::live_side_group(i, Group::AccelRr, Group::AccelLr, Group::Accel), out);
        Ok(())
    }

    fn pulse(&mut self, file: i64, voice: Voice, group: Group, out: &mut Vec<Action>) {
        match suspension_key(file) {
            None => self.stop(voice, out),
            Some(sample) => self.start(voice, sample, Plays::Repeat(2), group, out),
        }
    }

    /// Wheel slip and suspension per corner: a positive sample loops, restarting when it changes.
    fn wheels(&mut self, i: &ShakeInput, ctx: &FrameContext, out: &mut Vec<Action>) -> Result<(), DspError> {
        use super::layout::Group as G;
        let slip = [
            (i.wheel_slip.lf, Voice::WheelSlipLf, G::WheelSlipLf),
            (i.wheel_slip.rf, Voice::WheelSlipRf, G::WheelSlipRf),
            (i.wheel_slip.lr, Voice::WheelSlipLr, G::WheelSlipLr),
            (i.wheel_slip.rr, Voice::WheelSlipRr, G::WheelSlipRr),
        ];
        for (k, (value, voice, group)) in slip.into_iter().enumerate() {
            let file = lookup(&tables::WHEEL_SLIP, value);
            let previous = self.previous.wheel_slip_file[k];
            self.level_loop(file, previous, voice, group, out);
            self.previous.wheel_slip_file[k] = file;
        }

        for k in 0..4 {
            self.previous.suspension_file[k] = self.live_suspension(i, ctx, k, out)?;
        }
        Ok(())
    }

    fn level_loop(&mut self, file: i64, previous: i64, voice: Voice, group: Group, out: &mut Vec<Action>) {
        match suspension_key(file) {
            None => self.stop(voice, out),
            Some(sample) if file != previous => self.start(voice, sample, Plays::Forever, group, out),
            Some(_) => {}
        }
    }

    /// Road bump (vertical G), gated by the largest shock velocity of the four wheels.
    fn road_bump(&mut self, i: &ShakeInput, ctx: &FrameContext, out: &mut Vec<Action>) -> Result<(), DspError> {
        let sv = i.suspension_velocity;
        let file = road_bump_sample_checked(
            i.vertical_acceleration,
            max_velocity([sv.lf, sv.lr, sv.rf, sv.rr]),
            ctx.config,
            ctx.tuning.native_suspension.as_deref(),
        )?;
        let previous = self.previous.road_bump_file;
        self.level_loop(file, previous, Voice::RoadBump, Group::RoadBump, out);
        self.previous.road_bump_file = file;
        Ok(())
    }

    fn remember(&mut self, i: &ShakeInput) {
        let p = &mut self.previous;
        p.gear = i.gear;
        p.afterburner = i.afterburner;
        p.touchdown_left = i.touchdown_left;
        p.touchdown_nose = i.touchdown_nose;
        p.touchdown_right = i.touchdown_right;
        p.suspension_travel = i.suspension_travel;
    }

    /// The frame's engine action failed (no instance for the engine type, a failing FMOD
    /// call): the frame stops there and the caller gets the
    /// error, so what follows it in the frame does not run. `before` is the engine as it was
    /// before the frame. In the inactive branch the engine instances are paused first, so none of
    /// the branch happened (the voices stay, the suspension travel history keeps its values); in
    /// the active branch the engine block is the last block, so only the previous-value updates
    /// after it, including the sample numbers stored eagerly,
    /// are undone. A failed suspension step has the same
    /// end-of-frame commit boundary while preserving preceding voice operations.
    pub fn abort_frame(&mut self, before: &ShakeRig, status: RigStatus) {
        match status {
            RigStatus::Disabled => {}
            RigStatus::Idle => self.clone_from(before),
            RigStatus::Active => self.previous = before.previous,
        }
    }
}

/// Sample `n` of the suspension set for a positive table result.
fn suspension_key(file: i64) -> Option<SampleKey> {
    (file > 0).then(|| SampleKey::new(SampleFolder::Suspension, file.min(i64::from(u8::MAX)) as u8))
}

/// `lateral_velocity / (2 * max_traction_loss) * 100`, or 0 without a maximum.
pub fn traction_loss_percent(lateral_velocity: f64, max_traction_loss: f64) -> f64 {
    if max_traction_loss != 0.0 {
        lateral_velocity / (2.0 * max_traction_loss) * 100.0
    } else {
        0.0
    }
}

/// Raw `max != 0`, then `lateral_velocity / (2 * max) * 100`, each operation
/// on the raw operands (any-width integers, object handles, sequence repetition by `2 *`,
/// float overflow and division errors); the result is the float the table lookup receives.
fn native_traction_loss_percent(velocity: &LegacyValue, maximum: &LegacyValue) -> Result<f64, DspError> {
    use openrigcue_model::python_compare::native_equal_checked;
    let native = DspError::from_native;
    if !native_equal_checked(maximum, &LegacyValue::Int(0)).map_err(native)? {
        let denominator = LegacyValue::Int(2).py_mul(maximum).map_err(native)?;
        let percent =
            velocity.py_truediv(&denominator).and_then(|q| q.py_mul(&LegacyValue::Int(100))).map_err(native)?;
        return percent.py_as_double().map_err(native);
    }
    Ok(0.0)
}

/// The per-frame DSP block: the low-pass applies when the effect's DSP switch is on.
fn filters(ctx: &FrameContext) -> PerGroup<FilterSettings> {
    let mut f = [FilterSettings::default(); GROUP_COUNT];
    for group in Group::ALL {
        let t = ctx.tuning.effect(group.effect());
        f[group.index()] =
            FilterSettings { low_pass: t.low_pass, parameters: LowPass { cutoff_hz: t.cutoff_hz, q: t.resonance } };
    }
    f
}

/// The engine block of a frame.
pub(super) fn engine_command(i: &ShakeInput, ctx: &FrameContext) -> EngineCommand {
    let engine = ctx.tuning.effect(Effect::Engine);
    let rpm_param = if i.rpm.is_finite() && i.max_rpm.is_finite() {
        map_upper_clamped(i.rpm.trunc(), 0.0, i.max_rpm.trunc(), 0.0, 10000.0).map_or(0.0, |r| py_round(r, 2))
    } else {
        0.0
    };
    let mix = ctx.levels.of(Group::Engine);
    let mut levels = [0.0; 6];
    let mut complete = true;
    for (slot, volume) in levels.iter_mut().zip(mix) {
        match engine_fade(
            engine.low_pass,
            volume,
            i.rpm,
            i.max_rpm,
            ctx.tuning.engine_fade_start,
            ctx.tuning.engine_fade_end,
        ) {
            Some(v) => *slot = v,
            None => complete = false,
        }
    }
    // The pitch is the engine's `shaker_resonance` when the engine DSP switch is on, else 35.
    let pitch = if engine.low_pass { engine.resonance } else { 35.0 };
    let native_parameters = ctx.tuning.native_engine.as_ref().map(|settings| {
        use openrigcue_model::native_value::LegacyValue;
        use openrigcue_model::python_compare::native_equal_checked;
        Box::new(NativeEngineParameters {
            levels: native_engine_levels(settings, ctx.levels.required_of(Group::Engine), i.rpm, i.max_rpm),
            pitch: settings.flag.as_ref().map_err(Clone::clone).and_then(|flag| {
                if native_equal_checked(flag, &LegacyValue::Int(1)).map_err(DspError::from_native)? {
                    settings.resonance.clone()
                } else {
                    Ok(35.0)
                }
            }),
        })
    });
    EngineCommand {
        engine_type: ctx.tuning.engine_type,
        native_engine_selector: ctx.tuning.native_engine_selector.clone(),
        speaker_levels: native_parameters
            .as_ref()
            .map_or_else(|| complete.then_some(levels), |p| p.levels.as_ref().ok().copied()),
        pitch: native_parameters.as_ref().map_or(pitch, |p| p.pitch.as_ref().copied().unwrap_or(35.0)),
        native_parameters,
        rpm: rpm_param,
        load: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shakers::profiles::SpeakerProfile;

    struct Fixture {
        tuning: ShakerTuning,
        config: ShakeboxConfig,
        levels: GroupLevels,
    }

    impl Fixture {
        fn new() -> Fixture {
            let tuning = ShakerTuning::default();
            let profile = SpeakerProfile::built_in("6 Speakers - 5.1").unwrap();
            let levels = GroupLevels::compute(&profile, &tuning, None);
            Fixture { tuning, config: ShakeboxConfig::default(), levels }
        }

        fn ctx(&self, status: RigStatus) -> FrameContext<'_> {
            FrameContext {
                status,
                tuning: &self.tuning,
                config: &self.config,
                levels: &self.levels,
                max_traction_loss: 2.0,
                native_lateral_velocity: None,
            }
        }
    }

    fn run(rig: &mut ShakeRig, f: &Fixture, i: &ShakeInput) -> Vec<Action> {
        rig.frame(i, &f.ctx(RigStatus::Active))
    }

    fn starts(actions: &[Action]) -> Vec<(Voice, SampleKey, Plays, Group)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Start { voice, sample, plays, group } => Some((*voice, *sample, *plays, *group)),
                _ => None,
            })
            .collect()
    }

    fn start_of(actions: &[Action], voice: Voice) -> Option<(SampleKey, Plays, Group)> {
        starts(actions).into_iter().find(|s| s.0 == voice).map(|s| (s.1, s.2, s.3))
    }

    fn stopped(actions: &[Action], voice: Voice) -> bool {
        actions.contains(&Action::Stop(voice))
    }

    const SUSP: fn(u8) -> SampleKey = |n| SampleKey::new(SampleFolder::Suspension, n);

    #[test]
    fn rig_status_shake_rig_activation() {
        assert_eq!(RigStatus::evaluate(false, true, true), RigStatus::Disabled);
        assert_eq!(RigStatus::evaluate(true, false, true), RigStatus::Idle);
        assert_eq!(RigStatus::evaluate(true, true, false), RigStatus::Idle);
        assert_eq!(RigStatus::evaluate(true, true, true), RigStatus::Active);
    }

    #[test]
    fn shake_rig_gear_change() {
        let f = Fixture::new();
        let mut rig = ShakeRig::new();
        let a = run(&mut rig, &f, &ShakeInput { gear: 1.0, ..ShakeInput::default() });
        assert_eq!(
            start_of(&a, Voice::Transmission),
            Some((SampleKey::new(SampleFolder::Transmission, 1), Plays::Once, Group::Gear))
        );
        assert!(start_of(&run(&mut rig, &f, &ShakeInput { gear: 1.0, ..ShakeInput::default() }), Voice::Transmission)
            .is_none());
        // A change to gear 0 plays nothing.
        assert!(start_of(&run(&mut rig, &f, &ShakeInput::default()), Voice::Transmission).is_none());
    }

    #[test]
    fn shake_rig_traction_loss() {
        assert_eq!(traction_loss_percent(-1.0, 2.0), -25.0);
        assert_eq!(traction_loss_percent(3.0, 0.0), 0.0);
        let f = Fixture::new();
        let mut rig = ShakeRig::new();
        // -1 / (2 * 2) * 100 = -25 % -> row [20, 49.99] -> 5, left group.
        let a = run(&mut rig, &f, &ShakeInput { lateral_velocity: -1.0, ..ShakeInput::default() });
        assert_eq!(start_of(&a, Voice::TractionLoss), Some((SUSP(5), Plays::Repeat(2), Group::TractionLossLeft)));
        let a = run(&mut rig, &f, &ShakeInput { lateral_velocity: 0.1, ..ShakeInput::default() });
        assert_eq!(start_of(&a, Voice::TractionLoss).unwrap().2, Group::TractionLossRight);
    }

    #[test]
    fn shake_rig_suspension_pairs_and_rumble() {
        let f = Fixture::new();
        let mut rig = ShakeRig::new();
        let base = ShakeInput { rpm: 3000.0, speed_kmh: 50.0, ..ShakeInput::default() };
        run(&mut rig, &f, &base);
        // LF moves 2.5 mm, RF stays: LF type 1 (no velocity) row [2, 3.99] -> 2.
        let mut i = base;
        i.suspension_travel.lf = 0.0025;
        let a = run(&mut rig, &f, &i);
        assert_eq!(start_of(&a, Voice::SuspensionLf), Some((SUSP(2), Plays::Forever, Group::SuspensionLf)));
        assert!(start_of(&a, Voice::SuspensionRf).is_none());
        // RF moves 10 mm while LF moves 1 mm: LF suppressed by side enhancement.
        let mut j = i;
        j.suspension_travel.lf = 0.0035;
        j.suspension_travel.rf = 0.01;
        let a = run(&mut rig, &f, &j);
        assert!(stopped(&a, Voice::SuspensionLf));
        assert_eq!(start_of(&a, Voice::SuspensionRf).unwrap().0, SUSP(5));
        // Kerb under RR: rumble 90 / 15 = 6 -> type 1 row [6, 7.99] -> 4.
        let mut k = j;
        k.rumble_pitch.rr = 90.0;
        assert_eq!(start_of(&run(&mut rig, &f, &k), Voice::SuspensionRr).unwrap().0, SUSP(4));
    }
}
