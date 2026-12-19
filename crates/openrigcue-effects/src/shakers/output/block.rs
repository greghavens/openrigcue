//! One mixer processing block, independent of the output device's callback size.

use std::sync::Mutex;

use super::{lock, Mixer, OutputMatrix};

/// Frames per processing block.
pub(super) const FRAMES: usize = 1024;

/// An output owns its cache. Commands arriving while the device consumes a
/// completed block affect the next block: queued commands are applied
/// before a block is processed. Closing an output drops its cache.
pub(super) struct BlockRenderer {
    samples: Vec<f32>,
    offset: usize,
    matrix: OutputMatrix,
}

impl BlockRenderer {
    pub(super) fn new(matrix: OutputMatrix) -> Self {
        let samples = vec![0.0; FRAMES * matrix.len()];
        let offset = samples.len();
        Self { samples, offset, matrix }
    }

    pub(super) fn render(&mut self, mixer: &Mutex<Mixer>, out: &mut [f32]) {
        if self.samples.is_empty() {
            return;
        }
        let mut written = 0;
        while written < out.len() {
            if self.offset == self.samples.len() {
                lock(mixer).render_output(&mut self.samples, &self.matrix);
                self.offset = 0;
            }
            let count = (out.len() - written).min(self.samples.len() - self.offset);
            out[written..written + count].copy_from_slice(&self.samples[self.offset..self.offset + count]);
            written += count;
            self.offset += count;
        }
    }
}
