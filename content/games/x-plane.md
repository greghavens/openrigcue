+++
title = "X-Plane"
summary = "Send the app the X-Plane data outputs it uses and confirm they update in flight."
group = "games"
order = 99
keywords = "Xplane X-Plane 10 11 12 Data Output UDP flight network"
related = ["game-setup", "no-telemetry", "motion-tuning"]
game_ids = ["xplane"]
+++

## Set up telemetry

In **Games → PC**, open the setup for your X-Plane version. In the simulator’s **Data Output** settings, enable network output to the address and port shown by the app. For a local install, use `127.0.0.1`. Select the output groups specified for your version.

## If telemetry is missing

Start a flight and check pitch, roll and speed. A working socket can still have missing telemetry groups, so confirm the data rows are checked for network transmission. If sending from a different computer, check its destination and the Linux PC firewall.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
