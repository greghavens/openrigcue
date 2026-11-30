+++
title = "Fix missing game telemetry"
summary = "Diagnose Stand By, a missing signal, an idle game or an output that only responds to tests."
group = "telemetry"
order = 2
keywords = "no telemetry not receiving no data game does not work test works no motion stuck standby disconnected"
related = ["game-setup", "proton", "udp-forwarding", "motion-faults"]
+++

## Start with the signal

1. Open **Games → Telemetry**, turn **Capture** on, and enter an active race, drive or flight. Menus and splash screens may send little or no data.
2. Open **Games → PC** or **Console**, search for the exact title and check its **Setup** status.
3. For UDP, confirm the destination IP and port match the app. For shared memory or named pipes, confirm the bridge was launched in the same Proton prefix. A plugin-based game also needs the plugin loaded.
4. If it worked before an update, check whether the update changed the game’s launch options, telemetry format or settings.

<figure><a href="@assets/img/telemetry.webp"><img src="@assets/img/telemetry.webp" alt="Games Telemetry page with fields for monitoring game data" width="1580" height="1120" loading="lazy"></a><figcaption>Check for changing values before adjusting effect strengths.</figcaption></figure>

## Telemetry works but the hardware stays still

Check the device’s connection and enable state in the rig panel. Test that output at a low level if it is safe to do so. A working output test and a blank telemetry view point upstream to the game. If both the output test and live telemetry work, check the active profile, effect level and channel availability.

## Capture the failure

Record which values move, the expected transport, the game version and any error in **Activity**. Use [diagnostics](@support/diagnostics/) to collect a useful report.
