+++
title = "Connect a MagicBox rig controller"
summary = "Connect over the local network and verify audio, pedals and attached rig accessories separately."
group = "effects"
order = 99
keywords = "MagicBox U-Shake6 CM106 5.1 Ethernet Wi-Fi Arduino Leonardo IP hostname"
related = ["shakers", "usb-devices", "joystick", "console"]
+++

## Check the network first

Connect the controller and the Linux PC to the same trusted LAN. Use wired Ethernet for the first test if available. Locate the controller through the router or its own interface. If the hardware’s local hostname does not resolve, use the address shown by the router. Follow the hardware vendor’s instructions for setting up Wi-Fi.

## Configure each output

In **Hardware → Hardware**, identify the motion controller, fan interface and shaker audio output individually. An integrated CM106 device can expose multiple audio channels. Enable its multichannel profile in Linux, then select the six-channel seat layout in OpenRigCue if it matches the installed shakers. For a pedal interface recognized as a joystick, verify the inputs in **Hardware → Joystick**.

## Find the failing link

Test one output at a time. If the hardware tests work but cues are absent from a console game, confirm the console’s network telemetry settings and game version. If a single shaker channel is absent, check its Linux audio profile and layout before changing the network setup.
