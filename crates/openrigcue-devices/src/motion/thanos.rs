//! Thanos AMC motion controllers.
//!
//! - [`protocol`]: byte framing, parameter codes, configuration layouts.
//! - [`Amc`]: one controller on a serial link, including the XTEA authentication handshake.
//! - [`ThanosDriver`]: controller discovery (main and secondary), streaming, reverse flags, spike filter
//!   and UI parameter push; implements [`super::MotionDriver`].
//!
//! The helpers at this level ([`rescale`], [`ActuatorLayout`], [`VerticalPositions`]) are shared by the
//! other drivers of this unit.

mod amc;
mod platform;
pub mod protocol;
mod xtea;

pub use amc::{Amc, AmcError, CHALLENGE_ALPHABET, CHALLENGE_LEN};
pub use platform::{
    random_challenge, ComPortCache, ControllerState, MemoryComPortCache, NativeSpikeFilters, PendingChange, PortCache,
    Role, ThanosDriver, ThanosSettings, ThanosShared,
};

use crate::motion::driver_support::CornerTravel;
use crate::motion::MotionError;

/// Linear rescale clamped to `[out_min, out_max]`, in 64-bit floats
/// (`r =(x - in_min) * (out_max - out_min) / (in_max - in_min) + out_min`, then `min(r, out_max)`,
/// then `max(.., out_min)`; no zero-division guard, IEEE semantics).
pub(crate) fn rescale(x: f64, in_min: f64, in_max: f64, out_min: f64, out_max: f64) -> f64 {
    let r = (x - in_min) * (out_max - out_min) / (in_max - in_min) + out_min;
    let upper = if r <= out_max { r } else { out_max };
    if out_min <= upper {
        upper
    } else {
        out_min
    }
}

/// How the four vertical actuators map onto actuator slots, chosen by model name
/// (`'3 Actuators [2 Front + 1 Rear]'`-style names, square brackets for THANOS, round for PT CANBus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActuatorLayout {
    TwoFrontOneRear,
    OneFrontTwoRear,
    FourCorners,
}

impl ActuatorLayout {
    /// The layout of a model name: `'3 Actuators [2 Front + 1 Rear]'`/`'… (2 Front + 1 Rear) CANBus'` and
    /// the `1 Front + 2 Rear` pair; every other model uses the four-corner layout.
    pub fn from_model_name(name: &str) -> Self {
        match name {
            "3 Actuators [2 Front + 1 Rear]" | "3 Actuators (2 Front + 1 Rear) CANBus" => Self::TwoFrontOneRear,
            "3 Actuators [1 Front + 2 Rear]" | "3 Actuators (1 Front + 2 Rear) CANBus" => Self::OneFrontTwoRear,
            _ => Self::FourCorners,
        }
    }

    /// Slot indices for (front_left, front_right, rear_left, rear_right).
    pub(crate) fn slots(self) -> [usize; 4] {
        match self {
            Self::TwoFrontOneRear => [1, 2, 0, 0],
            Self::OneFrontTwoRear => [0, 0, 2, 1],
            Self::FourCorners => [1, 2, 0, 3],
        }
    }
}

/// Vertical actuator extension in millimetres.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VerticalPositions {
    pub front_left: f64,
    pub front_right: f64,
    pub rear_left: f64,
    pub rear_right: f64,
}

impl From<VerticalPositions> for CornerTravel {
    fn from(p: VerticalPositions) -> Self {
        CornerTravel {
            front_left: p.front_left,
            front_right: p.front_right,
            rear_left: p.rear_left,
            rear_right: p.rear_right,
        }
    }
}

/// The file name in the frames an error of this driver passes.
pub(crate) const THANOS_FILE: &str = "backend/controllers/thanos.py";

/// The frame for `function` and `line` in this driver's file.
pub(crate) const fn at(function: &'static str, line: u32) -> crate::motion::PyFrame {
    crate::motion::PyFrame::new(THANOS_FILE, function, line)
}

/// Whether a port's hardware id contains `VID:PID`.
pub(crate) fn has_usb_id(
    port: &crate::discovery::ListPortInfo,
    vendor: u16,
    product: u16,
) -> Result<bool, MotionError> {
    port.hwid_contains(&format!("{vendor:04X}:{product:04X}"))
        .map_err(|message| MotionError::Native(format!("TypeError: {message}")))
}
