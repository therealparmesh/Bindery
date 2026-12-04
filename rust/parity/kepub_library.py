"""Compare calibre's Kobo library slots, saved files and HTTP responses on isolated libraries."""

import argparse
import json
import os
import shlex
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request
import weakref
from xml.etree import ElementTree as ET
from zipfile import ZipFile

TITLE = 'Café! Lantern'
AU = 'Jane Reader'
RUNNER = "import sys;p=sys.argv.pop(1);sys.argv[0]=p;exec(compile(open(p,'rb').read(),p,'exec',optimize=0),dict(__name__='__main__',__file__=p))"
DC = '{http://purl.org/dc/elements/1.1/}'


def edition(path, label):
    with ZipFile(path, 'w') as z:
        z.writestr('mimetype', 'application/epub+zip')
        z.writestr(
            'META-INF/container.xml',
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        z.writestr(
            'book.opf',
            f'<package version="2.0" unique-identifier="ID" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="{DC[1:-1]}"><dc:title>{TITLE}</dc:title><dc:creator>{AU}</dc:creator><dc:language>en</dc:language><dc:identifier id="ID">urn:fixture:kepub</dc:identifier></metadata><manifest><item id="c" href="text.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>',
        )
        z.writestr('text.xhtml', f'<html xmlns="http://www.w3.org/1999/xhtml"><body><p><span class="koboSpan" id="kobo.1.1">{label}</span></p></body></html>')
    return path


def stock_gui(library, paths):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.worker import read_metadata
    from calibre.ebooks.metadata.opf2 import OPF
    from calibre.gui2.add import Adder
    from io import BytesIO
    from qt.core import QObject

    with tempfile.TemporaryDirectory() as temp:
        db = LibraryDatabase(str(library))
        adder = Adder.__new__(Adder)
        QObject.__init__(adder)
        adder.db, adder.dbref = db.new_api, weakref.ref(db)
        adder.ignore_opf, adder.report = False, []
        adder.add_formats_to_existing, adder.added_book_ids = False, set()
        adder.added_duplicate_info = None
        adder.updated_book_ids, adder.merged_formats_added_to = set(), set()
        for i, path in enumerate(paths):
            files, opf, _, _ = read_metadata([str(path)], i, temp)
            mi = OPF(BytesIO(opf), basedir=temp, populate_spine=False, try_to_guess_cover=False).to_book_metadata()
            if i:
                adder.update_existing_book(mi, None, files, 1, True)
            else:
                adder.add_book(mi, None, files)
        assert not adder.report, adder.report
        db.close()


def snapshot(library):
    with sqlite3.connect(library / 'metadata.db') as db:
        assert db.execute("SELECT count(*) FROM books").fetchone() == (1,)
        title, folder = db.execute("SELECT title,path FROM books").fetchone()
        assert title == TITLE, (library, title)
        assert db.execute("SELECT name FROM authors WHERE id IN (SELECT author FROM books_authors_link)").fetchall() == [(AU,)]
        return {fmt: library / folder / (stem + '.' + fmt.lower()) for fmt, stem in db.execute('SELECT format,name FROM data')}


def chapter(path):
    with ZipFile(path) as z:
        node = ET.fromstring(z.read('text.xhtml')).find('.//{*}span[@class="koboSpan"]')
        assert node is not None
        return node.text


def stock_cli(stock):
    # Isolate the stock process lock from the user's open library.
    return [
        stock / 'calibre-debug',
        '-c',
        """
import sys, os
import calibre.db.cli.main as cli
from calibre.utils.lock import singleinstance
cli.singleinstance = lambda name, acquire=singleinstance, pid=os.getpid(): acquire('kepub-library-test-'+str(pid))
raise SystemExit(cli.main(['calibredb']+sys.argv[1:]))
""",
        '--',
    ]


CASES = ['regular.kepub', 'compound.kepub.epub', 'upper.KEPUB', 'compound.KEPUB.EPUB', 'add-format', 'keep-existing']


def record_slot(which, case, stock, cli):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        lib = root / 'library'
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / 'cfg'), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'))
        env.pop('CALIBRE_DEVELOP_FROM', None)
        command = stock_cli(stock) if which == 'original' else [cli, 'calibredb']

        def db(*args, check=True):
            return subprocess.run([*command, *map(str, args), '--with-library', lib], env=env, check=check, capture_output=True).returncode

        if which == 'native':
            db('create')
        first = edition(root / (case if case not in ('add-format', 'keep-existing') else 'title.kepub'), 'original')
        db('add', first)
        if case in ('add-format', 'keep-existing'):
            extra = edition(root / 'extra.kepub.epub', 'additional')
            db('add_format', 1, extra)
            if case == 'keep-existing':
                fresh = edition(root / 'fresh.KEPUB.EPUB', 'ignored')
                status = db('add_format', 1, fresh, '--dont-replace', check=False)
        output = {
            key: [path.suffix, chapter(path), path.read_bytes() == (first if chapter(path) == 'original' else extra).read_bytes()]
            for key, path in snapshot(lib).items()
        }
        if case == 'keep-existing':
            output['duplicate_exit'] = status
        print(json.dumps(output, sort_keys=True))


def replay(tool, stock, cli):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        cases = root / 'inputs.jsonl'
        cases.write_text(''.join(json.dumps({'name': case, 'args': [case]}) + '\n' for case in CASES))
        cmd = [sys.executable, str(Path(__file__).resolve()), 'record-slot', str(stock), str(cli)]
        subprocess.run([tool, 'app', 'record', root, '--name', 'kepub-library', '--inputs', cases, '--no-traps', '--timeout', '120', '--', *cmd, 'original'], check=True)
        observations = list((root / 'rust/app-cases').glob('*.stdout'))
        assert len(observations) == len(CASES)
        for file in observations:
            result = json.loads(file.read_text())
            assert 'EPUB' in result or 'KEPUB' in result, (file.name, result)
        subprocess.run([tool, 'app', 'replay', root, '--timeout', '120', '--build', shlex.join([*cmd, 'native'])], check=True)


def run(root, stock, cli, desktop):
    inputs = [
        edition(root / name, label)
        for name, label in [('Reader.KEPUB', 'KEPUB edition'), ('Incoming.kepub.epub', 'EPUB edition'), ('Updated.KEPUB.EPUB', 'Replacement')]
    ]
    native = [str(cli), 'calibredb']
    env = dict(
        os.environ,
        CALIBRE_CONFIG_DIRECTORY=str(root / 'config'),
        CALIBRE_CACHE_DIRECTORY=str(root / 'cache'),
        CALIBRE_NO_SI_DANGER_DANGER='1',
        CALIBRE_NO_LIVE_MODULES='1',
        QT_QPA_PLATFORM='offscreen',
    )
    env.pop('CALIBRE_DEVELOP_FROM', None)

    def execute(command, *args):
        res = subprocess.run([*command, *map(str, args)], env=env, capture_output=True, timeout=65)
        assert res.returncode == 0, (command, args, res.stdout[-500:], res.stderr[-1000:])
        return res.stdout

    def db(command, lib, *args):
        return execute(command, *args, '--with-library', lib)

    stock_db = stock_cli(stock)
    for label, command in [('stock', stock_db), ('native', native)]:
        lib = root / (label + '-cli')
        if label == 'native':
            db(command, lib, 'create')
        db(command, lib, 'add', inputs[0])
        assert set(snapshot(lib)) == {'KEPUB'}
        db(command, lib, 'add_format', 1, inputs[1])
        before = snapshot(lib)
        assert set(before) == {'EPUB', 'KEPUB'} and before['KEPUB'].read_bytes() == inputs[0].read_bytes()
        db(command, lib, 'add_format', 1, inputs[2])
        after = snapshot(lib)
        assert all(after[f].read_bytes() == p.read_bytes() for f, p in [('EPUB', inputs[2]), ('KEPUB', inputs[0])])
        for fmt, expect in [('EPUB', 'Replacement'), ('KEPUB', 'KEPUB edition')]:
            export = root / (label + '-export-' + fmt)
            db(command, lib, 'export', 1, '--formats', fmt, '--to-dir', export)
            paths = list(export.rglob('*.' + fmt.lower()))
            assert len(paths) == 1 and chapter(paths[0]) == expect, paths

    def click(t, key):
        return dict(t=t, type='click', key=key)

    def choose(t, p):
        return dict(t=t, type='file-dialog', path=str(p))

    g = root / 'stock-gui'
    execute([stock / 'calibre-debug', '-c', RUNNER], Path(__file__).resolve(), 'stock-gui', g, *inputs)
    if desktop:
        lib = root / 'native-gui'
        db(native, lib, 'create')
        for i, path in enumerate(inputs):
            events = [click(0.35, 'add'), choose(0.65, path)]
            if i:
                events.append(click(2.3, 'duplicate-update-1'))
            script = root / 'add.json'
            script.write_text(json.dumps(events))
            execute([str(desktop)], '--library', lib, '--script', script, '--tree', root / 'tree.json', '--at', '4', '--realtime', '--fps', '10')
        for fmt, p in snapshot(g).items():
            assert snapshot(lib)[fmt].read_bytes() == p.read_bytes()
        # Save each selected format through Rune's normal file dialog.
        for index, (fmt, expected) in enumerate([('EPUB', 'Replacement'), ('KEPUB', 'KEPUB edition')]):
            out = root / ('saved.' + fmt.lower())
            script = root / 'save.json'
            script.write_text(json.dumps([click(0.45, 'format-' + str(index)), click(0.75, 'export-copy'), choose(1.05, out)]))
            execute([str(desktop)], '--library', lib, '--script', script, '--tree', root / 'save-tree.json', '--at', '3', '--realtime', '--fps', '10')
            assert chapter(out) == expected
    assert set(snapshot(g)) == {'KEPUB', 'EPUB'}
    assert snapshot(g)['EPUB'].read_bytes() == inputs[2].read_bytes()
    assert snapshot(g)['KEPUB'].read_bytes() == inputs[0].read_bytes()

    def headers(binary, lib):
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        base = 'http://127.0.0.1:' + str(port)
        proc = subprocess.Popen(
            [*binary, '--listen-on', '127.0.0.1', '--port', str(port), '--disable-use-bonjour', str(lib)],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            for _ in range(200):
                if proc.poll() is not None:
                    raise RuntimeError('Content server exited before serving')
                try:
                    with urllib.request.urlopen(base + '/ajax/library-info', timeout=0.4):
                        break
                except OSError:
                    time.sleep(0.1)
            result = []
            for fmt in ['kepub', 'epub']:
                for agent in ['Kobo Touch', 'ordinary browser']:
                    for ranged in [False, True]:
                        h = {'User-Agent': agent}
                        if ranged:
                            h['Range'] = 'bytes=0-7'
                        req = urllib.request.Request(base + '/get/' + fmt + '/1', headers=h)
                        with urllib.request.urlopen(req, timeout=10) as response:
                            body = response.read()
                            assert response.status == (206 if ranged else 200)
                            if fmt == 'kepub':
                                data = inputs[0].read_bytes()
                                assert body == (data[:8] if ranged else data)
                            result.append([response.status, response.headers['Content-Type'], response.headers['Content-Disposition']])
            with urllib.request.urlopen(base + '/opds/search/Lantern', timeout=10) as response:
                feed = ET.parse(response)
                links = sorted(
                    (e.get('type'), e.get('href', '').split('/get/')[-1].split('/')[0].upper())
                    for e in feed.findall('.//{*}entry/{*}link')
                    if e.get('rel') == 'http://opds-spec.org/acquisition'
                )
                assert links == [('application/epub+zip', 'EPUB')], links
            return result
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()

    golden = headers([stock / 'calibre-server'], root / 'stock-cli')
    actual = headers([cli, 'calibre-server'], root / 'native-cli')
    assert actual == golden, list(zip(actual, golden))
    print(
        'KEPUB library, updated EPUB slot, saved exports and eight HTTP response comparisons passed. Both OPDS feeds exposed the EPUB acquisition link.'
        + (' Rune Add, duplicate review and Save a copy passed.' if desktop else '')
    )


if __name__ == '__main__':
    if sys.argv[1:2] == ['stock-gui']:
        stock_gui(Path(sys.argv[2]), sys.argv[3:])
    elif sys.argv[1:2] == ['record-slot']:
        record_slot(sys.argv[4], sys.argv[5], Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        p = argparse.ArgumentParser(description=__doc__)
        p.add_argument('stock', type=Path)
        p.add_argument('cli', type=Path)
        p.add_argument('--desktop', type=Path)
        p.add_argument('--rust-anything', type=Path)
        args = p.parse_args()
        if args.rust_anything:
            replay(str(args.rust_anything), args.stock.resolve(), args.cli.resolve())
        with tempfile.TemporaryDirectory() as t:
            run(Path(t), args.stock.resolve(), args.cli.resolve(), args.desktop.resolve() if args.desktop else None)
