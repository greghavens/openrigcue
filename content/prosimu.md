+++
title = "Set up and troubleshoot Prosimu"
summary = "Choose the PRS200 or other listed Prosimu model and map its controller ports."
group = "motion"
order = 99
keywords = "PRS200 T1000 P5MP Dyadic SCN6 controller serial Pro Simu"
related = ["motion-setup", "motion-faults", "usb-devices"]
+++

## Identify the model

Distinguish the T1000 and P5MP layout and actuator type from the model plate or the rig’s purchase documentation. A multi-controller rig must have its ports assigned in the correct order. Use the controller count in the [hardware catalog](@site/compatibility/#hardware) as a cross-check.

## Verify each link

Open **Hardware → Hardware**, set the model and assign the serial ports. Confirm all controllers are powered. If a connection fails, attach one controller at a time to find its device node and check Linux access. Use the same physical port or a stable device path when names change on reboot.

After a safe device test, start a game and verify telemetry before adjusting power. Contact Prosimu for actuator wiring, servo alarms or controller settings.
