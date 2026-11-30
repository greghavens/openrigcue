+++
title = "Set up Thanos, Thanos4U and PT-Actuator"
summary = "Select the AMC or PT controller type and troubleshoot serial, UDP or CAN connectivity."
group = "motion"
order = 99
keywords = "AMC AASD15A MDBOX NANO Thanos4U PT-Actuator 4U firmware CAN UDP USB"
related = ["motion-setup", "motion-faults", "usb-devices"]
+++

## Choose the correct transport

Match the physical controller before choosing a model. Thanos AMC variants include AASD15A, MDBOX, NANO and Thanos4U. PT-Actuator models can use UDP or a CAN bridge. Check the [model list](@site/compatibility/#hardware) and the controller label. A serial device needs USB access on Linux, while an IP-connected controller needs the correct address and port.

## Commission before tuning

Complete actuator calibration and travel settings using the manufacturer’s controller instructions. Configure the matching OpenRigCue entry in **Hardware → Hardware**. With an empty rig and the stop in reach, check connection and run the smallest safe test.

## Diagnose connection and firmware problems

Isolate the controller from competing utilities. Check USB identity or network reachability, the selected model, controller alarms and the firmware version. Use the vendor’s update method and the firmware for the exact board revision. Confirm connection and safe travel after an update, then restore tuning.
