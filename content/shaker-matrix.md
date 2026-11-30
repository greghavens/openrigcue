+++
title = "Route shaker effects to individual channels"
summary = "Build a layout for a seat pad, extra transducers or a dedicated engine channel."
group = "effects"
order = 99
keywords = "advanced shaker profile channel matrix assign ButtKicker Gamer2 2-channel extender CM106 5.1 7.1 front rear Engine FX U-Shake6 Jetseat DIY"
related = ["shakers", "shaker-faults", "profiles"]
+++

## Map physical channels before routing effects

Assign a dedicated audio device to OpenRigCue. Set the host audio profile for the number of channels you actually use. From the shaker configuration, test each channel at low gain and record its physical position. Front, rear, center and subwoofer labels reflect the sound card’s layout and may differ from the rig’s physical wiring.

## Make a custom layout

Open the shaker profile or layout editor and duplicate an existing layout when possible. Assign an effect only to the intended channels. Test that routing with an isolated effect, then run a session with just that cue enabled. A dedicated engine or shift channel can make a two-channel or small rig clearer than combining every effect everywhere.

## Add an independent transducer

If the output device has a free channel, use a compatible amplifier and route that channel explicitly in the layout. Test the original zones after adding the extra channel. If a multichannel USB output only plays on the front pair, verify its Linux audio profile before creating a new matrix.

If an engine effect is silent with a working test, verify that the game reports RPM, that the effect is enabled and that its channel matrix contains an assignment.
