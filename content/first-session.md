+++
title = "Set up your first session"
summary = "Connect one output, configure a game and verify the signal before turning up the rig."
group = "start"
order = 2
keywords = ""
related = ["game-setup", "no-telemetry", "motion-setup", "profiles"]
+++

## Connect an output

Start with your equipment powered down. Connect it as its manufacturer specifies, then open **Hardware → Hardware**. Pick the controller model or sound device for the output you want to use. Save the hardware settings and check the device’s status in the rig panel.

> Before any motion or belt test, clear the rig’s travel, keep people away from moving parts and put the physical emergency stop within reach.

## Configure a game

1. Go to **Games → PC** or **Games → Console**. Find the title and open **Setup**.
2. Use the settings shown for that title and platform. If a Steam setup needs to write launch options, quit Steam completely before applying it.
3. Start a practice, race or flight. Turn on **Capture** in **Games → Telemetry** to see changing values or open **Inspect channels** in **Tuning → Overview**.

<figure><a href="@assets/img/session.webp"><img src="@assets/img/session.webp" alt="Tuning Overview with the BeamNG profile in editing mode and Inspect channels below the instruments" width="1581" height="1393" loading="lazy"></a><figcaption>The hardware bus on the left shows device status. In this example, the BeamNG profile is open for editing and the instruments are waiting for game data.</figcaption></figure>

## Test and save

Use the corresponding **Tuning** screen and start with a conservative output level. Once the game is sending data and the device test works, change one effect and save it. If the output test works but the game produces no cue, check the [telemetry troubleshooting flow](@support/no-telemetry/).
