"""Read stock calibre OPF backups, recover a damaged test library, compare with stock again."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile


def verify(cli, stock, temp):
    env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(temp / 'config'),
               CALIBRE_CACHE_DIRECTORY=str(temp / 'cache'), CALIBRE_IGNORE_CUSTOM_PLUGINS='1', CALIBRE_NO_SI_DANGER_DANGER='1')
    for key in ('CALIBRE_OVERRIDE_DATABASE_PATH', 'CALIBRE_DEVELOP_FROM'):
        env.pop(key, None)
    lib = temp / 'Library'

    def run(args, expected=0):
        result = subprocess.run(args, cwd=temp, env=env, capture_output=True, timeout=60)
        assert result.returncode == expected, (args[1:3], result.returncode, result.stdout, result.stderr)
        return result.stdout

    def db(*args, expected=0):
        return run([cli, 'calibredb', *args, '--with-library', lib], expected)

    def reference(code, library=lib):
        return run([stock / 'calibre-debug', '-c', code, '--', library])

    reference("""import sys
from calibre.db.legacy import LibraryDatabase
db=LibraryDatabase(sys.argv[1])
for label,kind,multiple in [('keywords','text',True),('sequence','series',False),('observed','datetime',False),('verified','bool',False)]:
    db.new_api.create_custom_column(label,label.title(),kind,multiple)
db.close()""")
    text = temp / 'input.txt'
    text.write_text('Recovery retains the original bytes.')
    db('add', '--title', 'The Café', '--authors', 'Smith && Co. & Jane Reader', text)
    db('add', '--empty', '--title', 'A Second Book', '--authors', 'Jane Reader')
    db('set_metadata', '1', '--field', 'tags:Voyages, Cartography', '--field', 'languages:eng, fra',
       '--field', 'rating:4.5', '--field', 'series:Coasts', '--field', 'series_index:2.5',
       '--field', 'identifiers:isbn:9780140327243')
    reference("""from datetime import datetime,timezone
import sys
from calibre.db.legacy import LibraryDatabase
from calibre.utils.img import Canvas
db=LibraryDatabase(sys.argv[1]); a=db.new_api
for k,v in [('#keywords',['ports','maps']),('#sequence','Order'),('#sequence_index',4.5),('#observed',datetime(2022,3,4,tzinfo=timezone.utc)),('#verified',True)]:
    a.set_field(k,{1:v})
a.set_cover({1:Canvas(100,150,'#68423b').export()})
a.set_pref('saved_searches',{'coast':'series:Coasts'})
a.backend.prefs.write_serialized(sys.argv[1])
a.dump_metadata(book_ids=(1,2))
db.close()""")
    files = [p for p in lib.rglob('*') if p.is_file() and len(p.relative_to(lib).parts) >= 3 and not p.relative_to(lib).parts[0].startswith('.')]
    assert any(p.name == 'cover.jpg' for p in files)
    def payloads():
        return {p: hashlib.sha256(p.read_bytes()).digest() for p in files}
    def snapshot(library=lib):
        return json.loads(reference("""import json,sys
from calibre.db.legacy import LibraryDatabase
db=LibraryDatabase(sys.argv[1]); a=db.new_api; out=[]
for i in sorted(a.all_book_ids()):
    m=a.get_metadata(i)
    out.append([i,m.uuid,m.title,m.authors,m.tags,m.languages,m.rating,m.series,m.series_index,m.author_sort,
                m.identifiers,str(m.timestamp),list(a.formats(i)),bool(a.cover(i)),m.get('#keywords'),m.get('#sequence'),
                m.get('#sequence_index'),str(m.get('#observed')),m.get('#verified')])
print(json.dumps([out,a.pref('saved_searches')]))
db.close()""", library).splitlines()[-1])
    # Stock OPF export supplies the default language for an unspecified language.
    # Compare recovery to stock recovery from the same actual sidecars.
    oracle = temp / 'Stock recovered'
    shutil.copytree(lib, oracle)
    reference("""import sys
from calibre.db.restore import Restore
r=Restore(sys.argv[1]); r.run()
assert r.tb is None and not r.errors_occurred, (r.tb,r.report)""",oracle)
    original = snapshot()
    before = snapshot(oracle)
    # The native reader retains each original dc:creator as one author, including
    # literal ampersands. It also recovers the explicit saved-search preference.
    assert len(before[0]) == len(original[0]) == 2
    for recovered, initial in zip(before[0], original[0]):
        recovered[3] = initial[3]
    before[1] = original[1]
    clone = temp / 'Cloned library'
    db('clone',clone)
    assert snapshot(clone) == [[], original[1]]
    assert b'keywords' in run([cli,'calibredb','custom_columns','--with-library',clone])
    db('clone',clone,expected=1)
    hashes = payloads()
    def stock_list(*flags):
        # Keep the stock process lock separate from the user's open GUI. The parser,
        # local database context and list implementation all come from stock calibre.
        return run([stock / 'calibre-debug','-c', """import sys,os
import calibre.db.cli.main as cli
from calibre.utils.lock import singleinstance
cli.singleinstance=lambda name, acquire=singleinstance, pid=os.getpid(): acquire('recovery-test-'+str(pid))
raise SystemExit(cli.main(['calibredb','list']+sys.argv[1:]))""",'--',*flags,'--with-library',lib])
    for flags in ((), ('--for-machine',), ('--fields','all','--for-machine'), ('--fields=title,authors,formats,cover,size,isbn,rating,*keywords','--for-machine'),
                  ('--fields', 'id,title,*keywords', '-w', '34','--separator','|'),
                  ('--fields', 'id,template', '--template','{title:uppercase()}','--for-machine')):
        assert (ours := db('list',*flags)) == (theirs := stock_list(*flags)), (flags, ours, theirs)
    live = lib / 'metadata.db'
    with sqlite3.connect(live) as writer:
        writer.execute('BEGIN IMMEDIATE')
        db('restore_database','-r',expected=1)
        writer.rollback()
    live.write_bytes(b'damaged database')
    db('restore_database', expected=1)
    assert live.read_bytes() == b'damaged database'
    db('restore_database', '--really-do-it')
    assert (lib/'metadata_pre_restore.db').read_bytes() == b'damaged database'
    assert (after := snapshot()) == before, (before, after)
    assert payloads() == hashes
    assert db('search','search:coast').strip() == b'1'
    db('saved_searches','add','Favourites','search:coast')
    assert db('search','search:FAVOURITES').strip() == b'1'
    db('saved_searches','add','Favourites','not search:Favourites')
    assert not db('search','search:Favourites',expected=1).strip()
    db('saved_searches','remove','Favourites')
    bad = lib / 'Broken author' / 'Wrong ID (999)'
    bad.mkdir(parents=True)
    shutil.copy2(next(p for p in files if p.name == 'metadata.opf'), bad / 'metadata.opf')
    db('restore_database', '-r', expected=2)
    assert (lib/'metadata_pre_restore_1.db').is_file() and snapshot() == before
    shutil.rmtree(bad.parent)
    for p in files:
        if p.name == 'metadata.opf':
            p.write_bytes(b'broken sidecar')
    previous = live.read_bytes()
    db('restore_database','-r',expected=1)
    assert live.read_bytes() == previous
    print('Stock list comparison and database recovery passed, including damaged files, custom metadata and byte-preserved covers and books.')


if __name__ == '__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('cli',type=Path)
    parser.add_argument('stock_bin_dir',type=Path)
    args=parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        verify(args.cli.resolve(),args.stock_bin_dir.resolve(),Path(folder))
