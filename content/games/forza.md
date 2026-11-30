+++
title = "Forza Horizon and Motorsport"
summary = "Turn on Data Out and set the address and port for PC or Xbox."
group = "games"
order = 99
keywords = "FH4 FH5 FH6 Forza Horizon 5 Forza Motorsport 7 8 Sled Dash Data Out Xbox"
related = ["console", "udp-forwarding", "no-telemetry"]
game_ids = ["forzahorizon4", "forzahorizon5", "forzahorizon6", "forzamotorsports7", "forzamotorsports8"]
+++

## Set up telemetry

Enable **Data Out** in the game’s settings. Use the address and UDP port from **Games → PC** or **Console → Setup**. Use the Linux PC’s LAN address for an Xbox or a separate computer. Choose the detailed dash packet where the game offers packet variants and the setup calls for it.

## If telemetry is missing

If Forza Horizon 5 worked before a network change, recheck the saved destination address and port. Try driving rather than staying in the garage. Give competing telemetry tools a separate port and configure forwarding when needed.

In an active session, turn on **Capture** in **Games → Telemetry** to verify which channels the game provides before adjusting your tune.
