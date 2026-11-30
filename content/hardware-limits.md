+++
title = "Check hardware and firmware availability"
summary = "Find which controller modes ship in the standard release and what to confirm before flashing."
group = "effects"
order = 99
keywords = "firmware BIOS board unsupported Bosch laser SimTech Revolution Actuon8 standard AppImage"
related = ["usb-devices", "motion-setup", "hud"]
+++

## Use the exact listed model

The [hardware catalog](@site/compatibility/#hardware) lists the motion models enabled in the regular AppImage. SimTech Revolution is not exposed as a standard motion platform configuration. The Bosch laser is unsupported. Contact the device vendor or open a GitHub issue with details when your hardware uses a different controller variant.

## Check firmware separately

OpenRigCue supports devices with suitable firmware already installed. Third-party firmware is distributed by its respective vendor. The AppImage includes an experimental OpenRigCue OBD2HUD image. Verify the board and required firmware before opting into an update. For a working device, confirm that a firmware update is necessary before changing it.
