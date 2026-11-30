+++
title = "BeamNG.drive"
summary = "Enable the game’s two telemetry outputs and verify the receiving port."
group = "games"
order = 99
keywords = "BeamNG BeamNG.drive OutGauge MotionSim 4444"
related = ["game-setup", "udp-forwarding", "no-telemetry"]
game_ids = ["beamng"]
+++

## Set up telemetry

Open the game’s **Options → Other** and enable **OutGauge Support** and **MotionSim**. Check the address and port shown by **Games → PC → BeamNG → Setup**. Use the local address when both processes are on the same computer.

## If telemetry is missing

If speed works but motion is absent, check the MotionSim feed separately. If neither works, confirm your active game profile, output ports and whether another app has taken the listener port. If crashes produce large motion spikes, compare the incoming force range with regular driving and follow [fix spikes and reversed cues](@support/unstable-telemetry/) before raising limits.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
