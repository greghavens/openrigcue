+++
title = "Microsoft Flight Simulator and Prepar3D"
summary = "Configure the SimConnect network endpoint for MSFS 2020/2024, FSX or Prepar3D."
group = "games"
order = 99
keywords = "MSFS 2020 2024 MS Flight Simulator FSX Prepar3D P3D SimConnect XML"
related = ["game-setup", "motion-tuning", "no-telemetry"]
game_ids = ["fs2020", "fs2024", "fsx", "p3d"]
+++

## Set up telemetry

Run the simulator once, then close it. In **Games → PC**, pick the exact edition and distribution option, then apply the SimConnect setup where available. Start a flight and verify attitude and acceleration in OpenRigCue.

## If telemetry is missing

Check the active simulator’s `SimConnect.xml` and confirm that it enables IPv4 with an address and port reachable from the rig PC. Steam and Microsoft Store editions can store user settings in different folders. Confirm the exact edition and build when reporting a problem, and validate flight data before testing output. If a specific aircraft produces sharp cues, compare its ranges with a known flight using the [aircraft profile guide](@support/flight-profiles/).

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
