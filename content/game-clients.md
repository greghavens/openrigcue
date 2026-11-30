+++
title = "Use native games and alternative launchers"
summary = "Choose the right telemetry path for Steam, Proton, Wine or a separate networked machine."
group = "telemetry"
order = 99
keywords = "native Linux Wine launcher Steam Proton Lutris Heroic Bottles PC manual configuration"
related = ["proton", "console", "game-setup"]
+++

## Check the source transport

A native Linux game can send network telemetry when it implements the required protocol. A Windows game under Proton can instead use Windows shared memory or named pipes. Those IPC transports require the [Proton bridge](@support/proton/) running with the game.

## Launch from the matching prefix

For Steam, use the app’s setup action where available. For Lutris, Heroic, Bottles and other launchers, check the actual game’s Wine runner and prefix before applying manual setup. If a launcher creates a separate prefix for the game, put the plugin and saved game settings in the one the game really uses.

## Connect across a LAN

For a UDP game on a separate machine or console, use the rig PC’s local IP where the game asks for a destination. Local shared memory is specific to the machine and prefix that created it. See the [compatibility catalog](@site/compatibility/#games) for the transport of your title.
