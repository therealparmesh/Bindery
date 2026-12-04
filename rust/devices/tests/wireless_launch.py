"""Check the Rune device controls with an isolated library and recording launcher on Unix."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile


def exercise():
    if os.name != 'posix':
        raise SystemExit('This launch recorder requires a Unix shell.')
    repo = Path(__file__).resolve().parents[3]
    runtime = Path(os.environ['CALIBRE_BIN_DIR']).resolve()
    desktop = Path(os.environ.get('CALIBRE_RUNE_DESKTOP', repo / 'rust/desktop/target/debug/calibre-rune'))
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch).resolve()
        bin_dir = root / 'bin'
        bin_dir.mkdir()
        config = root / 'config'
        config.mkdir()
        library = root / 'Fixture Library'
        env = dict(os.environ, CALIBRE_BIN_DIR=str(bin_dir), CALIBRE_CONFIG_DIRECTORY=str(config),
                   CALIBRE_CACHE_DIRECTORY=str(root / 'cache'),
                   CALIBRE_DEVELOP_FROM=os.environ.get('CALIBRE_DEVELOP_FROM', str(repo / 'src')),
                   CALIBRE_IGNORE_CUSTOM_PLUGINS='1', CALIBRE_RUNE_BUILTINS_ONLY='1')
        subprocess.run([runtime / 'calibre-debug', '-c',
                        'from calibre.db.legacy import LibraryDatabase; import sys; LibraryDatabase(sys.argv[1]).close()',
                        '--', library], check=True, env=env)
        # Use the real device registry. Record only GUI launches, so an existing
        # user's calibre instance cannot receive either of the test messages.
        debug = bin_dir / 'calibre-debug'
        debug.write_text('#!/bin/sh\nexec ' + shlex.quote(str(runtime / 'calibre-debug')) + ' "$@"\n')
        debug.chmod(0o755)
        log = root / 'launches'
        gui = bin_dir / 'calibre'
        gui.write_text('#!/bin/sh\nprintf "%s\\n" "$@" >> ' + shlex.quote(str(log)) + '\n')
        gui.chmod(0o755)
        script = root / 'navigation.json'
        script.write_text(json.dumps([{'t': t, 'type': 'click', 'key': key} for t, key in
                                      [(0.15, 'devices'), (5.0, 'wireless-device'), (5.5, 'physical')]]))
        subprocess.run([desktop, '--library', library, '--script', script, '--tree', root / 'tree.json',
                        '--at', '6', '--realtime', '--fps', '20'], env=env, check=True, timeout=45)
        launches = log.read_text().splitlines()
        assert launches == ['--with-library', str(library), 'calibre://rune-wireless', '--with-library', str(library)], launches
        print('Rune wireless and physical device controls launched the selected fixture library.')


if __name__ == '__main__':
    exercise()
