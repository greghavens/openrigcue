+++
title = "Set up VR motion compensation"
summary = "Connect the sensor, set the centre of rotation and calibrate so the cockpit stays still while the rig moves."
group = "vr"
order = 1
keywords = "IMU IntelliComp WitMotion JY901 calibration calibrate recenter centre center of rotation seated height headset SteamVR OpenXR"
related = ["openvr", "openxr", "vr-faults"]
+++

Without compensation, the headset sees the rig move and the cockpit tilts around you. OpenRigCue measures the rig's movement and removes it from the headset view. Everything is set up in OpenRigCue under **Hardware → Motion Compensation**. There is nothing to set inside SteamVR.

<figure><a href="@assets/img/vr.webp"><img src="@assets/img/vr.webp" alt="Hardware Motion Compensation screen with pose sensor and runtime settings" width="1580" height="1120" loading="lazy"></a><figcaption>Hardware → Motion Compensation. The VR status group at the bottom shows what the sensor reads and which integration is compensating.</figcaption></figure>

Keep the rig parked and motion output off until step 7.

## 1. Mount the sensor

Skip this step for IntelliComp, which works out the rig's movement from the platform itself.

Fix the WitMotion sensor firmly to the moving part of the rig, as close to the seat as you can. It must move exactly as the seat does, with no wobble. Under **Settings → Installation**, choose **Horizontal** if the sensor lies flat or **Vertical** if it stands upright.

## 2. Connect and choose the sensor

1. Plug in the WitMotion sensor. OpenRigCue finds it on its own.
2. Under **Sensor → Type**, choose **WITMotion** (or **IntelliComp**).
3. Turn on **Motion Compensation** in the hardware list on the left.
4. In the **VR status** group, **Sensor Reading** shows **Connected**, the port and three angles. Tilt the sensor by hand and the angles change.

If it does not connect, see [USB and serial devices](@support/usb-devices/) for permissions.

Tilt the seat forward by hand and watch **Axis values**. If **Roll** changes instead of **Pitch**, turn on **Settings → Swap Roll / Pitch**.

## 3. Zero the sensor

WitMotion only. Park the rig level at its neutral position, then press **Calibrate sensor** (in the **Runtime** row) and confirm. The current reading becomes zero, and **Axis values** drop to about 0. You can also zero one axis with the **Calibrate** button under that axis's **Options**.

Do this again if you move the sensor.

## 4. Install the VR integration

In the **VR status** group, press **Install** for the runtime your game uses:

- **SteamVR** for SteamVR games. SteamVR restarts to load it.
- **OpenXR** for games that run on another OpenXR runtime.

Install one. If both are installed, the SteamVR one compensates and the OpenXR one stands aside. Start the game, and **Active Consumer** shows which one is compensating.

## 5. Set the centre of rotation

The centre of rotation is the point the rig tilts around. Measure it from your eyes while you sit in the rig. Press **OpenVR setup** (in the **Runtime** row) and enter, in millimetres:

- **Forward**: how far the pivot is in front of your eyes (negative if it is behind).
- **Below**: how far the pivot is below your eyes.
- **Right**: how far the pivot is to your right (negative if it is to your left).

With **Use Seated Height** on, **Below** uses **Settings → Seated Height**. Turn it off to enter **Below** yourself. These settings apply to both SteamVR and OpenXR.

## 6. Recenter in the headset

Put the headset on, sit straight and look straight ahead with the rig at neutral. Press **Recenter** in the **VR status** group. The view is also centred when the headset starts tracking in a game, and again whenever you change the centre of rotation, so sit straight at those moments too.

## 7. Check one axis at a time

1. On **Hardware → Hardware**, press **Start Test** under the motion platform, then move one axis slider (start with **Pitch**) a small amount.
2. On **Motion Compensation**, leave on only the matching axis.
3. Watch the cockpit in the headset:
    - **It stays still**: correct. Move on to the next axis.
    - **It moves twice as much as the rig**: switch that axis's direction between **Normal** and **Reversed**.
    - **It slides forward and back or up and down while the rig tilts**: the centre of rotation is off. Adjust **Below** first, then **Forward**, and recenter.
4. When every axis is right, stop the test, turn all the axes back on and drive.

**Sway factor** and **Surge factor** scale the side-to-side and forward-and-back shift that OpenRigCue works out from the rig's tilt and **Seated Height**. If the cockpit still shifts that way while the rig tilts, adjust them (100 is the full amount).

For more help, see [troubleshooting VR motion compensation](@support/vr-faults/).
