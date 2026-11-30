+++
title = "Back up, reset and restore settings"
summary = "Preserve profiles before troubleshooting a configuration or reinstalling."
group = "app"
order = 99
keywords = "back up cloud backup restore factory reset fresh install settings SQLite migrate profiles config.ini"
related = ["app-startup", "profiles", "diagnostics"]
+++

## Back up the active configuration

Quit OpenRigCue and copy its configuration directory so the databases are at rest. The default is `~/.config/openrigcue`. If you use `XDG_CONFIG_HOME` or `--config-dir`, use that location instead. The main files include `config.ini`, `profile.db` and `metadata.db`. Keep the backup someplace you control.

## Try a clean profile or installation

Start with an empty `--config-dir` to work out whether the issue follows your settings. To reset the default configuration, quit the app and rename the original directory before starting it again. To replace the binary, download a fresh AppImage or re-run the user installer. These operations address different parts of the installation.

## Restore your data

Quit the app, move the new configuration aside and restore the backup at its original path. For a single tune, prefer **Tuning → Profiles** and import the exported profile. Save after reviewing its game, vehicle and output settings.
