+++
title = "WRC Generations"
summary = "Enable the game’s UDP telemetry in UserSettings.cfg."
group = "games"
order = 99
keywords = "WRCG WRC Generations UDP UserSettings.cfg"
related = ["game-setup", "udp-forwarding", "games/ea-sports-wrc"]
game_ids = ["wrcg"]
+++

## Set up telemetry

Close the game. In the active user profile, look for `Documents/My Games/WRCG/UserSettings.cfg`. Enable `WRC.Telemetry.EnableTelemetry`, set the telemetry address and port from **Games → PC → Setup**, and save. For a local setup use `127.0.0.1` and set the rate to 60 if using the app’s suggested configuration.

## If telemetry is missing

If the file does not exist, launch once, change an in-game setting, quit and look again. Check the correct Proton prefix or user folder and make sure the game did not overwrite the settings on exit.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
