+++
title = "Change app settings and language"
summary = "Switch themes, choose a language, resize the interface and manage notifications."
group = "app"
order = 3
keywords = "language languages translate default English German Spanish French Italian Japanese Portuguese Chinese resize interface zoom theme shift voice"
related = ["service", "displays", "shortcuts"]
+++

## Theme and display

Under **Settings → App → General → Theme**, choose **Redline**, **Apex** or **Vector**. The current screen stays open. Resize the native desktop window with its edges or use browser zoom in the browser interface. The layout adapts to narrow screens.

## Language

Use the language button in the top bar to choose English, Deutsch, Español, Français, Italiano, 日本語, Português or 简体中文. A new configuration uses your system language when it is available.

For a local string override, add `locales/<language>.json` to the OpenRigCue configuration directory. Use the English key and the replacement text, then restart the app.

```json
{
  "Settings": "Einstellungen"
}
```

## Notifications

Open **Activity** for the history of notices. A missing connection can stay visible in the rig panel until it is resolved. If you hear a beep near a shift point, check the RPM or shift alert in the tach settings before changing system sound levels.
