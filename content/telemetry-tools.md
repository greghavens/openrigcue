+++
title = "Inspect and record telemetry"
summary = "Look at live channels or capture a CSV to diagnose game data and tune effects."
group = "telemetry"
order = 6
keywords = "CSV export snapshots live channels inspect data logging spikes"
related = ["no-telemetry", "shortcuts", "autotune"]
+++

## Inspect live channels

Open **Games → Telemetry**, turn on **Capture**, and choose a channel under **Plot**. On the Redline session screen you can also open **Inspect channels**. Start a predictable maneuver and watch the signal that should change. For example, compare braking with surge or a left-right steering sequence with lateral acceleration. The [catalog](@site/compatibility/#games) lists channels where metadata is available.

<figure><a href="@assets/img/telemetry.webp"><img src="@assets/img/telemetry.webp" alt="OpenRigCue telemetry screen showing axes and other game data fields" width="1440" height="900" loading="lazy"></a><figcaption>The telemetry page lets you compare individual inputs before adjusting an output.</figcaption></figure>

## Record a sample

Enable **Export** alongside **Capture** and drive or fly through the behavior you want to investigate. Review the CSV under the configuration directory’s `export` folder. You can also bind the telemetry snapshot action in **Settings → Shortcuts**. For a report, provide the relevant time range and the exact game, vehicle and maneuver.

## Separate a signal issue from a costly tune change

If a channel stays flat, check the title, mode and transport. If the channel moves but the cue is weak or saturates immediately, adjust the relevant input range and output gain in [motion tuning](@support/motion-tuning/) or [shaker tuning](@support/shakers/).
