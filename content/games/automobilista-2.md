+++
title = "Automobilista 2"
summary = "Configure the correct shared-memory mode and launch the game with the Proton bridge."
group = "games"
order = 99
keywords = "AMS2 Project CARS shared memory"
related = ["proton", "no-telemetry", "games/project-cars"]
game_ids = ["automobilista2"]
+++

## Set up telemetry

In Automobilista 2’s system settings, choose **Project CARS 2** for shared memory. Apply the **Automobilista 2** setup in OpenRigCue with Steam closed. Relaunch and start a track session.

## If telemetry is missing

Confirm Project CARS 2 shared memory is still selected. The UDP frequency is a different setting. If the game was launched directly without the wrapper, exit and relaunch from the configured Steam entry.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
