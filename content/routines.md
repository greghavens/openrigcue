+++
title = "Automate session steps with routines"
summary = "Run enabled routines for supported companion tools through the appropriate Wine prefix."
group = "app"
order = 99
keywords = "Routines FanaLab Fanatec Simucube Simcube 2 Crew Chief Wine automation"
related = ["profiles", "shortcuts", "usb-devices"]
+++

## Create a routine

Open **Tuning → Routines**, select the action and enable the routine you want to test. Routines can control FanaLab, Simucube and Crew Chief through the bundled Windows automation helper. Install and test the companion tool separately so you know which Wine prefix contains it.

## Use the matching Wine prefix

Start OpenRigCue with `WINEPREFIX` set to the prefix where the companion app is installed. OpenRigCue uses `wine` by default. Set `OPENRIGCUE_WINE` when your setup needs another compatible runner.

```sh
WINEPREFIX="$HOME/.wine" ./openrigcue-x86_64.AppImage
```

## Troubleshoot a routine that does not run

Check that the routine is enabled, the matching trigger occurs, and the helper can see the expected companion window. Reproduce with one routine first. If the tool fails independently under the same runner and prefix, fix that first. For a separate USB conflict, follow the device access guide.
