+++
title = "Troubleshoot motion errors"
summary = "Trace disconnected controllers, no movement and axes that respond unexpectedly."
group = "motion"
order = 99
keywords = "red X motionbox no movement surge actuator reversed platform problem USB fault test works"
related = ["motion-setup", "usb-devices", "no-telemetry", "diagnostics"]
+++

## Controller disconnected

Check controller power, cables and the emergency-stop state. Match the exact configured model and port in **Hardware → Hardware**. Check `lsusb`, serial permissions and whether another app is holding the port. For a network controller, confirm the configured controller IP and port match the hardware.

## Controller connected, rig still idle

Check whether the rig bus shows the output enabled. Test with the controller’s normal startup state and rig clear. If the supervised test works, check live game data and active profile. If it fails, inspect controller indicators and manufacturer diagnostics before modifying the tune.

## Wrong direction or aggressive travel

Stop the test immediately. Confirm the model, controller order, actuator assignments, mounting orientation and manufacturer limits. For a reversed or relocated surge actuator, use the vendor’s mechanical and controller procedure. Test that axis on its own before combining it with other cues. Ask the platform vendor about recurring alarms or unexpected movement.
