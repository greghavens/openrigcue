+++
title = "Fix spikes, clipping and reversed cues"
summary = "Compare raw telemetry with the motion response during loading screens, crashes and normal play."
group = "motion"
order = 99
keywords = "heave spikes Assetto Corsa ACC curb DCS sway BeamNG crash RaceRoom menu F1 reversed pitch GT7 traction loss V-Racer jerky tilt extreme"
related = ["motion-tuning", "telemetry-tools", "motion-faults", "profiles"]
+++

## Locate the spike

Keep motion disabled while inspecting the game’s signal. Open **Games → Telemetry**, enable **Capture**, and choose the affected channel under **Plot**. Reproduce the change in a menu, on a curb or during a transition into a session. Compare it with the normal operating range from a repeatable lap or flight.

If the raw channel spikes, adjust the profile’s available range, clipping or smoothing controls, or disable the specific effect that you cannot tune comfortably. An impact or loading transition can be much larger than normal cornering and braking. A larger input range or lower effect strength will trade away some detail during normal play.

## Check direction separately

Use a slow, predictable hill, turn or acceleration to check the sign of pitch, traction loss or another axis. Compare that with an isolated platform test. If the hardware test itself goes in the wrong direction, correct the model and controller mapping first. When the platform test is correct and only one game’s cue is reversed, verify your game-specific direction settings before changing a global assignment.

## Save a game-specific fix

Keep a baseline profile, then save the change for the specific game or vehicle that needs it. If the affected channel is missing or shows implausible readings on the current build, include a short capture and the game version when filing an issue.
