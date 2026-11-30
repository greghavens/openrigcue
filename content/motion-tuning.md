+++
title = "Tune motion for racing and flight"
summary = "Adjust force cues, smoothing, range and clipping in a repeatable session."
group = "motion"
order = 2
keywords = "quick motion tuning clipping weak too strong roll pitch yaw sway surge heave smoothing gear engine haptics rumble strip abs wheel slip angle rate flight"
related = ["autotune", "motion-setup", "motion-faults", "profiles"]
+++

## Establish a baseline

1. Start from a saved profile with conservative global output. Choose a car and repeatable track section, or a flight you can repeat.
2. In **Tuning → Motion**, choose one effect. Start with steering or braking for a race car, or a coordinated turn and gentle pitch change in flight.
3. Change one setting and repeat the same input. Use **Compare** when available to see changes before saving, or **Revert** to return to saved values.

<figure><a href="@assets/img/motion.webp"><img src="@assets/img/motion.webp" alt="Redline Motion tuning page with motion effect controls and the hardware bus" width="1580" height="1120" loading="lazy"></a><figcaption>Begin with one effect and test it before saving the profile.</figcaption></figure>

## What the cues mean

| Effect | Motion cue |
| --- | --- |
| Roll, pitch, yaw | Rotation around the rig’s longitudinal, lateral and vertical axes |
| Sway, surge, heave | Side-to-side, fore-aft and vertical acceleration cues |
| Traction loss | A slip or heading change cue on platforms with suitable movement |
| Canned and surface effects | Events such as a shift or rumble strip, when the game and device profile provide them |

A flight tune can use angle or rate where that mode is offered. Angle holds a response to attitude. Rate emphasizes changes in attitude. Use small ranges and adjust one axis at a time.

## Fix motion that is too weak, sharp or flat

Inspect the input before changing gain. **Max Telemetry** sets the input range. Too low a range can clip normal driving into full output, while too high a range can make cues feel weak. Increase smoothing when quick fluctuations feel sharp, then retest to check response delay. Adjust overall power and individual effects independently. Keep one profile with known-good values so you can compare later.

See [fix spikes and reversed cues](@support/unstable-telemetry/) for game-specific issues. Use [Autotune](@support/autotune/) to measure telemetry and suggest ranges. It works best with representative maneuvers from the game and vehicle you plan to tune.
