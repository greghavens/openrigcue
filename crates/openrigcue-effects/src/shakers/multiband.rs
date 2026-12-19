//! The multiband EQ filter modes of the shaker effects.
//!
//! A filter is one, two or four identical biquad sections. The gain stays at 0 dB.
//! Coefficients ramp over a processing block. Sine and cosine come from a
//! bounded-angle polynomial kernel; hardware callback scheduling is separate.

/// Sine and cosine of a bounded angle: the angle and
/// abs(angle)+pi/2 go through one float32 sine polynomial. The coefficient
/// generator's range needs no large-angle
/// reduction or tiny-angle shortcut: normalized frequency is 0.001..0.999.
fn native_sin_cos(angle: f32) -> (f32, f32) {
    fn sine(angle: f32) -> f32 {
        let magnitude = angle.abs();
        let rounded = magnitude * f32::from_bits(0x3ea2_f983) + f32::from_bits(0x4b40_0000);
        let multiple = rounded - f32::from_bits(0x4b40_0000);
        let mut reduced = magnitude;
        // Pi is subtracted in split pieces, in this order; combining these pieces
        // loses the float32 reduction rounding near ordinary filter cutoffs.
        for bits in [0x4049_0000, 0x3a7d_a000, 0x3422_2000, 0x2cb4_611a] {
            reduced -= f32::from_bits(bits) * multiple;
        }
        let square = reduced * reduced;
        reduced = f32::from_bits(reduced.to_bits() ^ (rounded.to_bits() << 31));
        let mut polynomial = f32::from_bits(0x362e_def8) * square;
        for bits in [0xb94f_b7ff, 0x3c08_8766, 0xbe2a_aaa6] {
            polynomial = (polynomial + f32::from_bits(bits)) * square;
        }
        let result = reduced + polynomial * reduced;
        f32::from_bits(result.to_bits() ^ (angle.to_bits() & 0x8000_0000))
    }
    (sine(angle), sine(angle.abs() + f32::from_bits(0x3fc9_0fdb)))
}

#[derive(Clone, Copy, Debug)]
struct Coefficients {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for Coefficients {
    fn default() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }
}

impl Coefficients {
    fn zero() -> Self {
        Self { b0: 0.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }

    fn plus(self, offset: Self) -> Self {
        Self {
            b0: self.b0 + offset.b0,
            b1: self.b1 + offset.b1,
            b2: self.b2 + offset.b2,
            a1: self.a1 + offset.a1,
            a2: self.a2 + offset.a2,
        }
    }

    fn difference(self, old: Self, frames: f32) -> Self {
        Self {
            b0: (self.b0 - old.b0) / frames,
            b1: (self.b1 - old.b1) / frames,
            b2: (self.b2 - old.b2) / frames,
            a1: (self.a1 - old.a1) / frames,
            a2: (self.a2 - old.a2) / frames,
        }
    }

    fn increment(&mut self, step: Self) {
        self.b0 += step.b0;
        self.b1 += step.b1;
        self.b2 += step.b2;
        self.a1 += step.a1;
        self.a2 += step.a2;
    }

    fn for_filter(kind: i32, frequency: f32, q: f32, rate: f32) -> Self {
        let q = match kind {
            2 | 5 => q.sqrt(),
            3 | 6 => q.sqrt().sqrt(),
            _ => q,
        };
        // Normalized frequency is clamped, after the
        // 20..22000 Hz parameter clamp, at 0.001..0.999 of Nyquist.
        let angle = ((2.0 / rate) * frequency).clamp(0.001, 0.999) * std::f32::consts::PI;
        let (sin, cos) = native_sin_cos(angle);
        let alpha = (0.5 / q) * sin;
        let (b0, b1, b2, a0, a1, a2) = match kind {
            1..=3 => {
                let middle = 1.0 - cos;
                (middle * 0.5, middle, middle * 0.5, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
            }
            4..=6 => {
                let middle = 1.0 + cos;
                (middle * 0.5, -middle, middle * 0.5, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
            }
            // The gain stays at 0 dB, so A=10^(gain/40)=1.
            // The shelves/peak still keep nonzero feedback and delay
            // state. Algebraic cancellation to identity loses those state
            // transitions and the rounded reciprocal-product gain.
            7 | 8 => {
                let term = 2.0_f32.sqrt() * sin;
                let top = 2.0 + term;
                let bottom = 2.0 - term;
                let middle = -4.0 * cos;
                (top, middle, bottom, top, middle, bottom)
            }
            9 => (1.0 + alpha, -2.0 * cos, 1.0 - alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            10 => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            11 => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            12 => (1.0 - alpha, -2.0 * cos, 1.0 + alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            _ => return Self::default(),
        };
        let inverse = 1.0 / a0;
        Self { b0: inverse * b0, b1: inverse * b1, b2: inverse * b2, a1: inverse * a1, a2: inverse * a2 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Multiband {
    coefficients: Coefficients,
    target: Coefficients,
    block_target: Coefficients,
    step: Coefficients,
    offset: Coefficients,
    pending: bool,
    initialized: bool,
    remaining: usize,
    requested_sections: usize,
    delay: [[f32; 2]; 4],
    sections: usize,
}

impl Multiband {
    pub(super) fn tune(&mut self, kind: i32, frequency: f64, q: f64, rate: f64) {
        self.target = Coefficients::for_filter(kind, frequency as f32, q as f32, rate as f32);
        self.requested_sections = match kind {
            2 | 5 => 2,
            3 | 6 => 4,
            1 | 4 | 7..=12 => 1,
            _ => 0,
        };
        self.pending = true;
    }

    pub(super) fn begin_block(&mut self, frames: usize) {
        self.sections = self.requested_sections;
        if self.sections == 0 {
            return;
        }
        if self.pending {
            self.block_target = self.target;
            if self.initialized {
                self.step = self.target.difference(self.coefficients, frames as f32);
                self.offset = Coefficients::zero();
                self.remaining = frames;
            } else {
                self.coefficients = self.block_target;
                self.remaining = 0;
                self.initialized = true;
            }
            self.pending = false;
        }
    }

    pub(super) fn process(&mut self, input: f64) -> f64 {
        let c = self.current_coefficients();
        let mut x = input as f32;
        for delay in &mut self.delay[..self.sections] {
            let output = c.b0 * x + delay[0];
            delay[0] = (c.b1 * x - c.a1 * output) + delay[1];
            delay[1] = c.b2 * x - c.a2 * output;
            x = output;
        }
        if self.remaining != 0 {
            self.offset.increment(self.step);
            self.remaining -= 1;
            if self.remaining == 0 {
                // The processing callback copies the exact target after the block.
                self.coefficients = self.block_target;
            }
        }
        f64::from(x)
    }

    fn current_coefficients(&self) -> Coefficients {
        if self.remaining == 0 {
            self.coefficients
        } else {
            self.coefficients.plus(self.offset)
        }
    }

    pub(super) fn is_initialized(&self) -> bool {
        self.initialized
    }
}
