+++
title = "EA Sports WRC"
summary = "Apply the WRC UDP telemetry configuration and verify the output format."
group = "games"
order = 99
keywords = "EA WRC WRC 2023 Codemasters UDP config.json telemetry packet"
related = ["game-setup", "udp-forwarding", "games/wrc-generations"]
game_ids = ["wrc2023"]
+++

## Set up telemetry

Run the game once and close it. Use **EA Sports WRC → Setup → Apply setup** in the PC game list. Restart and drive a stage. For a manual install or secondary dashboard, preserve the game’s output configuration and use the structure and port specified for OpenRigCue.

## If telemetry is missing

Check that the output was added to the game profile in the correct Proton prefix. Verify that any other output entry uses a distinct endpoint unless forwarding is configured. Check speed and orientation before changing the motion profile.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
