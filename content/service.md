+++
title = "Run OpenRigCue in the background"
summary = "Start with login or use a systemd user service to run the daemon headlessly."
group = "app"
order = 99
keywords = "login autostart start minimized desktop pin systemd daemon background headless"
related = ["companion", "app-startup", "settings"]
+++

## Desktop login

Open **Settings → App** and enable the start-with-login option. The desktop app creates a per-user autostart entry. Choose the start-minimized option if you prefer to open the window from your tray later. To pin the launcher, start it from your desktop’s application menu and use the desktop’s pin or favorites action.

## Headless service

Try `openrigcue run --headless` in a terminal first. To keep it running with the user session, install the [supplied user service](https://github.com/greghavens/openrigcue/blob/main/packaging/systemd/openrigcue.service) from the source checkout and ensure `openrigcue` is in the location specified by the service.

```sh
install -Dm0644 packaging/systemd/openrigcue.service ~/.config/systemd/user/openrigcue.service
systemctl --user daemon-reload
systemctl --user enable --now openrigcue
```

Open the browser interface at `http://127.0.0.1:33733`. Use one startup method so the desktop launcher and service do not compete for the same port.

## Inspect startup

```sh
systemctl --user status openrigcue
journalctl --user -u openrigcue -b
```
