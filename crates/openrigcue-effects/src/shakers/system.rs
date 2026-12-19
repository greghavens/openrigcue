//! The shaker system as the daemon drives it: settings, the effect engine and the mixer.

use std::sync::{Arc, Mutex, MutexGuard};

use openrigcue_model::Telemetry;

use super::effect_test::TestFrame;
use super::engine_sound::{EngineError, EngineVoice};
use super::layout::{Effect, PerGroup, Speaker};
use super::levels::{required_speaker_test_levels, GroupLevels};
use super::mixer::Mixer;
use super::profiles::SpeakerProfile;
use super::rig::{FrameContext, FrameStage, LiveFrame, RigStatus, ShakeInput, ShakeRig, Voice};
use super::samples::{SampleBank, SampleFolder, SampleKey};
use super::tuning::{DspError, ShakeboxConfig, ShakerTuning};

/// Settings that change the group levels.
#[derive(Debug, Clone)]
pub struct ShakerSettings {
    pub config: ShakeboxConfig,
    /// The speaker profile. `None` when `SHAKEBOX.profile` names no stored layout:
    /// the lookup fails and the layout in use stays, so [`ShakerSystem::update_settings`]
    /// keeps the current profile and [`ShakerSystem::new`] starts from [`SpeakerProfile::empty`].
    pub profile: Option<SpeakerProfile>,
    pub tuning: ShakerTuning,
    /// The traction-loss maximum of the active game profile.
    pub max_traction_loss: f64,
}

/// Game/UI state consulted every frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameState {
    /// An output device is open (a sound card is selected and initialised).
    pub output_ready: bool,
    /// A game listener is running, as the shared
    /// running-listener value holds it when the frame runs; the effect test's listener
    /// counts (the test stores it there, see [`ShakerSystem::test_frame`]).
    pub game_running: bool,
    /// The sidebar shaker switch is on.
    pub switch_on: bool,
}

#[derive(Default)]
struct SoundOperation {
    voice: Option<super::rig::Voice>,
    stop: bool,
    release_failed: bool,
    catch_errors: bool,
    release: Option<super::mixer::SoundHandle>,
    start: Option<(super::samples::SampleKey, super::rig::Plays, super::layout::Group)>,
    failure: Option<super::rig::Action>,
}

fn sound_error_message(operation: &SoundOperation, stage: &str, error: &EngineError) -> Option<String> {
    if !operation.catch_errors {
        return None;
    }
    let voice = operation.voice.expect("prepared operation");
    let labels = match voice {
        Voice::Impact => ("impact mixer ", "impact sound ", "impact sound "),
        Voice::Lateral => ("lat mixer ", "lat sound ", "lat sound "),
        Voice::TractionLoss => ("traction loss mixer ", "traction loss sound ", "traction loss sound "),
        Voice::Brake => ("brake mixer ", "brake sound ", "brake sound "),
        Voice::Accel => ("accel mixer ", "accel sound ", "accel sound "),
        Voice::WheelSlipLf => ("wheel_slip lf mixer ", "wheel_slip lf sound ", "wheel_slip lf sound "),
        Voice::WheelSlipRf => ("wheel_slip_rf_mixer ", "wheel_slip_rf_mixer sound", "wheel_slip_rf_mixer sound"),
        Voice::WheelSlipLr => ("wheel_slip_lr_mixer ", "wheel_slip_lr_sound ", "wheel_slip_lr_sound "),
        Voice::WheelSlipRr => ("wheel_slip_rr_mixer ", "wheel_slip_rr_mixer sound", "wheel_slip_rr_mixer sound"),
        Voice::SuspensionLf => ("suspension lf mixer ", "suspension lf sound ", "suspension lf sound "),
        Voice::SuspensionRf => ("suspension_rf_mixer ", "suspension_rf_mixer sound", "suspension_rf_mixer sound"),
        Voice::SuspensionLr => ("suspension_lr_mixer ", "suspension_lr_sound ", "suspension_lr_sound "),
        Voice::SuspensionRr => ("suspension_rr_mixer ", "suspension_rr_mixer sound", "suspension_rr_mixer sound"),
        Voice::RoadBump => ("road bump mixer ", "road bump sound ", "road bump sound "),
        _ => return None,
    };
    let (verb, label) = match stage {
        "release" => ("releasing", labels.0),
        "create" => ("creating", labels.1),
        _ => (if voice == Voice::RoadBump { "while playing" } else { "playing" }, labels.2),
    };
    let message = error.native_error().map_or_else(|| error.to_string(), |error| error.message);
    Some(format!("Error {verb} {label}{message}"))
}

fn log_sound_error(operation: &SoundOperation, stage: &str, error: EngineError) -> Result<(), EngineError> {
    if let Some(message) = sound_error_message(operation, stage, &error) {
        tracing::error!("{message}");
        Ok(())
    } else {
        Err(error)
    }
}

/// One in-flight call keeps input arguments and pending previous-value commits local.
pub struct FrameProgress {
    input: ShakeInput,
    native_lateral_velocity: Option<openrigcue_model::native_value::LegacyValue>,
    frame: LiveFrame,
    engine: Option<super::tuning::EngineType>,
    speakers_failed: bool,
    engine_command: Option<super::rig::EngineCommand>,
    engine_was_paused: bool,
    sound: SoundOperation,
}
impl FrameProgress {
    pub fn stages(&self) -> Vec<FrameStage> {
        FrameStage::for_status(self.frame.status)
            .into_iter()
            .flat_map(|stage| {
                if let Some(voice) = stage.sound_voice() {
                    vec![
                        FrameStage::SoundPrepare(voice),
                        FrameStage::SoundReleaseLookup,
                        FrameStage::SoundRelease,
                        FrameStage::SoundClear,
                        FrameStage::SoundCreate,
                        FrameStage::SoundLoops,
                        stage,
                    ]
                } else {
                    vec![stage]
                }
            })
            .collect()
    }
}

/// Effect engine plus mixer. The mixer is shared with the audio callback.
///
/// Settings and channel groups change separately: the groups (and so
/// the levels of every sample started afterwards) are only rebuilt by [`ShakerSystem::reload_levels`]:
///
/// | event | call |
/// |---|---|
/// | effect level slider or on/off switch | [`ShakerSystem::update_settings`], then [`ShakerSystem::reload_levels`] |
/// | channel volume slider | `update_settings`, then `reload_levels` |
/// | custom speaker matrix confirmed | [`ShakerSystem::edit_custom_matrix`] |
/// | sound card selected or output (re)opened | `reload_levels` |
/// | low-pass switch, cutoff, resonance/speed, engine fade range, engine type | `update_settings` only: the next frame's DSP block and engine block read them |
/// | speaker profile selected | `update_settings` only: the new matrix applies from the next rebuild |
/// | game/vehicle profile loaded (every effect and channel slider is set) | `update_settings`, then `reload_levels` when one of the effect levels, switches or channel volumes differs from what the slider showed, or on the first load |
/// | `max_telemetry_vars` changed | `update_settings` only |
pub struct ShakerSystem {
    /// Always holds a profile (`settings.profile` is `Some`).
    settings: ShakerSettings,
    levels: GroupLevels,
    rig: ShakeRig,
    mixer: Arc<Mutex<Mixer>>,
}

impl ShakerSystem {
    /// Constructor with an immediately computed initial build.
    pub fn new(mut settings: ShakerSettings, bank: SampleBank, sample_rate: u32) -> ShakerSystem {
        let profile = settings.profile.get_or_insert_with(SpeakerProfile::empty);
        let mut levels = GroupLevels::empty();
        let mixer = if levels.rebuild(profile, &settings.tuning, None).is_ok() {
            Mixer::new(sample_rate, bank, levels.clone())
        } else {
            Mixer::new_unbuilt(sample_rate, bank)
        };
        let mixer = Arc::new(Mutex::new(mixer));
        ShakerSystem { settings, levels, rig: ShakeRig::new(), mixer }
    }

    /// Daemon startup: there are no channel groups until a handler requests a rebuild.
    pub fn new_unbuilt(mut settings: ShakerSettings, bank: SampleBank, sample_rate: u32) -> ShakerSystem {
        settings.profile.get_or_insert_with(SpeakerProfile::empty);
        let levels = GroupLevels::empty();
        let mixer = Arc::new(Mutex::new(Mixer::new_unbuilt(sample_rate, bank)));
        ShakerSystem { settings, levels, rig: ShakeRig::new(), mixer }
    }

    /// The mixer, for the audio output to render from.
    pub fn mixer(&self) -> Arc<Mutex<Mixer>> {
        Arc::clone(&self.mixer)
    }

    /// Play `engine` as the engine vibration (default: the built-in engine sound;
    /// [`EngineVoice::from_srs`] gives the FMOD events of the user's SRS banks when available).
    pub fn set_engine(&mut self, engine: EngineVoice) {
        self.lock().set_engine(engine);
    }

    /// Release the prior core/Studio nodes before an output is disabled or replaced.
    /// Frame history and the selected sample bank belong to the app, so they survive.
    /// Release the old device's voices and graph while retaining effect trigger history.
    /// The output owner must be stopped before this call takes the mixer lock.
    pub fn close_output(&mut self, rate: u32) {
        self.lock().close_output(rate);
    }

    /// Recreate an imported Studio engine from its retained library and bank bytes.
    pub fn reopen_engine(&mut self) {
        self.lock().reopen_engine();
    }

    pub fn settings(&self) -> &ShakerSettings {
        &self.settings
    }

    /// The channel-group levels of the last rebuild.
    pub fn levels(&self) -> &GroupLevels {
        &self.levels
    }

    /// The speaker profile the system holds.
    pub fn profile(&self) -> &SpeakerProfile {
        self.settings.profile.as_ref().expect("the system always holds a profile")
    }

    /// Replace the settings without rebuilding the channel groups. Frames read the new tuning
    /// and config at once (the DSP block retunes the current groups' filters, so a held
    /// loop picks up a new cutoff); the group levels keep the profile, volumes and effect levels
    /// of the last [`ShakerSystem::reload_levels`]. A `None` profile keeps the
    /// current one (an unknown `SHAKEBOX.profile`).
    pub fn update_settings(&mut self, mut settings: ShakerSettings) {
        if settings.profile.is_none() {
            settings.profile = self.settings.profile.take();
        }
        self.settings = settings;
    }

    /// Rebuild the channel groups from the current settings;
    /// voices already playing keep the levels they started with (see [`Mixer::set_levels`]).
    pub fn reload_levels(&mut self) -> Result<(), DspError> {
        self.set_focus(None)
    }

    /// Apply a custom speaker matrix edit and rebuild the groups
    /// (see [`SpeakerProfile::edit_speaker_column`]).
    pub fn edit_custom_matrix(&mut self, speaker: Speaker, column: &PerGroup<f64>) -> Result<(), DspError> {
        if let Some(profile) = self.settings.profile.as_mut() {
            profile.edit_speaker_column(speaker, column);
        }
        self.reload_levels()
    }

    /// New group levels for voices started from now on.
    fn set_focus(&mut self, focus: Option<Effect>) -> Result<(), DspError> {
        let profile = self.settings.profile.as_ref().expect("the system always holds a profile");
        self.levels.rebuild(profile, &self.settings.tuning, focus)?;
        self.lock().set_levels(self.levels.clone());
        Ok(())
    }

    /// Publish the mix levels separately from the still-current group/DSP build.
    pub fn begin_level_rebuild(&mut self) {
        self.levels = GroupLevels::empty();
    }
    pub fn publish_level_group(&mut self, group: super::layout::Group, focus: Option<Effect>) -> Result<(), DspError> {
        self.levels.publish_group(
            self.settings.profile.as_ref().expect("system holds a profile"),
            &self.settings.tuning,
            focus,
            group,
        )
    }
    pub fn finish_level_rebuild(&mut self) {
        self.lock().set_levels(self.levels.clone());
    }

    fn lock(&self) -> MutexGuard<'_, Mixer> {
        self.mixer.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// One shaker frame from the shared telemetry. During an
    /// effect test `state.game_running` is whatever the running-listener value holds then: the test
    /// listener the test stored, or what the game-listener thread wrote over it since.
    /// A DSP or engine error ends the frame there and is
    /// returned (the shaker loop logs it and goes on with the next frame).
    pub fn frame(&mut self, telemetry: &Telemetry, state: FrameState) -> Result<(), EngineError> {
        self.run(&ShakeInput::from_telemetry(telemetry), state, telemetry.native_value("lateral_velocity"))
    }

    fn run(
        &mut self,
        input: &ShakeInput,
        state: FrameState,
        native_lateral_velocity: Option<&openrigcue_model::native_value::LegacyValue>,
    ) -> Result<(), EngineError> {
        let s = &self.settings;
        let ctx = FrameContext {
            status: RigStatus::evaluate(state.output_ready, state.game_running, state.switch_on),
            tuning: &s.tuning,
            config: &s.config,
            levels: &self.levels,
            max_traction_loss: s.max_traction_loss,
            native_lateral_velocity,
        };
        let status = ctx.status;
        let before = self.rig.clone();
        let actions = self.rig.frame(input, &ctx);
        let applied = self.lock().apply(&actions);
        match &applied {
            // DSP is the first active-frame block: no voice or memory update
            // follows its failed setter. The mixer keeps its accepted prefix.
            Err(EngineError::InvalidDspFloat { .. } | EngineError::DspParameter { .. }) => self.rig = before,
            Err(_) => self.rig.abort_frame(&before, status),
            Ok(()) => {}
        }
        applied
    }

    pub fn begin_live_frame(telemetry: &Telemetry, state: FrameState) -> FrameProgress {
        Self::begin_live_input(
            ShakeInput::from_telemetry(telemetry),
            state,
            telemetry.native_value("lateral_velocity").cloned(),
        )
    }

    pub fn begin_live_test(frame: &TestFrame, state: FrameState) -> FrameProgress {
        Self::begin_live_input(frame.input, state, None)
    }

    fn begin_live_input(
        input: ShakeInput,
        state: FrameState,
        native_lateral_velocity: Option<openrigcue_model::native_value::LegacyValue>,
    ) -> FrameProgress {
        FrameProgress {
            input,
            native_lateral_velocity,
            frame: LiveFrame::new(RigStatus::evaluate(state.output_ready, state.game_running, state.switch_on)),
            engine: None,
            speakers_failed: false,
            engine_command: None,
            engine_was_paused: false,
            sound: SoundOperation::default(),
        }
    }

    /// Advance one operation after refreshing the caller's current settings.
    pub fn advance_live_frame(&mut self, progress: &mut FrameProgress, stage: FrameStage) -> Result<(), EngineError> {
        let settings = &self.settings;
        let ctx = FrameContext {
            status: progress.frame.status,
            tuning: &settings.tuning,
            config: &settings.config,
            levels: &self.levels,
            max_traction_loss: settings.max_traction_loss,
            native_lateral_velocity: progress.native_lateral_velocity.as_ref(),
        };
        match stage {
            FrameStage::SoundPrepare(voice) => {
                let final_stage = FrameStage::sound_stage(voice, progress.frame.status == RigStatus::Idle);
                let actions = self.rig.prepare_live_actions(&progress.input, &ctx, &mut progress.frame, final_stage);
                let mut operation = SoundOperation {
                    voice: Some(voice),
                    catch_errors: progress.frame.status == RigStatus::Active,
                    ..SoundOperation::default()
                };
                for action in actions {
                    match action {
                        super::rig::Action::Stop(_) => operation.stop = true,
                        super::rig::Action::Start { sample, plays, group, .. } => {
                            operation.start = Some((sample, plays, group))
                        }
                        action => operation.failure = Some(action),
                    }
                }
                progress.sound = operation;
                return Ok(());
            }
            FrameStage::SoundReleaseLookup => {
                if progress.sound.stop {
                    progress.sound.release = self.lock().native_slot(progress.sound.voice.unwrap());
                }
                return Ok(());
            }
            FrameStage::SoundRelease => {
                if progress.sound.stop {
                    let result = match &progress.sound.release {
                        Some(sound) => self.lock().native_release(sound),
                        None => Err(EngineError::SoundOperation {
                            error: DspError {
                                class: "AttributeError",
                                message: "'NoneType' object has no attribute 'release'".into(),
                            },
                        }),
                    };
                    if let Err(error) = result {
                        log_sound_error(&progress.sound, "release", error)?;
                        progress.sound.release_failed = true;
                    }
                }
                return Ok(());
            }
            FrameStage::SoundClear => {
                if progress.sound.stop && !progress.sound.release_failed {
                    let voice = progress.sound.voice.unwrap();
                    self.lock().native_clear(voice);
                    self.rig.set_held(voice, false);
                }
                return Ok(());
            }
            FrameStage::SoundCreate => {
                if let Some((key, plays, _)) = progress.sound.start {
                    let voice = progress.sound.voice.unwrap();
                    self.lock().native_create(voice, key, plays != super::rig::Plays::Once);
                    self.rig.set_held(voice, true);
                }
                return Ok(());
            }
            FrameStage::SoundLoops => {
                if let Some((_, plays, _)) = progress.sound.start {
                    if FrameStage::explicit_loop_count(progress.sound.voice.unwrap(), plays) {
                        if let Err(error) = self.lock().native_set_loops(progress.sound.voice.unwrap(), plays) {
                            log_sound_error(&progress.sound, "create", error)?;
                        }
                    }
                }
                return Ok(());
            }
            FrameStage::EngineBegin => {
                let command = super::rig::engine_command(&progress.input, &ctx);
                let selector = super::engine_sound::engine_selector(&command)?;
                self.lock().engine_mut().pause_instance_live(selector.other_instance())?;
                progress.engine_command = Some(command);
                return Ok(());
            }
            FrameStage::EngineSelect => {
                progress.engine = Some(
                    super::engine_sound::engine_selector(
                        progress.engine_command.as_ref().expect("begin precedes select"),
                    )?
                    .instance()?,
                );
                return Ok(());
            }
            FrameStage::EngineCheckPaused => {
                progress.engine_was_paused =
                    self.lock().engine_mut().paused_live(progress.engine.expect("select precedes paused"))?;
                return Ok(());
            }
            FrameStage::EngineResume => {
                if progress.engine_was_paused {
                    self.lock().engine_mut().resume_live(progress.engine.expect("select precedes resume"))?;
                }
                return Ok(());
            }
            FrameStage::EngineRpm => {
                return self.lock().engine_mut().rpm_live(
                    progress.engine.expect("select precedes rpm"),
                    progress.engine_command.as_ref().expect("begin precedes rpm").rpm,
                );
            }
            FrameStage::EngineLoad => {
                return self.lock().engine_mut().load_live(
                    progress.engine.expect("select precedes load"),
                    progress.engine_command.as_ref().expect("begin precedes load").load,
                );
            }
            FrameStage::EngineSpeaker(slot) => {
                if !progress.speakers_failed {
                    let command = super::rig::engine_command(&progress.input, &ctx);
                    let value = super::engine_sound::engine_levels(&command)
                        .map(|value| value.map(|levels| levels[slot]))
                        .map_err(Clone::clone);
                    progress.speakers_failed = !self.lock().engine_mut().speaker_live(
                        progress.engine.expect("begin stage precedes speakers"),
                        slot,
                        value,
                    )?;
                }
                return Ok(());
            }
            FrameStage::EnginePitch => {
                let pitch = super::engine_sound::engine_pitch(&super::rig::engine_command(&progress.input, &ctx))?;
                return self
                    .lock()
                    .engine_mut()
                    .pitch_live(progress.engine.expect("begin stage precedes pitch"), pitch);
            }
            _ => {}
        }
        if stage.sound_voice().is_some() {
            if let Some((_, _, group)) = progress.sound.start {
                if let Err(error) = self.lock().native_play(progress.sound.voice.unwrap(), group) {
                    log_sound_error(&progress.sound, "play", error)?;
                }
            }
            if let Some(action) = progress.sound.failure.take() {
                self.lock().apply(&[action])?;
            }
            return Ok(());
        }
        let actions = self.rig.advance_live_frame(&progress.input, &ctx, &mut progress.frame, stage);
        self.lock().apply(&actions)
    }

    /// Begin the effect test for `effect`: voices started during the test play
    /// other effects at level zero; loops already playing keep sounding.
    /// Feed [`super::effect_test::effect_test_frames`] through [`ShakerSystem::test_frame`]
    /// [`super::effect_test::TEST_FRAME_GAP`] apart, then call [`ShakerSystem::end_effect_test`].
    /// Telemetry frames may keep arriving through [`ShakerSystem::frame`] meanwhile.
    pub fn begin_effect_test(&mut self, effect: Effect) -> Result<(), DspError> {
        self.set_focus(Some(effect))
    }

    /// One frame of the effect test (a rig frame with canned telemetry). The test
    /// stores the test listener as the shared running-listener value right before
    /// frames 1-12 ([`TestFrame::forced_active`]) and the real one back after the 12th
    /// ([`TestFrame::forced_after`]); the caller does those stores and passes the listener the
    /// shared state holds as `state.game_running`. A DSP or engine error is returned
    /// (it ends the test, see [`ShakerSystem::frame`]).
    pub fn test_frame(&mut self, frame: &TestFrame, state: FrameState) -> Result<(), EngineError> {
        self.run(&frame.input, state, None)
    }

    /// Restore the normal group levels after the effect test (a rebuild after the
    /// 13th frame). Loops started during the test keep their test levels until they restart.
    pub fn end_effect_test(&mut self) -> Result<(), DspError> {
        self.reload_levels()
    }

    /// Play transmission/1 once on one speaker at `volume / 20` (the speaker test).
    pub fn test_speaker(&mut self, speaker: Speaker) -> Result<(), DspError> {
        let levels = required_speaker_test_levels(&self.settings.tuning, speaker)?;
        self.lock().play_direct(Voice::SpeakerTest, SampleKey::new(SampleFolder::Transmission, 1), levels);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shakers::effect_test::effect_test_frames;

    use crate::shakers::mixer::CHANNELS;

    fn settings() -> ShakerSettings {
        ShakerSettings {
            config: ShakeboxConfig::default(),
            profile: Some(SpeakerProfile::built_in("6 Speakers - 5.1").unwrap()),
            tuning: ShakerTuning::default(),
            max_traction_loss: 2.0,
        }
    }

    const ON: FrameState = FrameState { output_ready: true, game_running: true, switch_on: true };

    #[test]
    fn telemetry_frame_reaches_mixer() {
        let mut sys = ShakerSystem::new(settings(), SampleBank::synthesized(), 48_000);
        let mut t = Telemetry::off();
        t.harmonized_gear = 1.0;
        t.wheel_slip_lf = 12.0;
        t.rpm = 3000.0;
        t.max_rpm = 8000.0;
        sys.frame(&t, ON).unwrap();
        let mixer = sys.mixer();
        let m = mixer.lock().unwrap();
        assert!(m.is_playing(Voice::WheelSlipLf));
        assert!(m.is_playing(Voice::Transmission));
        assert!(m.engine_playing());
    }

    #[test]
    fn idle_stops_everything() {
        let mut sys = ShakerSystem::new(settings(), SampleBank::synthesized(), 48_000);
        let mut t = Telemetry::off();
        t.wheel_slip_lf = 12.0;
        sys.frame(&t, ON).unwrap();
        sys.frame(&t, FrameState { game_running: false, ..ON }).unwrap();
        let mixer = sys.mixer();
        let m = mixer.lock().unwrap();
        assert!(!m.is_playing(Voice::WheelSlipLf));
        assert!(!m.engine_playing());
    }

    #[test]
    fn effect_test_focuses_levels_and_restores() {
        let mut sys = ShakerSystem::new(settings(), SampleBank::synthesized(), 48_000);
        sys.begin_effect_test(Effect::WheelSlip).unwrap();
        for f in effect_test_frames() {
            sys.test_frame(&f, FrameState { game_running: false, ..ON }).unwrap();
        }
        // Last frame runs with no game: everything stopped again.
        assert!(!sys.mixer().lock().unwrap().is_playing(Voice::WheelSlipLf));
        sys.end_effect_test().unwrap();
        sys.test_speaker(Speaker::Center).unwrap();
        let mixer = sys.mixer();
        let mut m = mixer.lock().unwrap();
        let mut buf = vec![0.0; 200 * CHANNELS];
        m.render(&mut buf);
        assert!(buf.chunks(6).any(|f| f[2] != 0.0));
        assert!(buf.chunks(6).all(|f| f[0] == 0.0));
    }

    #[test]
    fn on_confirm_adv_shakers_rebuilds_groups() {
        let mut sys = ShakerSystem::new(settings(), SampleBank::synthesized(), 48_000);
        let rr = Speaker::RearRight;
        let mut column: PerGroup<f64> = [0.0; crate::shakers::layout::GROUP_COUNT];
        column[crate::shakers::Group::BrakeLf.index()] = 4.0;
        column[crate::shakers::Group::BrakeRf.index()] = 15.0;
        sys.edit_custom_matrix(rr, &column).unwrap();
        // brake = max(4, 15) = 15 -> 15/10 * 1.0 * 1.0.
        assert_eq!(sys.levels.of(crate::shakers::Group::Brake)[rr.index()], 1.5);
        assert_eq!(sys.profile().level(crate::shakers::Group::Brake, rr), 15.0);
    }
}
