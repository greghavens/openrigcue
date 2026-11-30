+++
title = "Assetto Corsa Competizione"
summary = "Set up shared memory and check telemetry in a live ACC session."
group = "games"
order = 99
keywords = "ACC AC2 broadcast shared memory"
related = ["proton", "no-telemetry", "profiles"]
game_ids = ["acc"]
+++

## Set up telemetry

Choose **Assetto Corsa Competizione** in **Games → PC**. Quit Steam, apply the setup for the game, then restart Steam and start a practice session through Proton.

## If telemetry is missing

ACC can expose more than one telemetry interface. Verify the OpenRigCue bridge is actually running with the game and that the data changes on track. An external dashboard receiving broadcast messages does not verify the shared-memory data used by OpenRigCue. If the stream works but curbs are too sharp, check the game’s heave cue using the [spike and clipping guide](@support/unstable-telemetry/).

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
