+++
title = "Install and verify OpenXR compensation"
summary = "Register the API layer and confirm that the game launches under the expected runtime."
group = "vr"
order = 99
keywords = "OpenXR XR API layer manifest Linux install headset OpenComposite runtime"
related = ["vr-overview", "vr-faults", "openvr"]
+++

## Install the layer

Open **Hardware → Motion Compensation → VR status**, find **OpenXR** and use **Install**. Restart the game and its runtime after installation. A source checkout also provides `crates/openrigcue-xr-layer/scripts/install.sh`. Use the app’s **Uninstall** action when removing it.

## Verify the active runtime and pose

OpenXR is selected by the game and runtime configuration. If a title offers different launch modes, check that it launches in OpenXR. Confirm the sensor is connected and calibrated, then make a small movement and compare compensation on and off within the same session.

For a title with an OpenVR mode, see [SteamVR compensation](@support/openvr/). Which modes are available depends on the game version and VR stack.
