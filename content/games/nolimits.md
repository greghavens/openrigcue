+++
title = "NoLimits 2 Roller Coaster"
summary = "Start NoLimits 2 with its telemetry server enabled."
group = "games"
order = 99
keywords = "No Limits NoLimits2 Steam telemetryport TCP"
related = ["game-setup", "no-telemetry", "motion-tuning"]
game_ids = ["nl2"]
+++

## Set up telemetry

Find the port in **Games → PC → NoLimits 2 → Setup**. Add the telemetry flag and matching port as launch arguments, substituting your port for the placeholder. Use the selected shortcut or Steam entry every time.

```text
--telemetry --telemetryport=<port>
```

## If telemetry is missing

Make sure the running instance received both flags. Start a ride instead of the editor and check for telemetry. If another app is using the same endpoint, move one of the tools to a separate port.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
