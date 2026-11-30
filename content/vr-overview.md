+++
title = "Set up VR motion compensation"
summary = "Choose the correct runtime integration and calibrate a supported rig pose sensor."
group = "vr"
order = 1
keywords = "IMU IntelliComp WitMotion JY901 virtual tracker calibration centre of rotation headset"
related = ["openxr", "openvr", "vr-faults"]
+++

## Choose the runtime your game uses

[SteamVR](@support/openvr/) uses a driver. [OpenXR](@support/openxr/) uses an API layer. A headset can have more than one runtime installed, so verify which runtime the game actually launches. Use one motion-compensation path for a session to avoid applying the rig pose twice.

<figure><a href="@assets/img/vr.webp"><img src="@assets/img/vr.webp" alt="Hardware Motion Compensation screen with pose sensor and runtime settings" width="1580" height="1120" loading="lazy"></a><figcaption>In Hardware → Motion Compensation, expand VR status to check the rig-pose writer, sensor reading and active consumer.</figcaption></figure>

## Connect and calibrate the sensor

1. For a WitMotion JY901, mount the sensor rigidly to the moving frame so it follows the seat. For a platform that offers IntelliComp, select that mode to derive the pose from the platform without adding a separate IMU.
2. In **Hardware → Motion Compensation**, choose the sensor and confirm that the app receives a stable pose.
3. Bring the rig to its neutral position and calibrate or recenter with the headset in its normal reference position.
4. Configure the center of rotation for your rig and verify with small, supervised movements before driving.

## Why placement matters

The integration subtracts measured rig movement from the headset’s tracking frame. A loose mount, wrong axis mapping or mismatched center of rotation can make the cockpit shift in the headset even when compensation is active.
