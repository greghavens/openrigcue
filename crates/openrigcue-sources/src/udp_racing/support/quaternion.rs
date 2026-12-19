//! Quaternion to Euler helpers, used by Wreckfest 2 and Project
//! Motor Racing. They take `(x, y, z, w)` and return degrees. Some terms
//! differ from the textbook conversion (yaw ignores `z`).

use super::pymath::rad_to_deg;

/// Yaw:
/// `atan2(2(w·y + x·y), 1 − 2(x² + y²))` in degrees.
pub fn yaw(x: f64, y: f64, _z: f64, w: f64) -> f64 {
    rad_to_deg((2.0 * (w * y + x * y)).atan2(1.0 - 2.0 * (x * x + y * y)))
}

/// Roll:
/// `atan2(2(y·x + w·z), 1 − 2(x² + z²))` in degrees.
pub fn roll(x: f64, y: f64, z: f64, w: f64) -> f64 {
    rad_to_deg((2.0 * (y * x + w * z)).atan2(1.0 - 2.0 * (x * x + z * z)))
}

/// Pitch:
/// `atan2(2(w·x − z·y), sqrt((2(w·y + x·y))² + (1 − 2(x² + y²))²))` in degrees.
pub fn pitch(x: f64, y: f64, z: f64, w: f64) -> f64 {
    let a = 2.0 * (w * y + x * y);
    let b = 1.0 - 2.0 * (x * x + y * y);
    rad_to_deg((2.0 * (w * x - z * y)).atan2((a * a + b * b).sqrt()))
}
