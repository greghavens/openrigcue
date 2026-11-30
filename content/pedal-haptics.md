+++
title = "Configure pedal, seat and wind haptics"
summary = "Set up SIM3D or HaptiCR outputs and verify the effect reaches the intended device."
group = "effects"
order = 99
keywords = "SIM3D Rumbler pedal rumble seat wind kit HaptiCR HapticR SimHub ShakeIt ABS lock wheel slip"
related = ["shakers", "wind", "usb-devices", "no-telemetry"]
+++

## Assign the controller and output

Identify each device and its connection. Open **Hardware → Hardware** to configure your supported SIM3D or HaptiCR device. Depending on theme and release, the HapticR page may appear when that hardware is available. Keep other tools from taking exclusive control of the same serial device.

## Tune and test

In **Tuning → SIM3D** or the matching haptics screen, test one output at a low level, then assign a distinct effect. For pedals, use an available brake or slip signal and verify it in a repeatable maneuver. For a seat or wind output, confirm the physical channel in a test before adjusting the live profile.

## No/weak output

Compare an isolated hardware test with a live session. If a specific cue is absent, check whether the title actually supplies that telemetry channel. If only one controller is missing, isolate its power and USB connection and inspect access to its device node.
