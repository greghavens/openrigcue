+++
title = "Install and verify SteamVR compensation"
summary = "Register the SteamVR driver and work through driver or tracking issues."
group = "vr"
order = 99
keywords = "OpenVR SteamVR driver virtual tracker install tracking"
related = ["vr-overview", "vr-faults", "openxr"]
+++

## Register the driver

Open **Hardware → Motion Compensation → VR status** and find the **SteamVR** section. Then use **Install**. Restart SteamVR when prompted, then verify that the driver is enabled and the sensor publishes a pose. A source checkout also provides `crates/openrigcue-steamvr-driver/scripts/install.sh`.

## Verify in an OpenVR session

Launch the game in the mode that uses SteamVR and recenter at neutral. Check a small motion with the rig clear. A driver can be installed correctly while the game uses a different headset runtime, so confirm the runtime for the actual session.

If a driver update or show/hide setting leaves a stale integration, remove it using **Uninstall**, restart SteamVR and reinstall. Check the sensor independently before replacing the driver.
