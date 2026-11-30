+++
title = "Falcon BMS"
summary = "Read cockpit data through the Proton bridge and distinguish launcher and flight sessions."
group = "games"
order = 99
keywords = "Falcon BMS shared memory flight cockpit alternative launcher"
related = ["proton", "no-telemetry", "motion-tuning"]
game_ids = ["falconbms"]
+++

## Set up telemetry

Start Falcon BMS through a configured [Proton bridge](@support/proton/) in its Windows prefix. Enter a live cockpit rather than stopping at the launcher or mission setup.

## If telemetry is missing

Check that the bridge and simulator share the same prefix and that the flight data mapping is available after entering the cockpit. If the values stop after an update, record the Falcon BMS build, launcher and Proton version.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
