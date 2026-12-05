"""Connect an independent SmartDevice to a packaged Rune desktop."""

import argparse
import contextlib
import hashlib
import io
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
export CALIBRE_RUNE_LIBRARY=/work/Library
exec xvfb-run -a calibre-rune
"""


CONTENT = b'The newer text from the packaged library.\n'
READER_PATH = 'Shelf/Reader filename.txt'


def prepare_text(root, reference):
    code = """
from pathlib import Path
import sys
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
root = Path(sys.argv[1])
lib = LibraryDatabase(str(root / 'Library'))
db = lib.new_api
book = db.create_book_entry(Metadata('Title', ['Unknown']))
db.add_format(book, 'TXT', str(root / 'Title.txt'))
db.create_custom_column('read','Read','bool',False)
lib.close()
"""
    env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root/'stock-config'), CALIBRE_CACHE_DIRECTORY=str(root/'stock-cache'))
    subprocess.run([reference/'calibre-debug','-c',code,'--',root],env=env,check=True,timeout=60)


def prepare_kepub(root, reference):
    """Create the EPUB 3 creator refinements produced by the original KEPUB converter."""
    env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / 'stock-config'), CALIBRE_CACHE_DIRECTORY=str(root / 'stock-cache'))
    html, cover, original = (root / n for n in ('book.html', 'cover.jpg', 'original.kepub'))
    html.write_text('<html><head><title>Original title</title></head><body><h1>Retained chapter</h1><p>Unchanged text.</p></body></html>')
    debug = reference / 'calibre-debug'
    subprocess.run(
        [debug, '-c', "from PIL import Image; import sys; Image.new('RGB',(160,240),'blue').save(sys.argv[1], 'JPEG')", '--', cover],
        env=env,
        capture_output=True,
        check=True,
        timeout=60,
    )
    subprocess.run(
        [reference / 'ebook-convert', html, original, '--cover', cover, '--title', 'Original title', '--authors', 'Original author'],
        env=env,
        capture_output=True,
        check=True,
        timeout=120,
    )
    subprocess.run(
        [
            debug,
            '-c',
            """
from pathlib import Path
import sys
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
root = Path(sys.argv[1])
lib = LibraryDatabase(str(root / 'Library'))
db = lib.new_api
book_id = db.create_book_entry(Metadata('Catalogue copy', ['June Original', 'Bob Original']))
db.add_format(book_id, 'KEPUB', str(root / 'original.kepub'))
db.create_custom_column('read', 'Read', 'bool', False)
rules = [['Reader title', 'title'], ['Edited One & Edited Two', 'authors']]
db.set_pref('plugboards', {'kepub': {'SMART_DEVICE_APP': rules}})
lib.close()
""",
            '--',
            root,
        ],
        env=env,
        check=True,
        capture_output=True,
        timeout=60,
    )


def check_kepub(root, reference, payload):
    delivered = root / 'delivered.kepub'
    delivered.write_bytes(payload)
    result = subprocess.check_output(
        [
            reference / 'calibre-debug',
            '-c',
            """
import json
import sys
from calibre.ebooks.metadata.meta import get_metadata
from calibre.ebooks.metadata.epub import epub_metadata_settings
with open(sys.argv[1], 'rb') as f, epub_metadata_settings(allow_rendered_cover=False):
    metadata = get_metadata(f, 'kepub')
    print(json.dumps([metadata.title, metadata.authors]))
""",
            '--',
            delivered,
        ],
        env=dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / 'stock-config'), CALIBRE_CACHE_DIRECTORY=str(root / 'stock-cache')),
        text=True,
        timeout=60,
    )
    actual = json.loads(result)
    assert actual == ['Reader title', ['Edited One', 'Edited Two']], actual
    original = root / 'original.kepub'
    [stored] = (root / 'Library').rglob('*.kepub')
    assert hashlib.sha256(stored.read_bytes()).digest() == hashlib.sha256(original.read_bytes()).digest()
    with zipfile.ZipFile(original) as before, zipfile.ZipFile(io.BytesIO(payload)) as after:
        pages = [n for n in before.namelist() if n.endswith(('.xhtml', '.html'))]
        assert pages and all(before.read(n) == after.read(n) for n in pages), pages


def fixture(root, bind, port):
    (root / 'Title.txt').write_bytes(CONTENT)
    config = root / 'config'
    config.mkdir()
    settings = [True, '', 'local-qa', '', True, str(port), False, '', '', '', False, bind, True]
    (config / 'device_drivers_SMART_DEVICE_APP.py.json').write_text(json.dumps({'extra_customization': settings}))


def verify(root, port, platform, running=lambda: True, kepub_reference=None):
    reader_path = 'Shelf/Existing.kepub' if kepub_reference else READER_PATH
    old = b'Older reader contents'
    with contextlib.closing(sqlite3.connect(root / 'Library/metadata.db')) as db:
        uuid, modified = db.execute('SELECT uuid,last_modified FROM books').fetchone()
        deadline = time.monotonic() + 60
        reader = None
        while time.monotonic() < deadline:
            if not running():
                raise RuntimeError('The packaged desktop exited before the transfer completed')
            if reader is None:
                reader = Reader()
                if kepub_reference:
                    reader.accepted_extensions.append('kepub')
                reader.capabilities = {'willAskForUpdateBooks': True, 'isReadSyncCol': '#read'}
                reader.store[reader_path] = [
                    dict(
                        lpath=reader_path,
                        uuid=uuid,
                        title='Title',
                        authors=['Unknown'],
                        last_modified=modified,
                        _is_read_=True,
                        _format_mtime_='2010-01-01T00:00:00+00:00',
                        user_metadata={'#read': {'#value#': False}},
                    ),
                    old,
                ]
                reader.connect(('127.0.0.1', port), 'local-qa')
            if reader.failure:
                if isinstance(reader.failure, ConnectionRefusedError) and not reader.opcodes:
                    reader = None
                else:
                    raise reader.failure
            elif reader.metadata_updates and reader.store[reader_path][1] != old:
                break
            time.sleep(0.1)
        else:
            raise AssertionError(f'Reader transfer timed out, received opcodes {reader.opcodes if reader else []}')
        assert db.execute('SELECT value FROM custom_column_1 WHERE book=1').fetchone() == (1,)
        assert reader.store[reader_path][0]['user_metadata']['#read']['#value#'] is True
        assert reader.inventory_requests[-1]['supportsSync'] and reader.inventory_requests[-1]['canSupportBookFormatSync']
        if kepub_reference:
            check_kepub(root, kepub_reference, reader.store[reader_path][1])
            print(
                f'Packaged {platform} sent a calibre-generated KEPUB. Stock calibre read both plugboard authors and the title. Publisher pages and the library original matched byte-for-byte.'
            )
            return
        assert reader.store[reader_path][1] == CONTENT
        print(f'Packaged {platform} Rune GUI paired, updated the library read flag, and sent the exact newer format at the existing reader path.')


def linux(release, platform, image, root, kepub_reference=None, text_reference=None):
    fixture(root, '0.0.0.0', 9090)
    if kepub_reference:
        prepare_kepub(root, kepub_reference)
    else:
        prepare_text(root, text_reference)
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
            raise RuntimeError(subprocess.check_output(['docker', 'logs', container], stderr=subprocess.STDOUT, text=True))
        port = int(subprocess.check_output(['docker', 'port', container, '9090/tcp'], text=True).strip().rsplit(':', 1)[1])
        verify(root, port, platform, kepub_reference=kepub_reference)
    finally:
        subprocess.run(['docker', 'rm', '-f', container], stdout=subprocess.DEVNULL, check=True)


def local(package, platform, wine, root, kepub_reference=None, text_reference=None):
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
        if kepub_reference:
            prepare_kepub(root, kepub_reference)
        else:
            prepare_text(root, text_reference)
    env['CALIBRE_RUNE_LIBRARY'] = lib
    with (root / 'desktop.log').open('w+') as log:
        desktop = subprocess.Popen([*launcher, gui], env=env, stdout=log, stderr=log)
        try:
            verify(root, port, platform, lambda: desktop.poll() is None, kepub_reference)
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
    parser.add_argument('package', type=Path, help='Linux tar.gz, macOS .app, or Windows ZIP/extracted directory')
    parser.add_argument(
        '--platform',
        help='linux/arm64, linux/amd64, macos or windows (inferred from package by default)',
    )
    parser.add_argument(
        '--kepub-reference',
        type=Path,
        metavar='STOCK_BIN_DIR',
        help='Send a stock-generated KEPUB and verify its plugboard title and both authors with the original reader.',
    )
    parser.add_argument('--image', default='calibre-rune-linux-test')
    parser.add_argument(
        '--wine',
        help='Optional Wine executable for the Windows build; inherits WINEPREFIX when set',
    )
    parser.add_argument('--reference', type=Path, default=os.environ.get('CALIBRE_BIN_DIR'), help='Stock calibre binary folder for creating a TXT test library')
    opts = parser.parse_args()
    if not opts.reference and not opts.kepub_reference:
        parser.error('Supply the stock calibre binary folder with --reference or --kepub-reference')
    package = opts.package.resolve(strict=True)
    reference = opts.kepub_reference.resolve(strict=True) if opts.kepub_reference else None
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
            linux(package, platform, opts.image, Path(temp), reference, opts.reference)
        elif platform in ('macos', 'windows'):
            try:
                local(package, platform, opts.wine, Path(temp), reference, opts.reference)
            finally:
                if opts.wine and not os.environ.get("WINEPREFIX"):
                    # Let this test's private Wine service finish its registry writes.
                    bin_path = Path(shutil.which(opts.wine) or opts.wine).parent
                    server = shutil.which("wineserver", path=str(bin_path)) or shutil.which("wineserver")
                    if server:
                        subprocess.run(
                            [server, "-w"],
                            env=dict(os.environ, WINEPREFIX=str(Path(temp) / "wine")),
                            timeout=60,
                            check=True,
                        )
        else:
            parser.error(f'Unknown platform {platform}')
