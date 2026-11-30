+++
title = "IL-2 Sturmovik and Cliffs of Dover"
summary = "Set up the matching UDP export or the Windows shared-memory bridge."
group = "games"
order = 99
keywords = "IL2 IL-2 BOS Battle of Stalingrad Blitz Cliffs of Dover multiple profiles UDP motiondevice"
related = ["proton", "profiles", "motion-tuning"]
game_ids = ["il2", "il2_cliffs"]
+++

## Set up telemetry

For **IL-2 Sturmovik**, close the simulator and use **Setup → Apply setup**. If configuring its `data/startup.cfg` manually, enable both `motiondevice` and `telemetrydevice` and use the address and port shown in the setup dialog. **Cliffs of Dover** uses the [Proton bridge](@support/proton/) for its shared-memory path.

## If telemetry is missing

Check that the simulator is reading the edited instance of the configuration, then start a live flight. Compare attitude and acceleration, and use separate vehicle profiles for aircraft with different ranges.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
