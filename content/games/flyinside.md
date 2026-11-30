+++
title = "FlyInside Flight Simulator"
summary = "Install the OpenRigCue startup script to enable UDP telemetry."
group = "games"
order = 99
keywords = "FlyInside Flight Simulator startup chai UDP scripts"
related = ["game-setup", "no-telemetry", "diagnostics"]
game_ids = ["flyinside"]
+++

## Set up telemetry

From **Games → PC → FlyInside → Setup**, save the provided `Startup_OpenRigCue.chai` into the simulator’s `Data/Scripts` directory. Restart the sim and check for packets during a flight.

## If telemetry is missing

Check whether the simulator loaded the startup script and is using the correct user path and port. The script is included, but it has not been verified against the actual simulator. Include your simulator version and its script log in any report.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
