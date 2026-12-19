//! When the active tune must be reloaded (evaluated every main-loop tick).

use crate::import::value::LegacyValue;
use openrigcue_model::python_compare::native_equal;

/// The vehicle a listener reports. The integer `0` means "no vehicle known"; a name may be
/// any string, including `''` (which the store treats like `0`, but the reload rule does not).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Vehicle {
    Unknown,
    Named(String),
}

impl Vehicle {
    pub fn named(name: impl Into<String>) -> Self {
        Vehicle::Named(name.into())
    }

    pub fn native_value(&self) -> LegacyValue {
        match self {
            Self::Unknown => LegacyValue::Int(0),
            Self::Named(name) => LegacyValue::Str(name.clone()),
        }
    }

    /// Text projection for display and older consumers; comparisons and lookups use the raw value.
    pub fn from_native(value: &LegacyValue) -> Self {
        if native_equal(value, &LegacyValue::Int(0)) {
            Self::Unknown
        } else {
            Self::Named(openrigcue_model::python_repr::str_value(value))
        }
    }
}

/// The previous-tick state the reload rule compares against, and the rule itself.
#[derive(Debug, Clone, PartialEq)]
pub struct ReloadTracker {
    /// The game running on the previous tick; `None` before the first tick.
    previous_game: Option<String>,
    /// The vehicle reported on the previous tick; a null value before the first tick.
    previous_vehicle: LegacyValue,
    /// The last vehicle reported while a game ran (`0` otherwise).
    last_vehicle: Vehicle,
    last_vehicle_value: LegacyValue,
    /// A reload was requested regardless of the rule.
    forced: bool,
}

impl Default for ReloadTracker {
    fn default() -> Self {
        ReloadTracker {
            previous_game: None,
            previous_vehicle: LegacyValue::None,
            last_vehicle: Vehicle::Unknown,
            last_vehicle_value: LegacyValue::Int(0),
            forced: false,
        }
    }
}

/// Games that mean "no game": the stand-by profile is active.
fn is_standby(game: &str) -> bool {
    matches!(game, "test" | "emulator" | "none" | "")
}

impl ReloadTracker {
    /// Requests a reload on the next tick (Cancel, profile import).
    pub fn force_reload(&mut self) {
        self.forced = true;
    }

    /// Forgets the last vehicle, as leaving profile edit mode
    /// without a listener and picking a game on the Games page do.
    pub fn forget_vehicle(&mut self) {
        self.last_vehicle = Vehicle::Unknown;
        self.last_vehicle_value = LegacyValue::Int(0);
    }

    /// The vehicle the UI shows and saves to while the listener momentarily reports none.
    pub fn displayed_vehicle<'a>(&'a self, current: &'a Vehicle) -> &'a Vehicle {
        match current {
            Vehicle::Unknown => &self.last_vehicle,
            named => named,
        }
    }

    /// Use the last actual value for numeric zero, then convert to display text.
    pub fn displayed_native_vehicle(&self, current: &LegacyValue) -> Vehicle {
        Vehicle::from_native(if native_equal(current, &LegacyValue::Int(0)) {
            &self.last_vehicle_value
        } else {
            current
        })
    }

    pub fn last_native_vehicle(&self) -> &LegacyValue {
        &self.last_vehicle_value
    }

    /// One main-loop tick: the reload rule and then the loop's bookkeeping (remember a reported vehicle, clear it
    /// when no game runs, store this tick's game and vehicle). Returns whether to reload.
    pub fn tick(&mut self, game: &str, vehicle: &Vehicle) -> bool {
        self.tick_native(game, &vehicle.native_value())
    }

    /// The same reload rule without reducing listener values to display text.
    pub fn tick_native(&mut self, game: &str, vehicle: &LegacyValue) -> bool {
        let reload = self.decide_native(game, vehicle);
        if !native_equal(vehicle, &LegacyValue::Int(0)) {
            self.remember_actual_vehicle(vehicle);
        }
        if game == "none" {
            self.forget_vehicle();
        }
        self.remember_vehicle_input(vehicle);
        self.remember_game_input(game);
        reload
    }

    /// Only the reload rule: consume the force flag without advancing later loop bookkeeping.
    pub fn decide_native(&mut self, game: &str, vehicle: &LegacyValue) -> bool {
        if self.forced {
            self.forced = false;
            return true;
        }
        let previous_game = self.previous_game.as_deref();
        if is_standby(game) {
            // Leaving a game reloads the stand-by profile; staying in stand-by does not.
            return previous_game != Some("none") && previous_game != Some(game);
        }
        if previous_game != Some(game) {
            return true;
        }
        // Same game: a vehicle change reloads, unless it is the vehicle already loaded or the
        // vehicle is momentarily unknown after a known one.
        let mut reload = !native_equal(&self.previous_vehicle, vehicle);
        if native_equal(&self.last_vehicle_value, vehicle) {
            reload = false;
        }
        if native_equal(vehicle, &LegacyValue::Int(0)) && !native_equal(&self.last_vehicle_value, &LegacyValue::Int(0))
        {
            reload = false;
        }
        reload
    }

    /// The assignment after telemetry readouts; the caller performs the nonzero guard.
    pub fn remember_actual_vehicle(&mut self, vehicle: &LegacyValue) {
        self.last_vehicle_value = vehicle.clone();
        self.last_vehicle = Vehicle::from_native(vehicle);
    }

    /// Stores this tick's vehicle; runs after sidebar refresh and before notifications.
    pub fn remember_vehicle_input(&mut self, vehicle: &LegacyValue) {
        self.previous_vehicle = vehicle.clone();
    }

    /// Stores this tick's game; follows the vehicle assignment.
    pub fn remember_game_input(&mut self, game: &str) {
        self.previous_game = Some(game.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn car(name: &str) -> Vehicle {
        Vehicle::named(name)
    }

    /// A different game in a running game always reloads.
    #[test]
    fn game_change_reloads() {
        let mut t = ReloadTracker::default();
        t.tick("ac", &car("bmw"));
        assert!(t.tick("acc", &car("bmw")));
    }

    /// Vehicle change, same vehicle, and unknown-vehicle cases.
    #[test]
    fn vehicle_rules() {
        let mut t = ReloadTracker::default();
        assert!(t.tick("ac", &Vehicle::Unknown));
        assert!(!t.tick("ac", &Vehicle::Unknown));
        assert!(t.tick("ac", &car("bmw")), "unknown → bmw reloads");
        assert!(!t.tick("ac", &car("bmw")));
        assert!(!t.tick("ac", &Vehicle::Unknown), "vehicle momentarily unknown keeps the bmw tune");
        assert!(!t.tick("ac", &car("bmw")), "back to the vehicle already loaded");
        assert!(t.tick("ac", &car("audi")));
        assert_eq!(t.displayed_vehicle(&Vehicle::Unknown), &car("audi"));
    }
}
