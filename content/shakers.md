+++
title = "Set up and tune bass shakers"
summary = "Route effects to the right audio channels for a seat, ShakeKit, U-Shake6 or standalone transducer."
group = "effects"
order = 99
keywords = "U-Shake6 U Shake ShakeKit Shakebox Jetseat ButtKicker Gamer 2 Plus DIY extender 2 channel MagicBox matrix soundcard ALSA PipeWire PulseAudio engine rumble"
related = ["shaker-faults", "usb-devices", "profiles"]
+++

## Select a device and layout

1. Connect the audio interface and amplifier following the hardware instructions, with gains turned down.
2. In Linux audio settings or WirePlumber, enable the output profile that exposes the required channels. Open **Hardware → Hardware** and choose the output for bass shakers.
3. In the **Shakers** section, choose the **Profile** that matches your speaker layout. Use the channel test at low gain to check one location at a time. Save once left/right and front/rear match the rig.

<figure><a href="@assets/img/shake.webp"><img src="@assets/img/shake.webp" alt="Redline Shake tuning screen showing controls for the current shaker configuration" width="1580" height="1120" loading="lazy"></a><figcaption>In Tuning → Shake, use the Common group for engine, impact and acceleration effects. Gear effects appear under Racing.</figcaption></figure>

## Tune effects

Start with one readable effect such as engine or gear shift. Increase each effect from a low level, then add road surface or slip cues as separate layers. With a custom matrix, route cues to the channels that make them distinct. Save settings per game or vehicle after checking the active profile.

## Compare common layouts

Seat pads use built-in zones, seat or pedal kits can use multiple separate channels, and a ButtKicker or DIY transducer can be a single dedicated channel. For an extra transducer, use an available channel and its own correctly rated amplifier. Test every channel after changing a layout. Follow the amplifier and transducer maker’s wiring and impedance limits.

For more detail, see [route shaker effects to individual channels](@support/shaker-matrix/).

## Use game audio

A game audio feed can carry bass and soundtrack in addition to telemetry-generated effects. Configure routing in your desktop audio mixer or PipeWire patch bay and keep the transducer level low while testing. Use a dedicated sink when you need game audio and shaker output to remain independent.
