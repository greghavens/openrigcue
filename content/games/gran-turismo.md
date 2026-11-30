+++
title = "Gran Turismo 7 and Gran Turismo Sport"
summary = "Enter the PlayStation’s IP and verify the LAN telemetry handshake."
group = "games"
order = 99
keywords = "GT7 GT Sport Gran Turismo PlayStation PS4 PS5 heartbeat"
related = ["console", "no-telemetry", "udp-forwarding"]
game_ids = ["gt7", "gtsport"]
+++

## Set up telemetry

On the PlayStation, locate its IP under **Settings → Network**. Open the corresponding game in **Games → Console** on the Linux PC and enter that PlayStation address where the setup asks for the console IP. Activate the matching game in **Games → Console** and start driving.

## If telemetry is missing

If your console address changes after reboot, update the setup. Use the same LAN, avoid client isolation, and check the firewall for the game’s inbound UDP data. Test Sport and GT7 in their separate app entries.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
