+++
title = "Assetto Corsa (PC)"
summary = "Get the PC game’s shared-memory data into OpenRigCue through Proton."
group = "games"
order = 99
keywords = "AC original Content Manager shared memory telemetry acs.exe"
related = ["proton", "no-telemetry", "games/assetto-corsa-console"]
game_ids = ["ac"]
+++

## Set up telemetry

In **Games → PC**, choose the original **Assetto Corsa** entry. Close Steam, use **Setup → Apply setup**, then reopen Steam and launch the game through Proton. Drive a lap in an active session.

## If telemetry is missing

The launcher and the driving executable are separate processes. Keep the bridge in the same prefix as the driving process and verify the game’s Steam launch options after a restart. A UDP console setup will not configure PC shared memory. If bumps or curbs feel too sharp with good telemetry, inspect heave on a repeatable section and follow the [spike and clipping guide](@support/unstable-telemetry/).

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
