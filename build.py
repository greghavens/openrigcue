#!/usr/bin/env python3
"""Build the static OpenRigCue site from Markdown and first-party catalog data."""
import html
import json
import re
import shutil
import tomllib
from collections import defaultdict
from pathlib import Path

import markdown

ROOT = Path(__file__).resolve().parent
OUTPUT = ROOT / 'docs'
CONTENT = ROOT / 'content'
REPO = 'https://github.com/greghavens/openrigcue'
SITE = 'https://openrigcue.com/'
DOWNLOAD = REPO + '/releases/latest/download/openrigcue-x86_64.AppImage'
GROUPS = {
    'start': 'Getting started',
    'telemetry': 'Games & telemetry',
    'motion': 'Motion platforms',
    'effects': 'Shakers & accessories',
    'vr': 'VR motion compensation',
    'app': 'Profiles, settings & troubleshooting',
    'games': 'Game-specific guides',
}


def e(value):
    return html.escape(str(value), quote=True)


def write(relative, contents):
    path = OUTPUT / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(contents, encoding='utf-8')


def layout(title, description, path, root, section, body, script=''):
    links = [('home', 'Overview', ''), ('compatibility', 'Compatibility', 'compatibility/'), ('support', 'Support', 'support/')]
    nav = ''.join(
        f'<a href="{root}{href}"' + (' aria-current="page"' if section == key else '') + f'>{name}</a>'
        for key, name, href in links
    )
    page_title = 'OpenRigCue — Linux sim rig software' if not path else f'{title} · OpenRigCue'
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="dark">
<title>{e(page_title)}</title>
<meta name="description" content="{e(description)}">
<link rel="canonical" href="{SITE}{path}">
<meta property="og:title" content="{e(page_title)}">
<meta property="og:description" content="{e(description)}">
<meta property="og:image" content="{SITE}assets/img/motion.webp">
<link rel="icon" href="{root}assets/img/mark.svg" type="image/svg+xml">
<link rel="stylesheet" href="{root}assets/site.css">
{f'<script src="{root}assets/{script}.js" defer></script>' if script else ''}
</head>
<body>
<a class="skip" href="#main">Skip to content</a>
<header class="top">
  <div class="wrap nav">
    <a class="brand" href="{root}"><img class="brand-icon" src="{root}assets/img/mark.svg" alt="" width="32" height="32"><span>OpenRigCue<span class="accent">.</span></span></a>
    <nav aria-label="Main navigation">{nav}</nav>
    <a class="button primary nav-download" href="{DOWNLOAD}">Download<span class="wide"> for Linux</span></a>
  </div>
</header>
<main id="main">{body}</main>
<footer class="footer">
  <div class="wrap footer-inner">
    <span class="brand">OpenRigCue<span class="accent">.</span></span>
    <nav aria-label="Footer navigation"><a href="{root}support/">Support</a><a href="{REPO}/releases">Releases</a><a href="{REPO}">Source code</a><a href="{REPO}/issues">Report an issue</a></nav>
    <span>GPL-3.0 · Linux x86-64</span>
  </div>
</footer>
</body>
</html>
"""


def screenshot(root, name, alternative, caption, *, width=1580, height=1120, lazy=True):
    return (
        f'<figure class="screenshot"><a href="{root}assets/img/{name}.webp" aria-label="Open full-size screenshot">'
        f'<img src="{root}assets/img/{name}.webp" alt="{e(alternative)}" width="{width}" height="{height}"'
        f'{" loading=lazy" if lazy else ""}></a><figcaption>{e(caption)}</figcaption></figure>'
    )


def home(stats):
    hero = f"""
<section class="hero">
  <div class="wrap hero-layout">
    <div class="hero-copy">
      <p class="eyebrow"><span class="signal"></span> Open-source sim rig software</p>
      <h1>Make your<br>rig <em>move.</em></h1>
      <p class="lede">Bring motion, tactile feedback, wind and rig accessories together on Linux. Tune what you feel from the telemetry your racing and flight sims send.</p>
      <div class="actions"><a class="button primary" href="{DOWNLOAD}">Download AppImage</a><a class="button secondary" href="support/install/">Setup guide</a></div>
      <p class="platform-note">Linux x86-64 · Free to use · GPL-3.0</p>
    </div>
    <div class="hero-visual">
      <div class="rig-grid"></div>
      <img src="assets/img/cockpit.webp" alt="Sim racing cockpit with a bucket seat, steering wheel and pedals" width="900" height="900" fetchpriority="high">
    </div>
  </div>
</section>
<div class="specs"><div class="wrap specs-inner">
  <a href="compatibility/#games"><strong>{stats['games']}</strong><span>Game catalog entries</span></a>
  <a href="compatibility/#hardware"><strong>{stats['platforms']}</strong><span>Motion platform models</span></a>
  <a href="support/settings/#language"><strong>{stats['languages']}</strong><span>App languages</span></a>
</div></div>
<section class="wrap section" id="features">
  <div class="section-head"><div><p class="eyebrow">Inside OpenRigCue</p><h2>Tune the whole rig.</h2></div>
  <p>Inspect the incoming signal, adjust your outputs and keep a tune for each game or vehicle.</p></div>
  {screenshot('', 'session', 'Redline Overview with the BeamNG profile selected and the hardware bus on the left', 'Tuning → Overview with a BeamNG profile open for editing. Select the screenshot for a full-size view.', width=1581, height=1393)}
  <div class="feature-grid">
    <a href="support/motion-tuning/"><span class="eyebrow">Motion</span><h3>Shape each cue</h3><p>Adjust response, smoothing and telemetry ranges for your platform.</p></a>
    <a href="support/shakers/"><span class="eyebrow">Tactile & accessories</span><h3>Give each output a job</h3><p>Route shaker effects across channels, set wind response and configure displays or belts.</p></a>
    <a href="support/vr-overview/"><span class="eyebrow">Virtual reality</span><h3>Compensate for rig movement</h3><p>Use a supported pose sensor with the SteamVR driver or OpenXR layer.</p></a>
  </div>
  <div class="detail-shots">
    {screenshot('', 'telemetry', 'OpenRigCue telemetry capture screen with a live channel plot', 'Games → Telemetry plotting speed from a sample telemetry feed.')}
    {screenshot('', 'vr', 'OpenRigCue motion compensation status screen showing the pose writer and runtime integrations', 'Check the rig pose and VR runtime from the hardware screen.')}
  </div>
</section>
<section class="section band"><div class="wrap">
  <div class="section-head"><div><p class="eyebrow">From setup to race day</p><h2>Find what you need.</h2></div><p>Look up a title, verify a controller model or follow a guide for the signal path that needs attention.</p></div>
  <div class="split">
    <div>{screenshot('', 'games', 'OpenRigCue PC games screen with search and per-game setup controls', 'The PC games screen shows the setup state for each title.')}</div>
    <div class="link-stack">
      <a href="compatibility/"><h3>Check compatibility</h3><p>Search the game catalog and supported motion models.</p></a>
      <a href="support/no-telemetry/"><h3>Get telemetry flowing</h3><p>Use the game-specific setup or troubleshoot a missing signal.</p></a>
      <a href="support/"><h3>Browse support</h3><p>Find installation, tuning and device guides by topic or symptom.</p></a>
    </div>
  </div>
</div></section>"""
    write('index.html', layout('Overview', 'Open-source Linux software for sim racing and flight telemetry, motion platforms, shakers, fans, and rig accessories.', '', './', 'home', hero))


def articles():
    entries = {}
    for path in sorted(CONTENT.rglob('*.md')):
        slug = path.relative_to(CONTENT).with_suffix('').as_posix()
        raw = path.read_text(encoding='utf-8')
        empty, metadata, source = raw.split('+++', 2)
        if empty.strip():
            raise ValueError(f'Unexpected text above metadata in {path}')
        meta = tomllib.loads(metadata)
        meta.update(slug=slug, source=source.strip())
        entries[slug] = meta
    return entries


def cards(entries, slugs, prefix=""):
    return ''.join(
        f'<a class="guide-card" href="{prefix}{e(slug)}/"><h3>{e(entries[slug]["title"])}</h3>'
        f'<p>{e(entries[slug]["summary"])}</p></a>' for slug in slugs
    )


def support(entries):
    view = []
    for group, label in GROUPS.items():
        items = [a for a in entries.values() if a['group'] == group]
        items.sort(key=lambda item: (item.get('order', 99), item['title'].casefold()))
        view.append(f'<section class="guide-group" id="{group}"><h2>{e(label)}</h2><ul class="guide-list">' + ''.join(
            f'<li><a href="{e(a["slug"])}/"><strong>{e(a["title"])}</strong><span>{e(a["summary"])}</span></a></li>'
            for a in items
        ) + '</ul></section>')
    jump_links = ''.join(f'<a href="#{group}">{e(label)}</a>' for group, label in GROUPS.items())
    body = f"""
<div class="page-top"><div class="wrap narrow">
  <p class="eyebrow">OpenRigCue documentation</p><h1>Support</h1>
  <p class="lede">Find the right setup steps for your game or hardware, or troubleshoot what happens between telemetry and your rig.</p>
  <form class="search" role="search" hidden>
    <label for="guide-search">Search support</label>
    <div class="search-row"><input type="search" id="guide-search" name="q" placeholder="Try no telemetry, Thanos or OpenXR" autocomplete="off"><button type="reset" class="button secondary">Clear</button></div>
  </form>
</div></div>
<div class="wrap support-body">
  <section class="quick-links"><h2>Common tasks</h2><div class="guide-cards">{cards(entries, ['install', 'no-telemetry', 'motion-tuning', 'faq'])}</div></section>
  <div class="docs-layout">
    <aside class="topics" aria-label="Support topics"><p class="eyebrow">Browse by topic</p><nav aria-label="Categories">{jump_links}</nav></aside>
    <div id="browse"><h2 class="visually-hidden">All guides</h2>{''.join(view)}</div>
    <section id="results" hidden aria-label="Search results"><h2>Search results</h2><p id="search-status" role="status"></p><ul class="guide-list" id="matches"></ul></section>
  </div>
  <div class="help-end"><h2>Still stuck?</h2><p>Include your OpenRigCue version, Linux distribution, affected game or device, and the steps you’ve already tried.</p><a class="button secondary" href="{REPO}/issues">Open a GitHub issue</a></div>
</div>"""
    write('support/index.html', layout('Support', 'Search OpenRigCue setup, tuning and troubleshooting guides.', 'support/', '../', 'support', body, 'search'))
    write('support/search.json', json.dumps([
        {key: a.get(key, '') for key in ('slug', 'title', 'summary', 'keywords')} | {'body': a['source']}
        for a in entries.values()
    ], ensure_ascii=False, separators=(',', ':')))
    for a in entries.values():
        slug, title, summary = (a[k] for k in ('slug', 'title', 'summary'))
        root = '../' * (slug.count('/') + 2)
        support_root = root + 'support/'
        source = a['source'].replace('@assets/', root + 'assets/').replace('@support/', support_root).replace('@site/', root)
        md = markdown.Markdown(extensions=['fenced_code', 'tables', 'toc'])
        rendered = md.convert(source)
        toc = ''.join(f'<a href="#{e(head["id"])}">{e(head["name"])}</a>' for head in md.toc_tokens)
        related = a.get('related', [])
        related_html = ''.join(f'<li><a href="{support_root}{e(key)}/">{e(entries[key]["title"])}</a></li>' for key in related)
        body = f"""
<div class="wrap article-top">
<nav class="breadcrumbs" aria-label="Breadcrumb"><a href="{root}">Overview</a><a href="{support_root}">Support</a><a href="{support_root}#{a['group']}">{e(GROUPS[a['group']])}</a></nav>
<h1>{e(title)}</h1><p class="lede">{e(summary)}</p>
</div>
<div class="wrap article-layout">
  <nav class="article-toc" aria-label="On this page"><p class="eyebrow">On this page</p>{toc}</nav>
  <article class="prose">{rendered}
  {f'<section class="related"><h2>Related guides</h2><ul>{related_html}</ul></section>' if related else ''}
  </article>
</div>"""
        write(f'support/{slug}/index.html', layout(title, summary, f'support/{slug}/', root, 'support', body))


def compatibility(data, entries):
    guide_for = {}
    for a in entries.values():
        for game_id in a.get('game_ids', []):
            if game_id in guide_for:
                raise ValueError(f'Multiple guides for {game_id}')
            guide_for[game_id] = a['slug']
    game_rows = []
    for game in data['games']:
        platforms = ' / '.join(game['platforms'])
        guide = guide_for.get(game['id'])
        setup = f'<a href="../support/{e(guide)}/">Game guide</a>' if guide else '<a href="../support/game-setup/">General setup</a>'
        fields = ', '.join(game['fields'])
        signals = (
            f'<details><summary>{len(game["fields"])} channels</summary><span>{e(fields)}</span></details>'
            if fields else '<span class="muted">Unlisted</span>'
        )
        game_rows.append(
            f'<tr data-platform="{e(" ".join(game["platforms"]))}"><th scope="row">{e(game["name"])}</th>'
            f'<td>{e(platforms)}</td><td>{e(game["transport"])}</td><td>{signals}</td>'
            f'<td>{setup}</td></tr>'
        )
    model_rows = ''.join(f'<tr><th scope="row">{e(model["name"])}</th><td>{model["actuators"]}</td><td>{model["controllers"]}</td></tr>' for model in data['platforms'])
    body = f"""
<div class="page-top"><div class="wrap narrow">
<p class="eyebrow">Games & hardware</p><h1>Compatibility</h1>
<p class="lede">Check how a game sends telemetry, which signals its catalog entry lists, and which motion controllers OpenRigCue can drive.</p>
<div class="actions"><a class="button secondary" href="#games">Find a game</a><a class="button secondary" href="#hardware">Find hardware</a></div>
</div></div>
<section class="wrap section catalog" id="games">
<h2>Games</h2><p>Catalog from OpenRigCue {e(data['release'])}. Some PC games use Steam Proton, a game plugin or the <a href="../support/proton/">Proton bridge</a>. Console titles send telemetry to the Linux PC over the network. Check that your game runs on your system before configuring telemetry.</p>
<div class="table-filter" hidden><label>Search games<input type="search" placeholder="e.g. Assetto Corsa" autocomplete="off"></label><label>Game platform<select><option value="">All platforms</option><option>PC</option><option>Console</option></select></label><span role="status"></span></div>
<div class="table-scroll" tabindex="0" role="region" aria-label="Game compatibility table">
<table><caption class="visually-hidden">Games, platforms and telemetry</caption><thead><tr><th scope="col">Game</th><th scope="col">Platform</th><th scope="col">Telemetry</th><th scope="col">Catalog channels</th><th scope="col">Setup</th></tr></thead><tbody>{''.join(game_rows)}</tbody></table></div>
</section>
<section class="wrap section catalog" id="hardware">
<h2>Hardware</h2>
<div class="guide-cards hardware-cards">{cards(entries, ['motion-setup', 'shakers', 'wind', 'belt', 'pedal-haptics', 'displays', 'vr-overview', 'usb-devices'], '../support/')}</div>
<h3>Motion platform models</h3><p>These models are enabled in the standard release. Match the model to your controller and actuator layout before running a motion test.</p>
<div class="table-filter" hidden><label>Search motion platforms<input type="search" placeholder="e.g. DOF Reality P3" autocomplete="off"></label><span role="status"></span></div>
<div class="table-scroll" tabindex="0" role="region" aria-label="Motion platform compatibility table">
<table><caption class="visually-hidden">Motion platform models</caption><thead><tr><th scope="col">Model</th><th scope="col">Actuators</th><th scope="col">Controllers</th></tr></thead><tbody>{model_rows}</tbody></table></div>
</section>"""
    write('compatibility/index.html', layout('Compatibility', 'Search OpenRigCue’s game telemetry catalog and supported motion platforms.', 'compatibility/', '../', 'compatibility', body, 'catalog'))


def main():
    entries = articles()
    data = json.loads((ROOT / 'content' / 'compatibility.json').read_text(encoding='utf-8'))
    OUTPUT.mkdir(exist_ok=True)
    for name in ('support', 'compatibility', 'assets'):
        if (OUTPUT / name).is_dir():
            shutil.rmtree(OUTPUT / name)
    shutil.copytree(ROOT / 'assets', OUTPUT / 'assets')
    home({'games': len(data['games']), 'platforms': len(data['platforms']), 'languages': len(data['languages'])})
    support(entries)
    compatibility(data, entries)
    write('.nojekyll', '')
    write('404.html', layout('Page not found', 'This page could not be found.', '404.html', SITE, '', '<div class="page-top"><div class="wrap"><h1>Page not found</h1><p>Use the navigation to return to the site or search support.</p></div></div>'))
    pages = sorted(path.parent.relative_to(OUTPUT).as_posix() for path in OUTPUT.rglob('index.html'))
    urls = ''.join(f'<url><loc>{SITE}{"" if path == "." else path + "/"}</loc></url>' for path in pages)
    write('sitemap.xml', '<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">' + urls + '</urlset>\n')
    write('robots.txt', f'User-agent: *\nAllow: /\nSitemap: {SITE}sitemap.xml\n')
    print(f'Built {len(entries)} guides, {len(data["games"])} game entries and {len(data["platforms"])} motion models.')


if __name__ == '__main__':
    main()
