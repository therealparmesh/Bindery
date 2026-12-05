"""Collect third-party notices from the dependency sources used for a native build."""
import json
from pathlib import Path
import subprocess

RUST = Path(__file__).resolve().parent


def write_notices(destination, target=None):
    if not target:
        info = subprocess.check_output(['rustc', '-vV'], text=True)
        target = next(line.split()[1] for line in info.splitlines() if line.startswith('host:'))
    packages = {}
    raw = subprocess.check_output(['cargo', 'metadata', '--locked', '--format-version', '1',
                                   '--filter-platform', target, '--manifest-path', RUST / 'desktop' / 'Cargo.toml'])
    graph = json.loads(raw)
    nodes = {n['id']: n for n in graph['resolve']['nodes']}
    active = [graph['resolve']['root']]
    used = set()
    while active:
        key = active.pop()
        if key in used:
            continue
        used.add(key)
        active.extend(d['pkg'] for d in nodes[key]['deps']
                      if any(c['kind'] != 'dev' for c in d['dep_kinds']))
    for p in graph['packages']:
        if p['id'] in used and p['source']:
            packages[p['id']] = p

    with Path(destination).open('w', encoding='utf-8') as out:
        print('Calibre Rune dependency notices\n', file=out)
        print('Ebook Metadata Repair — Parmesh, https://github.com/therealparmesh/calibre-plugins', file=out)
        print('XTEINK — XTEINK Calibre plugin contributors, https://github.com/therealparmesh/calibre-plugins', file=out)
        print('Kindle hi-res covers 0.5.1 — Leonardo Brondani Schenkel, GPL-3.0, https://github.com/lbschenkel/calibre-amazon-hires-covers', file=out)
        print('DeDRM and Obok — i♥cabbages, The Dark Reverser, Physisticated, Apprentice Harper, noDRM and contributors, GPL-3.0, https://github.com/noDRM/DeDRM_tools', file=out)
        copied = set()
        for p in sorted(packages.values(), key=lambda entry: (entry['name'], entry['version'])):
            print(p['name'], p['version'], p['license'] or '', p['repository'] or '', file=out)
            directory = Path(p['manifest_path']).parent
            files = set()
            for pattern in ('LICENSE*', 'COPYING*', 'NOTICE*', 'UNLICENSE*'):
                files.update(f for f in directory.glob(pattern) if f.is_file())
            assets = directory / 'assets'
            if assets.is_dir():
                files.update(f for f in assets.rglob('*') if f.is_file()
                             and ('LICENSE' in f.name.upper() or 'COPYING' in f.name.upper()))
            if p['license_file']:
                files.add(directory / p['license_file'])
            # Workspace members can inherit the repository-level license and asset notices.
            if p['source'].startswith('git+'):
                checkout = next((d for d in [directory, *directory.parents] if (d / '.git').exists()), None)
                if checkout:
                    files.update(f for f in (checkout / 'LICENSE', checkout / 'THIRD_PARTY_NOTICES.md') if f.is_file())
            for f in sorted(files):
                data = f.read_text(encoding='utf-8', errors='replace')
                if data not in copied:
                    print(f.name, data, sep='\n', file=out)
                    copied.add(data)
            print(file=out)
        print((RUST / 'formats/vendor/rustextile/LICENSE.txt').read_text(), file=out)
        print((RUST / 'formats/assets/Inter-LICENSE.txt').read_text(), file=out)
