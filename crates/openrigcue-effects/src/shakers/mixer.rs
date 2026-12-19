//! Software 5.1 mixer: plays the rig's actions
//! (sample voices routed through per-group speaker levels and optional low-pass, plus the
//! engine voice), producing interleaved frames for an output device.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::channel_map::{OutputMatrix, SPEAKER_ORDER};
use super::engine_sound::{EngineError, EngineVoice};

fn native_sound_error(class: &'static str, message: &str) -> EngineError {
    EngineError::SoundOperation { error: DspError { class, message: message.into() } }
}
fn invalid_sound() -> EngineError {
    native_sound_error("pyfmodex.exceptions.FmodError", "INVALID HANDLE")
}
use super::layout::{Group, PerGroup, PerSpeaker, Speaker, GROUP_COUNT};
use super::levels::GroupLevels;
use super::native_mono::Mono;
use super::rig::{Action, DspUpdate, FilterSettings, LowPass, Plays, Voice};
use super::samples::{Sample, SampleBank, SampleKey, SampleOrigin};
use super::tuning::{DspError, NativeDspSettings};

#[path = "multiband.rs"]
mod multiband;
use multiband::Multiband;

/// Speaker buses, in [`Speaker::ALL`] order (the WAVE order FL, FR, C, LFE, RL, RR).
/// [`Mixer::render_layout`] places them on a device's own channel order.
pub const CHANNELS: usize = 6;

/// Identifies one [`GroupBuild`].
type BuildId = u64;

/// Where a voice's signal goes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Route {
    /// Through `group` of the build that was current when the voice started.
    Group { build: BuildId, group: Group },
    /// Fixed speaker levels, bypassing the groups (the speaker test).
    Direct(PerSpeaker),
}

/// Connections to the core system's master group, in creation order.
#[derive(Clone, Copy)]
enum MasterInput {
    Build(BuildId),
    Direct { voice: Voice, frame: Option<[f32; CHANNELS]> },
}

pub(super) type SoundHandle = Arc<NativeSound>;
/// A source Sound can outlive the global that first held it. Active channels
/// and in-flight release receivers retain it independently.
pub(super) struct NativeSound {
    id: u64,
    sample: Arc<Sample>,
    origin: SampleOrigin,
    format: Option<super::native_mono::Format>,
    loop_frames: Option<usize>,
    loop_start: usize,
    plays: std::sync::Mutex<Plays>,
    released: AtomicBool,
    generation: u64,
}

struct Playing {
    sample: Arc<Sample>,
    /// Retained with the sample when the bank changes during playback.
    origin: SampleOrigin,
    /// Resampler phase: source frames in the high word, fraction in the low word.
    position: u64,
    /// Source frames per output frame, in the same 32.32 format.
    step: u64,
    /// Passes left after the current one; `None` = loop forever.
    repeats: Option<u32>,
    route: Route,
    interpolation: Interpolation,
    mono: Option<Mono>,
    /// Same chunk/end planner as mono; channel math is separate.
    native_position: Option<Mono>,
}

#[derive(Clone, Copy)]
enum Interpolation {
    Weighted,
    Delta,
    FusedDelta,
}

impl Interpolation {
    fn for_channels(channels: u16) -> Self {
        // The linear resampler has specialized even-channel kernels.
        // The SSE3 form subtracts then scales; the AVX2/512 form
        // fuses the last multiply/add. Other layouts use the generic kernel.
        if matches!(channels, 2 | 4 | 6 | 8) {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            {
                return Self::for_cpu(
                    std::is_x86_feature_detected!("sse3"),
                    std::is_x86_feature_detected!("avx2"),
                    std::is_x86_feature_detected!("avx512f"),
                    std::is_x86_feature_detected!("fma"),
                );
            }
        }
        Self::Weighted
    }

    fn for_cpu(sse3: bool, avx2: bool, avx512: bool, fma: bool) -> Self {
        if (avx512 || avx2) && fma {
            Self::FusedDelta
        } else if sse3 {
            Self::Delta
        } else {
            Self::Weighted
        }
    }

    fn fraction(self, phase: u32) -> f32 {
        match self {
            Self::Weighted => phase as f32 * (1.0_f32 / PHASE_ONE as f32),
            // Both specialized kernels discard bit0 before float conversion.
            Self::Delta | Self::FusedDelta => (phase >> 1) as f32 * f32::from_bits(0x3000_0000),
        }
    }

    fn sample(self, a: f32, b: f32, fraction: f32) -> f32 {
        match self {
            Self::Weighted => b * fraction + a * (1.0 - fraction),
            Self::Delta => a + (b - a) * fraction,
            Self::FusedDelta => (b - a).mul_add(fraction, a),
        }
    }
}

const PHASE_ONE: u64 = 1 << 32;

/// The phase increment: the frequency/output-rate division is rounded to float32
/// before scaling by 2^32 and truncating to an integer.
fn sample_step(source_rate: u32, output_rate: u32) -> u64 {
    ((source_rate as f32 / output_rate as f32) * PHASE_ONE as f32) as u64
}

impl Playing {
    /// Next frame of the voice (one value per speaker), or `None` when it has finished.
    fn next(&mut self) -> Option<PerSpeaker> {
        if let Some(mono) = &mut self.mono {
            let value = mono.next(&self.sample.data, &mut self.position, self.step, &mut self.repeats)?;
            let front = f64::from(value * f32::from_bits(0x3f35_0481));
            return Some([front, front, 0.0, 0.0, 0.0, 0.0]);
        }
        let frames = self.sample.frames();
        if frames == 0 {
            return None;
        }
        let native = if let Some(native) = &mut self.native_position {
            Some(native.multichannel_indices(frames, &mut self.position, self.step, &mut self.repeats)?)
        } else {
            None
        };
        let end = frames as u64 * PHASE_ONE;
        if native.is_none() && self.position >= end {
            let loops = self.position / end;
            if let Some(repeats) = self.repeats {
                if loops > u64::from(repeats) {
                    return None;
                }
                self.repeats = Some(repeats - loops as u32);
            }
            self.position %= end;
        }
        if native.is_some_and(|value| value.0.is_none()) {
            return Some([0.; CHANNELS]);
        }
        let i = native.map_or((self.position >> 32) as usize, |value| value.0.unwrap_or(0));
        let fraction = native.map_or(self.position as u32, |value| value.2);
        let looping = self.repeats != Some(0);
        let j = if i + 1 < frames {
            Some(i + 1)
        } else if looping {
            Some(0)
        } else {
            None
        };
        let j = native.map_or(j, |value| value.1);
        if native.is_none() {
            self.position = self.position.wrapping_add(self.step);
        }
        if self.sample.channels == 1 && self.origin == SampleOrigin::Imported {
            // WAV widths without a specialized kernel use generic interpolation.
            let a = self.sample.data[i];
            let value = if fraction == 0 {
                a
            } else {
                let b = j.map_or(0.0, |j| self.sample.data[j]);
                self.interpolation.sample(a, b, self.interpolation.fraction(fraction))
            };
            // Imported mono samples: 1 -> 6 with an equal-power front pair only.
            // Synthesized samples use the six-speaker projection.
            let front = f64::from(value * f32::from_bits(0x3f35_0481));
            return Some([front, front, 0.0, 0.0, 0.0, 0.0]);
        }
        if matches!(self.sample.channels, 2 | 3 | 4 | 5 | 7 | 8) {
            let channels = usize::from(self.sample.channels);
            let a = &self.sample.data[i * channels..(i + 1) * channels];
            let b = j.map(|j| &self.sample.data[j * channels..(j + 1) * channels]);
            let fraction = self.interpolation.fraction(fraction);
            let mut frame = [0.0; 8];
            for (channel, value) in frame[..channels].iter_mut().enumerate() {
                *value = self.interpolation.sample(a[channel], b.map_or(0.0, |frame| frame[channel]), fraction);
            }
            return Some(multichannel_to_speakers(&frame[..channels]));
        }
        let a = speaker_frame(&self.sample, i);
        if fraction == 0 {
            return Some(a);
        }
        let b = j.map_or([0.0; CHANNELS], |j| speaker_frame(&self.sample, j));
        let fraction = self.interpolation.fraction(fraction);
        Some(std::array::from_fn(|k| f64::from(self.interpolation.sample(a[k] as f32, b[k] as f32, fraction))))
    }
}

/// The default connection matrix from eight sample channels into the six speaker buses.
/// This is a fixed down-mix matrix, not a directional-panning one.
fn surround_to_speakers(src: &[f32; 8]) -> PerSpeaker {
    let side_front = f32::from_bits(0x3ebc_0ebf); // 0.3673
    let side_rear = f32::from_bits(0x3f6e_147b); // 0.93
    let back_same = f32::from_bits(0x3f33_3333); // 0.7
    let back_opposite = f32::from_bits(0x3eeb_851f); // 0.46

    // The eight-input kernel combines corresponding lanes of its two four-float vectors,
    // then the lane pairs. Keep those separately rounded products and additions.
    [
        f64::from(src[4] * side_front + src[0]),
        f64::from(src[5] * side_front + src[1]),
        f64::from(src[2]),
        f64::from(src[3]),
        f64::from(src[4] * side_rear + (src[6] * back_same + src[7] * back_opposite)),
        f64::from(src[5] * side_rear + (src[6] * back_opposite + src[7] * back_same)),
    ]
}

/// Other sample layouts are compressed from their speaker masks before the connection
/// matrix is applied. Mono keeps the synthesized sound policy; six/eight-channel paths stay
/// separate. Seven-channel audio has no LFE and shifts the side/back channels down one index.
fn multichannel_to_speakers(src: &[f32]) -> PerSpeaker {
    let direct = |channel: usize| f64::from(src[channel]);
    match src.len() {
        2 => [direct(0), direct(1), 0.0, 0.0, 0.0, 0.0],
        3 => [direct(0), direct(1), direct(2), 0.0, 0.0, 0.0],
        4 => {
            let front = f32::from_bits(0x3f76_2b6b); // 0.9616
            let front_rear = f32::from_bits(0x3e8c_985f); // 0.2746
            let same_rear = f32::from_bits(0x3f75_d639); // 0.9603
            let opposite_rear = f32::from_bits(0x3ed8_5f07); // 0.4226
            let sum = |row: [f32; 4]| {
                let product: [f32; 4] = std::array::from_fn(|c| src[c] * row[c]);
                if matrix_uses_simd() {
                    (product[0] + product[1]) + (product[2] + product[3])
                } else {
                    product.into_iter().rev().fold(0.0, |sum, value| sum + value)
                }
            };
            [
                f64::from(sum([front, 0.0, 0.0, 0.0])),
                f64::from(sum([0.0, front, 0.0, 0.0])),
                f64::from(sum([0.0; 4])),
                f64::from(sum([0.0; 4])),
                f64::from(sum([front_rear, 0.0, same_rear, opposite_rear])),
                f64::from(sum([0.0, front_rear, opposite_rear, same_rear])),
            ]
        }
        5 => [direct(0), direct(1), direct(2), 0.0, direct(3), direct(4)],
        7 => {
            let side_front = f32::from_bits(0x3ebc_0ebf);
            let side_rear = f32::from_bits(0x3f6e_147b);
            let back_same = f32::from_bits(0x3f33_3333);
            let back_opposite = f32::from_bits(0x3eeb_851f);
            let rear = |side, back, other| {
                let (side, back, other) = (side * side_rear, back * back_same, other * back_opposite);
                // SSE combines lanes before horizontal sums; the generic scalar kernel
                // accumulates the compressed input channels in reverse order.
                if matrix_uses_simd() {
                    back + (other + side)
                } else {
                    (other + back) + side
                }
            };
            [
                f64::from(src[0] + src[3] * side_front),
                f64::from(src[1] + src[4] * side_front),
                direct(2),
                0.0,
                f64::from(rear(src[3], src[5], src[6])),
                f64::from(rear(src[4], src[6], src[5])),
            ]
        }
        8 => surround_to_speakers(src.try_into().expect("eight-channel frame")),
        _ => unreachable!("known multichannel sample layout"),
    }
}

fn matrix_uses_simd() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::is_x86_feature_detected!("sse3")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

/// Source frame `i` spread over the six speakers. Six-channel samples map directly;
/// other supported multichannel samples use the default connection matrix after
/// interpolation. Mono and unknown layouts retain the synthesized sound projection.
fn speaker_frame(s: &Sample, i: usize) -> PerSpeaker {
    let ch = usize::from(s.channels);
    let src = &s.data[i * ch..(i + 1) * ch];
    if ch == CHANNELS {
        std::array::from_fn(|k| f64::from(src[k]))
    } else if matches!(ch, 2 | 3 | 4 | 5 | 7 | 8) {
        multichannel_to_speakers(src)
    } else {
        let mono = src.iter().map(|&v| f64::from(v)).sum::<f64>() / ch as f64;
        [mono; CHANNELS]
    }
}

/// Frames per processing block.
const DSP_BLOCK_FRAMES: usize = 1024;

/// One build of the channel groups: a new
/// channel group per name with its mix levels, and a new low-pass filter. An old build is never
/// released or re-levelled, so voices keep the build they started in; the per-frame
/// DSP block only reaches the current build.
struct GroupBuild {
    levels: GroupLevels,
    /// The group list starts empty, before any successful explicit rebuild.
    initial_channel_list: bool,
    filters: PerGroup<Option<LowPass>>,
    /// Whether the filter is attached, independent of which filter kinds the mixer renders.
    attached: PerGroup<bool>,
    filter_types: PerGroup<i32>,
    /// Accepted float parameters survive a disabled filter and a later setter error.
    parameters: PerGroup<LowPass>,
    multiband_state: PerGroup<[Multiband; CHANNELS]>,
    /// Attachment snapshot for this software processing block. Metadata above
    /// still records each successful setter immediately, before audio catches up.
    rendering: PerGroup<bool>,
    /// An input-idle block is skipped, retaining filter memory.
    processing: PerGroup<bool>,
    block_position: usize,
    /// Sum of this frame's voices per group, before the filter.
    bus: PerGroup<PerSpeaker>,
    used: PerGroup<bool>,
}

impl GroupBuild {
    fn new(levels: GroupLevels) -> GroupBuild {
        GroupBuild {
            levels,
            initial_channel_list: false,
            filters: [None; GROUP_COUNT],
            attached: [false; GROUP_COUNT],
            filter_types: [1; GROUP_COUNT],
            parameters: [LowPass::default(); GROUP_COUNT],
            multiband_state: [[Multiband::default(); CHANNELS]; GROUP_COUNT],
            rendering: [false; GROUP_COUNT],
            processing: [false; GROUP_COUNT],
            block_position: 0,
            bus: [[0.0; CHANNELS]; GROUP_COUNT],
            used: [false; GROUP_COUNT],
        }
    }

    /// The rig's DSP block on this build: filter type, cutoff and Q per group.
    fn set_filters(&mut self, filters: &PerGroup<FilterSettings>, rate: f64) -> Result<(), EngineError> {
        let filters = filters.each_ref().map(|requested| NativeDspSettings {
            filter_type: Ok(i32::from(requested.low_pass)),
            cutoff_hz: Ok(requested.parameters.cutoff_hz),
            q: Ok(requested.parameters.q),
        });
        self.set_native_filters(&filters, rate)
    }

    fn set_native_filters(&mut self, filters: &PerGroup<NativeDspSettings>, rate: f64) -> Result<(), EngineError> {
        for group in Group::ALL {
            self.set_native_filter(group, &filters[group.index()], rate)?;
        }
        Ok(())
    }

    fn set_native_filter(&mut self, group: Group, requested: &NativeDspSettings, rate: f64) -> Result<(), EngineError> {
        for update in [
            DspUpdate::Remove,
            DspUpdate::Type(requested.filter_type.clone()),
            DspUpdate::Frequency(requested.cutoff_hz.clone()),
            DspUpdate::Q(requested.q.clone()),
            DspUpdate::Attach,
        ] {
            self.apply_dsp_step(group, &update, rate)?;
        }
        Ok(())
    }

    fn apply_dsp_step(&mut self, group: Group, update: &DspUpdate, rate: f64) -> Result<(), EngineError> {
        let g = group.index();
        let parameter_error =
            |parameter, error: &DspError| EngineError::DspParameter { group, parameter, error: error.clone() };
        match update {
            DspUpdate::Remove => {
                if self.initial_channel_list {
                    return Err(EngineError::DspParameter {
                        group,
                        parameter: "channel_group",
                        error: DspError {
                            class: "TypeError",
                            message: "list indices must be integers or slices, not str".into(),
                        },
                    });
                }
                self.filters[g] = None;
                self.attached[g] = false;
            }
            DspUpdate::Type(value) => {
                self.filter_types[g] = (*value.as_ref().map_err(|e| parameter_error("A_FILTER", e))?).clamp(0, 12);
            }
            DspUpdate::Frequency(value) => {
                let frequency = *value.as_ref().map_err(|e| parameter_error("A_FREQUENCY", e))?;
                if !(frequency as f32).is_finite() {
                    return Err(EngineError::InvalidDspFloat { group, parameter: "A_FREQUENCY" });
                }
                self.parameters[g].cutoff_hz = f64::from(frequency as f32).clamp(20.0, 22000.0);
            }
            DspUpdate::Q(value) => {
                let q = *value.as_ref().map_err(|e| parameter_error("A_Q", e))?;
                if !(q as f32).is_finite() {
                    return Err(EngineError::InvalidDspFloat { group, parameter: "A_Q" });
                }
                self.parameters[g].q = f64::from(q as f32).clamp(f64::from(0.1f32), 10.0);
            }
            DspUpdate::Attach => {
                self.set_filter(g, (self.filter_types[g] != 0).then_some(self.parameters[g]), rate);
                self.attached[g] = true;
            }
        }
        // Setters change the stored filter even if another in-flight call has
        // already reattached it. Attachment and parameter lifetime are independent.
        if self.attached[g] && matches!(update, DspUpdate::Type(_) | DspUpdate::Frequency(_) | DspUpdate::Q(_)) {
            self.set_filter(g, (self.filter_types[g] != 0).then_some(self.parameters[g]), rate);
        }
        Ok(())
    }

    fn set_filter(&mut self, group: usize, filter: Option<LowPass>, rate: f64) {
        self.filters[group] = filter;
        if let Some(parameters) = filter {
            for state in &mut self.multiband_state[group] {
                state.tune(self.filter_types[group], parameters.cutoff_hz, parameters.q, rate);
            }
        }
    }

    fn retune(&mut self, rate: f64) {
        for (g, parameters) in self.filters.iter().enumerate() {
            if let Some(parameters) = parameters {
                for state in &mut self.multiband_state[g] {
                    state.tune(self.filter_types[g], parameters.cutoff_hz, parameters.q, rate);
                }
            }
        }
    }

    fn add(&mut self, group: Group, frame: PerSpeaker) {
        let g = group.index();
        self.used[g] = true;
        for (bus, sample) in self.bus[g].iter_mut().zip(frame) {
            // Channels are first submixed in the group's float32
            // buffer. Its output matrix is applied to that completed sum.
            *bus = f64::from(*bus as f32 + sample as f32);
        }
    }

    /// Add this frame's groups (through their filters) to `out` and clear the buses.
    fn mix_into(&mut self, out: &mut PerSpeaker) {
        if self.block_position == 0 {
            for g in 0..GROUP_COUNT {
                self.rendering[g] = self.attached[g] && self.filters[g].is_some();
                // A block with idle input is not processed,
                // even with nonzero filter delay. Such a block also
                // leaves pending coefficient updates untouched.
                self.processing[g] = self.used[g];
                if self.rendering[g] && self.processing[g] {
                    for filter in &mut self.multiband_state[g] {
                        filter.begin_block(DSP_BLOCK_FRAMES);
                    }
                }
            }
        }
        for g in 0..GROUP_COUNT {
            let filtered = self.rendering[g];
            self.processing[g] |= self.used[g];
            if !self.used[g] && (!filtered || !self.processing[g]) {
                continue;
            }
            // A newly started software voice may enter partway through the
            // callback. No earlier silent block has initialized this DSP.
            if filtered && self.used[g] && !self.multiband_state[g][0].is_initialized() {
                for filter in &mut self.multiband_state[g] {
                    filter.begin_block(DSP_BLOCK_FRAMES - self.block_position);
                }
            }
            let levels = self.levels.of(Group::ALL[g]);
            for (k, o) in out.iter_mut().enumerate() {
                // The mix levels are float32 and form
                // a diagonal matrix for a six-channel group. The filter
                // follows that fader, so its input includes the rounded gain.
                let x = f64::from(self.bus[g][k] as f32 * levels[k] as f32);
                let mixed = if !filtered { x } else { self.multiband_state[g][k].process(x) };
                *o = f64::from(*o as f32 + mixed as f32);
            }
            self.bus[g] = [0.0; CHANNELS];
            self.used[g] = false;
        }
        self.block_position = (self.block_position + 1) % DSP_BLOCK_FRAMES;
    }

    /// No active voice or final partial input block can still reach this build.
    fn is_quiet(&self) -> bool {
        self.block_position == 0 || self.processing.iter().all(|active| !active)
    }
}

/// Engine metadata that readers can inspect while the mixer is rendering.
#[derive(Clone, Default)]
pub struct EngineStatus(Arc<AtomicBool>);

impl EngineStatus {
    pub fn is_fmod(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The mixer state.
pub struct Mixer {
    rate: u32,
    bank: SampleBank,
    builds: BTreeMap<BuildId, GroupBuild>,
    current: BuildId,
    voices: HashMap<Voice, Playing>,
    /// Inputs are appended to this list and summed
    /// from its head. HashMap order must not decide float sums.
    voice_order: Vec<Voice>,
    /// The held sounds, separate from currently playing channels.
    native_slots: HashMap<Voice, SoundHandle>,
    native_channels: HashMap<Voice, SoundHandle>,
    // A replaced, unreleased sound stays allocated
    // until the device closes.
    native_retired: Vec<SoundHandle>,
    next_native: u64,
    native_generation: u64,
    /// Speaker tests create fresh groups alongside the effect groups. A
    /// later profile rebuild appends its groups after an existing test.
    master_order: Vec<MasterInput>,
    engine: EngineVoice,
    /// Library and bank ownership survive closing an output; Studio instances do not.
    closed_engine: Option<super::fmod::FmodSource>,
    engine_status: EngineStatus,
}

impl Mixer {
    pub fn new(rate: u32, bank: SampleBank, levels: GroupLevels) -> Mixer {
        Self::with_build(rate, bank, GroupBuild::new(levels))
    }

    pub(super) fn new_unbuilt(rate: u32, bank: SampleBank) -> Mixer {
        Self::with_build(rate, bank, GroupBuild { initial_channel_list: true, ..GroupBuild::new(GroupLevels::empty()) })
    }

    fn with_build(rate: u32, bank: SampleBank, build: GroupBuild) -> Mixer {
        Mixer {
            rate,
            bank,
            builds: BTreeMap::from([(0, build)]),
            current: 0,
            voices: HashMap::new(),
            voice_order: Vec::new(),
            native_slots: HashMap::new(),
            native_channels: HashMap::new(),
            native_retired: Vec::new(),
            next_native: 1,
            native_generation: 0,
            master_order: vec![MasterInput::Build(0)],
            engine: EngineVoice::synth(rate),
            closed_engine: None,
            engine_status: EngineStatus::default(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    pub(super) fn engine_mut(&mut self) -> &mut EngineVoice {
        &mut self.engine
    }

    pub fn engine_status(&self) -> EngineStatus {
        self.engine_status.clone()
    }

    /// Render at `rate` from now on (the rate the output device runs at).
    pub fn set_sample_rate(&mut self, rate: u32) {
        self.rate = rate;
        for v in self.voices.values_mut() {
            v.step = sample_step(v.sample.rate, rate);
            if let Some(mono) = &mut v.native_position {
                mono.rate_changed(v.sample.rate, rate);
            }
            if let Some(mono) = &mut v.mono {
                mono.rate_changed(v.sample.rate, rate);
            }
        }
        for b in self.builds.values_mut() {
            b.retune(f64::from(rate));
        }
        self.engine.set_sample_rate(rate);
        self.engine_status.0.store(self.engine.is_fmod(), Ordering::SeqCst);
    }

    /// A selected-device change tears down the audio graph and the Studio system.
    /// The bank and the effect state are kept; every owned audio node is released.
    pub(super) fn close_output(&mut self, rate: u32) {
        self.rate = rate;
        if let Some(source) = self.engine.release_for_reopen(self.rate) {
            self.closed_engine = Some(source);
        }
        self.engine_status.0.store(false, Ordering::SeqCst);
        self.voices.clear();
        self.voice_order.clear();
        for sound in self.native_slots.values().chain(self.native_channels.values()) {
            sound.released.store(true, Ordering::Relaxed);
        }
        self.native_channels.clear();
        self.native_retired.clear();
        self.native_generation += 1;
        // The group list stays empty until the first completed rebuild.
        let initial_channel_list = self.builds[&self.current].initial_channel_list;
        self.builds.clear();
        self.builds.insert(0, GroupBuild { initial_channel_list, ..GroupBuild::new(GroupLevels::empty()) });
        self.current = 0;
        self.master_order.clear();
        self.master_order.push(MasterInput::Build(0));
    }

    pub(super) fn reopen_engine(&mut self) {
        if let Some(source) = self.closed_engine.take() {
            match source.open(self.rate) {
                Ok(engine) => self.engine = EngineVoice::Fmod(Box::new(engine)),
                Err(error) => {
                    tracing::warn!(%error, "FMOD engine not available after device change");
                    self.closed_engine = Some(source);
                }
            }
        }
        self.engine_status.0.store(self.engine.is_fmod(), Ordering::SeqCst);
    }

    /// Rebuild the channel groups with new levels. Voices
    /// started from now on use them; voices already playing keep the levels and filter of the
    /// build they started in until they are stopped or restarted.
    pub fn set_levels(&mut self, levels: GroupLevels) {
        let block_position = self.builds[&self.current].block_position;
        self.current += 1;
        self.builds.insert(self.current, GroupBuild { block_position, ..GroupBuild::new(levels) });
        self.master_order.push(MasterInput::Build(self.current));
        self.drop_finished_builds();
    }

    /// Replace the sample bank; playing voices keep their sample and its source routing.
    pub fn set_bank(&mut self, bank: SampleBank) {
        self.bank = bank;
    }

    /// Apply a frame's actions in order. A DSP or engine action that fails
    /// ([`EngineError`](super::engine_sound::EngineError)) ends the frame: the actions after it
    /// are not applied.
    pub fn apply(&mut self, actions: &[Action]) -> Result<(), super::engine_sound::EngineError> {
        for action in actions {
            match action {
                Action::Stop(voice) => {
                    self.voices.remove(voice);
                    self.voice_order.retain(|slot| slot != voice);
                    self.master_order
                        .retain(|input| !matches!(input, MasterInput::Direct { voice: slot, .. } if slot == voice));
                }
                Action::Start { voice, sample, plays, group } => {
                    let route = Route::Group { build: self.current, group: *group };
                    self.start(*voice, *sample, *plays, route);
                }
                Action::Filters(f) => {
                    let rate = f64::from(self.rate);
                    if let Some(build) = self.builds.get_mut(&self.current) {
                        build.set_filters(f, rate)?;
                    }
                }
                Action::NativeDspStep { group, update } => {
                    let rate = f64::from(self.rate);
                    if let Some(build) = self.builds.get_mut(&self.current) {
                        build.apply_dsp_step(*group, update, rate)?;
                    }
                }
                Action::NativeGroupFilter { group, settings } => {
                    let rate = f64::from(self.rate);
                    if let Some(build) = self.builds.get_mut(&self.current) {
                        build.set_native_filter(*group, settings, rate)?;
                    }
                }
                Action::NativeFilters(f) => {
                    let rate = f64::from(self.rate);
                    if let Some(build) = self.builds.get_mut(&self.current) {
                        build.set_native_filters(f, rate)?;
                    }
                }
                Action::TractionFailure(error) => {
                    return Err(super::engine_sound::EngineError::TractionParameter { error: error.clone() })
                }
                Action::SuspensionFailure(error) => {
                    return Err(super::engine_sound::EngineError::SuspensionParameter { error: error.clone() })
                }
                Action::Engine(c) => self.engine.command(c)?,
                Action::PauseEngines => self.engine.pause()?,
                Action::PauseEngine(instance) => self.engine.pause_instance_live(*instance)?,
                Action::EngineUpdate => self.engine.submit()?,
            }
        }
        Ok(())
    }

    /// Play `sample` once with fixed speaker levels (the speaker test).
    pub fn play_direct(&mut self, voice: Voice, sample: SampleKey, levels: PerSpeaker) {
        self.start(voice, sample, Plays::Once, Route::Direct(levels));
    }

    fn start(&mut self, voice: Voice, key: SampleKey, plays: Plays, route: Route) {
        self.voices.remove(&voice);
        self.voice_order.retain(|slot| *slot != voice);
        self.master_order.retain(|input| !matches!(input, MasterInput::Direct { voice: slot, .. } if *slot == voice));
        let Some(sample) = self.bank.get(key) else {
            return;
        };
        let origin = self.bank.origin(key).expect("sample and origin share a bank entry");
        let playing = self.make_playing(
            sample,
            origin,
            self.bank.source_format(key),
            (self.bank.loop_frames(key), self.bank.loop_start(key)),
            plays,
            route,
        );
        self.voices.insert(voice, playing);
        self.voice_order.push(voice);
        if matches!(route, Route::Direct(_)) {
            self.master_order.push(MasterInput::Direct { voice, frame: None });
        }
    }

    /// Snapshot the selected Sound data into one independent playing channel.
    fn make_playing(
        &self,
        sample: Arc<Sample>,
        origin: SampleOrigin,
        format: Option<super::native_mono::Format>,
        (loop_frames, loop_start): (Option<usize>, usize),
        plays: Plays,
        route: Route,
    ) -> Playing {
        let repeats = match plays {
            Plays::Once => Some(0),
            Plays::Repeat(n) => Some(n),
            Plays::Forever => None,
        };
        let step = sample_step(sample.rate, self.rate);
        // PCM8/24/32 always use the generic source-format kernel, including
        // even layouts that have specialized PCM16 and float implementations.
        let interpolation = if format == Some(super::native_mono::Format::GenericInteger) {
            Interpolation::Weighted
        } else {
            Interpolation::for_channels(sample.channels)
        };
        let mut mono = format
            .filter(|_| sample.channels == 1)
            .map(|format| Mono::new(format, sample.rate, self.rate, self.builds[&self.current].block_position));
        let mut native_position = if origin == SampleOrigin::Imported && (2..=8).contains(&sample.channels) {
            Some(Mono::new(
                super::native_mono::Format::Float,
                sample.rate,
                self.rate,
                self.builds[&self.current].block_position,
            ))
        } else {
            None
        };
        for planner in [&mut mono, &mut native_position].into_iter().flatten() {
            planner.set_loop_frames(loop_frames);
            planner.set_loop_start(loop_start);
        }
        Playing { sample, origin, position: 0, step, repeats, route, interpolation, mono, native_position }
    }

    pub(super) fn native_slot(&self, voice: Voice) -> Option<SoundHandle> {
        self.native_slots.get(&voice).cloned()
    }
    pub(super) fn native_clear(&mut self, voice: Voice) {
        if let Some(sound) = self.native_slots.remove(&voice) {
            self.native_retired.push(sound);
        }
        self.collect_native_sounds();
    }
    pub(super) fn native_create(&mut self, voice: Voice, key: SampleKey, looping: bool) {
        if let Some(sample) = self.bank.get(key) {
            let id = self.next_native;
            self.next_native += 1;
            let sound = Arc::new(NativeSound {
                id,
                sample,
                origin: self.bank.origin(key).expect("known sample"),
                format: self.bank.source_format(key),
                loop_frames: self.bank.loop_frames(key),
                loop_start: self.bank.loop_start(key),
                plays: std::sync::Mutex::new(if looping { Plays::Forever } else { Plays::Once }),
                released: AtomicBool::new(false),
                generation: self.native_generation,
            });
            if let Some(old) = self.native_slots.insert(voice, sound) {
                self.native_retired.push(old);
            }
            self.collect_native_sounds();
        }
    }
    pub(super) fn native_set_loops(&mut self, voice: Voice, plays: Plays) -> Result<(), EngineError> {
        let sound = self
            .native_slot(voice)
            .ok_or_else(|| native_sound_error("AttributeError", "'NoneType' object has no attribute 'loop_count'"))?;
        if sound.generation != self.native_generation || sound.released.load(Ordering::Relaxed) {
            return Err(invalid_sound());
        }
        *sound.plays.lock().unwrap_or_else(|p| p.into_inner()) = plays;
        Ok(())
    }
    pub(super) fn native_release(&mut self, sound: &SoundHandle) -> Result<(), EngineError> {
        if sound.generation != self.native_generation || sound.released.swap(true, Ordering::Relaxed) {
            return Err(invalid_sound());
        }
        let removed: HashSet<_> =
            self.native_channels.iter().filter_map(|(voice, item)| (item.id == sound.id).then_some(*voice)).collect();
        self.native_channels.retain(|voice, _| !removed.contains(voice));
        self.voices.retain(|voice, _| !removed.contains(voice));
        self.voice_order.retain(|voice| !removed.contains(voice));
        self.master_order.retain(|input| !matches!(input,MasterInput::Direct{voice,..} if removed.contains(voice)));
        self.collect_native_sounds();
        Ok(())
    }
    pub(super) fn native_play(&mut self, voice: Voice, group: Group) -> Result<(), EngineError> {
        let sound = self.native_slot(voice).ok_or_else(|| {
            native_sound_error(
                "TypeError",
                "Bad type of passed argument (<class 'NoneType'>), expected <class 'pyfmodex.sound.Sound'>",
            )
        })?;
        if sound.generation != self.native_generation || sound.released.load(Ordering::Relaxed) {
            return Err(invalid_sound());
        }
        let plays = *sound.plays.lock().unwrap_or_else(|p| p.into_inner());
        let playing = self.make_playing(
            Arc::clone(&sound.sample),
            sound.origin,
            sound.format,
            (sound.loop_frames, sound.loop_start),
            plays,
            Route::Group { build: self.current, group },
        );
        // Playing allocates a channel; it does not release the previous
        // sound, nor its already playing channels.
        if let Some(old) = self.voices.remove(&voice) {
            let detached = Voice::Detached(self.next_native);
            self.next_native += 1;
            self.voices.insert(detached, old);
            for slot in &mut self.voice_order {
                if *slot == voice {
                    *slot = detached;
                }
            }
            for input in &mut self.master_order {
                if let MasterInput::Direct { voice: slot, .. } = input {
                    if *slot == voice {
                        *slot = detached;
                    }
                }
            }
            if let Some(sound) = self.native_channels.remove(&voice) {
                self.native_channels.insert(detached, sound);
            }
        }
        self.voices.insert(voice, playing);
        self.voice_order.push(voice);
        self.native_channels.insert(voice, sound);
        Ok(())
    }
    fn collect_native_sounds(&mut self) {
        self.native_channels.retain(|voice, _| self.voices.contains_key(voice));
        self.native_retired.retain(|sound| !sound.released.load(Ordering::Relaxed));
    }

    /// Forget old builds once their final active processing block has ended.
    fn drop_finished_builds(&mut self) {
        let in_use: HashSet<BuildId> = self
            .voices
            .values()
            .filter_map(|v| match v.route {
                Route::Group { build, .. } => Some(build),
                Route::Direct(_) => None,
            })
            .collect();
        let current = self.current;
        self.builds.retain(|id, b| *id == current || in_use.contains(id) || !b.is_quiet());
        self.collect_native_sounds();
        self.master_order.retain(|input| match input {
            MasterInput::Build(id) => self.builds.contains_key(id),
            MasterInput::Direct { voice, .. } => self.voices.contains_key(voice),
        });
    }

    /// Whether `voice` is still sounding.
    pub fn is_playing(&self, voice: Voice) -> bool {
        self.voices.contains_key(&voice)
    }

    pub fn engine_playing(&self) -> bool {
        self.engine.is_playing()
    }

    /// Play `engine` as the engine vibration from now on (the built-in one by default); it is
    /// switched to the mixer's rate.
    pub fn set_engine(&mut self, mut engine: EngineVoice) {
        engine.set_sample_rate(self.rate);
        self.engine = engine;
        self.closed_engine = None;
        self.engine_status.0.store(self.engine.is_fmod(), Ordering::SeqCst);
    }

    pub fn engine(&self) -> &EngineVoice {
        &self.engine
    }

    /// Fill `out` (interleaved, six channels in [`Speaker::ALL`] order) with the next frames.
    /// Levels are not clamped.
    pub fn render(&mut self, out: &mut [f32]) {
        self.render_layout(out, &SPEAKER_ORDER);
    }

    /// Fill `out` with the next frames, interleaved with one channel per entry of `layout`
    /// (a speaker bus, or silence for `None`). Levels are not clamped.
    pub fn render_layout(&mut self, out: &mut [f32], layout: &[Option<Speaker>]) {
        if layout.is_empty() {
            return;
        }
        for frame in out.chunks_exact_mut(layout.len()) {
            let mixed = self.next_frame();
            for (o, speaker) in frame.iter_mut().zip(layout) {
                *o = speaker.map_or(0.0, |s| mixed[s.index()] as f32);
            }
        }
        if self.builds.len() > 1 {
            self.drop_finished_builds();
        }
    }

    /// Convert the completed software mix into a physical device's speaker format.
    /// Raw speaker-bus callers continue to use [`Self::render`] or [`Self::render_layout`].
    pub fn render_output(&mut self, out: &mut [f32], matrix: &OutputMatrix) {
        if matrix.is_empty() {
            return;
        }
        for frame in out.chunks_exact_mut(matrix.len()) {
            matrix.write(&self.next_frame(), frame);
        }
        if self.builds.len() > 1 {
            self.drop_finished_builds();
        }
    }

    fn next_frame(&mut self) -> PerSpeaker {
        let mut out = [0.0f64; CHANNELS];
        let builds = &mut self.builds;
        let voices = &mut self.voices;
        let master_order = &mut self.master_order;
        for input in &mut *master_order {
            if let MasterInput::Direct { frame, .. } = input {
                *frame = None;
            }
        }
        self.voice_order.retain(|voice| {
            let Some(v) = voices.get_mut(voice) else { return false };
            let Some(s) = v.next() else {
                voices.remove(voice);
                return false;
            };
            match v.route {
                Route::Group { build, group } => {
                    if let Some(b) = builds.get_mut(&build) {
                        b.add(group, s);
                    }
                }
                Route::Direct(l) => {
                    for input in &mut *master_order {
                        if let MasterInput::Direct { voice: slot, frame } = input {
                            if slot == voice {
                                *frame = Some(std::array::from_fn(|k| s[k] as f32 * l[k] as f32));
                                break;
                            }
                        }
                    }
                }
            }
            true
        });
        master_order.retain(|input| match input {
            MasterInput::Build(id) => {
                if let Some(build) = builds.get_mut(id) {
                    build.mix_into(&mut out);
                    true
                } else {
                    false
                }
            }
            MasterInput::Direct { frame, .. } => {
                if let Some(frame) = frame {
                    for (bus, sample) in out.iter_mut().zip(frame) {
                        *bus = f64::from(*bus as f32 + sample);
                    }
                    true
                } else {
                    false
                }
            }
        });
        self.engine.render_into(&mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shakers::layout::Speaker;
    use crate::shakers::profiles::SpeakerProfile;
    use crate::shakers::samples::SampleFolder;
    use crate::shakers::tuning::ShakerTuning;

    fn mixer() -> Mixer {
        let profile = SpeakerProfile::built_in("6 Speakers - 5.1").unwrap();
        let levels = GroupLevels::compute(&profile, &ShakerTuning::default(), None);
        Mixer::new(44_100, SampleBank::synthesized(), levels)
    }

    fn start(voice: Voice, n: u8, plays: Plays, group: Group) -> Action {
        Action::Start { voice, sample: SampleKey::new(SampleFolder::Suspension, n), plays, group }
    }

    fn render(m: &mut Mixer, frames: usize) -> Vec<f32> {
        let mut buf = vec![0.0; frames * CHANNELS];
        m.render(&mut buf);
        buf
    }

    fn enabled_filter(parameters: LowPass) -> FilterSettings {
        FilterSettings { low_pass: true, parameters }
    }

    #[test]
    fn group_levels_route_speakers() {
        let mut m = mixer();
        // suspension_lf on '6 Speakers - 5.1' is FL only.
        m.apply(&[start(Voice::SuspensionLf, 6, Plays::Forever, Group::SuspensionLf)]).unwrap();
        let buf = render(&mut m, 2000);
        let peak = |k: usize| buf.chunks(6).map(|f| f[k].abs()).fold(0.0f32, f32::max);
        assert!(peak(Speaker::FrontLeft.index()) > 0.3);
        assert_eq!(peak(Speaker::FrontRight.index()), 0.0);
        assert_eq!(peak(Speaker::Sub.index()), 0.0);
    }

    #[test]
    fn loop_counts() {
        let mut m = mixer();
        // 0.3 s sample played 3 times = 39690 frames at 44.1 kHz.
        m.apply(&[start(Voice::Impact, 6, Plays::Repeat(2), Group::Impact)]).unwrap();
        render(&mut m, 39_000);
        assert!(m.is_playing(Voice::Impact));
        render(&mut m, 1_000);
        assert!(!m.is_playing(Voice::Impact));
        m.apply(&[start(Voice::Brake, 6, Plays::Once, Group::Brake)]).unwrap();
        render(&mut m, 13_300);
        assert!(!m.is_playing(Voice::Brake));
        m.apply(&[start(Voice::RoadBump, 6, Plays::Forever, Group::RoadBump)]).unwrap();
        render(&mut m, 100_000);
        assert!(m.is_playing(Voice::RoadBump));
        m.apply(&[Action::Stop(Voice::RoadBump)]).unwrap();
        assert!(!m.is_playing(Voice::RoadBump));
    }

    #[test]
    fn low_pass_attenuates_highs() {
        let mut plain = mixer();
        let mut filtered = mixer();
        let mut f = [FilterSettings::default(); GROUP_COUNT];
        f[Group::SuspensionLf.index()] = enabled_filter(LowPass { cutoff_hz: 30.0, q: 0.707 });
        filtered.apply(&[Action::Filters(Box::new(f))]).unwrap();
        // suspension/5 is 130 Hz: well above a 30 Hz cutoff.
        for m in [&mut plain, &mut filtered] {
            m.apply(&[start(Voice::SuspensionLf, 5, Plays::Forever, Group::SuspensionLf)]).unwrap();
        }
        let energy = |b: Vec<f32>| b.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>();
        let e_plain = energy(render(&mut plain, 20_000));
        let e_filtered = energy(render(&mut filtered, 20_000));
        assert!(e_filtered < e_plain * 0.2);
    }

    #[test]
    fn resamples_and_direct_route() {
        let mut m = Mixer::new(
            48_000,
            SampleBank::synthesized(),
            GroupLevels::compute(
                &SpeakerProfile::built_in("1 Speaker - Center").unwrap(),
                &ShakerTuning::default(),
                None,
            ),
        );
        m.play_direct(
            Voice::SpeakerTest,
            SampleKey::new(SampleFolder::Transmission, 1),
            [0.0, 0.0, 0.0, 0.3, 0.0, 0.0],
        );
        // 0.0232 s at 44.1 kHz = 1023 source frames -> about 1114 output frames at 48 kHz.
        let buf = render(&mut m, 1_100);
        assert!(m.is_playing(Voice::SpeakerTest));
        assert!(buf.chunks(6).any(|f| f[3] != 0.0));
        assert!(buf.chunks(6).all(|f| f[0] == 0.0));
        render(&mut m, 20);
        assert!(!m.is_playing(Voice::SpeakerTest));
    }

    #[test]
    fn render_layout_places_buses_on_device_channels() {
        use crate::shakers::channel_map::{device_layout, ChannelOrder};
        let mut m = Mixer::new(
            44_100,
            SampleBank::synthesized(),
            GroupLevels::compute(
                &SpeakerProfile::built_in("1 Speaker - Center").unwrap(),
                &ShakerTuning::default(),
                None,
            ),
        );
        m.apply(&[start(Voice::Impact, 6, Plays::Forever, Group::Impact)]).unwrap();
        let layout = device_layout(ChannelOrder::Alsa, 6).unwrap();
        let mut buf = vec![0.0; 2_000 * 6];
        m.render_layout(&mut buf, &layout);
        // ALSA 5.1 is FL FR RL RR FC LFE: the centre speaker is channel 4.
        let peak = |k: usize| buf.chunks(6).map(|f| f[k].abs()).fold(0.0f32, f32::max);
        assert!(peak(4) > 0.1);
        for k in [0, 1, 2, 3, 5] {
            assert_eq!(peak(k), 0.0, "channel {k}");
        }
        // 7.1: two more, silent channels per frame.
        let layout = device_layout(ChannelOrder::Alsa, 8).unwrap();
        let mut buf = vec![1.0; 100 * 8];
        m.render_layout(&mut buf, &layout);
        assert!(buf.chunks(8).all(|f| f[6] == 0.0 && f[7] == 0.0));
        assert!(buf.chunks(8).any(|f| f[4] != 0.0));
    }
}
