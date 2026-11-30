# OpenRigCue website

The marketing site and support library publish at [greghavens.github.io/openrigcue](https://greghavens.github.io/openrigcue/) from the `/docs` folder on the `gh-pages` branch.

## Edit and preview

Use Python 3.11 or later.

```sh
python -m venv .venv
. .venv/bin/activate
pip install -r requirements.txt
python build.py
python -m http.server 8000 --bind 127.0.0.1 --directory docs
```

Open `http://127.0.0.1:8000/`. Edit guide Markdown in `content/` and CSS, JavaScript, and images in `assets/`. The build creates the static site, its search index, and its sitemap. Commit the source and regenerated `docs/` together. GitHub Pages publishes that folder as static files.

Each guide has TOML metadata for its title, summary, support section, search keywords, and related guides. Game guides can also list catalog IDs so the compatibility table links to them. Use `@support/`, `@assets/`, and `@site/` inside Markdown links for paths that work at any guide depth.

## Release updates

Refresh the compatibility catalog from a checkout of the exact OpenRigCue release you document.

```sh
python scripts/catalog.py /path/to/openrigcue-release-checkout
python build.py
```

The catalog uses the app’s game, channel, locale and default motion model tables. The Redline screenshots in `assets/img/` show the interface with the hardware bus on the left. The Overview image is a desktop capture of a BeamNG profile open for editing. The other six are from the local AppImage built on November 29, 2026 (source revision `9ff5ca4`), with synthetic input for the telemetry plot. The cockpit image, motion diagram, and font files come from the app project. The font licenses are in `assets/fonts/`.
