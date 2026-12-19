//! The bass shakers: the shaker loop (one shake frame, then the
//! shift beep), the settings it reads, the sound output (`set_soundcard`, `list_soundcards`), the
//! channel-group rebuild the UI handlers call (`load_channel_groups`), and the Hardware/Shake page tests
//! (`test_sound`, `test_effect`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use openrigcue_config::settings::Settings;
use openrigcue_config::tunes::{ChannelEffectLevels, SpeakerLayout, Tune};
use openrigcue_effects::accessories::alerts::{BeepCommand, BeepInputs, BeepPlayer};
use openrigcue_effects::accessories::dispatcher::{refresh_period, Accessories};
use openrigcue_effects::shakers::effect_test::{effect_test_frames, TEST_FRAME_GAP};
use openrigcue_effects::shakers::layout::{PerGroup, PerSpeaker};
use openrigcue_effects::shakers::mixer::EngineStatus;
use openrigcue_effects::shakers::nsis::NsisArchive;
use openrigcue_effects::shakers::samples::{SampleKey, SampleOrigin};
use openrigcue_effects::shakers::tuning::{
    native_item, native_path, DspError, EffectLevel, EffectTuning, EngineType, NativeDspSettings, NativeEngineSettings,
};
use openrigcue_effects::shakers::{
    Effect, EngineVoice, FrameState, Group, SampleBank, SampleSource, ShakeboxConfig, ShakerSettings, ShakerSystem,
    ShakerTuning, Speaker, SpeakerProfile,
};
use serde::Serialize;

use crate::runtime::Shared;
use crate::sound_devices::{AudioEvent, DeviceSources};
use crate::state::ServiceState;

/// The `[SHAKEBOX]` values a shake frame reads.
pub fn shakebox_config(settings: &Settings) -> ShakeboxConfig {
    let s = &settings.shakers;
    ShakeboxConfig {
        refresh_rate_hz: s.refresh_rate,
        side_enhancement: s.side_enhancement,
        reduction_factor: s.reduction_factor,
        min_side_enhancement: s.min_side_enhancement,
        min_suspension_velocity: s.min_suspension_velocity,
        max_suspension_velocity: s.max_suspension_velocity,
        min_bump_velocity: s.min_bump_velocity,
        max_bump_velocity: s.max_bump_velocity,
    }
}

/// The shaker keys of the active tune.
pub fn shaker_tuning(tune: &Tune) -> ShakerTuning {
    let levels = &tune.shaker_effects;
    let switches = &tune.shaker_switch;
    let filters = &tune.shaker_dsp_type;
    let cutoffs = &tune.shaker_cutoff;
    let resonances = &tune.shaker_resonance;
    let effect = |effect: Effect| {
        let (slider, enabled, filter, cutoff, resonance) = match effect {
            Effect::Engine => (levels.engine, switches.engine, filters.engine, cutoffs.engine, resonances.engine),
            Effect::Gear => (levels.gear, switches.gear, filters.gear, cutoffs.gear, resonances.gear),
            Effect::Suspension => {
                (levels.suspension, switches.suspension, filters.suspension, cutoffs.suspension, resonances.suspension)
            }
            Effect::RoadBump => {
                (levels.road_bump, switches.road_bump, filters.road_bump, cutoffs.road_bump, resonances.road_bump)
            }
            Effect::Impact => (levels.impact, switches.impact, filters.impact, cutoffs.impact, resonances.impact),
            Effect::Acceleration => (
                levels.acceleration,
                switches.acceleration,
                filters.acceleration,
                cutoffs.acceleration,
                resonances.acceleration,
            ),
            Effect::Deceleration => (
                levels.deceleration,
                switches.deceleration,
                filters.deceleration,
                cutoffs.deceleration,
                resonances.deceleration,
            ),
            Effect::LateralAcceleration => (
                levels.lateral_acceleration,
                switches.lateral_acceleration,
                filters.lateral_acceleration,
                cutoffs.lateral_acceleration,
                resonances.lateral_acceleration,
            ),
            Effect::TractionLoss => (
                levels.traction_loss,
                switches.traction_loss,
                filters.traction_loss,
                cutoffs.traction_loss,
                resonances.traction_loss,
            ),
            Effect::WheelSlip => {
                (levels.wheel_slip, switches.wheel_slip, filters.wheel_slip, cutoffs.wheel_slip, resonances.wheel_slip)
            }
            Effect::Afterburner => (
                levels.afterburner,
                switches.afterburner,
                filters.afterburner,
                cutoffs.afterburner,
                resonances.afterburner,
            ),
            Effect::CannonFiring => (
                levels.cannon_firing,
                switches.cannon_firing,
                filters.cannon_firing,
                cutoffs.cannon_firing,
                resonances.cannon_firing,
            ),
            Effect::Canopy => (levels.canopy, switches.canopy, filters.canopy, cutoffs.canopy, resonances.canopy),
            Effect::LandingGear => (
                levels.landing_gear,
                switches.landing_gear,
                filters.landing_gear,
                cutoffs.landing_gear,
                resonances.landing_gear,
            ),
            Effect::MissileFiring => (
                levels.missile_firing,
                switches.missile_firing,
                filters.missile_firing,
                cutoffs.missile_firing,
                resonances.missile_firing,
            ),
            Effect::AbsLock => {
                (levels.abs_lock, switches.abs_lock, filters.abs_lock, cutoffs.abs_lock, resonances.abs_lock)
            }
            Effect::Touchdown => {
                (levels.touchdown, switches.touchdown, filters.touchdown, cutoffs.touchdown, resonances.touchdown)
            }
            Effect::Turbulence => {
                (levels.turbulence, switches.turbulence, filters.turbulence, cutoffs.turbulence, resonances.turbulence)
            }
        };
        EffectTuning {
            level: Some(EffectLevel { slider, enabled }),
            low_pass: filter == 1,
            cutoff_hz: cutoff,
            resonance,
        }
    };
    let v = &tune.shaker_volume;
    ShakerTuning {
        effects: Effect::ALL.map(effect),
        native_effect_gains: None,
        native_group_bases: None,
        native_speaker_test: None,
        native_dsp: None,
        native_engine_selector: None,
        native_engine: None,
        native_traction_max: None,
        native_suspension: None,
        volume: speaker_values(|speaker| match speaker {
            Speaker::FrontLeft => v.fl,
            Speaker::FrontRight => v.fr,
            Speaker::Center => v.ce,
            Speaker::Sub => v.sub,
            Speaker::RearLeft => v.rl,
            Speaker::RearRight => v.rr,
        }),
        engine_fade_start: cutoffs.engine_fadeoff_start,
        engine_fade_end: cutoffs.engine_fadeoff_end,
        // The engine type: 'O' selects the standard engine, 'E' the enhanced one; any
        // other key has no instance (a missing-key error in the engine block).
        engine_type: match tune.shaker_engine_type.as_str() {
            "O" => Some(EngineType::Original),
            "E" => Some(EngineType::Enhanced),
            _ => None,
        },
    }
}

/// The six speakers in the mixer's order.
const SPEAKERS: [Speaker; 6] =
    [Speaker::FrontLeft, Speaker::FrontRight, Speaker::Center, Speaker::Sub, Speaker::RearLeft, Speaker::RearRight];

fn speaker_values(value: impl Fn(Speaker) -> f64) -> PerSpeaker {
    let mut values = [0.0; 6];
    for speaker in SPEAKERS {
        values[speaker.index()] = value(speaker);
    }
    values
}

/// One speaker's level of a channel group in a stored layout.
fn group_level(levels: &ChannelEffectLevels, group: Group) -> f64 {
    match group {
        Group::Engine => levels.engine,
        Group::Gear => levels.gear,
        Group::Afterburner => levels.afterburner,
        Group::CannonFiring => levels.cannon_firing,
        Group::MissileFiring => levels.missile_firing,
        Group::LandingGearLeft => levels.landing_gear_left,
        Group::LandingGearNose => levels.landing_gear_nose,
        Group::LandingGearRight => levels.landing_gear_right,
        Group::TouchdownLeft => levels.touchdown_left,
        Group::TouchdownNose => levels.touchdown_nose,
        Group::TouchdownRight => levels.touchdown_right,
        Group::Turbulence => levels.turbulence,
        Group::Canopy => levels.canopy,
        Group::SuspensionLf => levels.suspension_lf,
        Group::SuspensionRf => levels.suspension_rf,
        Group::SuspensionLr => levels.suspension_lr,
        Group::SuspensionRr => levels.suspension_rr,
        Group::WheelSlipLf => levels.wheel_slip_lf,
        Group::WheelSlipRf => levels.wheel_slip_rf,
        Group::WheelSlipLr => levels.wheel_slip_lr,
        Group::WheelSlipRr => levels.wheel_slip_rr,
        Group::RoadBump => levels.road_bump,
        Group::Brake => levels.brake,
        Group::AbsLock => levels.abs_lock,
        Group::Accel => levels.accel,
        Group::Impact => levels.impact,
        Group::BrakeLf => levels.brake_lf,
        Group::BrakeRf => levels.brake_rf,
        Group::AccelLr => levels.accel_lr,
        Group::AccelRr => levels.accel_rr,
        Group::LatLeft => levels.lat_l,
        Group::LatRight => levels.lat_r,
        Group::TractionLossLeft => levels.traction_loss_l,
        Group::TractionLossRight => levels.traction_loss_r,
    }
}

/// A stored speaker layout as the mixer's per-group speaker matrix.
pub fn speaker_profile(name: &str, layout: &SpeakerLayout) -> SpeakerProfile {
    let channel = |speaker: Speaker| match speaker {
        Speaker::FrontLeft => &layout.front_left,
        Speaker::FrontRight => &layout.front_right,
        Speaker::Center => &layout.center,
        Speaker::Sub => &layout.subwoofer,
        Speaker::RearLeft => &layout.rear_left,
        Speaker::RearRight => &layout.rear_right,
    };
    let mut enabled = [false; 6];
    for speaker in SPEAKERS {
        enabled[speaker.index()] = channel(speaker).enable;
    }
    let levels: PerGroup<PerSpeaker> =
        Group::ALL.map(|group| speaker_values(|speaker| group_level(&channel(speaker).sfx, group)));
    SpeakerProfile { name: name.to_owned(), enabled, levels }
}

/// Everything a shake frame reads from the configuration and the active tune.
pub fn shaker_settings(state: &ServiceState) -> ShakerSettings {
    let config = state.config.read();
    let profile = state.profile.read();
    let loaded = state.shaker_layout.read();
    let layout: Option<SpeakerLayout> = openrigcue_config::import::de::from_legacy(&loaded.value).ok();
    let mut tuning = shaker_tuning(&profile.tune);
    let native = profile.native_tune();
    tuning.native_dsp = Some(Box::new(native_dsp_settings(&native)));
    tuning.native_engine_selector = Some(native_item(&native, "shaker_engine_type"));
    tuning.native_engine = Some(Box::new(native_engine_settings(&native)));
    tuning.native_traction_max = Some(native_traction_max(&native));
    tuning.native_suspension = Some(Box::new(native_suspension_settings(config.settings())));
    let (volume, gains) = native_group_gain_inputs(&native);
    if let Some(volume) = volume {
        tuning.volume = volume;
    }
    tuning.native_effect_gains = Some(Box::new(gains));
    tuning.native_group_bases = Some(Box::new(native_group_bases(&native, &loaded.value)));
    tuning.native_speaker_test = Some(Box::new(native_speaker_test_levels(&native)));
    ShakerSettings {
        config: shakebox_config(config.settings()),
        profile: layout.as_ref().map(|layout| speaker_profile(&loaded.name, layout)),
        tuning,
        max_traction_loss: profile.tune.max_telemetry_vars.traction_loss,
    }
}

/// Each `SHAKEBOX` suspension threshold as an integer, kept exact at any size.
fn native_suspension_settings(settings: &Settings) -> openrigcue_effects::shakers::tuning::NativeSuspensionSettings {
    use openrigcue_model::native_value::LegacyValue;
    let raw = LegacyValue::Dict(settings.native_snapshot());
    let read = |key: &str| {
        let value = native_path(&raw, &["SHAKEBOX", key])?;
        value.py_integer().map(LegacyValue::from_integer).map_err(DspError::from_native)
    };
    openrigcue_effects::shakers::tuning::NativeSuspensionSettings {
        side_enhancement: read("side_enhancement"),
        min_side_enhancement: read("min_side_enhancement"),
        min_suspension_velocity: read("min_suspension_velocity"),
        max_suspension_velocity: read("max_suspension_velocity"),
        min_bump_velocity: read("min_bump_velocity"),
        max_bump_velocity: read("max_bump_velocity"),
    }
}

fn native_traction_max(
    native: &openrigcue_model::native_value::LegacyValue,
) -> Result<openrigcue_model::native_value::LegacyValue, DspError> {
    native_path(native, &["max_telemetry_vars", "traction_loss"])
}

/// The typed volume view, and each effect's gain: its level times its integer switch,
/// `/ 2.0 * 20 / 100`, evaluated on the stored values; a failed step gives no value
/// (`None`, gain 1 or 0 later).
fn native_group_gain_inputs(
    native: &openrigcue_model::native_value::LegacyValue,
) -> (Option<PerSpeaker>, [Option<f64>; 18]) {
    use openrigcue_model::native_value::LegacyValue;
    let volume = (|| {
        let volumes = native_item(native, "shaker_volume").ok()?;
        let mut volume = [0.0; 6];
        for (slot, key) in volume.iter_mut().zip(["fl", "fr", "ce", "sub", "rl", "rr"]) {
            *slot = native_item(&volumes, key).ok()?.number()?;
        }
        Some(volume)
    })();
    let gains = Effect::ALL.map(|effect| {
        let level = native_path(native, &["shaker_effects", effect.key()]).ok()?;
        let switch = native_path(native, &["shaker_switch", effect.key()]).ok()?;
        let switch = LegacyValue::from_integer(switch.py_integer().ok()?);
        level
            .py_mul(&switch)
            .and_then(|v| v.py_truediv(&LegacyValue::Float(2.0)))
            .and_then(|v| v.py_mul(&LegacyValue::Int(20)))
            .and_then(|v| v.py_truediv(&LegacyValue::Int(100)))
            .and_then(|v| v.py_as_double())
            .ok()
    });
    (volume, gains)
}

/// The speaker's level of a group `/ 10`, times the speaker's volume `/ 2.0 * 20 / 100`, per speaker,
/// evaluated on the stored values; a failure is an error at its step.
fn native_group_bases(
    native: &openrigcue_model::native_value::LegacyValue,
    layout: &openrigcue_model::native_value::LegacyValue,
) -> PerGroup<Result<PerSpeaker, DspError>> {
    use openrigcue_model::native_value::LegacyValue;
    Group::ALL.map(|group| {
        let mut levels = [0.0; 6];
        for (slot, (channel, volume)) in levels.iter_mut().zip([
            ("FL", "fl"),
            ("FR", "fr"),
            ("CE", "ce"),
            ("SUB", "sub"),
            ("RL", "rl"),
            ("RR", "rr"),
        ]) {
            let matrix = native_path(layout, &[channel, "sfx", group.key()])?;
            let matrix = matrix.py_truediv(&LegacyValue::Int(10)).map_err(DspError::from_native)?;
            let volume = native_path(native, &["shaker_volume", volume])?;
            let volume = volume
                .py_truediv(&LegacyValue::Float(2.0))
                .and_then(|v| v.py_mul(&LegacyValue::Int(20)))
                .and_then(|v| v.py_truediv(&LegacyValue::Int(100)))
                .map_err(DspError::from_native)?;
            *slot = matrix.py_mul(&volume).and_then(|v| v.py_as_double()).map_err(DspError::from_native)?;
        }
        Ok(levels)
    })
}

/// The speaker's volume `/ 20.0`, for the speaker test.
fn native_speaker_test_levels(native: &openrigcue_model::native_value::LegacyValue) -> Result<PerSpeaker, DspError> {
    use openrigcue_model::native_value::LegacyValue;
    let mut levels = [0.0; 6];
    for (slot, key) in levels.iter_mut().zip(["fl", "fr", "ce", "sub", "rl", "rr"]) {
        let value = native_path(native, &["shaker_volume", key])?;
        *slot = value
            .py_truediv(&LegacyValue::Float(20.0))
            .and_then(|v| v.py_as_double())
            .map_err(DspError::from_native)?;
    }
    Ok(levels)
}

fn native_engine_settings(native: &openrigcue_model::native_value::LegacyValue) -> NativeEngineSettings {
    let field = |section, key| native_path(native, &[section, key]);
    NativeEngineSettings {
        flag: field("shaker_dsp_type", "engine"),
        fade_start: field("shaker_cutoff", "engine_fadeoff_start"),
        fade_end: field("shaker_cutoff", "engine_fadeoff_end"),
        resonance: field("shaker_resonance", "engine")
            .and_then(|value| value.py_float_native().map_err(DspError::from_native)),
    }
}

/// An integer narrowed to the 32-bit argument of the sound engine call: a value that fits a signed or
/// an unsigned 32-bit integer is passed as its 32 bits; anything else is an overflow error.
fn dsp_filter_int(value: &openrigcue_model::native_value::LegacyValue) -> Result<i32, DspError> {
    let integer = value.py_integer().map_err(DspError::from_native)?;
    let overflow = || DspError {
        class: "ctypes.ArgumentError",
        message: "argument 3: OverflowError: int too long to convert".to_owned(),
    };
    let openrigcue_model::native_value::LegacyValue::Int(integer) =
        openrigcue_model::native_value::LegacyValue::from_integer(integer)
    else {
        return Err(overflow());
    };
    if !(i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&integer) {
        return Err(overflow());
    }
    Ok(integer as u32 as i32)
}

fn native_dsp_settings(native: &openrigcue_model::native_value::LegacyValue) -> PerGroup<NativeDspSettings> {
    Group::ALL.map(|group| {
        let item = |section| native_path(native, &[section, group.effect().key()]);
        NativeDspSettings {
            filter_type: item("shaker_dsp_type").and_then(|value| dsp_filter_int(&value)),
            cutoff_hz: item("shaker_cutoff").and_then(|value| value.py_float_native().map_err(DspError::from_native)),
            q: item("shaker_resonance").and_then(|value| value.py_float_native().map_err(DspError::from_native)),
        }
    })
}

/// Where the shaker samples come from, as the shakers state reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveSamples {
    /// OpenRigCue's built-in sounds only (the default, [`SampleSource::BuiltIn`]).
    BuiltIn,
    /// At least one of SRS's recordings ([`SampleSource::SrsImport`]); the rest stay built-in.
    SrsImport,
}

/// The shakers part of the status: the output and which sounds play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ShakersStatus {
    /// A sound card is selected and initialised (`initialized`, set by `set_soundcard`).
    pub output_ready: bool,
    /// The engine vibration is SRS's FMOD Studio events ([`EngineVoice::is_fmod`]); the UI shows the FMOD
    /// credit while it is true.
    pub is_fmod: bool,
    /// Where the samples come from.
    pub sample_source: ActiveSamples,
    /// How many of the played samples are SRS's recordings.
    pub imported_samples: usize,
    /// An SRS installation or installer was given, so "Use SRS Sound Samples" can take effect.
    pub srs_sounds_available: bool,
    /// The sound card refresh request: the sound device monitor saw the card list change; the UI main loop
    /// reloads the Hardware page's card list and selects `SHAKEBOX.soundcard` again (which runs
    /// `set_soundcard`), then clears it ([`Shakers::take_soundcard_refresh`]).
    pub refresh_soundcard: bool,
}

/// The samples and engine voice for one sound choice, built on the `shaker_sounds` worker thread without holding
/// any lock (an import out of the installer takes a while).
struct ShakerSounds {
    /// The SRS installation or installer they came from; `None` for the built-in sounds.
    from: Option<PathBuf>,
    bank: SampleBank,
    engine: EngineVoice,
    /// Where the shift beep's sound (`sounds/transmission/2.wav`) was read, when there is one.
    beep_file: Option<String>,
    /// The sound chosen for the beep ([`BeepSound::location`]); `None`: none (no hardware loops).
    beep_location: Option<String>,
    beep: Box<dyn BeepPlayer + Send>,
}

impl ShakerSounds {
    /// An SRS installation holds its samples and engine banks under `sounds/`. The
    /// samples of `from` are imported with [`SampleSource::SrsImport`] (each one it lacks keeps its built-in
    /// sound) and the engine is [`EngineVoice::from_srs`] (the built-in engine when FMOD or the banks are
    /// missing); `None` gives the built-in sounds and engine.
    ///
    /// The imported shift beep is `sounds/transmission/2.wav` and
    /// follows the same choice: read from `from` (any of the three forms the samples accept, see
    /// [`beep_sound`]); with the built-in sounds, or when that file cannot be read, it is [`builtin_beep`].
    /// It sounds only when `beep_allowed` (the service's hardware loops run).
    fn load(from: Option<PathBuf>, rate: u32, beep_allowed: bool) -> ShakerSounds {
        let source = from.clone().map_or(SampleSource::BuiltIn, SampleSource::SrsImport);
        let (bank, failures) = SampleBank::load(&source);
        for (key, error) in failures {
            match key {
                Some(key) => {
                    tracing::warn!(sample = %key.relative_path(), %error, "SRS sample not imported, using the built-in sound");
                }
                None => tracing::warn!(%error, "cannot read the SRS sounds, using the built-in sounds"),
            }
        }
        let engine = match &from {
            Some(path) => EngineVoice::from_srs(path, rate),
            None => EngineVoice::synth(rate),
        };
        let srs_beep = beep_sound(from.as_deref());
        let beep_file = srs_beep.as_ref().map(|sound| sound.location.clone());
        let (beep_location, beep) = shift_beep(srs_beep.unwrap_or_else(builtin_beep), beep_allowed);
        ShakerSounds { from, bank, engine, beep_file, beep_location, beep }
    }
}

/// The shift beep player for `sound` and the sound chosen for it ([`BeepSound::location`]); with
/// `allowed` false (no hardware loops) no sound is chosen and the beep is [`SilentBeep`]. A sound that cannot be
/// played (it does not decode) stays chosen with a [`SilentBeep`].
fn shift_beep(sound: BeepSound, allowed: bool) -> (Option<String>, Box<dyn BeepPlayer + Send>) {
    if !allowed {
        return (None, Box::new(SilentBeep));
    }
    let location = sound.location.clone();
    (Some(location), beep_player(sound).unwrap_or_else(|| Box::new(SilentBeep)))
}

/// How many of the played samples in `bank` are SRS's recordings.
fn imported_samples(bank: &SampleBank) -> usize {
    SampleKey::PLAYED.into_iter().filter(|key| bank.origin(*key) == Some(SampleOrigin::Imported)).count()
}

/// The open sound card (the stream's keeper thread); dropping it closes the card.
type OpenOutput = Box<dyn Send>;

/// A lost output is opened again no sooner than this after it opened, so that an output failing right after
/// each opening is not reopened in a tight loop.
const LOST_OUTPUT_MIN_LIFE: Duration = Duration::from_secs(2);
/// How many outputs in a row may be lost younger than [`LOST_OUTPUT_MIN_LIFE`] before reopening stops.
const LOST_OUTPUT_QUICK_RETRIES: u32 = 3;

/// The open card's lost-device flag ([`openrigcue_effects::shakers::output::Output::lost`]) and when it opened.
struct LostOutput {
    flag: Arc<AtomicBool>,
    opened: std::time::Instant,
    /// The loss was noticed before [`LOST_OUTPUT_MIN_LIFE`] and counted.
    quick: bool,
}

/// The shaker system, the open sound output and the shift beep, shared by the shaker loop and the API
/// (behind one lock).
pub struct Shakers {
    pub system: ShakerSystem,
    /// The open card; `Some` while `initialized`.
    output: Option<OpenOutput>,
    /// Tells when the open card's stream lost its device ([`Shakers::follow_lost_output`]).
    output_lost: Option<LostOutput>,
    /// Outputs lost in a row younger than [`LOST_OUTPUT_MIN_LIFE`].
    quick_losses: u32,
    beep: Box<dyn BeepPlayer + Send>,
    /// Configuration revision and profile generation the settings were last taken from.
    seen: (u64, u64),
    /// Whether a sound card may be opened at all (the service's hardware loops run).
    output_allowed: bool,
    /// The SRS installation or installer "Use SRS Sound Samples" reads from.
    srs_sounds: Option<PathBuf>,
    /// The SRS installation or installer the playing sounds came from; `None`: the built-in ones.
    sounds_from: Option<PathBuf>,
    /// [`imported_samples`] of the playing bank.
    imported_samples: usize,
    /// Where the SRS shift beep sound the beep plays was read ([`BeepSound::location`]), `None` while it is the
    /// one given to [`ShakersHandle::new`] or silent.
    beep_file: Option<String>,
    /// The sound chosen for the shift beep ([`BeepSound::location`]: an SRS file or `built-in`); `None` while
    /// it is the beep given to [`ShakersHandle::new`] or no sound may play (no hardware loops).
    beep_location: Option<String>,
    /// Whether [`ShakersHandle::follow_sound_choice`] has chosen the sounds once (the beep given to
    /// [`ShakersHandle::new`] plays only until then).
    sounds_chosen: bool,
    /// The `shaker_sounds` worker building the next sounds ([`ShakersHandle::follow_sound_choice`]).
    loader: Option<JoinHandle<()>>,
    /// The audio event of the sound device monitor while it is event-driven.
    device_event: Option<Arc<AudioEvent>>,
    /// The running sound device monitor's reselection flag ([`Shakers::set_device_monitor`]).
    monitor_reselect: Option<Arc<AtomicBool>>,
    /// Whether the UI page has been shown.
    app_loaded: bool,
    /// The sound card refresh request.
    refresh_soundcard: Arc<AtomicBool>,
    published: Shared<ShakersStatus>,
    engine_status: EngineStatus,
}

#[derive(Clone)]
pub struct ShakersHandle {
    processing: Arc<Mutex<Shakers>>,
    management: Arc<Mutex<()>>,
    refresh_soundcard: Arc<AtomicBool>,
    published: Shared<ShakersStatus>,
    engine_status: EngineStatus,
}

impl ShakersHandle {
    /// The shaker system with the current settings and no sound card open (not initialised until the UI's
    /// `on_soundcard_change` runs [`ShakersHandle::set_soundcard`]); `output_allowed` says whether a card may be
    /// opened at all. `bank` and `beep` are played until [`ShakersHandle::with_srs_sounds`] chooses otherwise (the
    /// service passes [`SilentBeep`] until the first sound load picks the SRS beep or [`builtin_beep`]).
    pub fn new(
        state: &ServiceState,
        bank: SampleBank,
        beep: Box<dyn BeepPlayer + Send>,
        output_allowed: bool,
    ) -> ShakersHandle {
        let imported_samples = imported_samples(&bank);
        let system = ShakerSystem::new_unbuilt(shaker_settings(state), bank, MIXER_RATE);
        let refresh_soundcard = Arc::new(AtomicBool::new(false));
        let engine_status = system.mixer().lock().unwrap_or_else(PoisonError::into_inner).engine_status();
        let published = Shared::new(ShakersStatus {
            output_ready: false,
            is_fmod: engine_status.is_fmod(),
            sample_source: if imported_samples > 0 { ActiveSamples::SrsImport } else { ActiveSamples::BuiltIn },
            imported_samples,
            srs_sounds_available: false,
            refresh_soundcard: false,
        });
        let mut shakers = Shakers {
            system,
            output: None,
            output_lost: None,
            quick_losses: 0,
            monitor_reselect: None,
            beep,
            seen: (u64::MAX, u64::MAX),
            output_allowed,
            srs_sounds: None,
            sounds_from: None,
            imported_samples,
            beep_file: None,
            beep_location: None,
            sounds_chosen: false,
            loader: None,
            device_event: None,
            app_loaded: false,
            refresh_soundcard: refresh_soundcard.clone(),
            published: published.clone(),
            engine_status: engine_status.clone(),
        };
        shakers.follow_settings(state);
        ShakersHandle {
            processing: Arc::new(Mutex::new(shakers)),
            management: Arc::new(Mutex::new(())),
            refresh_soundcard,
            published,
            engine_status,
        }
    }

    pub fn soundcard_refresh_requested(&self) -> bool {
        self.refresh_soundcard.load(Ordering::SeqCst)
    }

    pub fn request_soundcard_refresh(&self) {
        self.refresh_soundcard.store(true, Ordering::SeqCst);
    }

    pub fn clear_soundcard_refresh(&self) {
        self.refresh_soundcard.store(false, Ordering::SeqCst);
    }

    pub fn status(&self) -> ShakersStatus {
        let mut status = self.published.snapshot();
        status.is_fmod = self.engine_status.is_fmod();
        status.refresh_soundcard = self.soundcard_refresh_requested();
        status
    }

    /// Let "Use SRS Sound Samples" (`settings.shakers.use_srs_sounds`) read SRS's samples and engine banks from
    /// `srs_install` (an SRS installation, its `sounds` folder or the installer), and start applying the setting
    /// (an import runs in the background, see [`ShakersHandle::follow_sound_choice`], so the service start does
    /// not wait for it). Without a path the built-in sounds always play.
    pub fn with_srs_sounds(self, state: &ServiceState, srs_install: Option<PathBuf>) -> ShakersHandle {
        self.lock().set_srs_sounds(srs_install);
        self.follow_sound_choice(state);
        self
    }

    /// Switch samples and engine when "Use SRS Sound Samples" or the available SRS files changed. The new
    /// sounds are built on a `shaker_sounds` worker thread with the lock released and installed when ready, so
    /// neither the API, the shaker loop (which keeps playing the old sounds meanwhile) nor the service start waits
    /// for an import. One load runs at a time; a choice changed during it is followed by the next call after it
    /// finished. If the worker cannot be started, the sounds are built on the calling thread.
    pub fn follow_sound_choice(&self, state: &ServiceState) {
        let mut shakers = self.lock();
        if shakers.loader.as_ref().is_some_and(|loader| !loader.is_finished()) {
            return;
        }
        shakers.loader = None;
        let wanted = shakers.wanted_sounds(state);
        if !std::mem::replace(&mut shakers.sounds_chosen, true) && wanted.is_none() {
            // The built-in sounds: the bank given to `new` already is, the beep becomes the built-in one
            // (there is always a beep).
            let (location, beep) = shift_beep(builtin_beep(), shakers.output_allowed);
            shakers.install_beep(None, location, beep);
            return;
        }
        if wanted == shakers.sounds_from {
            return;
        }
        let rate = shakers.system.mixer().lock().unwrap_or_else(PoisonError::into_inner).sample_rate();
        let beep_allowed = shakers.output_allowed;
        let target = self.clone();
        let job = wanted.clone();
        let spawned = std::thread::Builder::new().name("shaker_sounds".into()).spawn(move || {
            let sounds = ShakerSounds::load(job, rate, beep_allowed);
            target.lock().install_sounds(sounds);
        });
        match spawned {
            Ok(loader) => shakers.loader = Some(loader),
            Err(error) => {
                tracing::warn!(%error, "cannot start the sound loader, loading on the shaker thread");
                drop(shakers);
                let sounds = ShakerSounds::load(wanted, rate, beep_allowed);
                self.lock().install_sounds(sounds);
            }
        }
    }

    /// Wait until a sound load started by [`ShakersHandle::follow_sound_choice`] is installed.
    #[cfg(test)]
    pub(crate) fn wait_for_sounds(&self) {
        let loader = self.lock().loader.take();
        if let Some(loader) = loader {
            loader.join().expect("sound loader");
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, Shakers> {
        self.processing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Called each time the UI page is shown: the page is marked as shown and the audio event is set, so the
    /// sound device monitor runs its notification check.
    pub fn app_loaded(&self) {
        let mut shakers = self.lock();
        shakers.app_loaded = true;
        tracing::debug!("check_device_changed: app_loaded received, triggering initial notification check");
        if let Some(event) = &shakers.device_event {
            event.set();
        }
    }

    /// Opens the selected sound card; called by the Hardware page's `on_soundcard_change` (after it stored the
    /// dropdown's value in `SHAKEBOX.soundcard`) on the UI thread, synchronously. With `'None'` the card is
    /// released. Otherwise the card is looked up in the driver list (`list_soundcards`)
    /// and opened with the channel count it is configured for, then the channel groups are
    /// rebuilt and the shakers are marked initialised. Both end with the device monitor's
    /// re-check event ([`Shakers::trigger_device_check`]). A card missing from the list
    /// or that cannot be opened is an error: the card stays closed,
    /// nothing is rebuilt, no event is set, and the handler shows `'None'` in the dropdown.
    pub fn set_soundcard(&self, state: &ServiceState) -> Result<(), SoundcardError> {
        let _management = self.management.lock().unwrap_or_else(PoisonError::into_inner);
        let lost = std::cell::RefCell::new(None);
        let open = |sound_card: &str, system: &ShakerSystem| {
            let configured = DeviceSources::system().configured_channels(sound_card);
            crate::audio::open_shaker_output(sound_card, system, configured).map(|(keeper, flag)| {
                *lost.borrow_mut() = Some(LostOutput { flag, opened: std::time::Instant::now(), quick: false });
                Box::new(keeper) as OpenOutput
            })
        };
        let selected = state.config.read().settings().shakers.sound_card.clone();
        let mut shakers = self.lock();
        let result = shakers.set_soundcard_with(
            state,
            &|| sound_devices(&selected).into_iter().map(|device| device.id).collect(),
            open,
        );
        shakers.output_lost = lost.take();
        result
    }

    /// Rebuilds the channel groups; called by the widget handlers that change an effect level or switch
    /// or a channel volume
    /// right after they wrote the tune: the channel groups are rebuilt from it, synchronously.
    pub fn load_channel_groups(&self, state: &ServiceState) -> Result<(), DspError> {
        self.rebuild_levels(state, None, |_| {})
    }

    fn rebuild_levels(
        &self,
        state: &ServiceState,
        focus: Option<Effect>,
        mut after: impl FnMut(Option<Group>),
    ) -> Result<(), DspError> {
        let _management = self.management.lock().unwrap_or_else(PoisonError::into_inner);
        let mut loaded_layout = state.shaker_layout.snapshot();
        {
            let mut shakers = self.lock();
            shakers.system.update_settings(shaker_settings(state));
            shakers.system.begin_level_rebuild();
        }
        after(None);
        for group in Group::ALL {
            {
                let mut shakers = self.lock();
                let current_layout = state.shaker_layout.snapshot();
                if current_layout != loaded_layout {
                    shakers.system.update_settings(shaker_settings(state));
                    loaded_layout = current_layout;
                } else {
                    shakers.follow_settings(state);
                }
                shakers.system.publish_level_group(group, focus)?;
            }
            after(Some(group));
        }
        self.lock().system.finish_level_rebuild();
        Ok(())
    }

    /// The surround recheck, called by the Hardware page's `trigger_events` after a new
    /// `SHAKEBOX.profile`: wakes the device monitor's surround check.
    pub fn trigger_surround_recheck(&self, state: &ServiceState) {
        self.lock().trigger_device_check(state, "trigger_surround_recheck: setting audio event");
    }
}

/// Why `set_soundcard` failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SoundcardError {
    /// The card is not in the driver list.
    #[error("soundcard \"{0}\" not found in driver list")]
    NotFound(String),
    /// The card could not be opened: the reason, which may be a sentence with values ([`crate::i18n::sentence`]).
    #[error("{}", crate::i18n::plain(.0))]
    Init(String),
}

impl SoundcardError {
    /// The failure as a sentence with its values, for the UI to show in the selected language.
    pub fn message(&self) -> String {
        match self {
            SoundcardError::NotFound(name) => {
                crate::i18n::sentence("soundcard \"^name^\" not found in driver list", &[("name", name)])
            }
            SoundcardError::Init(reason) => reason.clone(),
        }
    }
}

/// Mixer sample rate before an output dictates its own.
pub const MIXER_RATE: u32 = 48_000;

impl Shakers {
    /// Takes changed settings (`update_settings`) at each production effect/group boundary.
    /// Nothing is rebuilt and no card is opened here; that is done by the UI handlers' calls
    /// ([`ShakersHandle::load_channel_groups`], [`ShakersHandle::set_soundcard`]).
    fn follow_settings(&mut self, state: &ServiceState) {
        let seen = (state.config.read().revision(), state.profile.read().generation);
        if seen == self.seen {
            return;
        }
        self.seen = seen;
        self.system.update_settings(shaker_settings(state));
    }

    /// `set_soundcard` on the driver list `soundcards` and with `open` opening a card, see
    /// [`ShakersHandle::set_soundcard`].
    fn set_soundcard_with(
        &mut self,
        state: &ServiceState,
        soundcards: &dyn Fn() -> Vec<String>,
        open: impl FnOnce(&str, &ShakerSystem) -> Result<OpenOutput, String>,
    ) -> Result<(), SoundcardError> {
        let sound_card = state.config.read().settings().shakers.sound_card.clone();
        tracing::debug!("set_soundcard: starting, soundcard={sound_card}");
        // Joining the old output must precede the mixer lock: its callback can still be rendering.
        self.output = None;
        self.output_lost = None;
        self.published.write().output_ready = false;
        self.system.close_output(MIXER_RATE);
        if sound_card == "None" {
            tracing::debug!("set_soundcard: deactivating (soundcard=None)");
        } else {
            tracing::debug!("set_soundcard: activating soundcard={sound_card}");
            if !self.output_allowed {
                tracing::info!(%sound_card, "hardware loops disabled: the sound card is not opened");
                return Ok(());
            }
            self.system.reopen_engine();
            if !soundcards().contains(&sound_card) {
                tracing::error!("set_soundcard: soundcard \"{sound_card}\" not found in driver list — aborting");
                return Err(SoundcardError::NotFound(sound_card));
            }
            match open(&sound_card, &self.system) {
                Ok(output) => {
                    self.output = Some(output);
                    self.published.write().output_ready = true;
                }
                Err(error) => {
                    tracing::error!("set_soundcard: mixer1.init() failed: {}", crate::i18n::plain(&error));
                    return Err(SoundcardError::Init(error));
                }
            }
            tracing::debug!("set_soundcard: mixer1.init() OK");
            self.follow_settings(state);
            if let Err(error) = self.system.reload_levels() {
                tracing::warn!("set_soundcard: load_channel_groups failed: {}", error.message);
            }
            tracing::debug!("set_soundcard: completed successfully");
        }
        self.trigger_device_check(state, "set_soundcard: triggering audio event for surround re-check");
        Ok(())
    }

    /// Sets the device monitor's audio event, under the Windows rules and while the monitor is event-driven
    /// (end of `set_soundcard` and of the surround recheck).
    fn trigger_device_check(&self, state: &ServiceState, message: &str) {
        if !state.platform.is_windows() {
            return;
        }
        if let Some(event) = &self.device_event {
            tracing::debug!("{message}");
            event.set();
        }
    }

    /// Let the sound device monitor's audio event be woken by `set_soundcard` and the surround recheck
    /// (`Some` while the monitor is event-driven).
    pub fn set_device_event(&mut self, event: Option<Arc<AudioEvent>>) {
        self.device_event = event;
    }

    /// Whether the UI page has been shown ([`ShakersHandle::app_loaded`]).
    pub fn is_app_loaded(&self) -> bool {
        self.app_loaded
    }

    /// Requests a sound card refresh (the device monitor, after the card list changed).
    pub fn request_soundcard_refresh(&mut self) {
        self.refresh_soundcard.store(true, Ordering::SeqCst);
    }

    /// The UI main loop's take of the refresh request: whether
    /// the card list is to be reloaded, clearing the request.
    pub fn take_soundcard_refresh(&mut self) -> bool {
        self.refresh_soundcard.swap(false, Ordering::SeqCst)
    }

    /// The open card's stream cannot reach its device any more (the output was removed or reconfigured, or
    /// the sound server went away): asks for the card list to be loaded again, as a changed list does.
    /// The UI main loop then selects `SHAKEBOX.soundcard` again,
    /// which opens the card anew or shows `'None'` while it is missing.
    /// The stream is pinned to its endpoint and stays silent until it is opened again.
    /// While the sound device monitor runs the request goes through it ([`Shakers::set_device_monitor`]): the
    /// same event usually changes the card list too, and its pass then asks once for both.
    /// An output lost younger than [`LOST_OUTPUT_MIN_LIFE`] is opened again only once it would have reached
    /// that age, and not at all after [`LOST_OUTPUT_QUICK_RETRIES`] such losses in a row.
    /// Returns whether the request was made.
    pub fn follow_lost_output(&mut self) -> bool {
        let Some(lost) = self.output_lost.as_mut() else { return false };
        let young = lost.opened.elapsed() < LOST_OUTPUT_MIN_LIFE;
        if !lost.flag.load(Ordering::SeqCst) {
            if !young {
                self.quick_losses = 0;
            }
            return false;
        }
        if young && !lost.quick {
            lost.quick = true;
            self.quick_losses += 1;
            if self.quick_losses > LOST_OUTPUT_QUICK_RETRIES {
                tracing::error!("the shaker sound device is lost right after every opening; not reopening it");
                self.output_lost = None;
                return false;
            }
        }
        if young {
            return false;
        }
        if !lost.quick {
            self.quick_losses = 0;
        }
        self.output_lost = None;
        tracing::warn!("the shaker sound device was lost; asking for the sound card to be selected again");
        match &self.monitor_reselect {
            Some(reselect) => {
                reselect.store(true, Ordering::SeqCst);
                if let Some(event) = &self.device_event {
                    event.set();
                }
            }
            None => self.request_soundcard_refresh(),
        }
        true
    }

    /// The running sound device monitor's reselection flag, `None` while no monitor runs. A lost output
    /// raises it (and the audio event) instead of asking for the reload itself.
    pub fn set_device_monitor(&mut self, reselect: Option<Arc<AtomicBool>>) {
        self.monitor_reselect = reselect;
    }

    /// Whether a sound card is selected and open.
    pub fn output_ready(&self) -> bool {
        self.output.is_some()
    }

    /// The SRS files to play from: the configured installation or installer while "Use SRS Sound Samples" is
    /// on, else none (the built-in sounds).
    fn wanted_sounds(&self, state: &ServiceState) -> Option<PathBuf> {
        let use_srs = state.config.read().settings().shakers.use_srs_sounds;
        self.srs_sounds.clone().filter(|_| use_srs)
    }

    /// Play `sounds` from now on: voices already sounding keep their sample ([`Mixer::set_bank`]), the engine
    /// voice is switched to the mixer's rate. A looping shift beep stops with its old player; the new one starts
    /// at the next beep edge.
    ///
    /// [`Mixer::set_bank`]: openrigcue_effects::shakers::mixer::Mixer::set_bank
    fn install_sounds(&mut self, sounds: ShakerSounds) {
        self.imported_samples = imported_samples(&sounds.bank);
        {
            let mut status = self.published.write();
            status.imported_samples = self.imported_samples;
            status.sample_source =
                if self.imported_samples > 0 { ActiveSamples::SrsImport } else { ActiveSamples::BuiltIn };
        }
        self.sounds_from = sounds.from;
        self.install_beep(sounds.beep_file, sounds.beep_location, sounds.beep);
        self.system.mixer().lock().unwrap_or_else(PoisonError::into_inner).set_bank(sounds.bank);
        self.system.set_engine(sounds.engine);
    }

    /// Play the shift beep with `beep` from now on; a looping beep stops with its old player.
    fn install_beep(
        &mut self,
        beep_file: Option<String>,
        beep_location: Option<String>,
        beep: Box<dyn BeepPlayer + Send>,
    ) {
        self.beep.apply(BeepCommand::Stop);
        self.beep = beep;
        self.beep_file = beep_file;
        self.beep_location = beep_location;
    }

    /// The sound chosen for the shift beep ([`BeepSound::location`]: an SRS file or `built-in`); `None` while
    /// it is the beep given to [`ShakersHandle::new`] or no sound may play (no hardware loops). It sounds
    /// through the default output.
    pub fn beep_location(&self) -> Option<&str> {
        self.beep_location.as_deref()
    }

    /// Where the SRS sound the shift beep plays (`sounds/transmission/2.wav`) was read
    /// ([`BeepSound::location`]); `None`: no SRS sounds chosen or the file is missing.
    pub fn beep_file(&self) -> Option<&str> {
        self.beep_file.as_deref()
    }

    /// The shakers part of the API status.
    pub fn status(&self) -> ShakersStatus {
        let is_fmod = self.engine_status.is_fmod();
        ShakersStatus {
            output_ready: self.output_ready(),
            is_fmod,
            sample_source: if self.imported_samples > 0 { ActiveSamples::SrsImport } else { ActiveSamples::BuiltIn },
            imported_samples: self.imported_samples,
            srs_sounds_available: self.srs_sounds.is_some(),
            refresh_soundcard: self.refresh_soundcard.load(Ordering::SeqCst),
        }
    }

    fn set_srs_sounds(&mut self, path: Option<PathBuf>) {
        self.srs_sounds = path;
        self.published.write().srs_sounds_available = self.srs_sounds.is_some();
    }

    fn frame_state(&self, state: &ServiceState) -> FrameState {
        FrameState {
            output_ready: self.output_ready(),
            game_running: state.session.read().listener.is_some(),
            switch_on: state.controls.read().switches.shakers,
        }
    }
}

/// The driver list: `'None'` first, then every output device of the audio host
/// (a device whose name cannot be read is `'Unknown'`, which the Hardware page's `load_soundcard`
/// skips).
pub fn list_soundcards() -> Vec<String> {
    let mut soundcards = vec!["None".to_owned()];
    match openrigcue_effects::shakers::output::device_names() {
        Ok(names) => soundcards.extend(names),
        Err(error) => tracing::warn!("list_soundcards: num_drivers failed: {error}"),
    }
    tracing::debug!("list_soundcards: result={soundcards:?}");
    soundcards
}

/// The sound cards the Hardware page loads (`load_soundcard` reads [`list_soundcards`]).
pub fn sound_cards() -> Vec<String> {
    list_soundcards()
}

/// Hardware picker descriptors. Preserve a stored older selection explicitly rather
/// than guessing which physical endpoint an old default/front/surround alias meant.
pub fn sound_devices(selected: &str) -> Vec<openrigcue_effects::shakers::output::OutputDevice> {
    use openrigcue_effects::shakers::output::{self, OutputDevice};
    let mut devices = vec![OutputDevice { id: "None".into(), name: "None".into() }];
    match output::devices() {
        Ok(outputs) => devices.extend(outputs),
        Err(error) => tracing::warn!(%error, "cannot enumerate sound devices"),
    }
    retain_selected_output(&mut devices, selected);
    devices
}

fn retain_selected_output(devices: &mut Vec<openrigcue_effects::shakers::output::OutputDevice>, selected: &str) {
    use openrigcue_effects::shakers::output::{self, OutputDevice};
    if selected != "None" && !devices.iter().any(|device| device.id == selected) {
        devices.push(OutputDevice { id: selected.into(), name: output::legacy_device_label(selected) });
    }
}

fn run_live_shaker_frame(
    state: &ServiceState,
    shakers: &ShakersHandle,
    telemetry: &openrigcue_model::Telemetry,
    test: Option<&openrigcue_effects::shakers::effect_test::TestFrame>,
    mut after: impl FnMut(openrigcue_effects::shakers::rig::FrameStage),
) -> Result<(), openrigcue_effects::shakers::engine_sound::EngineError> {
    let mut progress = {
        let mut guard = shakers.lock();
        guard.follow_settings(state);
        let status = guard.frame_state(state);
        match test {
            Some(frame) => ShakerSystem::begin_live_test(frame, status),
            None => ShakerSystem::begin_live_frame(telemetry, status),
        }
    };
    for stage in progress.stages() {
        {
            let mut guard = shakers.lock();
            guard.follow_settings(state);
            guard.system.advance_live_frame(&mut progress, stage)?;
        }
        after(stage);
    }
    Ok(())
}

/// The shift beep's inputs, read from the session, the configuration, then the session again.
///
/// Each value is read in a statement of its own, so each guard is released before the next lock is
/// taken. Read inside one struct expression, the guards would all live to the end of that statement:
/// the session read lock would still be held while the configuration lock and then the session lock
/// were taken again. A session writer (the telemetry main loop) queued between the two session reads
/// then blocks the second one while it waits for the first, and every later configuration writer
/// (the UI) waits behind the configuration read lock held meanwhile.
fn beep_inputs(state: &ServiceState) -> BeepInputs {
    let listener_running = state.session.read().listener.is_some();
    let shift_sound = state.config.read().settings().app.gear_shift_sound;
    let shift_light = f64::from(u8::from(state.session.read().shift_light));
    BeepInputs { listener_running, shift_sound, shift_light }
}

/// One shaker loop iteration: a shake frame on the current telemetry, then the shift beep. Returns the
/// pause before the next one (`None` ends the loop).
pub fn shaker_pass(state: &ServiceState, shakers: &ShakersHandle, accessories: &Accessories) -> Option<Duration> {
    // The sample-import option can be changed from the UI before any telemetry arrives.
    shakers.follow_sound_choice(state);
    shakers.lock().follow_lost_output();
    // Wait for the telemetry's `spotter_right` key before frame/settings/beep work.
    if !*state.telemetry_ready.read() {
        return Some(Duration::from_millis(500));
    }
    let telemetry = state.telemetry.snapshot();
    if let Err(error) = run_live_shaker_frame(state, shakers, &telemetry, None, |_| {}) {
        // A failed frame is logged with its message and call trace. When the message itself cannot
        // be rendered, the loop ends with that error: no beep step, no sleep, no next frame.
        if let Some(failure) = error.str_failure() {
            tracing::error!("shaker loop stopped: {}: {}", failure.class, failure.message);
            return None;
        }
        tracing::error!("error sending data to shakebox: {error}");
    }
    let mut guard = shakers.lock();
    let beep = beep_inputs(state);
    accessories.shift_beep_cycle(&beep, guard.beep.as_mut());
    drop(guard);
    refresh_period(i64::from(state.config.read().settings().shakers.refresh_rate))
}

/// Whether the Shake page "Test" button runs the effect test (a sound card is selected,
/// whether or not the card could be opened).
pub fn effect_test_allowed(state: &ServiceState) -> bool {
    state.config.read().settings().shakers.sound_card != "None"
}

/// Whether the Hardware page speaker "Test" button runs the speaker test (a sound card is selected,
/// whether or not the card could be opened).
pub fn speaker_test_allowed(state: &ServiceState) -> bool {
    state.config.read().settings().shakers.sound_card != "None"
}

/// The Hardware page speaker "Test" button: transmission/1 once on `speaker`.
pub fn test_sound(state: &ServiceState, shakers: &ShakersHandle, speaker: Speaker) -> Result<(), DspError> {
    let _management = shakers.management.lock().unwrap_or_else(PoisonError::into_inner);
    let mut shakers = shakers.lock();
    let settings = shaker_settings(state);
    shakers.system.update_settings(settings);
    shakers.system.test_speaker(speaker)
}

/// The Shake page "Test" button of an effect: the effect's groups alone, the 13 test frames
/// with 12 sleeps of `TEST_FRAME_GAP` between them, then the normal groups again.
/// `test_listener` is the running listener, `'test'` when none runs; it is stored in the shared
/// session listener (`state.session.listener`) right before each of frames 1-12, and the listener the test
/// started with is stored back after the 12th. Every reader of the session's listener sees it (the shaker loop's
/// telemetry frames, the shift beep, the other loops) until the telemetry thread publishes its own listener over
/// it. The shaker loop keeps running meanwhile. Runs on the
/// calling thread (the UI handler blocks for about 0.8 s). A frame whose engine block fails ends the test there
/// (no further frame, store or rebuild).
pub fn test_effect(state: &ServiceState, shakers: &ShakersHandle, effect: Effect) -> Result<(), ShakerTestError> {
    let current = state.session.read().listener.clone();
    let test = Some(current.clone().unwrap_or_else(|| "test".to_owned()));
    test_effect_with_listeners(state, shakers, effect, current, test)
}

#[derive(Debug, thiserror::Error)]
pub enum ShakerTestError {
    #[error("{}: {}", error.class, error.message)]
    Native { error: DspError },
    #[error(transparent)]
    Frame(#[from] openrigcue_effects::shakers::engine_sound::EngineError),
}

impl From<DspError> for ShakerTestError {
    fn from(error: DspError) -> Self {
        Self::Native { error }
    }
}

impl ShakerTestError {
    pub fn detail(&self) -> String {
        match self {
            Self::Native { error } => format!("{}: {}", error.class, error.message),
            Self::Frame(error) => error
                .native_error()
                .map_or_else(|| error.to_string(), |error| format!("{}: {}", error.class, error.message)),
        }
    }
}

/// The UI passes its two independently captured listener arguments; this helper never recaptures them.
pub fn test_effect_with_listeners(
    state: &ServiceState,
    shakers: &ShakersHandle,
    effect: Effect,
    current: Option<String>,
    test: Option<String>,
) -> Result<(), ShakerTestError> {
    test_effect_with_sleeper(state, shakers, effect, current, test, std::thread::sleep)
}

fn test_effect_with_sleeper(
    state: &ServiceState,
    shakers: &ShakersHandle,
    effect: Effect,
    current: Option<String>,
    test: Option<String>,
    mut sleep: impl FnMut(Duration),
) -> Result<(), ShakerTestError> {
    shakers.rebuild_levels(state, Some(effect), |_| {})?;
    let frames = effect_test_frames();
    for (n, frame) in frames.iter().enumerate() {
        if frame.forced_active {
            state.session.write().listener.clone_from(&test);
        }
        let raised = run_live_shaker_frame(state, shakers, &openrigcue_model::Telemetry::off(), Some(frame), |_| {});
        raised?;
        if frame.forced_active && !frame.forced_after {
            state.session.write().listener.clone_from(&current);
        }
        if n + 1 < frames.len() {
            sleep(TEST_FRAME_GAP);
        }
    }
    shakers.rebuild_levels(state, None, |_| {}).map_err(Into::into)
}

/// The running shaker loop.
pub struct ShakerThread {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

impl ShakerThread {
    /// Starts the shaker loop thread.
    pub fn start(
        state: ServiceState,
        shakers: ShakersHandle,
        accessories: Arc<Accessories>,
    ) -> std::io::Result<ShakerThread> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::Builder::new().name("thread_shakebox".into()).spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                let Some(pause) = shaker_pass(&state, &shakers, &accessories) else {
                    tracing::error!("shaker loop stopped: SHAKEBOX.refresh_rate gives no valid period");
                    return;
                };
                std::thread::sleep(pause);
            }
        })?;
        Ok(ShakerThread { stop, handle })
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.handle.join();
    }
}

/// The shift beep's sound file read from an SRS source.
pub struct BeepSound {
    /// The file (`<sounds>/transmission/2.wav`) or `<installer>!sounds/transmission/2.wav`.
    pub location: String,
    pub bytes: Vec<u8>,
}

/// The imported shift beep sound, `sounds/transmission/2.wav`, read from the same
/// three forms of SRS path as the samples (`SampleSource::SrsImport`): the installer (read out of its NSIS
/// archive), an install directory holding `sounds/`, or the `sounds` directory itself. `None` when there is no
/// path or the file cannot be read.
pub fn beep_sound(srs_install: Option<&Path>) -> Option<BeepSound> {
    const IN_SOUNDS: [&str; 2] = ["transmission", "2.wav"];
    let path = srs_install?;
    if path.is_file() {
        let inner = format!("sounds/{}", IN_SOUNDS.join("/"));
        let read = std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| NsisArchive::open(bytes).map_err(|e| e.to_string()))
            .and_then(|archive| archive.read(&inner).map_err(|e| e.to_string()));
        return match read {
            Ok(bytes) => Some(BeepSound { location: format!("{}!{inner}", path.display()), bytes }),
            Err(error) => {
                tracing::warn!(installer = %path.display(), %error, "no shift beep sound in the SRS installer");
                None
            }
        };
    }
    let nested = path.join("sounds");
    let sounds = if nested.is_dir() { nested } else { path.to_path_buf() };
    let file = IN_SOUNDS.iter().fold(sounds, |p, part| p.join(part));
    let bytes = std::fs::read(&file).ok()?;
    Some(BeepSound { location: file.display().to_string(), bytes })
}

/// The built-in shift beep, synthesized: 44.1 kHz 16-bit stereo, 43968 frames (0.99701 s). 78 silent samples,
/// then a square wave of 463.1 Hz, plateau 0.1308 of
/// full scale, 23 cycles (46 half periods of 47.6 samples, to sample 2268, about 50 ms), then silence to the end
/// of the 43968 frames, so a looped beep sounds every 0.99701 s. Band-limited to the odd
/// harmonics below 22.05 kHz. Both channels are the same. Encoded as a WAV file
/// so it plays through the same path as an imported beep file.
pub fn builtin_beep() -> BeepSound {
    const RATE: u32 = 44_100;
    const FREQUENCY: f64 = 463.1;
    const PLATEAU: f64 = 0.1308;
    const START: usize = 78;
    const CYCLES: f64 = 23.0;
    /// Frames of the beep (a `data` chunk of 0x2af00 bytes / 4).
    const FRAMES: usize = 43_968;
    let frames = FRAMES;
    let tone = (CYCLES * f64::from(RATE) / FREQUENCY).round() as usize;
    let harmonics: Vec<f64> =
        (1..).step_by(2).map(f64::from).take_while(|k| k * FREQUENCY < f64::from(RATE) / 2.0).collect();
    let mut pcm = Vec::with_capacity(frames * 4);
    for n in 0..frames {
        let value = if (START..START + tone).contains(&n) {
            let phase = std::f64::consts::TAU * FREQUENCY * (n - START) as f64 / f64::from(RATE);
            let square: f64 = harmonics.iter().map(|k| (k * phase).sin() / k).sum();
            PLATEAU * 4.0 / std::f64::consts::PI * square
        } else {
            0.0
        };
        let bytes = ((value * f64::from(i16::MAX)).round() as i16).to_le_bytes();
        pcm.extend_from_slice(&bytes);
        pcm.extend_from_slice(&bytes);
    }
    BeepSound { location: "built-in".to_string(), bytes: wav_pcm16_stereo(RATE, &pcm) }
}

/// A canonical 16-bit PCM stereo WAV file around `pcm` (interleaved little-endian samples).
fn wav_pcm16_stereo(rate: u32, pcm: &[u8]) -> Vec<u8> {
    let data_len = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

/// A shift beep that cannot sound: no hardware loops, or a sound that does not decode.
pub struct SilentBeep;

impl BeepPlayer for SilentBeep {
    fn apply(&mut self, command: BeepCommand) {
        tracing::debug!(?command, "shift beep (no beep sound available)");
    }
}

/// The shift beep through the default sound device, looped asynchronously;
/// `None` when `sound` does not decode.
pub fn beep_player(sound: BeepSound) -> Option<Box<dyn BeepPlayer + Send>> {
    let player = crate::audio::LoopingBeep::decode(&sound.bytes, &sound.location);
    if player.is_none() {
        tracing::warn!(sound = %sound.location, "shift beep sound does not decode; the beep stays silent");
    }
    player.map(|player| Box::new(player) as Box<dyn BeepPlayer + Send>)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use crate::state::OriginalPlatform;
    use crate::store::ConfigStore;
    use openrigcue_config::settings::Configuration;

    fn state() -> ServiceState {
        ServiceState::new(ConfigStore::in_memory(Configuration::first_run()), OriginalPlatform::Windows)
    }

    /// Shaker loop: the shake frame returns at once without a sound card; the loop period follows
    /// the `SHAKEBOX` refresh rate with the platform rules' cap (27 Hz on a fresh install).
    #[test]
    fn shaker_pass_without_sound_card() {
        let state = state();
        let shakers = ShakersHandle::new(&state, SampleBank::synthesized(), Box::new(SilentBeep), false);
        assert!(!shakers.lock().output_ready());
        let accessories = Accessories::new(std::time::Instant::now());
        assert_eq!(shaker_pass(&state, &shakers, &accessories), Some(Duration::from_millis(500)));
        *state.telemetry_ready.write() = true;
        let pause = shaker_pass(&state, &shakers, &accessories);
        assert_eq!(pause, openrigcue_model::python_time::sleep_duration(1.0 / 27.0).ok());
        state.config.write().update(|c| c.settings.shakers.refresh_rate = 0);
        assert_eq!(shaker_pass(&state, &shakers, &accessories), None);
    }

    /// A 16-bit mono RIFF WAV file of `frames` samples at 44.1 kHz (the sample reader accepts WAV content under
    /// the `.ogg` names).
    pub(crate) fn wav(frames: u16) -> Vec<u8> {
        let data_len = u32::from(frames) * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&44_100u32.to_le_bytes());
        bytes.extend_from_slice(&88_200u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            bytes.extend_from_slice(&(if i % 2 == 0 { 8192i16 } else { -8192 }).to_le_bytes());
        }
        bytes
    }

    /// An SRS installation in a temporary directory holding only `sounds/transmission/1.ogg`.
    pub(crate) fn srs_install_with_one_sample() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("sounds").join("transmission");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("1.ogg"), wav(64)).unwrap();
        dir
    }

    fn shakers_with(state: &ServiceState, srs: Option<PathBuf>) -> ShakersHandle {
        let shakers = ShakersHandle::new(state, SampleBank::synthesized(), Box::new(SilentBeep), false)
            .with_srs_sounds(state, srs);
        shakers.wait_for_sounds();
        shakers
    }

    fn set_use_srs_sounds(state: &ServiceState, on: bool) {
        state.config.write().update(|c| c.settings.shakers.use_srs_sounds = on);
    }

    fn pass(state: &ServiceState, shakers: &ShakersHandle) {
        // These reload fixtures model a running loop after the first telemetry publication.
        state.telemetry.write().set_native("spotter_right", openrigcue_model::native_value::LegacyValue::Int(0));
        *state.telemetry_ready.write() = true;
        let accessories = Accessories::new(std::time::Instant::now());
        shaker_pass(state, shakers, &accessories);
        shakers.wait_for_sounds();
    }

    const BUILT_IN: ShakersStatus = ShakersStatus {
        output_ready: false,
        is_fmod: false,
        sample_source: ActiveSamples::BuiltIn,
        imported_samples: 0,
        srs_sounds_available: true,
        refresh_soundcard: false,
    };

    /// With the setting on, the SRS samples found are played and the others keep their built-in sound; the
    /// engine falls back to the built-in one because the installation has no engine banks. Turning the setting
    /// off again at run time (next shaker pass) restores the built-in sounds.
    #[test]
    fn opting_in_imports_srs_samples_and_back() {
        let state = state();
        set_use_srs_sounds(&state, true);
        let install = srs_install_with_one_sample();
        let shakers = shakers_with(&state, Some(install.path().to_path_buf()));
        let imported = ShakersStatus { sample_source: ActiveSamples::SrsImport, imported_samples: 1, ..BUILT_IN };
        assert_eq!(shakers.lock().status(), imported);

        set_use_srs_sounds(&state, false);
        pass(&state, &shakers);
        assert_eq!(shakers.lock().status(), BUILT_IN);

        set_use_srs_sounds(&state, true);
        pass(&state, &shakers);
        assert_eq!(shakers.lock().status(), imported);
    }

    fn expected_levels(state: &ServiceState) -> openrigcue_effects::shakers::levels::GroupLevels {
        let settings = shaker_settings(state);
        openrigcue_effects::shakers::levels::GroupLevels::compute(
            settings.profile.as_ref().unwrap(),
            &settings.tuning,
            None,
        )
    }

    /// `load_channel_groups()` from a widget handler rebuilds the groups from the tune at once; a tune edit
    /// alone (the shaker loop's next pass) only reaches the frames, not the groups.
    #[test]
    fn load_channel_groups_rebuilds_from_game_config() {
        let state = state();
        let shakers = ShakersHandle::new(&state, SampleBank::synthesized(), Box::new(SilentBeep), false);
        let before = shakers.lock().system.levels().clone();
        {
            let mut profile = state.profile.write();
            profile.tune.shaker_effects.gear = 4.0;
            profile.tune.shaker_volume.sub = 13.0;
            profile.generation += 1;
        }
        pass(&state, &shakers);
        assert_eq!(shakers.lock().system.levels(), &before, "an edit alone does not rebuild");
        assert_eq!(shakers.lock().system.settings().tuning.effect(Effect::Gear).level.unwrap().slider, 4.0);
        shakers.load_channel_groups(&state).unwrap();
        assert_ne!(shakers.lock().system.levels(), &before);
        assert_eq!(shakers.lock().system.levels(), &expected_levels(&state));
    }

    fn opened(_: &str, _: &ShakerSystem) -> Result<OpenOutput, String> {
        Ok(Box::new(()))
    }

    /// An open card whose stream loses its device asks for the sound card to be selected again
    /// (the sound card refresh request), once, from the shaker loop. Before, a removed or reconfigured
    /// output and a restarted sound server left the shakers silent with the card still shown as open.
    #[test]
    fn lost_output_asks_for_the_sound_card_to_be_selected_again() {
        let state = state();
        let shakers = ShakersHandle::new(&state, SampleBank::synthesized(), Box::new(SilentBeep), true);
        let accessories = Accessories::new(std::time::Instant::now());
        let list = || vec!["None".to_owned(), "fake-card".to_owned()];
        state.config.write().update(|c| c.settings.shakers.sound_card = "fake-card".into());
        let long_ago = std::time::Instant::now() - 2 * LOST_OUTPUT_MIN_LIFE;
        let open = |shakers: &ShakersHandle, opened_at| {
            let flag = Arc::new(AtomicBool::new(false));
            let mut guard = shakers.lock();
            guard.set_soundcard_with(&state, &list, opened).unwrap();
            guard.output_lost = Some(LostOutput { flag: Arc::clone(&flag), opened: opened_at, quick: false });
            flag
        };

        let flag = open(&shakers, long_ago);
        shaker_pass(&state, &shakers, &accessories);
        assert!(!shakers.soundcard_refresh_requested(), "a playing output asks for nothing");
        flag.store(true, Ordering::SeqCst);
        shaker_pass(&state, &shakers, &accessories);
        assert!(shakers.soundcard_refresh_requested());
        shakers.clear_soundcard_refresh();
        shaker_pass(&state, &shakers, &accessories);
        assert!(!shakers.soundcard_refresh_requested(), "one request per lost output");

        // The UI's reselection opens the card again; that output is watched in turn.
        let flag = open(&shakers, long_ago);
        flag.store(true, Ordering::SeqCst);
        assert!(shakers.lock().follow_lost_output());
        shakers.clear_soundcard_refresh();

        // Closing the card forgets its flag: a late report from the old stream reopens nothing.
        let flag = open(&shakers, long_ago);
        state.config.write().update(|c| c.settings.shakers.sound_card = "None".into());
        shakers.lock().set_soundcard_with(&state, &list, |_, _| panic!("None must not open an output")).unwrap();
        flag.store(true, Ordering::SeqCst);
        shaker_pass(&state, &shakers, &accessories);
        assert!(!shakers.soundcard_refresh_requested());

        // An output lost right after opening is opened again only once it would have been two seconds old,
        // and after three such losses in a row not at all: no reopening loop.
        state.config.write().update(|c| c.settings.shakers.sound_card = "fake-card".into());
        let age = |shakers: &ShakersHandle, by: Duration| {
            let mut guard = shakers.lock();
            let lost = guard.output_lost.as_mut().unwrap();
            lost.opened -= by;
        };
        for _ in 0..LOST_OUTPUT_QUICK_RETRIES {
            let flag = open(&shakers, std::time::Instant::now());
            flag.store(true, Ordering::SeqCst);
            shaker_pass(&state, &shakers, &accessories);
            assert!(!shakers.soundcard_refresh_requested(), "not before the output's second second");
            age(&shakers, LOST_OUTPUT_MIN_LIFE);
            shaker_pass(&state, &shakers, &accessories);
            assert!(shakers.soundcard_refresh_requested());
            shakers.clear_soundcard_refresh();
        }
        let flag = open(&shakers, std::time::Instant::now());
        flag.store(true, Ordering::SeqCst);
        shaker_pass(&state, &shakers, &accessories);
        assert!(shakers.lock().output_lost.is_none(), "the fourth quick loss is the last one followed");
        assert!(!shakers.soundcard_refresh_requested());
        // An output that plays for a while starts the count again.
        let flag = open(&shakers, long_ago);
        shaker_pass(&state, &shakers, &accessories);
        assert_eq!(shakers.lock().quick_losses, 0);
        flag.store(true, Ordering::SeqCst);
        assert!(shakers.lock().follow_lost_output());
        shakers.clear_soundcard_refresh();
    }

    #[test]
    fn set_soundcard_opens_rebuilds_and_raises() {
        let state = state();
        let shakers = ShakersHandle::new(&state, SampleBank::synthesized(), Box::new(SilentBeep), true);
        let event = Arc::new(AudioEvent::default());
        shakers.lock().set_device_event(Some(Arc::clone(&event)));
        let list = || vec!["None".to_owned(), "hw:CARD=X4,DEV=0".to_owned()];
        let card = |name: &str| state.config.write().update(|c| c.settings.shakers.sound_card = name.into());
        let edit_gear = |level: f64| {
            let mut profile = state.profile.write();
            profile.tune.shaker_effects.gear = level;
            profile.generation += 1;
        };

        card("hw:CARD=X4,DEV=0");
        edit_gear(3.0);
        assert_eq!(shakers.lock().set_soundcard_with(&state, &list, opened), Ok(()));
        assert!(shakers.lock().output_ready());
        assert_eq!(shakers.lock().system.levels(), &expected_levels(&state), "_load_channel_groups_unlocked");
        assert!(event.wait(Duration::ZERO));
        event.clear();

        card("None");
        edit_gear(7.0);
        let before = shakers.lock().system.levels().clone();
        assert_eq!(shakers.lock().set_soundcard_with(&state, &list, opened), Ok(()));
        assert!(!shakers.lock().output_ready());
        assert_eq!(shakers.lock().system.levels(), &before, "no rebuild when deactivating");
        assert!(event.wait(Duration::ZERO));
        event.clear();

        for name in ["Gone", ""] {
            card(name);
            assert_eq!(
                shakers.lock().set_soundcard_with(&state, &list, opened),
                Err(SoundcardError::NotFound(name.to_owned()))
            );
            assert!(!shakers.lock().output_ready());
        }
        card("hw:CARD=X4,DEV=0");
        let failing = |_: &str, _: &ShakerSystem| -> Result<OpenOutput, String> { Err("device busy".into()) };
        assert_eq!(
            shakers.lock().set_soundcard_with(&state, &list, failing),
            Err(SoundcardError::Init("device busy".into()))
        );
        assert!(!shakers.lock().output_ready());
        assert_eq!(shakers.lock().system.levels(), &before, "no rebuild after a failure");
        assert!(!event.wait(Duration::ZERO), "no event after a failure");
    }
}
