+++
title = "Silent Wings"
summary = "Enable network telemetry from the simulator and verify it during a flight."
group = "games"
order = 99
keywords = "Silent Wings flight glider telemetry UDP"
related = ["game-setup", "udp-forwarding", "no-telemetry"]
game_ids = ["silentwings"]
+++

## Set up telemetry

Use **Silent Wings → Setup** in the PC game list to get the destination address and port. With the simulator closed, find `options.dat` in the active game profile, which may be under the prefix’s VirtualStore folder. Enable `use_output_udp`, set the protocol to binary, and match the address and port shown by OpenRigCue. Save and restart. Start a flight, then check attitude and motion data in OpenRigCue.

## If telemetry is missing

Confirm the options were saved and the chosen port matches the receiver. A second receiver or a changed firewall rule can prevent the stream from arriving.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
