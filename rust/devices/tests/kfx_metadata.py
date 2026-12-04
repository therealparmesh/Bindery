"""Compare the mounted Kindle driver and clear-container metadata extraction on public synthetic files."""
import base64
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import shlex
import sqlite3
import struct
import subprocess
import sys
import tempfile
from xml.etree import ElementTree as ET

CASES=('rich','author-copy','legacy','mixed','bad-first-image','no-metadata','first-date','last-date','bad-date',
       'clear-reader','companion','missing-companion','malformed-companion','malformed-clear','wireless-unknown')
MARKER=bytes.fromhex('e00100ea')
WRAPPED=b'\xeaDRMION\xee'+b'public synthetic marker'
COVER=base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC')
ROOT=Path(__file__).resolve().parents[2]
def num(n):
    buf=bytes([128|(n&127)])
    while n>>7:
        n >>= 7
        buf=bytes([n&127])+buf
    return buf
def val(t,data):return bytes([16*t+min(len(data),14)])+(num(len(data)) if len(data)>=14 else b'')+data
def obj(fields):return val(13,b''.join(num(k)+v for k,v in fields))
def seq(values):return val(11,b''.join(values))
def st(s):return val(8,s.encode())
def pairs(entries):return MARKER+obj([(491,seq([obj([(258,seq([obj([(492,st(k)),(307,st(v))]) for k,v in entries]))])]))])
def container(records):
    header=22+24*len(records)
    directory=b''
    payload=b''
    for i,(kind,data) in enumerate(records,1):
        entity=struct.pack('<4sHI',b'ENTY',1,10)+data
        directory+=struct.pack('<IIQQ',i,kind,len(payload),len(entity))
        payload+=entity
    return struct.pack('<4sHI8x',b'CONT',1,header)+directory+MARKER+payload

def fixture(root,name):
    documents=root/'reader/documents';documents.mkdir(parents=True)
    named='Winter notes-asin_B00TEST123-type_EBOK-v_19.kfx' if name in ('missing-companion','wireless-unknown') else 'Title - Named Author.kfx'
    book=documents/named
    rich=[('title','Public edition'),('author','Doe, Jane'),('author','Reader, Lois'),('author','Doe, Jane'),('publisher','Some Publisher'),
          ('languages','en-US'),('languages','French'),('languages','not-a-language'),('ASIN','B00TEST123'),('content_id','content-321'),('cde_content_type','EBOK'),('issue_date','2020-04-17')]
    old=(258,MARKER+obj([(153,st('Legacy title')),(222,st('Old, Author')),(10,st('es')),(232,st('Original house')),(154,st('Ignored description'))]))
    if name=='legacy':data=container([old])
    elif name=='mixed':data=container([old,(490,pairs([('title','New title'),('content_id','content-fallback'),('publisher','Unknown')]))])
    elif name=='no-metadata' or name=='wireless-unknown':data=container([])
    elif name.endswith('-date'):data=container([(490,pairs([('issue_date',{'first-date':'2020-02-01','last-date':'2020-02-29','bad-date':'no valid date'}[name])]))])
    else:data=container([(490,pairs(rich)),(417,b'invalid image' if name=='bad-first-image' else COVER),(417,COVER)])
    book.write_bytes(data)
    if name in ('companion','missing-companion','malformed-companion'):
        book.write_bytes(WRAPPED)
        if name!='missing-companion':
            companion=book.with_suffix('.sdr')/'assets/metadata.kfx';companion.parent.mkdir(parents=True);companion.write_bytes(data if name=='companion' else b'truncated')
    if name=='malformed-clear':book.write_bytes(b'CONT invalid')
    return book

def original(name,book):
    from calibre.ebooks.metadata.kfx import read_metadata_kfx
    from calibre.devices.kindle.driver import KINDLE2
    if name in CASES[9:]:
        with contextlib.redirect_stderr(io.StringIO()):m=KINDLE2.metadata_from_path(str(book))
        return [m.title,m.authors]
    with book.open('rb') as f:m=read_metadata_kfx(f)
    cover=m.cover_data[1] if m.cover_data else None
    return dict(title=m.title, authors=m.authors,author_sort=m.author_sort or '',languages=m.languages or [],published=m.pubdate.isoformat() if m.pubdate else '',publisher=m.publisher or '',asin=m.get_identifiers().get('mobi-asin',''),cover=hashlib.sha256(cover).hexdigest() if cover else '')

def native(name,book,root):
    if name in CASES[9:]:
        out=json.loads(subprocess.check_output([(os.environ.get('MOUNTED_FIXTURE') or os.environ['SONY_FIXTURE']),'KINDLE2',root/'reader']))
        assert len(out)==1 and out[0]['path']=='documents/'+book.name, out
        return [out[0]['title'],out[0]['authors']]
    opf=root/'book.opf';exe=os.environ.get('CALIBRE_RUNE_CLI',str(ROOT/'app/target/debug/calibre-cli'))
    subprocess.run([exe,'ebook-meta',book,'--to-opf',opf],check=True,stdout=subprocess.DEVNULL)
    xml=ET.parse(opf);dc='{http://purl.org/dc/elements/1.1/}';op='{http://www.idpf.org/2007/opf}'
    authors=xml.findall('.//'+dc+'creator')
    asin=next((e.text for e in xml.findall('.//'+dc+'identifier') if e.get(op+'scheme','').lower()=='mobi-asin'),'')
    cover=root/'cover'
    p=subprocess.run([exe,'ebook-meta',book,'--get-cover',cover],capture_output=True)
    assert p.returncode==0 or b'no embedded cover' in p.stderr
    return dict(title=xml.findtext('.//'+dc+'title'),authors=[e.text for e in authors],author_sort=authors[0].get(op+'file-as',''),
        languages=[e.text for e in xml.findall('.//'+dc+'language') if e.text!='und'],published=xml.findtext('.//'+dc+'date') or '',publisher=xml.findtext('.//'+dc+'publisher') or '',asin=asin,cover=hashlib.sha256(cover.read_bytes()).hexdigest() if cover.exists() else '')

def invoke(which,name):
    with tempfile.TemporaryDirectory() as tmp:
        r=Path(tmp);book=fixture(r,name);config=r/'config';config.mkdir()
        (config/'tweaks.json').write_text(json.dumps({'author_sort_copy_method':'copy' if name=='author-copy' else 'comma'}))
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(config),CALIBRE_CACHE_DIRECTORY=str(r/'cache'),TZ='UTC')
        env.pop('CALIBRE_DEVELOP_FROM',None)
        runner=[Path(env['CALIBRE_BIN_DIR'])/('calibre-debug.exe' if os.name=='nt' else 'calibre-debug'),'-e',Path(__file__).resolve(),'--'] if which=='original' else [sys.executable,Path(__file__).resolve()]
        output=subprocess.check_output([*runner,'execute',which,name,book,r],text=True,env=env)
        print(json.dumps(json.loads(output.splitlines()[-1]),sort_keys=True))

def check_library_add():
    # Stock's generic library importer uses filename metadata for KFX, while the
    # Kindle driver inspects public sidecars. Rune also reads a selected clear CONT.
    for case in ('rich', 'companion'):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            book = fixture(root, case)
            payload = book.read_bytes()
            library = root/'library'
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root/'prefs'), CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
            env.pop('CALIBRE_DEVELOP_FROM', None)
            cli = env.get('CALIBRE_RUNE_CLI', str(ROOT/'app/target/debug/calibre-cli'))
            for which in ('original', 'native'):
                lib = library/which
                lib.mkdir(parents=True)
                if which == 'original':
                    # Keep the disposable library's process lock independent from a running GUI.
                    cmd = [Path(env['CALIBRE_BIN_DIR'])/'calibre-debug', '-c', """
import sys, os
import calibre.db.cli.main as cli
from calibre.utils.lock import singleinstance
cli.singleinstance = lambda name, acquire=singleinstance, pid=os.getpid(): acquire('kfx-import-test-'+str(pid))
raise SystemExit(cli.main(['calibredb']+sys.argv[1:]))
""", '--']
                else:
                    cmd = [cli, 'calibredb']
                    subprocess.run([*cmd, 'create', '--with-library', lib], env=env, check=True, stdout=subprocess.DEVNULL)
                subprocess.run([*cmd, 'add', '--with-library', lib, book], env=env, check=True, stdout=subprocess.DEVNULL)
                with sqlite3.connect(lib/'metadata.db') as db:
                    title, author_sort, cover, folder, pubdate = db.execute('SELECT title,author_sort,has_cover,path,pubdate FROM books').fetchone()
                    authors = sorted(r[0] for r in db.execute('SELECT name FROM authors WHERE id IN (SELECT author FROM books_authors_link)'))
                    languages = sorted(r[0] for r in db.execute('SELECT lang_code FROM languages WHERE id IN (SELECT lang_code FROM books_languages_link)'))
                    name, fmt = db.execute('SELECT name, format FROM data').fetchone()
                    ids = dict(db.execute('SELECT type,val FROM identifiers'))
                assert (lib/folder/(name+'.'+fmt.lower())).read_bytes() == payload
                if case == 'rich' and which == 'native':
                    assert authors == ['Jane Doe', 'Lois Reader'] and languages == ['eng', 'fra', 'not'], (authors, languages)
                    assert pubdate.startswith('2020-04-17'), pubdate
                    assert (title, author_sort, cover, ids) == ('Public edition', 'Doe, Jane', 1, {'mobi-asin':'B00TEST123'})
                else:
                    assert (title, author_sort, cover, ids) == ('Title', 'Author, Named', 0, {}), (title, author_sort, cover, ids)
    print('Stock and native library Add verified on clear and wrapped KFX; all four copies retain the selected bytes.')

if __name__=='__main__':
    if sys.argv[1]=='add':check_library_add()
    elif sys.argv[1]=='execute':
        which,name,book,root=sys.argv[2:]
        with contextlib.redirect_stdout(io.StringIO()):result=original(name,Path(book)) if which=='original' else native(name,Path(book),Path(root))
        print(json.dumps(result))
    elif sys.argv[1]=='invoke':invoke(*sys.argv[2:])
    elif sys.argv[1]=='replay':
        tool=os.environ.get('RUST_ANYTHING','rust-anything')
        with tempfile.TemporaryDirectory() as t:
            wd=Path(t);cases=wd/'inputs.jsonl'
            cases.write_text(''.join(json.dumps({'name':n,'args':[n]})+'\n' for n in CASES))
            args=[sys.executable,str(Path(__file__).resolve()),'invoke']
            subprocess.run([tool,'app','record',wd,'--name','kindle-public-metadata','--inputs',cases,'--no-traps','--',*args,'original'],check=True)
            sys.exit(subprocess.call([tool,'app','replay',wd,'--build',shlex.join([*args,'native'])]))
