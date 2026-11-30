+++
title = "Farming Simulator 19, 22 and 25"
summary = "Install the game mod, enable it in a save and run the named-pipe bridge."
group = "games"
order = 99
keywords = "FS19 FS22 FS25 Farming Simulator mod FMTelemetry named pipe"
related = ["proton", "game-setup", "no-telemetry"]
game_ids = ["fs19", "fs22", "fs25"]
+++

## Set up telemetry

In **Games → PC**, choose the installed Farming Simulator edition and apply its setup. Enable the telemetry mod for the save when loading it, then launch the game through the Proton bridge. Enter a vehicle and start driving.

## If telemetry is missing

Check that the mod is in the Windows prefix’s mods folder and enabled for that save. Verify the game log for mod errors, keep the bridge in the same prefix and make sure the named-pipe relay has not been disabled. A copied mod for a different game release can fail to load.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
