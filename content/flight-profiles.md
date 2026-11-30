+++
title = "Set up aircraft and flight profiles"
summary = "Use aircraft-specific settings and verify attitude and force channels before enabling motion."
group = "motion"
order = 99
keywords = "flight sim msfs DCS IL-2 Falcon BMS aerobatic aircraft angle rate pitch roll flight profile"
related = ["motion-tuning", "profiles", "autotune", "games/flight-simulator"]
+++

## Choose a representative aircraft

Start a gentle flight in the aircraft you want to tune. Check the name reported by the game and select the matching profile when available. If the title does not report an aircraft separately, create or select an appropriate game tune and save a copy before changing it.

## Compare the flight channels

Open **Games → Telemetry**, enable **Capture** and look at pitch, roll and yaw while making small changes. Check which force channels the simulator supplies and whether particular aircraft report larger ranges. A rate-based output responds to the change in attitude, while an angle-based output responds to the attitude itself.

## Test with small maneuvers

Keep the rig clear during setup, then use a conservative profile. Start with one axis. Watch for an abrupt change when loading into the cockpit, re-centering or switching aircraft. Use [Autotune](@support/autotune/) or the [range and clipping guide](@support/unstable-telemetry/) before trying larger input changes.
