+++
title = "Connect a Bluetooth OBD2 head-up display"
summary = "Pair the display using BlueZ and check that it receives driving data."
group = "effects"
order = 99
keywords = "OBD2 HUD emulator LCD Bluetooth LE BLE BlueZ pairing speed display"
related = ["usb-devices", "displays", "telemetry-tools"]
+++

## Verify the display and adapter

Use compatible OBD2HUD firmware and a working Bluetooth LE adapter with BlueZ. Put the display in its connectable state and open **Hardware → Hardware** to configure the HUD. Keep it close to the rig computer for the first connection.

## Validate readings

Start a game that exposes relevant speed or RPM fields, verify them in **Games → Telemetry**, and check the display. If the HUD is visible but blank, check the connection and the active game’s fields. If discovery fails, verify Bluetooth is powered, check whether another host is connected, and follow the device’s instructions for pairing or clearing stale pairings.

## Firmware

Use your device’s supported firmware and documented flash procedure for its exact board. Firmware and bootloader issues should be resolved before tuning the game or output profile.
