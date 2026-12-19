//! The engine vibration through FMOD Studio: the events
//! `event:/Vehicles/Car Engine 1` ('O', "Original") and `Car Engine 2` ('E', "Enhanced") of the
//! user's own `Master Bank.bank`, `Master Bank.strings.bank` and `Vehicles.bank`, played by the
//! user's own FMOD Engine 2.02 libraries, loaded at run time. OpenRigCue ships neither.
//!
//! [`FmodEngine`] drives the events; the parameters themselves (`rpm`
//! 0..10000, `load`, the six per-speaker levels after the engine fade, `pitch`) are computed by
//! [`super::rig`] as [`EngineCommand`]. FMOD mixes the events' 5.1 output without a device and
//! OpenRigCue's mixer adds it to its six speaker buses, so the device output and channel
//! placement stay those of [`super::mixer`]. When the libraries or the banks are missing the
//! caller keeps the built-in engine ([`super::engine_sound::EngineSound`]).

mod ffi;

use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

pub use ffi::FmodLibrary;
use ffi::{InstanceId, Studio};

use super::engine_sound::{
    engine_levels, engine_pitch, engine_selector, engine_stdout, report_speaker_error, EngineError, EngineOutput,
};
use super::layout::PerSpeaker;
use super::rig::EngineCommand;
use super::samples::{SampleError, Source};
use super::tuning::EngineType;

#[derive(Debug, Error)]
pub enum FmodError {
    #[error("FMOD library not loaded: {0}")]
    Library(String),
    #[error("{call} failed with FMOD error {code}")]
    Call { call: &'static str, code: i32 },
    #[error("sample rate {0} is out of range")]
    Rate(u32),
    #[error("bank of {0} bytes is too large")]
    BankTooLarge(usize),
    #[error("engine bank {name}: {source}")]
    Bank { name: &'static str, source: SampleError },
}

impl FmodError {
    pub(super) fn native_error(&self) -> Option<super::tuning::DspError> {
        match self {
            Self::Call { code, .. } if (0..82).contains(code) => Some(super::tuning::DspError {
                class: "pyfmodex.exceptions.FmodError",
                message: caught_fmod_message(self),
            }),
            _ => None,
        }
    }
}

/// The bank files, in the order they are loaded (they live in `sounds/engine`).
pub const BANK_FILES: [&str; 3] = ["Master Bank.bank", "Master Bank.strings.bank", "Vehicles.bank"];
/// The event paths of the 'O' and 'E' engine instances.
pub const ENGINE_EVENTS: [&CStr; 2] = [c"event:/Vehicles/Car Engine 1", c"event:/Vehicles/Car Engine 2"];
/// The level parameters, in the order they are set (speakers FL, FR, C, LFE, RL, RR).
const SPEAKER_PARAMETERS: [&CStr; 6] = [c"fl", c"fr", c"ce", c"sub", c"sl", c"sr"];
/// Frames FMOD mixes per update (about 5 ms at 48 kHz).
const BLOCK_FRAMES: u32 = 256;

/// The FMOD result codes 0..81 by name; an error's text is the name with `_` replaced by a space.
/// Unknown result codes keep the numeric diagnostic.
pub(super) fn caught_fmod_message(error: &FmodError) -> String {
    const NAMES: [&str; 82] = [
        "OK",
        "BADCOMMAND",
        "CHANNEL_ALLOC",
        "CHANNEL_STOLEN",
        "DMA",
        "DSP_CONNECTION",
        "DSP_DONTPROCESS",
        "DSP_FORMAT",
        "DSP_INUSE",
        "DSP_NOTFOUND",
        "DSP_RESERVED",
        "DSP_SILENCE",
        "DSP_TYPE",
        "FILE_BAD",
        "FILE_COULDNOTSEEK",
        "FILE_DISKEJECTED",
        "FILE_EOF",
        "FILE_ENDOFDATA",
        "FILE_NOTFOUND",
        "FORMAT",
        "HEADER_MISMATCH",
        "HTTP",
        "HTTP_ACCESS",
        "HTTP_PROXY_AUTH",
        "HTTP_SERVER_ERROR",
        "HTTP_TIMEOUT",
        "INITIALIZATION",
        "INITIALIZED",
        "INTERNAL",
        "INVALID_FLOAT",
        "INVALID_HANDLE",
        "INVALID_PARAM",
        "INVALID_POSITION",
        "INVALID_SPEAKER",
        "INVALID_SYNCPOINT",
        "INVALID_THREAD",
        "INVALID_VECTOR",
        "MAXAUDIBLE",
        "MEMORY",
        "MEMORY_CANTPOINT",
        "NEEDS3D",
        "NEEDSHARDWARE",
        "NET_CONNECT",
        "NET_SOCKET_ERROR",
        "NET_URL",
        "NET_WOULD_BLOCK",
        "NOTREADY",
        "OUTPUT_ALLOCATED",
        "OUTPUT_CREATEBUFFER",
        "OUTPUT_DRIVERCALL",
        "OUTPUT_FORMAT",
        "OUTPUT_INIT",
        "OUTPUT_NODRIVERS",
        "PLUGIN",
        "PLUGIN_MISSING",
        "PLUGIN_RESOURCE",
        "PLUGIN_VERSION",
        "RECORD",
        "REVERB_CHANNELGROUP",
        "REVERB_INSTANCE",
        "SUBSOUNDS",
        "SUBSOUND_ALLOCATED",
        "SUBSOUND_CANTMOVE",
        "TAGNOTFOUND",
        "TOOMANYCHANNELS",
        "TRUNCATED",
        "UNIMPLEMENTED",
        "UNINITIALIZED",
        "UNSUPPORTED",
        "VERSION",
        "EVENT_ALREADY_LOADED",
        "EVENT_LIVEUPDATE_BUSY",
        "EVENT_LIVEUPDATE_MISMATCH",
        "EVENT_LIVEUPDATE_TIMEOUT",
        "EVENT_NOTFOUND",
        "STUDIO_UNINITIALIZED",
        "STUDIO_NOT_LOADED",
        "INVALID_STRING",
        "ALREADY_LOCKED",
        "NOT_LOCKED",
        "RECORD_DISCONNECTED",
        "TOOMANYSAMPLES",
    ];
    if let FmodError::Call { code, .. } = error {
        if let Some(name) = usize::try_from(*code).ok().and_then(|code| NAMES.get(code)) {
            return name.replace('_', " ");
        }
    }
    error.to_string()
}

/// The contents of the user's three SRS engine banks.
#[derive(Debug, Clone)]
pub struct EngineBanks {
    files: [Vec<u8>; 3],
}

impl EngineBanks {
    /// Read the banks from an SRS install directory (holding `sounds/engine/`), its `sounds`
    /// directory, or the SRS installer, like [`super::samples::SampleBank::import`].
    pub fn read(srs: &Path) -> Result<EngineBanks, FmodError> {
        let source = Source::open(srs).map_err(|source| FmodError::Bank { name: BANK_FILES[0], source })?;
        let read =
            |name: &'static str| source.read_file(&["engine", name]).map_err(|source| FmodError::Bank { name, source });
        Ok(EngineBanks { files: [read(BANK_FILES[0])?, read(BANK_FILES[1])?, read(BANK_FILES[2])?] })
    }

    #[cfg(test)]
    fn from_files(files: [Vec<u8>; 3]) -> EngineBanks {
        EngineBanks { files }
    }
}

/// Where the FMOD libraries are looked for, in order; the dynamic linker's own search path
/// comes last ([`FmodEngine::from_srs`]):
/// `$OPENRIGCUE_FMOD_DIR`, `$APPDIR/usr/lib/openrigcue/fmod` (inside the AppImage),
/// `<executable dir>/../lib/openrigcue/fmod`, `$XDG_DATA_HOME/openrigcue/fmod`
/// (default `~/.local/share/openrigcue/fmod`).
pub fn library_dirs() -> Vec<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let mut dirs = Vec::new();
    dirs.extend(env("OPENRIGCUE_FMOD_DIR"));
    dirs.extend(env("APPDIR").map(|d| d.join("usr/lib/openrigcue/fmod")));
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(exe_dir.join("../lib/openrigcue/fmod"));
    }
    let data = env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")));
    dirs.extend(data.map(|d| d.join("openrigcue/fmod")));
    dirs
}

/// Load the FMOD libraries from the first of `dirs` that has them, else from the system path.
pub fn load_library(dirs: &[PathBuf]) -> Result<Arc<FmodLibrary>, FmodError> {
    let mut errors = Vec::new();
    for dir in dirs.iter().filter(|d| d.is_dir()) {
        match FmodLibrary::load(Some(dir)) {
            Ok(lib) => return Ok(lib),
            Err(e) => errors.push(e.to_string()),
        }
    }
    FmodLibrary::load(None).map_err(|e| {
        errors.push(e.to_string());
        FmodError::Library(errors.join("; "))
    })
}

/// The two engine instances of one FMOD Studio system.
pub struct FmodEngine {
    lib: Arc<FmodLibrary>,
    banks: Arc<EngineBanks>,
    rate: u32,
    studio: Studio,
    /// The 'O' and 'E' engine instances.
    instances: [InstanceId; 2],
    /// Last paused state set per instance.
    paused: [bool; 2],
    /// Commands buffered in Studio since the last successful Studio update. They are
    /// submitted only at a frame's update, so the
    /// mixing path must not run them earlier.
    unsubmitted: bool,
    /// A failing Studio update of the mixing path is logged as a warning once, then at
    /// debug level.
    warned: bool,
}

impl std::fmt::Debug for FmodEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FmodEngine").field("rate", &self.rate).field("paused", &self.paused).finish_non_exhaustive()
    }
}

fn index(engine_type: EngineType) -> usize {
    match engine_type {
        EngineType::Original => 0,
        EngineType::Enhanced => 1,
    }
}

pub(super) struct FmodSource {
    lib: Arc<FmodLibrary>,
    banks: Arc<EngineBanks>,
}
impl FmodSource {
    pub(super) fn open(&self, rate: u32) -> Result<FmodEngine, FmodError> {
        FmodEngine::open(Arc::clone(&self.lib), Arc::clone(&self.banks), rate)
    }
}

impl FmodEngine {
    pub(super) fn source(&self) -> FmodSource {
        FmodSource { lib: Arc::clone(&self.lib), banks: Arc::clone(&self.banks) }
    }

    /// Libraries from [`library_dirs`] and banks from the user's SRS installation or installer `srs`.
    pub fn from_srs(srs: &Path, rate: u32) -> Result<FmodEngine, FmodError> {
        let banks = Arc::new(EngineBanks::read(srs)?);
        let lib = load_library(&library_dirs())?;
        FmodEngine::open(lib, banks, rate)
    }

    /// Set-up: a Studio system, the three banks,
    /// an instance created and started for 'O' and 'E', then both un-paused
    /// and a Studio update.
    pub fn open(lib: Arc<FmodLibrary>, banks: Arc<EngineBanks>, rate: u32) -> Result<FmodEngine, FmodError> {
        let mut studio = Studio::create(Arc::clone(&lib), rate, BLOCK_FRAMES)?;
        for data in &banks.files {
            studio.load_bank(data)?;
        }
        let original = studio.event_instance(ENGINE_EVENTS[0])?;
        let enhanced = studio.event_instance(ENGINE_EVENTS[1])?;
        studio.start(original)?;
        studio.start(enhanced)?;
        studio.set_paused(original, false)?;
        studio.set_paused(enhanced, false)?;
        studio.update()?;
        Ok(FmodEngine {
            lib,
            banks,
            rate,
            studio,
            instances: [original, enhanced],
            paused: [false, false],
            unsubmitted: false,
            warned: false,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Mix at `rate` from now on. FMOD's software format is fixed at initialisation, so the
    /// system is built again.
    pub fn set_sample_rate(&mut self, rate: u32) -> Result<(), FmodError> {
        if rate == self.rate {
            return Ok(());
        }
        *self = FmodEngine::open(Arc::clone(&self.lib), Arc::clone(&self.banks), rate)?;
        Ok(())
    }

    fn report(&mut self, result: Result<(), FmodError>) {
        if let Err(error) = result {
            if self.warned {
                tracing::debug!(%error, "FMOD engine call failed");
            } else {
                self.warned = true;
                tracing::warn!(%error, "FMOD engine call failed");
            }
        }
    }

    fn set_paused(&mut self, i: usize, paused: bool) -> Result<(), FmodError> {
        self.studio.set_paused(self.instances[i], paused)?;
        self.unsubmitted = true;
        self.paused[i] = paused;
        Ok(())
    }

    fn set_parameter(&mut self, selected: EngineType, name: &CStr, value: f64) -> Result<(), FmodError> {
        self.studio.set_parameter(self.instances[index(selected)], name, value as f32)?;
        self.unsubmitted = true;
        Ok(())
    }

    /// The engine block of a frame: pause the other type's
    /// instance, un-pause the selected one if it is paused, then set `rpm`, `load`, the six
    /// levels and `pitch`, in that order. Lookup, fade and setter errors of the speaker levels
    /// are handled: the accepted prefix is kept, the diagnostic printed, and pitch still follows.
    /// The block's Studio update is [`Self::submit`].
    /// Other errors end the block; a type other than 'O'/'E' pauses 'O'
    /// and fails with a key error.
    pub fn command(&mut self, c: &EngineCommand) -> Result<(), EngineError> {
        self.command_with_output(c, &mut engine_stdout)
    }

    pub(super) fn command_with_output(
        &mut self,
        c: &EngineCommand,
        output: &mut EngineOutput<'_>,
    ) -> Result<(), EngineError> {
        let selected = self.begin_live(c)?;
        match engine_levels(c) {
            Ok(Some(levels)) => {
                for (slot, value) in levels.into_iter().enumerate() {
                    if let Err(error) = self.speaker_live(selected, slot, value) {
                        report_speaker_error(&caught_fmod_message(&error), output)?;
                        break;
                    }
                }
            }
            Ok(None) => {}
            Err(error) => report_speaker_error(&error.message, output)?,
        }
        self.pitch_live(selected, engine_pitch(c)?)?;
        Ok(())
    }

    pub(super) fn begin_live(&mut self, c: &EngineCommand) -> Result<EngineType, EngineError> {
        let selector = engine_selector(c)?;
        self.pause_instance_live(selector.other_instance())?;
        let selected = selector.instance()?;
        if self.paused_live(selected)? {
            self.resume_live(selected)?;
        }
        self.rpm_live(selected, c.rpm)?;
        self.load_live(selected, c.load)?;
        Ok(selected)
    }

    pub(super) fn pause_instance_live(&mut self, selected: EngineType) -> Result<(), FmodError> {
        self.set_paused(index(selected), true)
    }
    pub(super) fn paused_live(&mut self, selected: EngineType) -> Result<bool, FmodError> {
        self.studio.paused(self.instances[index(selected)])
    }
    pub(super) fn resume_live(&mut self, selected: EngineType) -> Result<(), FmodError> {
        self.set_paused(index(selected), false)
    }
    pub(super) fn rpm_live(&mut self, selected: EngineType, value: f64) -> Result<(), FmodError> {
        self.set_parameter(selected, c"rpm", value)
    }
    pub(super) fn load_live(&mut self, selected: EngineType, value: f64) -> Result<(), FmodError> {
        self.set_parameter(selected, c"load", value)
    }

    pub(super) fn speaker_live(&mut self, selected: EngineType, slot: usize, value: f64) -> Result<(), FmodError> {
        self.set_parameter(selected, SPEAKER_PARAMETERS[slot], value)
    }

    pub(super) fn pitch_live(&mut self, selected: EngineType, value: f64) -> Result<(), FmodError> {
        self.set_parameter(selected, c"pitch", value)
    }

    /// The inactive branch of a frame: both instances paused; the
    /// first failing call is an error. Its Studio update is [`Self::submit`].
    pub fn pause(&mut self) -> Result<(), EngineError> {
        self.set_paused(0, true)?;
        self.set_paused(1, true)?;
        Ok(())
    }

    /// The Studio update of a frame (after the engine block, or
    /// after the inactive branch's pauses): the frame's buffered commands reach the events
    /// together. A failing update is an error here, before the frame's previous-value assignments,
    /// and leaves the commands buffered for the next update, as the Studio buffer does.
    ///
    /// With the synchronous non-real-time system this update also mixes one block; the
    /// capture keeps it in order for [`Self::render_into`], so no frame is lost or repeated.
    pub fn submit(&mut self) -> Result<(), FmodError> {
        self.studio.update()?;
        self.unsubmitted = false;
        Ok(())
    }

    /// Whether commands wait for the next [`Self::submit`].
    pub fn has_unsubmitted(&self) -> bool {
        self.unsubmitted
    }

    /// Whether an instance is un-paused.
    pub fn is_playing(&self) -> bool {
        self.paused.contains(&false)
    }

    /// Add the next frame of FMOD's 5.1 mix to `frame`. When the captured block is used up the
    /// next block is mixed: by a Studio update when every buffered command has been
    /// submitted (Studio's own processing, nothing new to run), and by the core system alone
    /// while a frame's commands wait for their submission, so that rendering
    /// goes on between two updates and never hears an unsubmitted command.
    pub fn render_into(&mut self, frame: &mut PerSpeaker) {
        let next = match self.studio.pop_frame() {
            Some(f) => Some(f),
            None => {
                let result = if self.unsubmitted { self.studio.mix_core_block() } else { self.studio.update() };
                let ok = result.is_ok();
                self.report(result);
                if ok {
                    self.studio.pop_frame()
                } else {
                    None
                }
            }
        };
        if let Some(mixed) = next {
            for (out, v) in frame.iter_mut().zip(mixed) {
                *out += f64::from(v);
            }
        }
    }

    /// Frames FMOD mixes per update.
    pub fn block_frames(&self) -> usize {
        self.studio.block()
    }
}

#[cfg(test)]
mod tests {
    use super::ffi::fake;
    use super::*;

    fn banks() -> Arc<EngineBanks> {
        Arc::new(EngineBanks::from_files([vec![1; 10], vec![2; 20], vec![3; 30]]))
    }

    fn engine() -> FmodEngine {
        let lib = fake::library();
        FmodEngine::open(lib, banks(), 48_000).unwrap()
    }

    fn cmd(engine_type: EngineType, rpm: f64, levels: Option<PerSpeaker>, pitch: f64) -> EngineCommand {
        EngineCommand {
            engine_type: Some(engine_type),
            native_engine_selector: None,
            native_parameters: None,
            rpm,
            load: 1.0,
            speaker_levels: levels,
            pitch,
        }
    }

    /// A frame's engine action through the mixer: the FMOD mix lands on the six buses
    /// unscaled (the event applies the per-speaker levels itself).
    #[test]
    fn mixer_plays_the_fmod_engine() {
        use crate::shakers::engine_sound::EngineVoice;
        use crate::shakers::levels::GroupLevels;
        use crate::shakers::mixer::Mixer;
        use crate::shakers::rig::Action;
        use crate::shakers::{SampleBank, ShakerTuning, SpeakerProfile};

        let profile = SpeakerProfile::built_in("6 Speakers - 5.1").unwrap();
        let levels = GroupLevels::compute(&profile, &ShakerTuning::default(), None);
        let mut m = Mixer::new(48_000, SampleBank::synthesized(), levels);
        m.set_engine(EngineVoice::Fmod(Box::new(engine())));
        assert!(m.engine().is_fmod());
        m.apply(&[
            Action::Engine(cmd(EngineType::Original, 3000.0, Some([0.5, 0.25, 0.0, 1.0, 0.0, 0.0]), 35.0)),
            Action::EngineUpdate,
        ])
        .unwrap();
        let mut out = vec![0.0f32; 6 * 600];
        m.render(&mut out);
        let block = BLOCK_FRAMES as usize;
        assert!(out[..6 * block].iter().all(|&v| v == 0.0));
        for f in out[6 * block..].chunks(6) {
            assert_eq!(f, [0.5, 0.25, 0.0, 1.0, 0.0, 0.0]);
        }
        m.apply(&[Action::PauseEngines]).unwrap();
        assert!(!m.engine_playing());
    }

    #[test]
    fn missing_event_fails_open() {
        let lib = fake::library();
        fake::with(|s| s.fail = Some("FMOD_Studio_System_GetEvent"));
        assert!(matches!(
            FmodEngine::open(lib, banks(), 48_000),
            Err(FmodError::Call { call: "FMOD_Studio_System_GetEvent", .. })
        ));
    }
}
