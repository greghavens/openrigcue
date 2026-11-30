+++
title = "V-Racer Hoverbike"
summary = "Use the JSON UDP export configured by the game’s setup action."
group = "games"
order = 99
keywords = "V-Racer VRacer Hoverbike JSON UDP 8051"
related = ["game-setup", "no-telemetry", "diagnostics"]
game_ids = ["vracer"]
+++

## Set up telemetry

Run the game once, close it and choose **V-Racer Hoverbike → Setup → Apply setup** in **Games → PC**. The setup uses the game’s `telemetry.json` file and a local port. Start a ride through the same installation.

## If telemetry is missing

Check that the active Wine prefix contains the modified file and that its destination still matches the app. Verify in a ride. If you receive a parse error after an update, include the version and affected fields in your report.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
