+++
title = "KartKraft"
summary = "Enable the game’s UDP Output and match the listener address and port."
group = "games"
order = 99
keywords = "KartKraft Kart Kraft UDP"
related = ["game-setup", "no-telemetry", "udp-forwarding"]
game_ids = ["kartkraft"]
+++

## Set up telemetry

Under the game’s **Preferences → Game → Telemetry**, turn on **UDP Output**. Use the IP and port shown in **Games → PC → KartKraft → Setup**.

## If telemetry is missing

Drive a session and watch speed or RPM. If the stream is idle, verify that Settings was saved and another app is not occupying the UDP port. If motion changes when loading a track or returning to the menus, compare those transitions with driving data using [the cue troubleshooting guide](@support/unstable-telemetry/).

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
