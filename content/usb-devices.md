+++
title = "Troubleshoot USB, serial and accessory hubs"
summary = "Find missing device nodes, permission failures and accessories that drop after suspend."
group = "effects"
order = 99
keywords = "Intellibox Intelibox 1.0 2.0 v5 v6 MagicBox U-Shake6 FTDI CH340 ttyUSB ttyACM ModemManager autosuspend drivers firmware USB disconnect COM port serial permission"
related = ["diagnostics", "shaker-faults", "motion-faults", "wind"]
+++

## Check the connection on Linux

1. With the rig safe, connect one device directly and compare `lsusb` and `ls -l /dev/serial/by-id/` before and after.
2. Verify which node belongs to the controller and that your normal account can open it.
3. In **Hardware → Hardware**, enable the matching device and select its port. For controllers with multiple ports, identify and test each output independently. Intellibox and MagicBox configurations may present separate accessories or an audio device.

## Grant access

Use the [project udev rules](https://github.com/greghavens/openrigcue/blob/main/packaging/udev/70-openrigcue.rules) from the source checkout. The rules grant access to known devices and keep ModemManager from probing matching serial adapters. Reload them and reconnect the hardware. Distro serial groups such as `dialout` are another option for supported devices. A new login may be needed for group changes.

```sh
sudo install -m 0644 packaging/udev/70-openrigcue.rules /etc/udev/rules.d/
sudo udevadm control --reload
```

## Fix intermittent disconnects

Use a known data cable and direct USB port, check the device power supply, and test with other controller apps closed. If it only happens after sleep, check the system journal, try another port, and check the distribution’s USB power settings for that device. Avoid changing global USB power policy before confirming the device that drops.

For controller firmware, identify the exact revision and use a compatible image and its documented flashing procedure. OpenRigCue does not bundle vendor firmware images.
