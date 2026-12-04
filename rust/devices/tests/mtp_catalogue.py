#!/usr/bin/env python3
"""Compare the calibre 9.20 MTP driver and Rune over independent temporary object stores."""

import hashlib
import io
import json
import os
import shutil
import sqlite3
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
from zipfile import ZipFile

CASES = [
    ('generic', 0x1234, 1, ''),
    ('kindle', 0x1949, 1, ''),
    ('nook', 0x2080, 1, 'NOOK'),
    ('supernote-singular', 0x2207, 0x31, 'Document'),
    ('supernote-plural', 0x2207, 0x11, 'Documents'),
    ('supernote-both', 0x2207, 0x07, 'Document'),
    ('supernote-create', 0x2207, 0x17, 'Document'),
]
UUID = 'c11c946c-bffc-47a7-86f9-ca9aef29ea3d'
ROOT = Path(__file__).resolve().parents[1]


def fixture(root):
    (root / 'cases.json').write_text(json.dumps(CASES))
    (root / 'payload.pdf').write_bytes(b'%PDF-1.4\nTransfer unchanged\n%%EOF')
    with ZipFile(root / 'sample.epub', 'w') as z:
        z.writestr('mimetype', 'application/epub+zip')
        z.writestr(
            'META-INF/container.xml',
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        z.writestr(
            'book.opf',
            '<package version="2.0" unique-identifier="id" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:uuid:c11c946c-bffc-47a7-86f9-ca9aef29ea3d</dc:identifier><dc:language>en</dc:language><dc:title>Embedded Title</dc:title><dc:creator>A. Author</dc:creator><dc:publisher>Test Press</dc:publisher></metadata><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>',
        )
        z.writestr('a.xhtml', '<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Example</p></body></html>')
    import importlib.util

    module = importlib.util.spec_from_file_location('kindle_fixture', ROOT / 'tests/kindle.py')
    kindle = importlib.util.module_from_spec(module)
    module.loader.exec_module(kindle)
    for case, _, _, prefix in CASES:
        flash = root / case / 'flash'
        for sub in ['Books', 'Pictures', 'Books/._junk', 'Hidden.sdr', 'Android/data/other'] + (['documents'] if case == 'kindle' else []):
            (flash / sub).mkdir(parents=True, exist_ok=True)
        for rel in ['Books/Raw.EPUB', 'Pictures/ignored.epub', 'Books/._apple.epub', 'Hidden.sdr/detail.epub', 'Android/data/other/ignored.epub']:
            (flash / rel).write_bytes((root / 'sample.epub').read_bytes())
        (flash / 'Notes.txt').write_text('Root text')
        if case == 'kindle':
            notebook = flash / '.notebooks/Work!!Notes!!notebook'
            notebook.mkdir(parents=True)
            (notebook / 'nbk').write_bytes(b'Virtual notebook contents')
            side = flash / 'documents/Archive.sdr/assets'
            side.mkdir(parents=True)
            (side / 'metadata.kfx').write_bytes(kindle.kfx_fixture(False, [('title', 'Companion title'), ('author', 'Writer, First')]))
            (flash / 'documents/Archive.kfx').write_bytes(b'ebook body')
        if case == 'supernote-both':
            (flash / 'Documents').mkdir()
        if case == 'supernote-create':
            continue
        loc = flash / prefix
        loc.mkdir(exist_ok=True)
        (loc / 'driveinfo.calibre').write_text(json.dumps({'device_store_uuid': 'fixed-id', 'device_name': 'My reader', 'user_key': 31}))
        (loc / 'metadata.calibre').write_text(
            json.dumps([
                {
                    'lpath': 'Books/Raw.EPUB',
                    'size': (flash / 'Books/Raw.EPUB').stat().st_size,
                    'title': 'Cached Edition',
                    'authors': ['Cache Author'],
                    'tags': ['cache'],
                },
                {'lpath': 'Books/Missing.epub', 'title': 'Ghost', 'size': 1},
            ])
        )
        (flash / 'Books/Changed.EPUB').write_bytes((root / 'sample.epub').read_bytes())
        rows = json.loads((loc / 'metadata.calibre').read_text())
        rows.append({'lpath': 'books/changed.epub', 'size': 2, 'title': 'Old Edition', 'tags': ['Device tag'], 'identifiers': {'custom': 'local'}})
        (loc / 'metadata.calibre').write_text(json.dumps(rows))


def library(root):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata

    db = LibraryDatabase(str(root))
    mi = Metadata('Library Title', ['A. Writer'])
    mi.publisher, mi.tags = 'Test Press', ['Loan']
    api = db.new_api
    id = api.create_book_entry(mi)
    assert id == 1
    api.add_format(id, 'PDF', io.BytesIO(b'%PDF-1.4\nTransfer unchanged\n%%EOF'), run_hooks=False)
    api.set_field('pages', {id: 27})
    db.close()
    with sqlite3.connect(root / 'metadata.db') as conn:
        from calibre.ebooks.metadata import title_sort

        conn.create_function('title_sort', 1, title_sort)
        conn.execute("UPDATE books SET uuid=?,timestamp=?,pubdate=?,last_modified=? WHERE id=1", (UUID, *['2020-01-02 03:04:05+00:00'] * 3))


def stock(root):
    from calibre.devices.mtp.driver import MTP_DEVICE
    from calibre.devices.mtp.filesystem_cache import FilesystemCache

    class Transport(MTP_DEVICE):
        @property
        def filesystem_cache(self):
            return self.cache

        def __init__(self, flash, v, p, library):
            super().__init__(None)
            self.flash = flash
            self.current_library_uuid = library
            self.current_friendly_name = 'Virtual MTP Device'
            self.current_device_defaults, self.current_vid, self.current_pid = self.device_defaults(SimpleNamespace(vendor_id=v, product_id=p), self)
            self.calibre_file_paths = self.current_device_defaults.get('calibre_file_paths', self.calibre_file_paths)
            self._main_id, self._carda_id, self._cardb_id = 65537, None, None
            self.current_serial_num = 'fixture'
            self.currently_connected_dev = object()
            self.paths = {}
            self.count = 0
            storage = {'id': self._main_id, 'is_folder': True, 'name': 'Flash'}

            def walk(parent, rel):
                for child in sorted((flash / rel).iterdir()):
                    path = child.relative_to(flash)
                    if child.is_dir() and self.is_folder_ignored(self._main_id, path.parts):
                        continue
                    row = self.row(parent, child)
                    yield row
                    if child.is_dir():
                        yield from walk(row['id'], path)

            self.cache = FilesystemCache([storage], list(walk(0, Path())))

        def row(self, parent, path):
            self.count += 1
            self.paths[self.count] = path
            return {
                'id': self.count,
                'parent_id': parent,
                'storage_id': self._main_id,
                'is_folder': path.is_dir(),
                'name': path.name,
                'size': path.stat().st_size if path.is_file() else 0,
            }

        def create_folder(self, parent, name):
            f = parent.folder_named(name)
            if f is not None:
                return f
            path = self.flash.joinpath(*parent.full_path[1:], name)
            path.mkdir()
            return parent.add_child(self.row(0 if parent.is_storage else parent.object_id, path))

        def put_file(self, parent, name, stream, size, callback=None):
            f = parent.file_named(name)
            path = self.flash.joinpath(*parent.full_path[1:], name)
            payload = stream.read()
            assert len(payload) == size
            path.write_bytes(payload)
            if f is not None:
                f.size = size
                return f
            return parent.add_child(self.row(0 if parent.is_storage else parent.object_id, path))

        def get_mtp_file(self, obj):
            stream = io.BytesIO(self.paths[obj.object_id].read_bytes())
            stream.name = obj.name
            return stream

        def get_mtp_file_by_name(self, parent, *names, stream):
            stream.write(self.flash.joinpath(*parent.full_path[1:], *names).read_bytes())
            stream.seek(0)
            return stream

        def free_space(self):
            return (10**9, 0, 0)

    from calibre.db.legacy import LibraryDatabase

    db = LibraryDatabase(str(root / 'library'))
    for name, v, p, prefix in CASES:
        case = root / name
        flash = case / 'flash'
        d = Transport(flash, v, p, 'library-A')
        if name == 'kindle':
            from calibre.ebooks.metadata.kfx import read_metadata_kfx

            with (flash / 'documents/Archive.sdr/assets/metadata.kfx').open('rb') as f:
                assert read_metadata_kfx(f).title == 'Companion title'
        books = d.books()
        cache = flash / prefix / 'metadata.calibre'
        (case / 'scan.json').write_bytes(cache.read_bytes())
        d.set_driveinfo_name('main', 'Renamed storage')
        before = cache.stat().st_mtime_ns
        d.books()
        assert cache.stat().st_mtime_ns == before
        mi = db.get_metadata(1, index_is_id=True)
        out = d.upload_books([str(root / 'payload.pdf')], ['payload.pdf'], metadata=[mi])
        d.add_books_to_metadata(out, [mi], [books])
        d.sync_booklists([books])
        (case / 'send.json').write_bytes(cache.read_bytes())
        path = d.paths[out[0][0].object_id]
        (case / 'retrieved.pdf').write_bytes(d.get_mtp_file(out[0][0]).read())
        path.unlink()
        d = Transport(flash, v, p, 'library-B')
        d.books()
        (case / 'remove.json').write_bytes(cache.read_bytes())
    db.close()


def observations(root):
    out = {}
    for name, _, _, prefix in CASES:
        case = root / name
        info = json.loads((case / 'flash' / prefix / 'driveinfo.calibre').read_text())
        assert info['last_library_uuid'] == 'library-B' and info['location_code'] == 'main'
        assert info['calibre_version'] == '9.20.0' and info['date_last_connected']
        assert info['mtp_prefix'] == 'mtp:::65537:::'
        if name != 'supernote-create':
            assert (info['user_key'], info['device_name'], info['device_store_uuid']) == (31, 'Renamed storage', 'fixed-id')
        else:
            import uuid

            uuid.UUID(info['device_store_uuid'])
        assert (case / 'retrieved.pdf').read_bytes() == (root / 'payload.pdf').read_bytes()
        rows = {}
        for phase in ('scan', 'send', 'remove'):
            vals = json.loads((case / (phase + '.json')).read_text())
            rows[phase] = sorted(vals, key=lambda b: b['lpath'])
            assert all('ignored' not in r['lpath'] and 'missing' not in r['lpath'] and 'notes.txt' not in r['lpath'] for r in rows[phase])
        assert len(rows['send']) == len(rows['scan']) + 1 and rows['scan'] == rows['remove']
        if name == 'kindle':
            assert any(x['title'] == 'Archive' and x['authors'] == ['Unknown'] for x in rows['scan'])
            assert any(x['title'] == 'Scribe Work Notes Notebook' for x in rows['scan'])
        out[name] = rows
    return out


def main():
    if sys.argv[1:2] == ['--library']:
        library(Path(sys.argv[2]))
        return
    if sys.argv[1:2] == ['--driver']:
        stock(Path(sys.argv[2]))
        return
    repo = ROOT.parents[1]
    binary = Path(os.environ['CALIBRE_BIN_DIR']) / 'calibre-debug'
    mode = sys.argv[1] if len(sys.argv) > 1 else 'compare'
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        stock_argv = [
            binary,
            '-c',
            'import sys;p=sys.argv.pop(1);sys.argv[0]=p;exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))',
            '--',
            __file__,
        ]
        seedcfg = tmp / 'seed-config'
        seedcfg.mkdir()
        seedenv = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(seedcfg), CALIBRE_CACHE_DIRECTORY=str(tmp / 'seed-cache'))
        seedenv.pop('CALIBRE_DEVELOP_FROM', None)
        subprocess.run([*stock_argv, '--library', str(tmp / 'library')], env=seedenv, check=True)
        results = []
        for which in ('stock', 'native') if mode == 'compare' else (mode,):
            root = tmp / which
            root.mkdir()
            fixture(root)
            shutil.copytree(tmp / 'library', root / 'library')
            cfg = root / 'config'
            cfg.mkdir()
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(cfg), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'), MTP_CATALOGUE_FIXTURE=str(root))
            env.pop('CALIBRE_DEVELOP_FROM', None)
            if which == 'stock':
                run = [*stock_argv, '--driver', str(root)]
            else:
                run = [
                    'cargo',
                    'test',
                    '--quiet',
                    '--manifest-path',
                    str(ROOT / 'Cargo.toml'),
                    '--lib',
                    'mtp::tests::virtual_catalogue_roundtrip',
                    '--',
                    '--ignored',
                    '--exact',
                ]
            proc = subprocess.run(run, env=env, cwd=repo, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            if proc.returncode:
                raise RuntimeError(proc.stdout[-4500:])
            results.append(observations(root))
        if len(results) == 2:
            for name in results[0]:
                for phase in ('scan', 'send', 'remove'):
                    if results[0][name][phase] != results[1][name][phase]:
                        a, b = results[0][name][phase], results[1][name][phase]
                        raise AssertionError((
                            name,
                            phase,
                            [(x['lpath'], {k: (x.get(k), y.get(k)) for k in set(x) | set(y) if x.get(k) != y.get(k)}) for x, y in zip(a, b)],
                        ))
        for name, rows in results[-1].items():
            print('MATCH', name, hashlib.sha256(json.dumps(rows, sort_keys=True, separators=(',', ':')).encode()).hexdigest())


if __name__ == '__main__':
    main()
