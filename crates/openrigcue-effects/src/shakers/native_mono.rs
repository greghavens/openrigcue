//! Sample resampling chunk boundaries and mono interpolation, including scalar alignment and tails.
//! Multichannel callers reuse the frame planner with their own channel kernels and matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    /// PCM8/24/32 dispatch to the generic full-phase weighted kernel on every CPU.
    GenericInteger,
    Pcm16,
    Float,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kernel {
    Generic,
    Sse,
    Avx2,
    Avx512,
}
impl Kernel {
    pub(super) fn native() -> Self {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            if std::is_x86_feature_detected!("fma") {
                if std::is_x86_feature_detected!("avx512f") {
                    return Self::Avx512;
                }
                if std::is_x86_feature_detected!("avx2") {
                    return Self::Avx2;
                }
            }
            if std::is_x86_feature_detected!("sse3") {
                return Self::Sse;
            }
        }
        Self::Generic
    }
}
#[derive(Clone, Copy)]
pub(super) struct Mono {
    format: Format,
    kernel: Kernel,
    inverse: u64,
    callback_remaining: usize,
    callback_offset: usize,
    chunk_remaining: usize,
    chunk_offset: usize,
    vector_start: usize,
    vector_end: usize,
    ends_source: bool,
    done: bool,
    // Sound's prepared padding survives the channel's final repeat decrement.
    loop_padding: Option<bool>,
    step: Option<u64>,
    loop_frames: Option<usize>,
    /// The Sound's loop start (0 unless a WAV smpl loop moved it); repeats return here.
    loop_start: usize,
}
impl Mono {
    pub(super) fn new(format: Format, source_rate: u32, output_rate: u32, offset: usize) -> Self {
        Self::with_kernel(
            format,
            if format == Format::GenericInteger { Kernel::Generic } else { Kernel::native() },
            source_rate,
            output_rate,
            offset,
        )
    }
    fn with_kernel(format: Format, kernel: Kernel, source_rate: u32, output_rate: u32, offset: usize) -> Self {
        Self {
            format,
            kernel,
            inverse: inverse(source_rate, output_rate),
            // The caller passes this voice's first active frame in the DSP block.
            // Start-delay trimming reduces the count first,
            // while the kernel still receives the aligned buffer's beginning.
            callback_remaining: 1024 - offset % 1024,
            callback_offset: 0,
            chunk_remaining: 0,
            chunk_offset: 0,
            vector_start: 0,
            vector_end: 0,
            ends_source: false,
            done: false,
            loop_padding: None,
            step: None,
            loop_frames: None,
            loop_start: 0,
        }
    }
    pub(super) fn set_loop_frames(&mut self, frames: Option<usize>) {
        self.loop_frames = frames.filter(|frames| *frames > 0);
    }
    /// A loop start after frame 0 (with its loop end set by [`Self::set_loop_frames`]).
    pub(super) fn set_loop_start(&mut self, start: usize) {
        self.loop_start = start;
    }
    pub(super) fn rate_changed(&mut self, source_rate: u32, output_rate: u32) {
        self.inverse = inverse(source_rate, output_rate);
        // Preserve elapsed frames and source phase when the caller changes its rate.
        // A fresh chunk re-evaluates the new step without changing the callback offset.
        self.chunk_remaining = 0;
        self.step = None;
    }
    pub(super) fn next(
        &mut self,
        samples: &[f32],
        position: &mut u64,
        step: u64,
        repeats: &mut Option<u32>,
    ) -> Option<f32> {
        if self.done || samples.is_empty() {
            return None;
        }
        let (i, phase, looping, vector) = self.prepare(samples.len(), position, step, repeats)?;
        let a = self.sample_index(i, samples.len(), looping).map_or(0.0, |i| samples[i]);
        let b = self.sample_index(i.saturating_add(1), samples.len(), looping).map_or(0.0, |i| samples[i]);
        let value =
            if step as u32 == 0 && phase == 0 { a } else { interpolate(a, b, phase, self.format, self.kernel, vector) };
        self.advance(position, step, repeats, samples.len());
        Some(value)
    }
    pub(super) fn multichannel_indices(
        &mut self,
        frames: usize,
        position: &mut u64,
        step: u64,
        repeats: &mut Option<u32>,
    ) -> Option<(Option<usize>, Option<usize>, u32)> {
        let (index, phase, looping, _) = self.prepare(frames, position, step, repeats)?;
        let next = self.sample_index(index.saturating_add(1), frames, looping);
        let index = self.sample_index(index, frames, looping);
        self.advance(position, step, repeats, frames);
        Some((index, next, phase))
    }
    fn sample_index(&self, index: usize, frames: usize, looping: bool) -> Option<usize> {
        if looping {
            let end = self.loop_frames.unwrap_or(frames);
            // Loop padding is a copy of at most eight frames from the loop
            // start. It remains in the PCM buffer after the
            // final repeat starts.
            let start = self.loop_start.min(end);
            if index >= end && index - end < 8.min(end - start) {
                return Some(start + index - end);
            }
        }
        if index < frames {
            Some(index)
        } else if looping && self.loop_frames.is_none() {
            Some(index % frames)
        } else {
            None
        }
    }
    fn prepare(
        &mut self,
        frames: usize,
        position: &mut u64,
        step: u64,
        repeats: &mut Option<u32>,
    ) -> Option<(usize, u32, bool, bool)> {
        if self.done || frames == 0 {
            return None;
        }
        if self.step != Some(step) {
            self.chunk_remaining = 0;
            self.step = Some(step);
        }
        while self.chunk_remaining == 0 {
            if self.callback_remaining == 0 {
                self.callback_remaining = 1024;
                self.callback_offset = 0;
            }
            // This step uses the separately rounded reciprocal rate;
            // dividing by the forward increment is observably different.
            let boundary_frames = if *repeats == Some(0) { frames } else { self.loop_frames.unwrap_or(frames) };
            let end = (boundary_frames as u64) << 32;
            let distance = end.saturating_sub(*position);
            let boundary = if step > 0x100 { count(distance, self.inverse) } else { u64::MAX };
            self.ends_source = boundary <= self.callback_remaining as u64;
            self.chunk_remaining = if self.ends_source { boundary as usize } else { self.callback_remaining };
            self.chunk_offset = 0;
            let alignment = match self.kernel {
                Kernel::Generic => 1,
                Kernel::Sse => 4,
                _ => 8,
            };
            self.vector_start = ((alignment - self.callback_offset % alignment) % alignment).min(self.chunk_remaining);
            let width = if self.kernel == Kernel::Avx512 && self.format == Format::Float { 16 } else { alignment };
            self.vector_end = self.vector_start + (self.chunk_remaining - self.vector_start) / width * width;
            // An exhausted source may arrive here only after an exact boundary or a rate change.
            if self.chunk_remaining == 0 {
                self.finish(position, repeats, frames);
                if self.done {
                    return None;
                }
                continue;
            }
        }
        let i = (*position >> 32) as usize;
        let phase = *position as u32;
        let looping = *self.loop_padding.get_or_insert(*repeats != Some(0));
        let vector = self.chunk_offset >= self.vector_start && self.chunk_offset < self.vector_end;
        Some((i, phase, looping, vector))
    }
    fn advance(&mut self, position: &mut u64, step: u64, repeats: &mut Option<u32>, frames: usize) {
        *position = position.wrapping_add(step);
        self.chunk_offset += 1;
        self.chunk_remaining -= 1;
        self.callback_offset += 1;
        self.callback_remaining -= 1;
        if self.chunk_remaining == 0 && self.ends_source {
            self.finish(position, repeats, frames);
        }
    }
    fn finish(&mut self, position: &mut u64, repeats: &mut Option<u32>, frames: usize) {
        let loop_frames = self.loop_frames.unwrap_or(frames);
        let start = self.loop_start.min(loop_frames);
        match repeats {
            Some(0) => {
                self.done = true;
                *position = (frames as u64) << 32;
            }
            remaining => {
                let length = (loop_frames - start).max(1) as u64;
                let index = start as u64 + (*position >> 32).saturating_sub(loop_frames as u64) % length;
                *position = (index << 32) | (*position as u32 as u64);
                if let Some(n) = remaining {
                    *n -= 1;
                }
            }
        }
    }
}
fn inverse(source_rate: u32, output_rate: u32) -> u64 {
    ((output_rate as f32 / source_rate as f32) * 4_294_967_296.0_f32) as u64
}
fn count(distance: u64, inverse: u64) -> u64 {
    ((((u128::from(distance) * u128::from(inverse)) >> 32) + u128::from(u32::MAX)) >> 32) as u64
}
// SSE's power-of-two PCM16 normalization commutes exactly for these finite
// inputs. AVX's scalar and vector association differs, so keep both paths.
fn interpolate(a: f32, b: f32, phase: u32, format: Format, kernel: Kernel, vector: bool) -> f32 {
    if kernel == Kernel::Generic {
        let fraction = phase as f32 * 2.328_306_4e-10_f32;
        return a * (1.0 - fraction) + b * fraction;
    }
    let phase = (phase >> 1) as f32;
    let scale = f32::from_bits(0x30000000);
    if kernel == Kernel::Sse {
        return ((b - a) * phase) * scale + a;
    }
    if vector {
        let fraction = phase * scale;
        if format == Format::Pcm16 {
            let (a, b) = (a * 32768.0, b * 32768.0);
            (b - a).mul_add(fraction, a) * f32::from_bits(0x38000000)
        } else {
            (b - a).mul_add(fraction, a)
        }
    } else {
        ((b - a) * phase).mul_add(scale, a)
    }
}
