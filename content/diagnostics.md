+++
title = "Collect diagnostics and report an issue"
summary = "Gather useful logs, USB information and a reproducible description."
group = "app"
order = 1
keywords = "logs USB report help bug issue crash connection troubleshooting open ticket"
related = ["app-startup", "usb-devices", "telemetry-tools"]
+++

## Record the context

Write down the OpenRigCue release, distro and desktop session, game and platform, controller model, and whether the fault appears on launch or only during a race. Describe the first point where the signal stops and whether an isolated device test works. Include screenshots of relevant controls with private information removed.

## Gather local evidence

- For a service, inspect `journalctl --user -u openrigcue -b`. For a launch crash, reproduce from a terminal and capture the output.
- For USB issues, run `lsusb` and check the device node’s ownership and permissions. The app’s maintenance tools can export a USB report.
- For game issues, export a short CSV around the symptom if telemetry is present. Retest with one telemetry consumer and one device connected.

```sh
openrigcue tools --usb-report /tmp/openrigcue-usb.xml --xml
```

## Create a report

Search the [issue tracker](https://github.com/greghavens/openrigcue/issues) for the same symptom. Include the shortest steps that reproduce it, the expected result and the result you saw. Review log excerpts before sharing them and remove private paths, account information, device serial numbers and credentials.
