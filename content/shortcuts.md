+++
title = "Assign keyboard, gamepad and button-box shortcuts"
summary = "Bind shortcut actions and fix input devices the app cannot read."
group = "app"
order = 99
keywords = "hotkeys keyboard button box gamepad joystick button evdev SDL permissions shortcut not working"
related = ["joystick", "usb-devices", "settings"]
+++

## Bind an action

Open **Settings → Shortcuts**, choose the action, then capture the intended button, key or control. A tuning control’s **Options** or a screen’s **Actions** can also open shortcut controls. Test the assignment with rig outputs disabled first. Use a unique button for a control that affects rig movement.

<figure><a href="@assets/img/shortcuts.webp"><img src="@assets/img/shortcuts.webp" alt="Settings Shortcuts screen with a list of assignable actions" width="1580" height="1120" loading="lazy"></a><figcaption>The Shortcuts page lists assignable actions and their input bindings.</figcaption></figure>

## Troubleshoot an unrecognized button

Confirm the input appears in **Hardware → Joystick**, and reconnect the same device if identical controllers are present. Clear and reassign after making changes to controller profiles, device order or Steam Input. If OpenRigCue reports that it cannot read the keyboard, see the keyboard-specific note in the [udev rules](https://github.com/greghavens/openrigcue/blob/main/packaging/udev/70-openrigcue.rules). Broad input permissions can let other programs read keystrokes.

A software shortcut can disable a cue. Keep an independent physical emergency stop accessible for motion hardware.
