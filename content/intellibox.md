+++
title = "Set up an Intellibox accessory controller"
summary = "Configure the detected controller and troubleshoot connection, fan and LED behavior."
group = "effects"
order = 99
keywords = "Intellibox 1.0 2.0 Intelibox v5 v6 Red X reconnect flash firmware USB"
related = ["usb-devices", "wind", "displays", "diagnostics"]
+++

## Choose the hardware settings

In **Hardware → Hardware → Intellibox**, identify the serial device and select the attached accessories. Confirm the fan type, number of fan outputs and LED color order. Save and test each output separately at low power. The v5 and v6 controller families use firmware specific to the board.

## Check a reconnecting controller

Look for a stable device node and verify that the controller has adequate power. Try a direct USB connection using a known data cable. Check that another app or ModemManager is not probing the same serial port. After a firmware operation, wait for the normal device node to return before reconnecting.

## Separate startup behavior from game input

If all attached devices disappear together, start with the controller, power and USB connection. If a fan works in its test but a strip shows the wrong colors, verify each accessory’s settings separately. A hardware test independent of a game helps distinguish an output fault from a missing game signal.
