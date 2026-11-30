+++
title = "Troubleshoot VR motion compensation"
summary = "Identify missing pose data, the wrong runtime, drift and movement in the wrong direction."
group = "vr"
order = 99
keywords = "VR motion compensation troubleshooting OpenXR OpenVR IntelliComp sensor drift double compensation SteamVR"
related = ["vr-overview", "openxr", "openvr", "diagnostics"]
+++

## Compensation does not engage

Check that the sensor is visible, the correct SteamVR driver or OpenXR layer is installed, and the runtime was restarted. Verify the game’s launch mode. The running app supplies a pose under `/dev/shm/openrigcue/rig-pose` when configured. A containerized runtime must have access to that shared pose.

## View drifts or moves the wrong way

Return the platform to neutral and recenter. Check sensor orientation and mounting and then evaluate one axis at a time. If the response appears stronger when enabled, check for an incorrect axis mapping or two active compensation paths. Review the center-of-rotation setting for translations during rotations.

## Verify without moving the platform

The repository includes `openrigcue-rigpose-sim` for a synthetic-pose bench test. Run it only when the real rig pose producer is stopped, then check whether the runtime reacts. If the synthetic pose works and the real rig pose fails, focus on the sensor link or calibration.
