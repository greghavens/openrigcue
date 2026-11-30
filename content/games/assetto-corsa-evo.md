+++
title = "Assetto Corsa EVO"
summary = "Use the EVO bridge setup and check your game build if fields go missing after an update."
group = "games"
order = 99
keywords = "ACE EVO beta update shared memory"
related = ["proton", "no-telemetry", "diagnostics"]
game_ids = ["acevo"]
+++

## Set up telemetry

Select **Assetto Corsa EVO** in **Games → PC**. Apply the Proton bridge setup with Steam closed and verify in a live drive after relaunching.

## If telemetry is missing

Check the exact EVO build and OpenRigCue version when a game update changes telemetry. Confirm the wrapper is in the Steam launch options and that both the bridge and the game use the same prefix. Report whether the game is detected but channels stay flat, or the app stays in Stand By.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
