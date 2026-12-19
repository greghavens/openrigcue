//! The PRS200 "reaction speed" profile: which speed/acceleration bytes the boards get and when.
//!
//! Two variants exist: [`Style::Classic`] and [`Style::Sv`]. Both compare a target pair with the pair
//! last sent and send when they differ; they differ in how the target follows the game state.

use std::time::Duration;

use crate::motion::clock::Clock;
use crate::motion::driver_support::{map_clamped, py_int};

/// The clamped rescale of `x` from `in_min..in_max` to `out_min..out_max`, truncated to an integer.
fn map_double(x: f64, in_min: i64, in_max: i64, out_min: i64, out_max: i64) -> i64 {
    py_int(map_clamped(x, in_min as f64, in_max as f64, out_min as f64, out_max as f64))
}
use crate::motion::python_print;

/// Delay after a game-state change before the in-game profile applies.
const TRIGGER_DELAY: Duration = Duration::from_secs(3);
/// Start values: target `speed 4 / accel 200`, last sent `80 / 80`.
const INITIAL_TARGET: Pair = Pair { speed: 4, accel: 200 };
const INITIAL_SENT: Pair = Pair { speed: 80, accel: 80 };
/// Number of start-up sends of [`init_reaction_speed`] and the pause after each.
const INIT_SENDS: u32 = 5;
const INIT_PAUSE: Duration = Duration::from_secs(2);
/// The game states of [`game_state`] that are not a game.
pub const IDLE: &str = "none";
pub const TEST: &str = "test";

/// A speed/acceleration byte pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub speed: i64,
    pub accel: i64,
}

/// Which reaction-speed variant runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// The PRS200 Dyadic models, with or without traction-loss surge.
    Classic,
    /// The PRS200 Dyadic SV and PRS50 models; `sv_model` is the SV model-name test.
    Sv { sv_model: bool },
}

/// The game state: `'none'` when idle (empty game or no listener), `'test'` in motion-test mode.
/// Only the drivers that test the listener (`listener_tested`) are idle while no listener runs.
pub fn game_state(game_running: &str, listener_running: &str, motion_test_mode: bool, listener_tested: bool) -> String {
    if motion_test_mode {
        return TEST.into();
    }
    if game_running.is_empty() || (listener_tested && listener_running == IDLE) {
        return IDLE.into();
    }
    game_running.into()
}

/// The in-game pair of the classic variant: the speed is the reaction speed rescaled from 70..100 to
/// 150..255 and truncated, `accel = 255 - speed`.
fn classic_game_pair(reaction_speed: f64) -> Pair {
    let speed = map_double(reaction_speed, 70, 100, 150, 255);
    Pair { speed, accel: 255 - speed }
}

/// The target pair of the SV variant for a game state.
pub fn sv_calc_pair(state: &str, sv_model: bool, reaction_speed: i64) -> Pair {
    match sv_calc_pair_with(state, sv_model, &mut || Ok::<_, std::convert::Infallible>(reaction_speed as f64)) {
        Ok(pair) => pair,
        Err(never) => match never {},
    }
}

fn sv_calc_pair_with<E>(
    state: &str,
    sv_model: bool,
    reaction_speed: &mut impl FnMut() -> Result<f64, E>,
) -> Result<Pair, E> {
    if state == TEST {
        return Ok(Pair { speed: 5, accel: 5 });
    }
    if sv_model {
        let accel = 256 - map_double(reaction_speed()?, 100, 70, 125, 240);
        let speed = 256 - map_double(reaction_speed()?, 100, 70, 125, 240);
        return Ok(Pair { speed, accel });
    }
    let accel = 255 - map_double(reaction_speed()?, 70, 100, 100, 255);
    let speed = map_double(reaction_speed()?, 70, 100, 150, 255);
    Ok(Pair { speed, accel })
}

/// State of the reaction-speed check: the target pair, the pair last sent, the trigger and
/// the previous game state.
#[derive(Debug, Clone)]
pub struct ReactionSpeed {
    target: Pair,
    sent: Pair,
    trigger_start: Option<Duration>,
    previous_state: Option<String>,
}

impl Default for ReactionSpeed {
    fn default() -> Self {
        Self::new()
    }
}

impl ReactionSpeed {
    pub fn new() -> Self {
        ReactionSpeed { target: INITIAL_TARGET, sent: INITIAL_SENT, trigger_start: None, previous_state: None }
    }

    /// One frame of the check: when the target pair differs from the pair last sent, it becomes the
    /// pair last sent and `send` delivers it to the boards. The state is remembered only when that succeeded:
    /// the previous game state is stored after the sends, so a failing send repeats the state-change
    /// handling on the next frame (while the pair, already recorded as sent, is not sent again).
    pub fn check<E>(
        &mut self,
        style: Style,
        state: &str,
        reaction_speed: i64,
        now: Duration,
        send: impl FnOnce(Pair) -> Result<(), E>,
    ) -> Result<(), E> {
        self.check_with(style, state, || Ok(reaction_speed as f64), now, send)
    }

    pub(crate) fn check_with<E>(
        &mut self,
        style: Style,
        state: &str,
        mut reaction_speed: impl FnMut() -> Result<f64, E>,
        now: Duration,
        send: impl FnOnce(Pair) -> Result<(), E>,
    ) -> Result<(), E> {
        match style {
            Style::Classic => self.check_classic(state, &mut reaction_speed, now)?,
            Style::Sv { sv_model } => self.check_sv(state, sv_model, &mut reaction_speed, now)?,
        }
        if self.target != self.sent {
            self.sent = self.target;
            send(self.sent)?;
        }
        self.previous_state = Some(state.to_string());
        Ok(())
    }

    fn state_changed(&self, state: &str) -> bool {
        self.previous_state.as_deref() != Some(state)
    }

    fn trigger_elapsed(&self, now: Duration) -> bool {
        self.trigger_start.is_some_and(|start| now.saturating_sub(start) > TRIGGER_DELAY)
    }

    /// The classic variant of the check.
    fn check_classic<E>(
        &mut self,
        state: &str,
        reaction_speed: &mut impl FnMut() -> Result<f64, E>,
        now: Duration,
    ) -> Result<(), E> {
        if self.state_changed(state) {
            if state != IDLE {
                self.trigger_start = Some(now);
            } else {
                self.target = INITIAL_TARGET;
            }
        }
        if self.trigger_elapsed(now) {
            if state != IDLE {
                // The acceleration is assigned before the separate speed lookup.
                self.target.accel = classic_game_pair(reaction_speed()?).accel;
                self.target.speed = classic_game_pair(reaction_speed()?).speed;
            }
            self.trigger_start = None;
        }
        Ok(())
    }

    /// The SV variant of the check: the last-sent pair is reset on a state
    /// change, a slow profile holds for 3 s, then [`sv_calc_pair`] is followed on every frame.
    fn check_sv<E>(
        &mut self,
        state: &str,
        sv_model: bool,
        reaction_speed: &mut impl FnMut() -> Result<f64, E>,
        now: Duration,
    ) -> Result<(), E> {
        if self.state_changed(state) {
            self.trigger_start = Some(now);
            self.sent = if sv_model { Pair { speed: 6, accel: 6 } } else { Pair { speed: 5, accel: 199 } };
        }
        match self.trigger_start {
            Some(_) if self.trigger_elapsed(now) => self.trigger_start = None,
            Some(_) => {
                self.target = if sv_model { Pair { speed: 5, accel: 5 } } else { INITIAL_TARGET };
            }
            None => self.target = sv_calc_pair_with(state, sv_model, reaction_speed)?,
        }
        Ok(())
    }
}

/// The pair `init_reaction_speed` sends five times.
fn initial_pair(style: Style) -> Pair {
    match style {
        Style::Sv { sv_model: true } => Pair { speed: 5, accel: 5 },
        _ => INITIAL_TARGET,
    }
}

/// The in-game pair `init_reaction_speed` sends once after the five start-up sends.
fn game_pair(style: Style, reaction_speed: i64) -> Pair {
    match game_pair_with(style, &mut || Ok::<_, std::convert::Infallible>(reaction_speed as f64)) {
        Ok(pair) => pair,
        Err(never) => match never {},
    }
}

fn game_pair_with<E>(style: Style, reaction_speed: &mut impl FnMut() -> Result<f64, E>) -> Result<Pair, E> {
    match style {
        Style::Sv { sv_model: true } => {
            let accel = 256 - map_double(reaction_speed()?, 70, 100, 125, 240);
            let speed = 256 - map_double(reaction_speed()?, 70, 100, 125, 240);
            Ok(Pair { speed, accel })
        }
        _ => {
            let accel = 255 - map_double(reaction_speed()?, 70, 100, 100, 255);
            let speed = map_double(reaction_speed()?, 70, 100, 150, 255);
            Ok(Pair { speed, accel })
        }
    }
}

/// The body of the start-up thread that a connect starts:
/// five times the initial pair, each send followed by a pause of two seconds; then,
/// when the game state is not `'none'`, the in-game pair. `current` gives the game state and
/// `[MOTIONBOX] reaction_speed` as they are when the five sends are done.
pub fn init_reaction_speed(
    style: Style,
    clock: &mut dyn Clock,
    current: impl FnOnce() -> (String, i64),
    mut send: impl FnMut(Pair),
) {
    initial_sends(style, clock, &mut send);
    let (state, reaction_speed) = current();
    if state != IDLE {
        let pair = game_pair(style, reaction_speed);
        say_velocity(INIT_SENDS, pair);
        send(pair);
    }
}

pub fn init_reaction_speed_checked<E>(
    style: Style,
    clock: &mut dyn Clock,
    current: impl FnOnce() -> String,
    reaction_speed: impl FnMut() -> Result<f64, E>,
    send: impl FnMut(Pair),
) -> Result<(), E> {
    init_reaction_speed_live(clock, current, || Ok(style), reaction_speed, send)
}

pub(crate) fn init_reaction_speed_live<E>(
    clock: &mut dyn Clock,
    current: impl FnOnce() -> String,
    mut style: impl FnMut() -> Result<Style, E>,
    mut reaction_speed: impl FnMut() -> Result<f64, E>,
    mut send: impl FnMut(Pair),
) -> Result<(), E> {
    initial_sends(style()?, clock, &mut send);
    if current() != IDLE {
        let pair = game_pair_with(style()?, &mut reaction_speed)?;
        say_velocity(INIT_SENDS, pair);
        send(pair);
    }
    Ok(())
}

fn say_velocity(i: u32, pair: Pair) {
    python_print(&["velocity changed to", &i.to_string(), &pair.speed.to_string(), &pair.accel.to_string()]);
}

fn initial_sends(style: Style, clock: &mut dyn Clock, send: &mut impl FnMut(Pair)) {
    // Each of the five sends prints its line with its index;
    // the in-game send then prints the same line with the index 5.
    for i in 0..INIT_SENDS {
        let pair = initial_pair(style);
        say_velocity(i, pair);
        send(pair);
        clock.sleep(INIT_PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    /// One `check` whose sends always succeed; returns the pair sent, if any.
    fn check(r: &mut ReactionSpeed, style: Style, state: &str, rs: i64, now: Duration) -> Option<Pair> {
        let mut sent = None;
        r.check(style, state, rs, now, |pair| {
            sent = Some(pair);
            Ok::<(), ()>(())
        })
        .unwrap();
        sent
    }

    #[test]
    fn classic_game_profile_after_three_seconds() {
        const STYLE: Style = Style::Classic;
        // State change to a game → trigger; > 3 s later the target speed is rs rescaled
        // from 70..100 to 150..255 and truncated, the target acceleration 255 - that.
        let mut r = ReactionSpeed::new();
        check(&mut r, STYLE, "none", 100, Duration::ZERO);
        assert_eq!(check(&mut r, STYLE, "ac", 100, S), None);
        assert_eq!(check(&mut r, STYLE, "ac", 100, S * 4), None, "exactly 3 s is not > 3");
        assert_eq!(
            check(&mut r, STYLE, "ac", 100, S * 4 + Duration::from_millis(1)),
            Some(Pair { speed: 255, accel: 0 })
        );
        // Back to idle: the slow profile is targeted at once.
        assert_eq!(check(&mut r, STYLE, "none", 100, S * 10), Some(Pair { speed: 4, accel: 200 }));
    }

    #[test]
    fn sv_state_change_resets_the_sent_pair_and_holds_the_slow_target() {
        const STYLE: Style = Style::Sv { sv_model: true };
        let mut r = ReactionSpeed::new();
        // Change (None → 'ac'): sent := 6/6, trigger; within 3 s target := 5/5 → differs → send 5/5.
        assert_eq!(check(&mut r, STYLE, "ac", 100, Duration::ZERO), Some(Pair { speed: 5, accel: 5 }));
        assert_eq!(check(&mut r, STYLE, "ac", 100, S * 2), None);
        // > 3 s: trigger cleared, target stays until the next frame follows the SV target pair.
        assert_eq!(check(&mut r, STYLE, "ac", 100, S * 4), None);
        assert_eq!(check(&mut r, STYLE, "ac", 100, S * 5), Some(Pair { speed: 131, accel: 131 }));
    }
}
