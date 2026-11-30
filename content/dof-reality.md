+++
title = "Set up and troubleshoot DOF Reality"
summary = "Select an SMC3 model, wire one or two USB controllers and work through connection faults."
group = "motion"
order = 99
keywords = "SMC3 H2 H3 H4 H6 M2 P2 P3 P4 P6 two USB red X Arduino DOF motor firmware"
related = ["motion-setup", "motion-faults", "usb-devices"]
+++

## Match your controller count

Choose the exact DOF Reality model in **Hardware → Hardware**. Connect and identify the required USB controller or controllers. When two boxes are fitted, connect and identify them separately first, then map each to the correct app field according to the hardware labels and manufacturer setup. Stable device paths from `/dev/serial/by-id` can make identification easier when two adapters look the same.

Save, verify the rig’s connection state and use a supervised low-output test. If all motors are still despite an active session, compare a device test with live telemetry before changing the tune.

## Recover a missing box

Check each box’s power, USB cable and port individually. Look for both device nodes if the model needs two. If the app shows a connection error, check Linux permissions, other controller utilities and whether a hub drops devices after suspend.

## Maintenance tools

`openrigcue tools` opens USB diagnostics, SMC3 motor setup and DOF firmware maintenance. Close the regular motion daemon before using controller maintenance. Use the firmware for your exact controller revision and follow manufacturer instructions for changing settings, flashing and verifying limits.
