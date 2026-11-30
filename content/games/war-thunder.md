+++
title = "War Thunder and Aces of Thunder"
summary = "Check the local telemetry endpoint while a supported flight is underway."
group = "games"
order = 99
keywords = "War Thunder Aces of Thunder HTTP localhost 8111 flight telemetry"
related = ["game-setup", "no-telemetry", "motion-tuning"]
game_ids = ["warthunder", "acesofthunder"]
+++

## Set up telemetry

Launch the correct title and enter a flight session. The listener reads the simulator’s local HTTP telemetry interface. Check **Games → Telemetry** for flight data after spawning.

## If telemetry is missing

If a menu or ground mode shows zero values, retest in an aircraft. Confirm the game and app run where they can reach the local endpoint, and check whether the active title, mode and build expose the requested field. If motion is unexpectedly jerky despite a valid stream, inspect the affected angle or force first using the [cue troubleshooting guide](@support/unstable-telemetry/).

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
