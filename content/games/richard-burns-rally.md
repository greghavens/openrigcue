+++
title = "Richard Burns Rally with Next Generation Physics"
summary = "Enable UDP from the NGP plugin and check its destination in the active installation."
group = "games"
order = 99
keywords = "RBR NGP RallySimFans Richard Burns Rally UDP"
related = ["game-setup", "udp-forwarding", "no-telemetry"]
game_ids = ["rbr"]
+++

## Set up telemetry

Enable the **Next Generation Physics** plugin. In the game’s NGP plugin screen, enable UDP telemetry. If editing `RichardBurnsRally.ini` manually with the game closed, set `udpTelemetry` to `1` and use the address and port in OpenRigCue’s setup dialog for `udpTelemetryAddress` and `udpTelemetryPort`.

## If telemetry is missing

Check the config in the instance that your rally launcher starts. If settings revert, update them with the game closed and verify after relaunching. Drive a stage and check speed and acceleration before tuning.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
