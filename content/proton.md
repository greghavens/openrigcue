+++
title = "Set up the Proton telemetry bridge"
summary = "Connect games that publish Windows shared memory or named-pipe telemetry."
group = "telemetry"
order = 3
keywords = "Proton Steam Deck Wine Lutris Heroic Bottles prefix launch options shared memory pipe Config"
related = ["game-setup", "no-telemetry", "games/farming-simulator"]
+++

## Configure Steam

1. Exit the game and quit Steam completely. On Steam Deck or a gamescope session, switch to Desktop Mode and quit Steam there.
2. In **Games → PC**, find the title and choose **Setup → Apply setup**.
3. Start Steam and launch the game normally. The setup installs the bridge wrapper and keeps your existing launch options after it.
4. Verify data during a live session under **Games → Telemetry**.

If the game is missing from automatic setup, install the bridge through a supported bridge game or source package, then set the Steam launch option using the wrapper’s full path if it is outside your `PATH`.

```text
openrigcue-bridge-run %command%
```

## Wine launchers outside Steam

Run `openrigcue bridge-path` to find the bridge. Launch the game through the bridge inside the same Wine prefix and runner as the game.

```text
openrigcue-bridge.exe -- <game.exe> <game arguments>
```

The Linux side reads the relay under `/dev/shm/openrigcue`. For a named-pipe title such as Farming Simulator, also install the game-side mod and verify the receiver’s pipe relay is enabled. UDP-only games have their own configuration.

## When Steam keeps undoing setup

Steam keeps launch options in memory while running and writes them on exit. Quit it before applying the change. Restart the title after editing its launch options and confirm the wrapper survived after a full Steam restart.
