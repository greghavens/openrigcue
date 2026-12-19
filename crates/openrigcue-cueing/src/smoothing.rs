//! Per-axis moving-average smoothing of the stream path of the mixing stage.

use std::collections::VecDeque;

use crate::axis::{Axis, PerAxis};
use crate::error::{mh, CueError};
use crate::mixing::cmp_frame;
use crate::platform::SLOTS;
use crate::pymath::{round_half_even, Num};
use crate::pyvalue::{Cmp, Op, PyValue};
use crate::views::{config_bool, config_float, config_integer, game_item2, Sources};

/// Length of each per-slot, per-axis history (a first-in, first-out list).
pub(crate) const HISTORY_LEN: usize = 25;

/// The smoothed axis values of past frames, per output slot.
#[derive(Debug, Clone)]
pub(crate) struct FormulaHistory {
    slots: [PerAxis<VecDeque<Num>>; SLOTS],
}

impl Default for FormulaHistory {
    fn default() -> Self {
        FormulaHistory { slots: std::array::from_fn(|_| PerAxis::splat(VecDeque::with_capacity(HISTORY_LEN))) }
    }
}

impl FormulaHistory {
    pub fn of(&self, slot: usize, axis: Axis) -> &VecDeque<Num> {
        &self.slots[slot][axis]
    }

    /// Appends every axis value of `slot`, keeping the newest 25.
    pub fn push(&mut self, slot: usize, values: &PerAxis<Num>) {
        for axis in Axis::ALL {
            let fifo = &mut self.slots[slot][axis];
            if fifo.len() >= HISTORY_LEN {
                fifo.pop_front();
            }
            fifo.push_back(values[axis]);
        }
    }
}

/// The moving average of one axis value over its history.
///
/// The window covers `window / 5` (truncated) past values plus the current one, and only applies once the
/// history is strictly longer than that; with exactly that many values the current value passes
/// unsmoothed. A window below 5 (zero steps) passes `(0 + current) / 1`. The sum starts from the
/// integer 0 and adds the newest values first.
pub(crate) fn moving_average(current: Num, history: &VecDeque<Num>, window: &PyValue) -> Result<Num, CueError> {
    let at = |line: u32| move |e: CueError| e.at(mh("calculate_moving_average", line));
    let steps = window.binop(Op::Div, &PyValue::Float(5.0)).and_then(|v| v.to_integer_value()).map_err(at(132))?;
    let len = history.len() as i128;
    if len == 0 || PyValue::Int(len).compare(Cmp::Lt, &steps).map_err(at(134))? {
        return Ok(current);
    }
    let mut total = Num::Int(0);
    for (i, value) in history.iter().rev().enumerate() {
        if !PyValue::Int(i as i128).compare(Cmp::Lt, &steps).map_err(at(143))? {
            let denominator = steps.binop(Op::Add, &PyValue::Int(1)).map_err(at(144))?;
            return match total.add(current) {
                Num::Int(value) => {
                    PyValue::Int(value).binop(Op::Div, &denominator).and_then(|v| v.as_double()).map(Num::Real)
                }
                Num::Real(value) => {
                    PyValue::Float(value).binop(Op::Div, &denominator).and_then(|v| v.as_double()).map(Num::Real)
                }
                complex => complex.div(Num::Real(denominator.as_double().map_err(at(144))?)),
            }
            .map_err(at(144));
        }
        total = total.add(*value);
    }
    Ok(current)
}

fn speed_scaled_window_native(
    speed: &PyValue,
    max_speed: f64,
    slider_window: &PyValue,
    max: &PyValue,
) -> Result<PyValue, CueError> {
    let at = |line: u32| move |e: CueError| e.at(mh("calc_auto_smoothing", line));
    let raw = slider_window
        .binop(Op::Sub, max)
        .and_then(|v| v.binop(Op::Div, &PyValue::Float(max_speed)))
        .and_then(|v| v.binop(Op::Mul, speed))
        .and_then(|v| max.binop(Op::Add, &v))
        .map_err(at(166))?;
    let rounded = PyValue::Float(round_half_even(raw.as_double().map_err(at(166))?).map_err(at(166))?)
        .to_integer_value()
        .map_err(at(166))?;
    let window = rounded.binop(Op::Add, &PyValue::Int(1)).map_err(at(166))?;
    if window.compare(Cmp::Lt, slider_window).map_err(at(168))? {
        return Ok(slider_window.clone());
    }
    if window.compare(Cmp::Gt, max).map_err(at(171))? {
        return Ok(max.clone());
    }
    Ok(window)
}

/// The order in which the smoothing loop visits the effects.
pub(crate) const SMOOTHING_ORDER: [Axis; Axis::COUNT] = [
    Axis::Roll,
    Axis::Pitch,
    Axis::Heave,
    Axis::Sway,
    Axis::Surge,
    Axis::TractionLoss,
    Axis::TractionLossFront,
    Axis::Yaw,
];

/// What decides the smoothing windows of one effect.
pub(crate) struct WindowContext<'a> {
    pub sources: Sources<'a>,
    /// Whether soft start/stop is engaged when the window is chosen.
    pub soft_start_engaged: bool,
    /// The gear smoothing value while gear smoothing is active.
    pub gear_smoothing: Option<PyValue>,
    pub speed: PyValue,
}

/// The smoothing-window choice of the mixing stage for one effect.
#[cfg(test)]
pub(crate) fn smoothing_window(axis: Axis, ctx: &WindowContext<'_>) -> Result<PyValue, CueError> {
    smoothing_window_with_workers(axis, ctx, None)
}

pub(crate) fn smoothing_window_with_workers(
    axis: Axis,
    ctx: &WindowContext<'_>,
    workers: Option<&crate::worker_smoothing::SmoothingWorkers>,
) -> Result<PyValue, CueError> {
    let s = &ctx.sources;
    let at = |line: u32| move |e: CueError| e.at(cmp_frame(line));
    if workers.map_or(ctx.soft_start_engaged, |workers| workers.soft_start_engaged()) {
        return config_integer(s.config, s.manufacturer, "soft_start_stop_factor").map_err(at(422));
    }
    let mut window = game_item2(s.game, "motion_effect_smoothing_factor", axis.name()).map_err(at(424))?;
    let gear = if axis == Axis::Surge {
        workers.map_or_else(|| ctx.gear_smoothing.clone(), |workers| workers.gear_smoothing_value())
    } else {
        None
    };
    if let Some(gear) = gear {
        if window.equals_checked(&PyValue::Int(0)).map_err(at(429))? {
            let inflation = gear
                .binop(Op::Div, &PyValue::Int(50))
                .and_then(|v| PyValue::Int(1).binop(Op::Add, &v))
                .map_err(at(430))?;
            window = PyValue::Int(5).binop(Op::Mul, &inflation).map_err(at(430))?;
        } else if window.compare(Cmp::Gt, &PyValue::Int(0)).map_err(at(431))? {
            let inflation = gear
                .binop(Op::Div, &PyValue::Int(50))
                .and_then(|v| PyValue::Int(1).binop(Op::Add, &v))
                .map_err(at(432))?;
            window = window.binop(Op::Mul, &inflation).map_err(at(432))?;
        }
    }
    let mode = config_integer(s.config, "CUSTOM_FEATURES", "dams_front_tl_mode").map_err(at(434))?;
    if (mode.equals(&PyValue::Int(1)) || mode.equals(&PyValue::Int(2)))
        && matches!(axis, Axis::TractionLoss | Axis::TractionLossFront)
        && !matches!(ctx.speed.to_native().resolved(), openrigcue_model::native_value::LegacyValue::None)
    {
        let max_speed =
            config_float(s.config, "CUSTOM_FEATURES", "dams_tl_auto_smoothing_max_speed_kmh").map_err(at(437))?;
        let max_window = config_integer(s.config, "CUSTOM_FEATURES", "dams_tl_max_auto_smoothing").map_err(at(438))?;
        window = speed_scaled_window_native(&ctx.speed, max_speed / 3.6, &window, &max_window).map_err(at(438))?;
    }
    if matches!(ctx.speed.to_native().resolved(), openrigcue_model::native_value::LegacyValue::None) {
        return Ok(window);
    }
    let low_speed = config_bool(s.config, "MOTIONBOX", "auto_smoothing_low_speed").map_err(at(441))?;
    if low_speed
        && ctx
            .speed
            .compare(
                Cmp::Lt,
                &PyValue::Float(config_float(s.config, "MOTIONBOX", "auto_smoothing_speed").map_err(at(442))?),
            )
            .map_err(at(442))?
    {
        window = config_integer(s.config, "MOTIONBOX", "auto_smoothing_slider").map_err(at(443))?;
    }
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MotionSettings;
    use crate::tune::MotionTune;
    use crate::views::{ConfigView, GameConfigView};

    fn w(v: f64) -> PyValue {
        PyValue::Float(v)
    }

    fn ctx<'a>(settings: &'a dyn ConfigView, tune: &'a dyn GameConfigView) -> WindowContext<'a> {
        WindowContext {
            sources: Sources { config: settings, game: tune, manufacturer: "DOF REALITY", game_running: "dirtrally2" },
            soft_start_engaged: false,
            gear_smoothing: None,
            speed: PyValue::Float(30.0),
        }
    }

    #[test]
    fn smoothing_window_speed_rules() {
        let mut settings = MotionSettings::default();
        settings.traction_loss_auto_smoothing.mode = 2;
        settings.low_speed_smoothing.enabled = true;
        let tune = MotionTune::default();
        let mut c = ctx(&settings, &tune);
        c.speed = PyValue::Float(0.0);
        // Low speed wins after the traction-loss scaling.
        assert_eq!(smoothing_window(Axis::TractionLoss, &c), Ok(PyValue::Int(60)));
        c.speed = PyValue::Float(1.66); // not below: 80 + (-60 / 22.2) · 1.66 = 75.52 -> 76 + 1
        assert_eq!(smoothing_window(Axis::TractionLoss, &c), Ok(PyValue::Int(77)));
        assert_eq!(smoothing_window(Axis::Pitch, &c), Ok(w(20.0)));
    }
}
