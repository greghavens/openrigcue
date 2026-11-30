+++
title = "DCS World"
summary = "Enable the telemetry export in the correct Saved Games directory."
group = "games"
order = 99
keywords = "DCS World openbeta export Lua Scripts Hooks multiplayer"
related = ["game-setup", "no-telemetry", "motion-tuning"]
game_ids = ["dcs"]
+++

## Set up telemetry

Close DCS. Select the matching DCS entry under **Games → PC** and run **Apply setup**. In a Proton or Wine installation, the hook belongs under the DCS user profile in the prefix’s **Saved Games** folder. Launch a local flight and check attitude and acceleration.

## If telemetry is missing

Verify the export hook is in the Saved Games instance the current executable uses. If single-player works but a multiplayer server does not, check the server’s export settings. Preserve any existing export scripts before making manual changes. If an aircraft spawn triggers a momentary sway spike, inspect it with motion disabled and follow the [spike and clipping guide](@support/unstable-telemetry/).

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
