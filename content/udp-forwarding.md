+++
title = "Share UDP telemetry with another app"
summary = "Set one receiver port and forward packets to dashboards or other telemetry tools."
group = "telemetry"
order = 5
keywords = "UDP port forward SimHub dashboard address in use conflict listener"
related = ["no-telemetry", "usb-devices", "console"]
+++

## Assign the receiving port

Point the game at OpenRigCue’s address and input port. If another tool already owns the same address and port, give each tool a distinct port or configure the game to send to multiple destinations if supported.

## Add a forwarding destination

In **Games → PC** or **Console**, open the game’s setup controls and find its UDP port forwarding settings. Add the other app’s IP and listening port. Use `127.0.0.1` for an app on the same computer. Apply the change, then verify both tools during an active session.

## Resolve a conflict

Stop one telemetry consumer at a time and retest. If the input only works when the other app is closed, check for a shared port and remove any forwarding loop. If only a physical device disappears, check whether both apps are opening the same USB serial device instead. One app should own that device at a time.
