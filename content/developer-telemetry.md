+++
title = "Connect a telemetry producer"
summary = "Use the UDP telemetry interface for a simulator, test producer or adapter."
group = "telemetry"
order = 99
keywords = "developer API SDK telemetry producer UDP 33001 custom game adapter"
related = ["telemetry-tools", "udp-forwarding", "no-telemetry"]
+++

## Choose the input path

OpenRigCue includes a UDP telemetry API listener. For a new producer, start with the [packet type and parser](https://github.com/greghavens/openrigcue/tree/main/crates/openrigcue-sources/src/api) in the project source. The default API input port is `33001`. Use the catalog and app setup for an existing title that has a dedicated listener.

## Verify with the rig disabled

Send data from a local or trusted producer. Confirm the app reports an input and that known test values appear in **Games → Telemetry**. Keep all physical outputs disabled while checking units, signs, scaling and loss-of-signal behavior. Compare a short capture to recorded or expected values before enabling an output.

The app also supports [UDP forwarding](@support/udp-forwarding/) when a second application needs the game’s original packets.
