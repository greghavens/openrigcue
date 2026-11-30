+++
title = "Configure a PC game"
summary = "Understand setup states, game-side instructions and the automatic setup action."
group = "telemetry"
order = 1
keywords = "ready to play instructions config game patch setup detected"
related = ["no-telemetry", "proton", "udp-forwarding", "console"]
+++

## Find the title

Open **Games → PC** and search for the game. Use **Setup** on the exact title and edition. The status reflects what OpenRigCue can detect on this system. A row can need a game install, a manual step, or an automatic configuration change.

<figure><a href="@assets/img/games.webp"><img src="@assets/img/games.webp" alt="Games PC screen showing game statuses and setup buttons" width="1580" height="1120" loading="lazy"></a><figcaption>Each game has its own Setup entry and detection state.</figcaption></figure>

## Apply and verify

1. Open the title’s **Setup** dialog. Read the instructions and run **Apply setup** where it is available.
2. For a Steam launch option, close Steam first. For a config file patch, close the game so it cannot overwrite the change on exit.
3. Restart the game. Enter an active session and turn on **Capture** in **Games → Telemetry** to verify the stream.
4. For games outside Steam, follow the bridge or manual instructions for your launcher.

## Match the transport

UDP games send data to a host address and port. Shared-memory and named-pipe games under Proton use a bridge inside the game’s prefix. Some simulators require a plugin, a telemetry endpoint, or a simulator SDK. The [compatibility catalog](@site/compatibility/#games) shows the transport for each catalog entry.
