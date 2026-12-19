//! Ogg Vorbis overlap windows and MDCT twiddle tables, plus the inverse transform,
//! in float32 with a fixed operation order.
//! Other codec stages are separate from this arithmetic.

pub(super) fn configure(header: &mut lewton::header::IdentHeader) {
    for (long, exponent) in [(false, header.blocksize_0), (true, header.blocksize_1)] {
        let window = slope(1usize << (exponent - 1));
        assert!(header.set_window_slope(long, &window));
        let (a, b, c) = twiddle_factors(1usize << exponent);
        assert!(header.set_mdct_twiddle_factors(long, &a, &b, &c));
        header.set_native_mdct(long);
    }
}

// These tables use the same angles as Lewton's, but
// B is stored without Lewton's 1/2 normalization and C with a 1/2 factor.
fn twiddle_factors(block: usize) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let pi = f32::from_bits(0x4049_0fdb);
    let step_a = pi / block as f32;
    let step_b = pi / (2 * block) as f32;
    let half_pi = f32::from_bits(0x3fc9_0fdb);
    let mut a = Vec::with_capacity(block / 2);
    let mut b = Vec::with_capacity(block / 2);
    let mut c = Vec::with_capacity(block / 4);
    for k in 0..block / 4 {
        let angle_a = (4 * k) as f32 * step_a;
        a.extend([sine(angle_a + half_pi), -sine(angle_a)]);
        let angle_b = (2 * k + 1) as f32 * step_b;
        b.extend([sine(angle_b + half_pi) * 0.5, sine(angle_b) * 0.5]);
    }
    for k in 0..block / 8 {
        let angle = (4 * k + 2) as f32 * step_a;
        c.extend([sine(angle + half_pi), -sine(angle)]);
    }
    (a, b, c)
}

fn slope(half_block: usize) -> Vec<f32> {
    let inverse = reciprocal(half_block as f32);
    let half_pi = f32::from_bits(0x3fc9_0fdb);
    (0..half_block)
        .map(|index| {
            let angle = ((index as f32 + 0.5) * inverse) * half_pi;
            let inner = sine(angle);
            sine((inner * inner) * half_pi)
        })
        .collect()
}

fn sine(angle: f32) -> f32 {
    // The bounded-input float32 sine polynomial. Window/twiddle angles stay below 5 radians.
    let magnitude = angle.abs();
    let rounded = magnitude * f32::from_bits(0x3ea2_f983) + f32::from_bits(0x4b40_0000);
    let multiple = rounded - f32::from_bits(0x4b40_0000);
    let mut reduced = magnitude;
    for bits in [0x4049_0000, 0x3a7d_a000, 0x3422_2000, 0x2cb4_611a] {
        reduced -= f32::from_bits(bits) * multiple;
    }
    let square = reduced * reduced;
    reduced = f32::from_bits(reduced.to_bits() ^ (rounded.to_bits() << 31));
    let mut polynomial = f32::from_bits(0x362e_def8) * square;
    for bits in [0xb94f_b7ff, 0x3c08_8766, 0xbe2a_aaa6] {
        polynomial = (polynomial + f32::from_bits(bits)) * square;
    }
    let value = reduced + polynomial * reduced;
    f32::from_bits(value.to_bits() ^ (angle.to_bits() & 0x8000_0000))
}

#[cfg(target_arch = "x86_64")]
fn reciprocal(value: f32) -> f32 {
    native_reciprocal::refined(value)
}

#[cfg(target_arch = "x86_64")]
mod native_reciprocal {
    // SSE is part of x86_64's baseline ISA. Keep the hardware-defined RCPPS
    // seed and the separate Newton operations inside this helper.
    #![allow(unsafe_code)]
    use std::arch::x86_64::{_mm_add_ps, _mm_cvtss_f32, _mm_mul_ps, _mm_rcp_ps, _mm_set1_ps, _mm_sub_ps};

    pub(super) fn refined(value: f32) -> f32 {
        unsafe {
            let value = _mm_set1_ps(value);
            let seed = _mm_rcp_ps(value);
            _mm_cvtss_f32(_mm_sub_ps(_mm_add_ps(seed, seed), _mm_mul_ps(_mm_mul_ps(seed, seed), value)))
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn reciprocal(value: f32) -> f32 {
    // Portable approximation only: the RCPPS seed is hardware-defined on x86_64,
    // so results on other ISAs can differ in the last bits.
    1.0 / value
}
