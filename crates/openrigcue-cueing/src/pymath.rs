//! Numeric helpers for the motion formulas: checked integer, float and complex arithmetic.

use crate::error::{CueError, DivisionKind};
use crate::pyvalue::float_to_int;

/// Linear rescale of `x` from `[in_min, in_max]` onto `[out_min, out_max]`, then clamped.
///
/// Plain double arithmetic with no zero check: the result is first limited to
/// `out_max` and then raised to `out_min`, so a NaN result lands on `out_max`.
pub fn rescale(x: f64, in_min: f64, in_max: f64, out_min: f64, out_max: f64) -> f64 {
    let r = (x - in_min) * (out_max - out_min) / (in_max - in_min) + out_min;
    let capped = if r <= out_max { r } else { out_max };
    if out_min <= capped {
        capped
    } else {
        out_min
    }
}

/// The integer of a float: truncation toward zero; NaN (a value error) and infinity (an overflow error) fail.
pub fn trunc(x: f64) -> Result<f64, CueError> {
    if x.is_nan() || x.is_infinite() {
        float_to_int(x)?;
    }
    let integer = x.trunc();
    Ok(if integer == 0.0 { 0.0 } else { integer })
}

/// A float rounded to the nearest integer, half to even; NaN and infinity fail as truncation does.
pub fn round_half_even(x: f64) -> Result<f64, CueError> {
    trunc(x.round_ties_even())
}

/// How a float power can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerFailure {
    /// Zero raised to a negative power, or a complex power of zero (a division by zero).
    ZeroDivision,
    /// An infinite result from finite operands (an overflow error).
    Overflow,
}

/// A complex number of two doubles, with overflow-checked arithmetic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Complex {
    pub re: f64,
    pub im: f64,
}

impl Complex {
    /// A real operand as a complex number.
    pub fn from_real(x: f64) -> Self {
        Complex { re: x, im: 0.0 }
    }

    /// The sum.
    pub fn add(self, b: Complex) -> Complex {
        Complex { re: self.re + b.re, im: self.im + b.im }
    }

    /// The product.
    pub fn mul(self, b: Complex) -> Complex {
        Complex { re: self.re * b.re - self.im * b.im, im: self.re * b.im + self.im * b.re }
    }

    /// The quotient; `None` for a zero divisor (a division by zero).
    pub fn div(self, b: Complex) -> Option<Complex> {
        let (abs_re, abs_im) = (b.re.abs(), b.im.abs());
        if abs_re >= abs_im {
            if abs_re == 0.0 {
                return None;
            }
            let ratio = b.im / b.re;
            let denom = b.re + b.im * ratio;
            Some(Complex { re: (self.re + self.im * ratio) / denom, im: (self.im - self.re * ratio) / denom })
        } else if abs_im >= abs_re {
            let ratio = b.re / b.im;
            let denom = b.re * ratio + b.im;
            Some(Complex { re: (self.re * ratio + self.im) / denom, im: (self.im * ratio - self.re) / denom })
        } else {
            Some(Complex { re: f64::NAN, im: f64::NAN })
        }
    }

    /// The magnitude; `None` where it overflows a double (an overflow error).
    pub fn abs(self) -> Option<f64> {
        if !self.re.is_finite() || !self.im.is_finite() {
            if self.re.is_infinite() {
                return Some(self.re.abs());
            }
            if self.im.is_infinite() {
                return Some(self.im.abs());
            }
            return Some(f64::NAN);
        }
        let r = self.re.hypot(self.im);
        r.is_finite().then_some(r)
    }

    /// The power for a real exponent that is not a small integer, computed in polar form.
    fn pow_real(self, exponent: f64) -> Result<Complex, PowerFailure> {
        if exponent == 0.0 {
            return Ok(Complex::from_real(1.0));
        }
        if self.re == 0.0 && self.im == 0.0 {
            if exponent < 0.0 {
                return Err(PowerFailure::ZeroDivision);
            }
            return Ok(Complex::from_real(0.0));
        }
        let vabs = self.re.hypot(self.im);
        let len = vabs.powf(exponent);
        let phase = self.im.atan2(self.re) * exponent;
        let r = Complex { re: len * phase.cos(), im: len * phase.sin() };
        if r.re.is_infinite() || r.im.is_infinite() {
            return Err(PowerFailure::Overflow);
        }
        Ok(r)
    }
}

/// A number as the motion formulas carry it: an int (the `0` of a failed percentage, of an
/// inactive traction-loss axis or of an unused direction cell), a float, or the complex number a
/// negative base raised to a fractional power produces. A complex value never reaches the rig: it fails the first
/// comparison or the output map it meets (a type error).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Num {
    Int(i128),
    Real(f64),
    Complex(Complex),
}

impl Num {
    fn real(self) -> Option<f64> {
        match self {
            Num::Int(i) => Some(i as f64),
            Num::Real(x) => Some(x),
            Num::Complex(_) => None,
        }
    }

    fn complex(self) -> Complex {
        match self {
            Num::Int(i) => Complex::from_real(i as f64),
            Num::Real(x) => Complex::from_real(x),
            Num::Complex(c) => c,
        }
    }

    /// The type name used in error texts (`int`, `float`, `complex`).
    pub fn type_name(self) -> &'static str {
        match self {
            Num::Int(_) => "int",
            Num::Real(_) => "float",
            Num::Complex(_) => "complex",
        }
    }

    /// `a + b`.
    pub fn add(self, b: Num) -> Num {
        match (self, b) {
            (Num::Int(x), Num::Int(y)) => x.checked_add(y).map_or(Num::Real(x as f64 + y as f64), Num::Int),
            (Num::Complex(_), _) | (_, Num::Complex(_)) => Num::Complex(self.complex().add(b.complex())),
            _ => Num::Real(self.real().unwrap_or(0.0) + b.real().unwrap_or(0.0)),
        }
    }

    /// `a * b`.
    pub fn mul(self, b: Num) -> Num {
        match (self, b) {
            (Num::Int(x), Num::Int(y)) => x.checked_mul(y).map_or(Num::Real(x as f64 * y as f64), Num::Int),
            (Num::Complex(_), _) | (_, Num::Complex(_)) => Num::Complex(self.complex().mul(b.complex())),
            _ => Num::Real(self.real().unwrap_or(0.0) * b.real().unwrap_or(0.0)),
        }
    }

    /// `a / b`; a division by zero fails with the text of the operand types.
    pub fn div(self, b: Num) -> Result<Num, CueError> {
        match (self, b) {
            (Num::Complex(_), _) | (_, Num::Complex(_)) => self
                .complex()
                .div(b.complex())
                .map(Num::Complex)
                .ok_or_else(|| CueError::zero_division(DivisionKind::Complex)),
            (Num::Int(_), Num::Int(0)) => Err(CueError::zero_division(DivisionKind::Int)),
            (Num::Int(x), Num::Int(y)) => Ok(Num::Real(
                openrigcue_model::python_numeric::int_true_divide(x, y).expect("zero denominator checked above"),
            )),
            _ => {
                let (x, y) = (self.real().unwrap_or(0.0), b.real().unwrap_or(0.0));
                if y == 0.0 {
                    Err(CueError::zero_division(DivisionKind::Float))
                } else {
                    Ok(Num::Real(x / y))
                }
            }
        }
    }

    /// The magnitude; `None` where it overflows (an overflow error).
    pub fn magnitude(self) -> Option<f64> {
        match self {
            Num::Int(i) => Some((i as f64).abs()),
            Num::Real(x) => Some(x.abs()),
            Num::Complex(c) => c.abs(),
        }
    }
}

/// Whether `x` is an odd integer: `fmod(fabs(x), 2.0) == 1.0`.
fn is_odd_integer(x: f64) -> bool {
    x.abs() % 2.0 == 1.0
}

/// `base` raised to `exponent` for float operands: a negative base with a fractional exponent gives a
/// complex number.
pub fn power(base: f64, exponent: f64) -> Result<Num, PowerFailure> {
    let (iv, iw) = (base, exponent);
    if iw == 0.0 {
        return Ok(Num::Real(1.0));
    }
    if iv.is_nan() {
        return Ok(Num::Real(iv));
    }
    if iw.is_nan() {
        return Ok(Num::Real(if iv == 1.0 { 1.0 } else { iw }));
    }
    if iw.is_infinite() {
        let v = iv.abs();
        return Ok(Num::Real(if v == 1.0 {
            1.0
        } else if (iw > 0.0) == (v > 1.0) {
            iw.abs()
        } else {
            0.0
        }));
    }
    if iv.is_infinite() {
        let odd = is_odd_integer(iw);
        return Ok(Num::Real(if iw > 0.0 {
            if odd {
                iv
            } else {
                iv.abs()
            }
        } else if odd {
            0.0f64.copysign(iv)
        } else {
            0.0
        }));
    }
    if iv == 0.0 {
        if iw < 0.0 {
            return Err(PowerFailure::ZeroDivision);
        }
        return Ok(Num::Real(if is_odd_integer(iw) { iv } else { 0.0 }));
    }
    let mut negate = false;
    let mut v = iv;
    if iv < 0.0 {
        if iw != iw.floor() {
            return Complex::from_real(iv).pow_real(iw).map(Num::Complex);
        }
        v = -iv;
        negate = is_odd_integer(iw);
    }
    if v == 1.0 {
        return Ok(Num::Real(if negate { -1.0 } else { 1.0 }));
    }
    let ix = v.powf(iw);
    if ix.is_infinite() {
        return Err(PowerFailure::Overflow);
    }
    Ok(Num::Real(if negate { -ix } else { ix }))
}
