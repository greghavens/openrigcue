+++
title = "Configure LEDs, iFlag, tach and gear displays"
summary = "Set up supported display controllers, shift alerts and per-game output."
group = "effects"
order = 99
keywords = "iFlag LED Go LEDGo strip TACH GEAR SLI shift light shift beep gear indicator reprogram color RPM"
related = ["usb-devices", "telemetry-tools", "hud"]
+++

## Connect the display

Use the output type and firmware documented for your device. **Hardware → Hardware** lets you choose its device connection. OpenRigCue supports iFlag 8×8 panels using compatible Colorduino/Uno or Mega 2560 builds, and a SymProjects gear indicator.

## Select the data

- **Tuning → IFlag** controls game flag output. Verify the game and session actually emit the flag channel being tested.
- **Tuning → LED** and **Tach** control supported strip and tach behavior. Check the RPM and gear values in **Games → Telemetry**.
- If a sound plays at high RPM, check the shift point and beep or voice settings before changing global audio.

## Check physical configuration

For a blank display, verify the port, stable power and model selection. For unexpected colors or patterns, confirm firmware and controller variants. If the device requires reprogramming to change a physical color or LED order, use its manufacturer’s utility and documentation for your exact board.
