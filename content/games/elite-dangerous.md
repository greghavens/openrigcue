+++
title = "Elite Dangerous"
summary = "Verify that the live client is detected and the game build matches the available telemetry reader."
group = "games"
order = 99
keywords = "Elite Dangerous Horizons Odyssey ED process memory offsets profile"
related = ["profiles", "no-telemetry", "diagnostics"]
game_ids = ["ed"]
+++

## Set up telemetry

Launch the full game client and enter a flight, then open **Games → Telemetry**. The Elite Dangerous listener reads the running game process. Select or create a profile for the kind of flight you want to tune.

## If telemetry is missing

If the launcher is visible but telemetry is missing, check whether the actual game executable is running under the same user. A game update may change the memory layout the reader expects. Note the client build and any offset or permission-related error before filing an issue. Keep the app and game under your regular user; consult the distro’s process-access policy if it reports a denial.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
