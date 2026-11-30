#!/usr/bin/env python3
"""Refresh the website's catalog from a checked-out OpenRigCue release."""
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMES = {
    'acudp': 'Assetto Corsa (PS4)',
    'beamng': 'BeamNG.drive',
    'fs2020': 'Microsoft Flight Simulator 2020',
    'fs2024': 'Microsoft Flight Simulator 2024',
    'forzamotorsports7': 'Forza Motorsport 7',
    'forzamotorsports8': 'Forza Motorsport (2023)',
    'gt7': 'Gran Turismo 7',
    'gtsport': 'Gran Turismo Sport',
    'il2': 'IL-2 Sturmovik',
    'joy': 'Joystick input',
    'nl2': 'NoLimits 2 Roller Coaster',
    'p3d': 'Prepar3D',
    'rf1': 'rFactor',
    'rf2': 'rFactor 2',
    'xplane': 'X-Plane',
}
OTHER_TRANSPORTS = {
    'api': 'UDP API',
    'bussim': 'HTTP',
    'ed': 'Process memory',
    'emulator': 'Local emulator',
    'fs': 'Named pipe',
    'fs2k': 'SimConnect',
    'fsx': 'SimConnect',
    'joy': 'Local input',
    'nl2': 'TCP',
    'p3d': 'SimConnect',
    'vracer': 'JSON over UDP',
    'warthunder': 'HTTP',
}
MAKERS = {'DOF REALITY': 'DOF Reality', 'PROSIMU': 'Prosimu', 'PT-ACTUATOR': 'PT-Actuator',
          'THANOS': 'Thanos', 'VNM SIMULATION': 'VNM Simulation'}


def load(path):
    return tomllib.loads(path.read_text(encoding='utf-8'))


def platform_list(row):
    # Several game catalogs use a different list of PC/console setup rows from the detector.
    platforms = row.get('platforms', ['PC'])
    overrides = {'acudp': ['Console'], 'epic': ['PC', 'Console'], 'projectcars3udp': ['Console']}
    return overrides.get(row['id'], platforms)


def refresh(source):
    config = source / 'crates/openrigcue-config/data'
    flags = {game['id']: game['enabled'] for game in load(config / 'game_features.toml')['game']}
    bridge = (source / 'crates/openrigcue-daemon/src/games/proton_bridge.rs').read_text(encoding='utf-8')
    bridge = re.search(r'pub const BRIDGE_LISTENERS:.*?= &\[(.*?)\];', bridge, re.S).group(1)
    bridge_listeners = set(re.findall(r'"([^"]+)"', bridge))
    games = []
    for row in load(config / 'catalog.toml')['game']:
        identifier, listener = row['id'], row['listener']
        transport = OTHER_TRANSPORTS.get(listener)
        if transport is None:
            transport = 'Shared memory' if listener in bridge_listeners else 'UDP'
        games.append({
            'id': identifier,
            'name': NAMES.get(identifier, row['name']),
            'platforms': platform_list(row),
            'transport': transport,
            'fields': [field.replace('_', ' ') for field in flags.get(identifier, [])],
        })

    models = load(source / 'crates/openrigcue-model/data/motion_models.toml')['model']
    platforms = []
    for row in models:
        if row['key'] == 'None':
            continue
        maker = MAKERS.get(row['manufacturer'], row['manufacturer'])
        name = row['key'] if row['key'].startswith(maker) else f'{maker} {row["key"]}'
        platforms.append({'name': name, 'actuators': row['nbr_motors'], 'controllers': row['nbr_controllers']})

    locales = source / 'crates/openrigcue-daemon/assets/locales'
    version = subprocess.check_output(['git', '-C', str(source), 'describe', '--tags', '--exact-match'], text=True).strip()
    return {
        'release': version,
        'languages': sorted(file.stem for file in locales.glob('*.json')),
        'games': sorted(games, key=lambda row: row['name'].casefold()),
        'platforms': sorted(platforms, key=lambda row: row['name'].casefold()),
    }


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit('Usage: python scripts/catalog.py /path/to/openrigcue-release-checkout')
    data = refresh(Path(sys.argv[1]).resolve())
    (ROOT / 'content/compatibility.json').write_text(
        json.dumps(data, ensure_ascii=False, indent=2) + '\n', encoding='utf-8'
    )
