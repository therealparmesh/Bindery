"""Verify the shipped native CLI using isolated libraries, optionally read back with stock calibre."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import urllib.request
import xml.etree.ElementTree as ET


@contextmanager
def sharing(cli, library, env, write=False):
    flags = ['--enable-local-write'] if write else []
    proc = subprocess.Popen([cli, 'calibre-server', '--listen-on', '127.0.0.1', '--port', '0', *flags, library],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, text=True)
    try:
        line = proc.stdout.readline().strip()
        if not line.startswith('Listening at http://127.0.0.1:'):
            raise RuntimeError(line or proc.stderr.readline())
        yield line.split()[-1].removesuffix('/opds')
    finally:
        proc.terminate()
        proc.wait(timeout=15)


def verify(cli, original, temp):
    lib = temp / 'Library'
    env = dict(os.environ, PATH=str(temp / 'empty-path'), CALIBRE_BIN_DIR=str(temp / 'missing'),
               CALIBRE_CONFIG_DIRECTORY=str(temp / 'settings'), CALIBRE_CACHE_DIRECTORY=str(temp / 'cache'))
    env.pop('CALIBRE_DEVELOP_FROM', None)
    env.pop('CALIBRE_OVERRIDE_DATABASE_PATH', None)

    def run(*args):
        return subprocess.check_output([cli, *args], env=env, cwd=temp, timeout=40, text=True)

    def db(*args):
        return run('calibredb', *args, '--with-library', lib)

    def stock(script, *args):
        return subprocess.check_output([original, '-c', script, '--', *args], env=env, cwd=temp,
                                       timeout=45, text=True)

    # Create a second library using upstream when available. Only the scratch path is passed.
    if original:
        assert 'calibre 9.20' in subprocess.check_output([original, '--version'], text=True)
        stock("""import sys
from calibre.db.legacy import LibraryDatabase
db=LibraryDatabase(sys.argv[1])
db.new_api.create_custom_column('shelf','Shelf','text',False)
db.close()
""", lib)
    else:
        db('create')
    db('add_custom_column', 'keywords', 'Keywords', 'text', '--is-multiple')
    source = temp / 'Harbor.html'
    source.write_text('<html><head><title>Harbor</title></head><body><p>Ships at dusk.</p></body></html>')
    epub = temp / 'Harbor.epub'
    run('ebook-convert', source, epub)
    db('add', epub)
    db('add_format', '1', source)
    db('set_custom', 'keywords', '1', 'lighthouses, boats')
    fields = ['--field', 'title:The Night Harbor', '--field', 'authors:Le Guin, Ursula & Jane Reader',
              '--field', 'series:Harbors', '--field', 'series_index:2.5', '--field', 'tags:Ports, Sea',
              '--field', 'rating:4.5', '--field', 'languages:eng, fra']
    if original:
        fields.extend(['--field', '#shelf:C-10'])
    db('set_metadata', '1', *fields)
    details = json.loads(db('show_metadata', '1'))
    assert details['series_index'] == 2.5 and details['rating'] == 4.5
    assert details['authors'] == ['Le Guin, Ursula', 'Jane Reader']
    assert details['formats'] == ['EPUB', 'HTML']
    assert details['#keywords'] == ['lighthouses', 'boats']
    assert db('search', 'title:"=The Night Harbor" and (tag:sea or tag:sky) not author:sam').strip() == '1'
    opf = lib / details['path'] / 'metadata.opf'
    opf.unlink()
    assert 'The Night Harbor' in db('backup_metadata', '--all')
    assert db('backup_metadata') == ''
    assert 'The Night Harbor' in opf.read_text()
    if original:
        proof = json.loads(stock("""import json,sys
from calibre.db.legacy import LibraryDatabase
from calibre.db.restore import read_opf
db=LibraryDatabase(sys.argv[1]); mi=db.new_api.get_metadata(1); backup=read_opf(sys.argv[2])[0]
def fields(m): return [m.title,m.authors,m.series,m.series_index,m.get('#shelf'),m.uuid,m.get('#keywords')]
print(json.dumps([fields(mi),fields(backup)])); db.close()
""", lib, opf.parent).splitlines()[-1])
        assert proof[0] == proof[1] == [details['title'], details['authors'], 'Harbors', 2.5, 'C-10', details['uuid'], ['lighthouses', 'boats']], proof
    target = temp / 'Saved'
    db('export', '1', '--to-dir', target, '--dont-update-metadata')
    assert next(target.rglob('*.epub')).read_bytes() == epub.read_bytes()
    updated = temp / 'Exported metadata'
    db('export', '1', '--formats', 'EPUB', '--to-dir', updated)
    assert 'The Night Harbor' in run('ebook-meta', next(updated.rglob('*.epub')))
    odd = opf.parent / 'misplaced.txt'
    odd.write_text('extra')
    extra = db('check_library', '--csv', '--report', 'extra_formats')
    assert 'Extra book formats' in extra and 'misplaced.txt' in extra
    if original:
        reference = stock("""import sys
from calibre.db.legacy import LibraryDatabase
from calibre.library.check_library import CheckLibrary
db=LibraryDatabase(sys.argv[1]); checker=CheckLibrary(sys.argv[1],db); checker.scan_library([],[])
print(checker.extra_formats[0][1]); db.close()
""", lib).splitlines()[-1]
        assert reference in extra
    odd.unlink()
    assert not db('check_library', '--csv', '--report', 'missing_formats,extra_formats,missing_covers,extra_covers,extra_authors').strip()
    with sharing(cli, lib, env) as url:
        with urllib.request.urlopen(url + '/opds', timeout=5) as r:
            tree = ET.fromstring(r.read())
            assert tree.findtext('{*}entry/{*}title') == details['title']
        with urllib.request.urlopen(urllib.request.Request(url + '/get/epub/1', headers={'Range': 'bytes=3-28'}), timeout=5) as r:
            assert r.status == 206 and r.read() == epub.read_bytes()[3:29]
    # Stock calibre may mark records modified when it opens an existing database.
    before_removal = json.loads(db('show_metadata', '1'))
    db('remove', '1')
    assert json.loads(db('list', '--for-machine')) == [] and json.loads(db('trash')) == [1]
    db('restore', '1')
    after = json.loads(db('show_metadata', '1'))
    assert after == before_removal, (before_removal, after)
    assert (lib / details['path'] / 'metadata.opf').exists()
    with sqlite3.connect(lib / 'metadata.db') as con:
        assert con.execute('PRAGMA integrity_check').fetchone() == ('ok',)
    # Exercise library creation even when the first library was made by the reference.
    second = temp / 'New library'
    run('calibredb', 'create', '--with-library', second)
    assert json.loads(run('calibredb', 'list', '--for-machine', '--with-library', second)) == []
    with sharing(cli, second, env, write=True) as url:
        def remote(*args):
            return run('calibredb', *args, '--with-library', url)
        remote('add', epub)
        remote('set_metadata', '1', '--field', 'tags:River,Sea', '--field', 'authors:Smith && Co. & Jane Reader')
        assert json.loads(remote('show_metadata', '1'))['authors'] == ['Smith & Co.', 'Jane Reader']
        assert remote('search', 'tag:=river').strip() == '1'
        result = json.loads(remote('list', '--for-machine', '--fields', 'id,tags'))
        assert result == [{'id': 1, 'tags': ['River', 'Sea']}], result
        remote('export', '1', '--dont-update-metadata', '--to-dir', temp / 'remote-export')
        assert next((temp / 'remote-export').rglob('*.epub')).read_bytes() == epub.read_bytes()
        remote('remove', '1')
        assert json.loads(remote('list', '--for-machine')) == []
    # Exercise import overrides, duplicate handling and OPF interchange through the native commands.
    scratch_library = temp / 'Interchange'
    def edit_db(*args):
        return run('calibredb', *args, '--with-library', scratch_library)
    edit_db('create')
    edit_db('add', '--empty', '--title', 'Catalogue only', '--authors', 'Smith && Co.')
    assert json.loads(edit_db('show_metadata', '1'))['authors'] == ['Smith & Co.']
    edit_db('add', '--empty', '--title', 'Catalogue only', '--authors', 'Smith && Co.')
    assert len(json.loads(edit_db('list', '--for-machine'))) == 1
    edit_db('add', '--empty', '--duplicates', '--title', 'Catalogue only', '--authors', 'Smith && Co.')
    assert len(json.loads(edit_db('list', '--for-machine'))) == 2
    for invalid in ['(', 'title:', 'title:Harbor or', 'title:"unfinished']:
        result = subprocess.run([cli, 'calibredb', 'search', invalid, '--with-library', scratch_library], env=env, capture_output=True)
        assert result.returncode == 1 and not result.stdout and result.stderr, invalid
    run('ebook-meta', epub, '--title', 'Ports after dark', '--to-opf', temp / 'edited.opf')
    edit_db('set_metadata', '2', temp / 'edited.opf')
    assert json.loads(edit_db('show_metadata', '2'))['title'] == 'Ports after dark'
    run('ebook-meta', epub, '--title', 'Temporary title')
    assert 'Ports after dark' in run('ebook-meta', epub, '--from-opf', temp / 'edited.opf')
    edit_db('add_format', '1', epub)
    edit_db('embed_metadata', '1', '--only-formats', 'EPUB')
    record = json.loads(edit_db('show_metadata', '1'))
    attached = next((scratch_library / record['path']).glob('*.epub'))
    assert 'Smith & Co.' in run('ebook-meta', attached) and 'Catalogue only' in run('ebook-meta', attached)
    assert 'Ports after dark' in run('ebook-meta', epub)
    mount = temp / 'Mounted reader'
    mount.mkdir()
    run('ebook-device', '--mount', mount, 'cp', epub, 'dev:/harbor.epub')
    run('ebook-device', '--mount', mount, 'cp', 'dev:/harbor.epub', temp / 'retrieved.epub')
    assert (temp / 'retrieved.epub').read_bytes() == epub.read_bytes()
    if original:
        stock("import sys; from calibre.db.legacy import LibraryDatabase; db=LibraryDatabase(sys.argv[1]); assert not db.new_api.all_book_ids(); db.close()", second)


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('cli', type=Path)
    p.add_argument('--reference', type=Path, help='Optional stock calibre 9.20 calibre-debug executable')
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as scratch:
        verify(args.cli.resolve(), args.reference.resolve() if args.reference else None, Path(scratch))
    print('Passed native library, metadata, multiple formats, OPF interchange, trash/restore, export, mounted reader and OPDS checks.')
