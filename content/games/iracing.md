+++
title = "iRacing"
summary = "Check the shared-memory feed in an on-track session and verify which channels the car provides."
group = "games"
order = 99
keywords = "iRacing shared memory SDK flags anticheat Linux"
related = ["proton", "displays", "no-telemetry"]
game_ids = ["iracing"]
+++

## Set up telemetry

If iRacing runs in your Wine environment, apply its PC setup with the client and Steam closed. This configures the Proton bridge and checks the game’s `app.ini`. If you need to inspect the file, the regular memory feed uses `irsdkEnableMem=1` with `irsdkLog360Hz=0`. Start an on-track session to verify the relay.

## If telemetry is missing

The presence of an iRacing catalog entry describes telemetry support. Whether iRacing itself can launch under Linux depends on its current platform and anti-cheat requirements. If the game launches but OpenRigCue has no signal, verify the prefix and bridge first. Check your game’s reported flags and car fields before tuning iFlag or shaker effects.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
