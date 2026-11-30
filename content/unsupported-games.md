+++
title = "When a game or effect is unavailable"
summary = "Understand catalog entries, missing telemetry and what to include when requesting support."
group = "telemetry"
order = 99
keywords = "unsupported games missing channels feature request API fallback"
related = ["game-setup", "no-telemetry", "joystick"]
+++

## Check the title and channel

Look up the exact edition and platform in the [game catalog](@site/compatibility/#games). A game may publish speed and gear but omit detailed tire or suspension data. Platform and game mode can also affect which fields the simulation provides. Check live telemetry after configuration.

## Try the available input

For a game without usable telemetry, a [joystick profile](@support/joystick/) can drive input-derived cues. For a bass shaker, a separate game-audio route can provide sound-based vibration using a suitable audio setup.

## Request a game or channel

In a [GitHub issue](https://github.com/greghavens/openrigcue/issues), name the title, edition, platform, output you need and any public developer documentation for its telemetry. If it is a regression, include the last version that worked and the transport it used.
