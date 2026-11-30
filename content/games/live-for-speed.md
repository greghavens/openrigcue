+++
title = "Live for Speed"
summary = "Enable the game’s motion and dashboard telemetry outputs."
group = "games"
order = 99
keywords = "LFS Live for Speed OutSim OutGauge UDP cfg.txt"
related = ["game-setup", "udp-forwarding", "no-telemetry"]
game_ids = ["lfs"]
+++

## Set up telemetry

Close the game after running it once. Use **Live for Speed → Setup → Apply setup** in **Games → PC**. Verify the relevant OutSim and OutGauge output configuration, then restart and drive a test lap.

## If telemetry is missing

If the dashboard works but motion does not, check OutSim separately. Verify the active installation and its output port. Record speed and orientation in the app during a lap before tuning.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
