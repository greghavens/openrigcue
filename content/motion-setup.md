+++
title = "Set up a motion platform"
summary = "Choose the exact model, map its controllers and run a supervised first test."
group = "motion"
order = 1
keywords = "motionbox actuator platform setup model rumble test controller Serial UDP CAN VNM Dyadic Actuon8"
related = ["motion-faults", "motion-tuning", "usb-devices"]
+++

## Prepare the rig

Finish mechanical installation, limits and commissioning using the platform manufacturer’s instructions. Keep the emergency stop in reach and make sure there is room for the platform’s full travel. Shut down other software that could send motion commands.

## Select the controller

1. Open **Hardware → Hardware**. Identify the controller by model, connection type and port. Use [the motion model catalog](@site/compatibility/#hardware) to match the actuator count and controller count.
2. Select the exact platform model. Assign the required serial ports or network endpoints and save.
3. With the rig clear and nobody in it, run the lowest available supervised test. Stop if an axis moves in the wrong direction, chatters or approaches a travel limit. Resolve that before tuning.

![OpenRigCue diagram showing the degrees of freedom of a motion platform](@assets/img/6dof.png)

## Model-specific setup

Use the guide for [DOF Reality](@support/dof-reality/), [Thanos or PT-Actuator](@support/thanos-pt/), [Prosimu](@support/prosimu/) or [Yaw](@support/yaw/). Other listed models, including VNM and platforms using Dyadic actuators, use the connection type shown by the manufacturer. See [hardware and firmware availability](@support/hardware-limits/) for release-specific limits.
