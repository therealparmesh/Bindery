"""Compare calibre 9.20 and Rune local and HTTP Save to disk on the same catalogue."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from contextlib import contextmanager
import urllib.request
from xml.etree import ElementTree as ET
from zipfile import ZipFile

from kepub_library import edition, stock_cli
from standalone import sharing

SETUP = """
import sys
from io import BytesIO
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
from calibre.utils.img import Canvas
from calibre.utils.date import parse_date
db=LibraryDatabase(sys.argv[1]); a=db.new_api
a.create_custom_column('shelf','Shelf','text',False)
db.close(); db=LibraryDatabase(sys.argv[1]); a=db.new_api
m=Metadata('The Café: Ledger',['Ana García','Paper & Ink'])
m.languages=['eng','fra'];m.publisher='North/West';m.rating=8;m.series='The Archives';m.series_index=2.5
m.tags=['Tide','Books'];m.identifiers={'isbn':'9780156030304'};m.pubdate=parse_date('2001-03-17T12:00:00Z')
i=a.create_book_entry(m);a.set_field('#shelf',{i:'Shelf One'})
a.add_format(i,'TXT',BytesIO(b'Catalogue text.'),run_hooks=False)
with open(sys.argv[2],'rb') as f: a.add_format(i,'EPUB',f,run_hooks=False)
a.set_cover({i:Canvas(28,42,'#456789').export()});a.add_extra_files(i,{'data/personal.bin':BytesIO(b'extra data')})
j=a.create_book_entry(Metadata('Untitled Books',['A Writer']));a.add_format(j,'TXT',BytesIO(b'Other book.'),run_hooks=False)
a.dump_metadata(book_ids=(i,j));db.close()
"""
PLANS = [
    ('default', ['1']),
    ('multiple', ['--all','--formats','TXT']),
    ('selection', ['1-3','--formats','pdf, TXT','--dont-update-metadata']),
    ('companion-only', ['1','--formats','missing']),
    ('source', ['1','--formats',' ePub, txt ','--dont-update-metadata']),
    ('single-unicode', ['1','--template','Folder/{title} - {author}','--single-dir','--dont-asciiize','--dont-save-cover','--dont-save-extra-files']),
    ('normalized', ['1','--to-lowercase','--replace-whitespace','--template','{publisher}/{series}/{series_index:0>4s}/{id:04d}-{isbn}']),
    ('fields', ['1','--template','{#shelf}/{tags}/{pubdate}/{rating} - {languages} - {id}','--timefmt','%Y-%m-%d_%H%M','--dont-write-opf']),
    ('keeps-even-when-empty', ['2','--template','{series}/{series_index:|Book |}/{title}','--dont-write-opf','--dont-save-cover']),
]

def digest(b):
    return hashlib.sha256(b).hexdigest()

def contents(folder):
    result={}
    for p in folder.rglob('*'):
        if p.is_dir():
            continue
        if p.suffix == '.opf':
            xml=ET.parse(p)
            def nodes(name): return [x.text for x in xml.findall('.//{*}'+name)]
            extras=[x for x in xml.findall('.//{*}meta') if x.get('name')=='calibre:user_metadata:#shelf']
            covers=[x.attrib['href'] for x in xml.findall('.//{*}reference') if x.get('type')=='cover']
            result[p.relative_to(folder).as_posix()] = ('opf',nodes('title'),nodes('creator'),sorted(nodes('subject')),nodes('publisher'),[json.loads(x.attrib['content']).get('#value#') for x in extras],covers)
        elif p.suffix == '.epub':
            with ZipFile(p) as z:
                meta=ET.fromstring(z.read('book.opf'))
                result[p.relative_to(folder).as_posix()]=('epub', [x.text for x in meta.findall('.//{*}title')], [x.text for x in meta.findall('.//{*}creator')], digest(z.read('text.xhtml')))
        else:
            result[p.relative_to(folder).as_posix()]=digest(p.read_bytes())
    return result

@contextmanager
def stock_server(reference,lib,env):
    with socket.socket() as sock:
        sock.bind(('127.0.0.1',0)); port=sock.getsockname()[1]
    cmd = [reference/'calibre-server','--listen-on','127.0.0.1','--port',str(port),str(lib)]
    with tempfile.TemporaryFile() as log:
        proc=subprocess.Popen(cmd,env=dict(env, CALIBRE_NO_SI_DANGER_DANGER="disposable-export-test-library"),stdout=log,stderr=log)
        try:
            url=f'http://127.0.0.1:{port}'
            for _ in range(150):
                try:
                    with urllib.request.urlopen(url+'/ajax/library-info',timeout=2):break
                except OSError:
                    if proc.poll() is not None:
                        log.seek(0);raise RuntimeError(log.read().decode())
                    time.sleep(.15)
            yield url
        finally:
            proc.terminate();proc.wait(timeout=20)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--cli',required=True,type=Path);parser.add_argument('--reference',required=True,type=Path)
    parser.add_argument("--desktop",type=Path)
    args=parser.parse_args()
    cli=args.cli.resolve(); ref=args.reference.resolve(); debug=ref/'calibre-debug'
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp);lib=root/'Library'
        env=dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root/'cfg'), CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        epub=edition(root/'source.epub','Keep publisher text.')
        def run(cmd,check=True):
            out=subprocess.run(list(map(str,cmd)),cwd=root,env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=90)
            if check and out.returncode: raise AssertionError((cmd,out.stderr.decode(),out.stdout.decode()))
            return out
        run([debug,'-c',SETUP,'--',lib,epub])
        originals={p: digest(p.read_bytes()) for p in lib.rglob('*') if p.suffix in ('.txt','.epub','.jpg','.bin')}
        baseline={}
        def compare(label,command,location):
            for name,opts in PLANS:
                output=root/label/name
                run([*command,'export','--with-library',location,'--to-dir',output,*opts])
                got=contents(output)
                if label=='stock-local': baseline[name]=got
                else: assert got==baseline[name],(label,name,got,baseline[name])
                if name=='source':
                    assert next(output.rglob('*.epub')).read_bytes()==epub.read_bytes()
                if name=='default':
                    assert next(output.rglob('*.epub')).read_bytes()!=epub.read_bytes()
                    assert any(v[0]=='epub' and v[1]==['The Café: Ledger'] for v in got.values())
                print(f'{label} {name}: {len(got)} files',flush=True)
            assert run([*command,'export','--with-library',location],False).returncode != 0
        stock=stock_cli(ref); native=[cli,'calibredb']
        compare('stock-local',stock,lib)
        compare('native-local',native,lib)
        with stock_server(ref,lib,env) as url: compare('native-on-stock',native,url)
        with sharing(cli,lib,env) as url:
            compare('native-on-native',native,url)
            compare('stock-on-native',stock,url)
        if args.desktop:
            target=root/'gui-export';target.mkdir()
            events=root/'events.json'
            events.write_text(json.dumps([{'t':.6,'type':'click','key':'save-to-disk'},{'t':.9,'type':'file-dialog','path':str(target)}]))
            run([args.desktop,'--library',lib,'--size','1100x1250','--script',events,'--tree',root/'gui-tree.json','--at','4','--realtime','--fps','10'])
            stock_gui=root/'stock-gui-defaults'
            run([*stock, 'export','1','--with-library',lib,'--to-dir',stock_gui,'--dont-asciiize'])
            assert contents(target)==contents(stock_gui),(contents(target),contents(stock_gui))
            print("Rune Save to disk exported every format, metadata, cover and attachment.",flush=True)
        assert all(digest(p.read_bytes())==h for p,h in originals.items())
        print(f'{len(PLANS)} export cases on five local and HTTP combinations passed.')
if __name__=='__main__': main()
