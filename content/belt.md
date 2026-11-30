+++
title = "Set up and tune an active belt"
summary = "Configure a supported belt tensioner, verify its response and trace a missing cue."
group = "effects"
order = 99
keywords = "TensionR active belt tensioner Dayond CAN ESP32 tension braking surge"
related = ["motion-setup", "usb-devices", "no-telemetry"]
+++

## Prepare and verify the hardware

Use the manufacturer’s mounting, power and restraint instructions. Confirm the quick release and physical stop are accessible. Match the controller in **Hardware → Hardware** and verify the configured connection. OpenRigCue includes support for the Dayond CAN-over-ESP32 transport.

## Check response safely

Keep the rig clear and the belt unoccupied for the first hardware test. Start with the lowest practical setting and stop if it tightens unexpectedly or fails to release. In **Tuning → Belt**, set conservative cue gains and test braking with live telemetry before increasing other effects.

## Diagnose missing or constant tension

Check the controller, power and any reported limit or safety state. If the belt responds in test but never in a game, inspect surge or braking channels and confirm the belt profile is enabled. If the belt remains loaded after the signal stops, use the physical stop or release and investigate the hardware before resuming.
