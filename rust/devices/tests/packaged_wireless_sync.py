"""Connect an independent SmartDevice to a packaged Rune desktop."""

import argparse
import contextlib
import json
import os
import socket
import shutil
import sys
import zipfile
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time
from wireless import Reader

START = """set -eu
mkdir -p /tmp/app /work/config /tmp/runtime
chmod 700 /tmp/runtime
tar -xzf /release.tar.gz -C /tmp/app --strip-components=1
export PATH=/tmp/app:$PATH XDG_RUNTIME_DIR=/tmp/runtime CALIBRE_CONFIG_DIRECTORY=/work/config CALIBRE_CACHE_DIRECTORY=/tmp/cache
calibredb create --with-library /work/Library
calibredb add /work/Title.txt --with-library /work/Library
calibredb add_custom_column read Read bool --with-library /work/Library
exec xvfb-run -a calibre-rune --library /work/Library
"""


CONTENT = b'The newer text from the packaged library.\n'
READER_PATH = 'Shelf/Reader filename.txt'


def fixture(root, bind, port):
    (root / 'Title.txt').write_bytes(CONTENT)
    config = root / 'config'
    config.mkdir()
    settings = [True, '', 'local-qa', '', True, str(port), False, '', '', '', False, bind, True]
    (config / 'device_drivers_SMART_DEVICE_APP.py.json').write_text(
        json.dumps({'extra_customization': settings})
    )


def verify(root, port, platform, running=lambda: True):
    with contextlib.closing(sqlite3.connect(root / 'Library/metadata.db')) as db:
        uuid, modified = db.execute('SELECT uuid,last_modified FROM books').fetchone()
        deadline = time.monotonic() + 60
        reader = None
        while time.monotonic() < deadline:
            if not running():
                raise RuntimeError('The packaged desktop exited before the transfer completed')
            if reader is None:
                reader = Reader()
                reader.capabilities = {'willAskForUpdateBooks': True, 'isReadSyncCol': '#read'}
                reader.store[READER_PATH] = [
                    dict(
                        lpath=READER_PATH,
                        uuid=uuid,
                        title='Title',
                        authors=['Unknown'],
                        last_modified=modified,
                        _is_read_=True,
                        _format_mtime_='2010-01-01T00:00:00+00:00',
                        user_metadata={'#read': {'#value#': False}},
                    ),
                    b'Older reader contents',
                ]
                reader.connect(('127.0.0.1', port), 'local-qa')
            if reader.failure:
                if isinstance(reader.failure, ConnectionRefusedError) and not reader.opcodes:
                    reader = None
                else:
                    raise reader.failure
            elif reader.metadata_updates and reader.store[READER_PATH][1] == CONTENT:
                break
            time.sleep(0.1)
        else:
            raise AssertionError(
                f'Reader transfer timed out, received opcodes {reader.opcodes if reader else []}'
            )
        assert db.execute('SELECT value FROM custom_column_1 WHERE book=1').fetchone() == (1,)
        assert reader.store[READER_PATH][0]['user_metadata']['#read']['#value#'] is True
        assert (
            reader.inventory_requests[-1]['supportsSync']
            and reader.inventory_requests[-1]['canSupportBookFormatSync']
        )
        print(
            f'Packaged {platform} Rune GUI paired, updated the library read flag, and sent the exact newer format at the existing reader path.'
        )


def linux(release, platform, image, root):
    fixture(root, '0.0.0.0', 9090)
    container = subprocess.check_output(
        [
            'docker',
            'run',
            '--init',
            '-d',
            '--platform',
            platform,
            '-p',
            '127.0.0.1::9090',
            '-v',
            f'{release}:/release.tar.gz:ro',
            '-v',
            f'{root}:/work',
            image,
            'sh',
            '-ec',
            START,
        ],
        text=True,
    ).strip()
    try:
        for _ in range(180):
            prepared = subprocess.run(
                ['docker', 'exec', container, 'sh', '-c', "grep -q ':2382 .* 0A ' /proc/net/tcp"],
                capture_output=True,
            )
            if prepared.returncode == 0:
                break
            time.sleep(0.25)
        else:
            raise RuntimeError(
                subprocess.check_output(
                    ['docker', 'logs', container], stderr=subprocess.STDOUT, text=True
                )
            )
        port = int(
            subprocess
            .check_output(['docker', 'port', container, '9090/tcp'], text=True)
            .strip()
            .rsplit(':', 1)[1]
        )
        verify(root, port, platform)
    finally:
        subprocess.run(['docker', 'rm', '-f', container], stdout=subprocess.DEVNULL, check=True)


def local(package, platform, wine, root):
    if platform == 'macos':
        folder = package / 'Contents' / 'MacOS'
        suffix = ''
    else:
        if package.is_file():
            extracted = root / 'package'
            with zipfile.ZipFile(package) as archive:
                archive.extractall(extracted)
            [exe] = extracted.rglob('calibre-rune.exe')
            folder = exe.parent
        else:
            folder = package
        suffix = '.exe'
    cli = (folder / f'calibre-cli{suffix}').resolve(strict=True)
    gui = (folder / f'calibre-rune{suffix}').resolve(strict=True)
    launcher = [str(wine)] if wine else []

    def native_path(path):
        # Wine’s default Z: drive exposes the host filesystem.
        return 'Z:' + str(path).replace('/', chr(92)) if wine else str(path)

    env = dict(os.environ)
    home = root / 'home'
    home.mkdir()
    if wine:
        env.setdefault('WINEPREFIX', str(root / 'wine'))
    else:
        env['HOME'] = str(home)
    env.update(
        CALIBRE_CONFIG_DIRECTORY=native_path(root / 'config'),
        CALIBRE_CACHE_DIRECTORY=native_path(root / 'cache'),
        CALIBRE_BIN_DIR=native_path(root / 'no-calibre-installation'),
    )
    for key in ('CALIBRE_DEVELOP_FROM', 'CALIBRE_OVERRIDE_DATABASE_PATH', 'CALIBRE_RUNE_LIBRARY'):
        env.pop(key, None)
    lib = native_path(root / 'Library')
    with socket.socket() as reservation:
        reservation.bind(('127.0.0.1', 0))
        port = reservation.getsockname()[1]
        fixture(root, '127.0.0.1', port)
        for args in (
            ['create'],
            ['add', native_path(root / 'Title.txt')],
            ['add_custom_column', 'read', 'Read', 'bool'],
        ):
            subprocess.run(
                [*launcher, cli, 'calibredb', *args, '--with-library', lib],
                env=env,
                check=True,
                stdout=subprocess.DEVNULL,
                timeout=120,
            )
    with (root / 'desktop.log').open('w+') as log:
        desktop = subprocess.Popen(
            [*launcher, gui, '--library', lib], env=env, stdout=log, stderr=log
        )
        try:
            verify(root, port, platform, lambda: desktop.poll() is None)
        except Exception:
            log.seek(0)
            print(log.read(), file=sys.stderr)
            raise
        finally:
            if desktop.poll() is None:
                desktop.terminate()
                try:
                    desktop.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    desktop.kill()
                    desktop.wait()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        'package', type=Path, help='Linux tar.gz, macOS .app, or Windows ZIP/extracted directory'
    )
    parser.add_argument(
        '--platform',
        help='linux/arm64, linux/amd64, macos or windows (inferred from package by default)',
    )
    parser.add_argument('--image', default='calibre-rune-linux-test')
    parser.add_argument(
        '--wine',
        help='Optional Wine executable for the Windows build; inherits WINEPREFIX when set',
    )
    opts = parser.parse_args()
    package = opts.package.resolve(strict=True)
    platform = opts.platform or (
        'macos'
        if package.suffix == '.app'
        else 'linux/amd64'
        if package.name.endswith('x86_64.tar.gz')
        else 'linux/arm64'
        if package.name.endswith('.tar.gz')
        else 'windows'
    )
    with tempfile.TemporaryDirectory() as temp:
        if platform.startswith('linux/'):
            linux(package, platform, opts.image, Path(temp))
        elif platform in ('macos', 'windows'):
            try:
                local(package, platform, opts.wine, Path(temp))
            finally:
                if opts.wine and not os.environ.get("WINEPREFIX"):
                    # Let this test's private Wine service finish its registry writes.
                    bin_path = Path(shutil.which(opts.wine) or opts.wine).parent
                    server = shutil.which("wineserver", path=str(bin_path)) or shutil.which(
                        "wineserver"
                    )
                    if server:
                        subprocess.run(
                            [server, "-w"],
                            env=dict(os.environ, WINEPREFIX=str(Path(temp) / "wine")),
                            timeout=60,
                            check=True,
                        )
        else:
            parser.error(f'Unknown platform {platform}')
