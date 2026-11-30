+++
title = "Install OpenRigCue on Linux"
summary = "Download the Linux AppImage, start the desktop app and check the first connection."
group = "start"
order = 1
keywords = "AppImage Linux install Fedora Bazzite Ubuntu Steam Deck minimum requirements FUSE"
related = ["first-session", "app-startup", "companion"]
+++

## Requirements

- A 64-bit x86 Linux system, such as Fedora, Bazzite, Debian or Ubuntu. The desktop launcher needs GTK 3 and WebKitGTK 4.1.
- A [compatible game or input source](@site/compatibility/#games) and a supported output device if you want the software to drive hardware.
- Steam with Proton for Windows games that need a Windows telemetry bridge. An external console can send UDP telemetry to the Linux PC over the local network.

## Download and run

1. Get `openrigcue-x86_64.AppImage` from the [latest release](https://github.com/greghavens/openrigcue/releases/latest).
2. In the download folder, make it executable and run it.

```sh
chmod +x openrigcue-x86_64.AppImage
./openrigcue-x86_64.AppImage
```

For a per-user install with an application menu entry, review the [installer](https://github.com/greghavens/openrigcue/blob/main/install.sh), then run it. It installs to `~/.local/bin/openrigcue` by default.

```sh
curl -fsSL https://raw.githubusercontent.com/greghavens/openrigcue/main/install.sh | sh
```

## Verify startup

Open the app and confirm that you can switch between **Tuning**, **Games**, **Hardware** and **Settings**. A new installation stays in **Stand By** until it sees usable game telemetry or a configured input. Set up one game and one output before tuning the rest.

If the desktop window fails to open, install the host WebKitGTK 4.1 package (`webkit2gtk4.1` on Fedora or `libwebkit2gtk-4.1-0` on Debian/Ubuntu), or use the [browser interface](@support/companion/).
