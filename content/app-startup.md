+++
title = "Fix an app that will not start"
summary = "Investigate a blank window, startup crash, settings error or stalled desktop launcher."
group = "app"
order = 2
keywords = "factory reset fresh install loading freezes crash black blank window localhost FUSE permission write folder"
related = ["backup", "diagnostics", "install"]
+++

## Start it from a terminal

Run the AppImage from a terminal and keep the first error. Confirm that it is executable and that the GTK 3 and WebKitGTK 4.1 runtime packages are present. If your distribution cannot mount AppImages, try the AppImage’s `--appimage-extract-and-run` option.

## Check the service and the window independently

Start with `openrigcue run --headless` and try opening the local browser page. If the browser opens but the desktop window fails, the daemon is running. Focus on the host GUI libraries and desktop session. If neither opens, check for a second instance, a busy configured port and write access to your settings folder.

## Test with an empty configuration

Quit OpenRigCue before this test. Start a second configuration with a newly created folder. This lets you verify startup without overwriting the original.

```sh
openrigcue run --config-dir "$(mktemp -d)" --headless
```

If the empty configuration succeeds, back up your settings before moving or restoring any files. Check ownership and free disk space when the app cannot write. Run OpenRigCue as your regular user. See [backup and recovery](@support/backup/) for clean reinstallation and recovery.
