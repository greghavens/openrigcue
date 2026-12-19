//! What the dispatcher stores from a listener's
//! channel answers: channels it reads, channels it computes itself, and its fallbacks when a read fails.

use openrigcue_model::Telemetry;

use crate::udp_racing::unhandled::DispatcherEnds;

/// Channels the dispatcher computes itself instead of reading them from the listener.
const DISPATCHER_OWNED: &[&str] = &[
    "speed_kmh",
    "front_tl",
    "max_speed",
    "max_speed_kmh",
    "steering_wheel_max_angle",
    "yaw_angle",
    "cannon_firing",
    "missile_firing",
    "harmonized_gear",
];

/// Listener-read channels the dispatcher stores by name instead of in the auto-load loop
/// (registry entries that are not auto-loaded).
const DIRECT_READS: &[&str] = &["speed", "lateral_velocity", "yaw", "pitch", "roll"];

/// Auto-loaded channels whose registry `default` is `None`: the loop
/// leaves them unchanged when their read fails.
const KEPT_WHEN_READ_RAISES: &[&str] = &[
    "lateral_acceleration",
    "longitudinal_acceleration",
    "vertical_acceleration",
    "longitudinal_velocity",
    "vertical_velocity",
    "max_rpm",
    "rpm",
    "gear",
    "wheel_slip_lf",
    "wheel_slip_lr",
    "wheel_slip_rf",
    "wheel_slip_rr",
    "suspension_travel_lf",
    "suspension_travel_lr",
    "suspension_travel_rf",
    "suspension_travel_rr",
    "suspension_velocity_lf",
    "suspension_velocity_lr",
    "suspension_velocity_rf",
    "suspension_velocity_rr",
    "flag",
];

/// Whether the dispatcher takes `channel` from the listener (as opposed to computing it).
pub fn is_listener_read(channel: &str) -> bool {
    Telemetry::CHANNELS.contains(&channel) && !DISPATCHER_OWNED.contains(&channel)
}

/// Whether the dispatcher stores `channel` through its auto-load loop.
pub fn is_auto_load(channel: &str) -> bool {
    is_listener_read(channel) && !DIRECT_READS.contains(&channel)
}

/// Set every listener-read channel to 0, as such a listener reports for the channels it does not provide;
/// `car_name` and `track_loc` read 0 too, so the vehicle and location names are cleared. The listener then
/// overwrites what it does provide.
pub fn zero_listener_channels(t: &mut Telemetry) {
    t.vehicle.clear();
    t.location.clear();
    for name in Telemetry::CHANNELS.iter().filter(|n| !DISPATCHER_OWNED.contains(n)) {
        if let Some(v) = t.get_mut(name) {
            *v = 0.0;
        }
    }
}

/// The value the auto-load loop leaves in `channel` when its read fails (a text that is not a
/// number): the previous value for a `default: None` entry, otherwise the default (-1 for `raw_flag`, 0 for
/// the rest).
pub fn auto_load_fallback(channel: &str, previous: f64) -> f64 {
    if KEPT_WHEN_READ_RAISES.contains(&channel) {
        previous
    } else if channel == "raw_flag" {
        -1.0
    } else {
        0.0
    }
}

/// Publish a tick on which the listener's `speed` read fails (a NaN, infinite or non-numeric
/// speed has no integer value, or a listener whose every read fails): only the vehicle name (`None` when the `car_name` read
/// fails too, which keeps it), the cleared location and `lateral_velocity` (pass 0 when its own read fails)
/// are stored; every other channel keeps its value.
///
/// The dispatcher tick up to the top-speed update: failures of the `car_name` and `track_loc` reads are handled
/// (the location becomes 0), the first `speed` read only logs, `lateral_velocity` is stored
/// (0 on failure), then the top-speed update repeats the speed read, whose failure is
/// not handled: the tick ends before pitch, yaw, roll and the auto-load
/// loop.
///
/// Returns the [`DispatcherEnds`] the source reports for that tick.
pub fn publish_speed_unreadable(
    t: &mut Telemetry,
    vehicle: Option<String>,
    lateral_velocity: f64,
) -> Result<(), DispatcherEnds> {
    if let Some(name) = vehicle {
        t.vehicle = name;
    }
    t.location.clear();
    t.lateral_velocity = lateral_velocity;
    Err(speed_unreadable())
}

/// The top-speed update's failed speed read, which ends the dispatcher.
pub fn speed_unreadable() -> DispatcherEnds {
    DispatcherEnds::speed_read_raised()
}
