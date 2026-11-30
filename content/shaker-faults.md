+++
title = "Fix silent, swapped or intermittent shakers"
summary = "Check the sound card profile, amplifier, channel assignment and game signal."
group = "effects"
order = 99
keywords = "soundcard resets no shaking U-Shake6 ShakeKit ButtKicker DIY clipping buzz disconnect magicbox"
related = ["shakers", "usb-devices", "no-telemetry"]
+++

## No output on any channel

Check amplifier power and gain, then confirm Linux can see the audio sink. Make sure OpenRigCue and your desktop have selected the right device. Use the individual channel test in **Tuning → Shake**. If Linux only exposes stereo, select the correct multichannel profile or try stereo before configuring a larger layout.

## One channel is silent or reversed

Test channels one at a time and label them by resulting location. Compare Linux’s channel order with the OpenRigCue layout or matrix. Power down the amplifier before inspecting any physical cable or speaker wiring. Keep the transducer load within the amplifier’s supported range.

## Audio resets or drops when the app starts

Check whether WirePlumber changes the device profile on startup or whether a desktop audio app has exclusive access. Retest using the expected sample format, a directly connected USB port and a dedicated sink. If all channels pass the device test but no cue plays in a session, check live telemetry and the active Shake profile.
