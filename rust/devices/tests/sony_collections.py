"""Compare Sony SQL/XML collection writes against the original drivers on real scratch volumes."""
import contextlib
import io
import json
import os
from pathlib import Path
import shlex
import sqlite3
import subprocess
import sys
import tempfile
from xml.etree import ElementTree as ET

MODELS=('PRST1','PRS505')
MODES=('manual','on_send','on_connect')
CASES=[f'{m}.{s}.{mgt}' for m in MODELS for s in ('main','card') for mgt in MODES]
FIELDS='series, tags, #shelf, aba:By author, abt:By title'
XML_NS='http://www.kinoma.com/FskCache/1'
RECORD_NS='http://www.sony.com/xmlns/product/prs/device/1'
INITIAL=[('Zulu 10','Beta Author','Voyage',2),('The Éclair','Alpha Reader','Voyage',1),('Zulu 2','Beta Author','Voyage',3)]
GROUPS={'Red','Blue','Voyage','By author','By title','Handpicked','Shared','Shared (Genre)','Hidden','[hidden]'}

def run_case(which, name):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.devices.usbms.books import Book,CollectionsBookList
    from calibre.devices.prs505.sony_cache import XMLCache
    from calibre.devices.prst1.driver import PRST1
    from calibre.utils.config import device_prefs
    from calibre.utils.config_base import tweaks
    model,slot,mode=name.split('.')
    card=slot=='card'
    with tempfile.TemporaryDirectory() as t:
        root=Path(t); main=root/'main'; volume=root/slot;volume.mkdir();main.mkdir(exist_ok=True)
        lib=root/'library';lib.mkdir()
        config=Path(os.environ['CALIBRE_CONFIG_DIRECTORY']);config.mkdir(exist_ok=True)
        opts=[FIELDS,False,False,True,False]
        (config/f'device_drivers_{model}.py.json').write_text(json.dumps({'extra_customization':opts,'save_template':'Book_{id}','use_subdirs':False}))
        (config/'global.py.json').write_text(json.dumps({'manage_device_metadata':mode,'numeric_collation':True}))
        (config/'tweaks.json').write_text(json.dumps({'sony_collection_sorting_rules':[['#shelf','author_sort']]}))
        device_prefs.set_overrides(manage_device_metadata=mode)
        tweaks['sony_collection_sorting_rules']=[['#shelf','author_sort']]
        text=root/'edition.txt';text.write_bytes(b'Original Sony fixture.')
        db=LibraryDatabase(str(lib));db.new_api.create_custom_column('shelf','Genre','text',False);db.close()
        db=LibraryDatabase(str(lib))
        for title,author,series,idx in INITIAL:
            m=Metadata(title,[author]);m.series=series;m.series_index=idx;m.tags=['Red','[hidden]']
            bid=db.new_api.create_book_entry(m);db.new_api.add_format(bid,'TXT',str(text),run_hooks=False);db.new_api.set_field('#shelf',{bid:'Shared'})
        db.close()
        first=2**32+1 if card else 1
        master=main/'database/cache/media.xml';master.parent.mkdir(parents=True);master.write_text(f'<database xmlns="{RECORD_NS}" nextID="30"><records/></database>')
        if model=='PRST1':
            index=volume/'Sony_Reader/database/books.db';index.parent.mkdir(parents=True)
            with sqlite3.connect(index) as c:
                c.executescript('CREATE TABLE books(_id INTEGER PRIMARY KEY AUTOINCREMENT,file_path TEXT UNIQUE,title,author,source_id,added_date,modified_date,file_name,file_size,mime_type,corrupted,prevent_delete,thumbnail);CREATE TABLE collection(_id INTEGER PRIMARY KEY AUTOINCREMENT,title,source_id);CREATE TABLE collections(_id INTEGER PRIMARY KEY AUTOINCREMENT,content_id,collection_id,added_order);CREATE TABLE annotations(content_id,bookmark);')
                for table in ['books','collection','collections']:
                    c.execute('INSERT INTO sqlite_sequence(name,seq) VALUES (?,?)',(table,first-1))
        else:
            index=volume/'Sony Reader/database/cache.xml' if card else master
            if card:
                index.parent.mkdir(parents=True);index.write_text(f'<cache xmlns="{XML_NS}"/>')
        env=dict(os.environ,FIXTURE_SONY_MAIN=str(main),FIXTURE_SONY_LIBRARY=str(lib))
        if card:env['FIXTURE_READER_CARD']='1'
        paths={}; metadata={}
        def snapshot():
            if model=='PRST1':
                with sqlite3.connect(index) as c:
                    books={path:(title,author) for path,title,author in c.execute('SELECT file_path,title,author FROM books')}
                    rows=list(c.execute('SELECT c.title,b.file_path FROM collection c JOIN collections x ON x.collection_id=c._id JOIN books b ON b._id=x.content_id ORDER BY c.title,x.added_order'))
            else:
                tree=ET.parse(index)
                records=tree.getroot() if card else tree.find('.//{*}records')
                ids={b.attrib['id']:b.attrib['path'] for b in records.findall('{*}text')}
                books={b.attrib['path']:(b.get('title'),b.get('author')) for b in records.findall('{*}text')}
                rows=[(g.get('title'),ids[i.get('id')]) for g in records.findall('{*}playlist') for i in g.findall('{*}item') if i.get('id') in ids and not i.tag.startswith('{urn:reader-extension}')]
            groups={}
            by_path={p:n for n,p in paths.items()}
            for title,path in rows:
                if path in by_path and title in GROUPS:groups.setdefault(title,[]).append(by_path[path])
            return {'groups':groups,'books':{str(n):books[p] for n,p in paths.items()}}
        def run(step, changed=None):
            db=LibraryDatabase(str(lib))
            if which=='native':
                args=[(os.environ.get('MOUNTED_FIXTURE') or os.environ['SONY_FIXTURE']),model,volume]
                if changed:args.append(lib)
                db.close()
                resp=json.loads(subprocess.check_output(args,env=dict(env,FIXTURE_BOOK_ID=str(changed or 1))))
                if changed:paths[changed]=resp[0]['path']
                return
            if changed and changed not in paths:
                paths[changed]=f'Book_{changed}.txt';(volume/paths[changed]).write_bytes(text.read_bytes())
            prev=snapshot()['groups'] if len(metadata)==len(paths) else {}
            # The newly inserted file has no firmware record yet. Other books
            # retain reader-reported collections on on_send/manual reconnect.
            if changed and changed not in metadata:
                del paths[changed]
                prev=snapshot()['groups'] if paths else {}
                paths[changed]=f'Book_{changed}.txt'
            books=CollectionsBookList(None,str(volume),None)
            for n,path in paths.items():
                if n==changed or mode=='on_connect' or n not in metadata:metadata[n]=db.new_api.get_metadata(n)
                b=Book(str(volume),path,size=(volume/path).stat().st_size,other=metadata[n]);b._new_book=n==changed;b.device_collections=[k for k,v in prev.items() if n in v]
                books.append(b)
            db.close()
            if model=='PRST1':
                driver=PRST1(None);driver.device_offset=None
                with sqlite3.connect(index) as c:
                    opts_type=type('Opts',(),{'extra_customization':opts,'use_author_sort':False})
                    driver.settings=lambda:opts_type
                    driver.update_device_books(c,books,int(card),None,str(index))
                    driver.update_device_collections(c,books,books.get_collections([v.strip() for v in FIELDS.split(',')]),int(card),str(index))
            else:
                mapping={0:str(master)};prefixes={0:str(main)}
                if card:mapping[1]=str(index);prefixes[1]=str(volume)
                cache=XMLCache(mapping,{},prefixes,False)
                cache.update({int(card):books},[v.strip() for v in FIELDS.split(',')],None);cache.write()
        for n in (1,2,3):run('send',n)
        first_state=snapshot()
        # A reader-assigned shelf and reading position must survive native index refresh.
        if model=='PRST1':
            with sqlite3.connect(index) as c:
                bid=c.execute('SELECT _id FROM books WHERE file_path=?',(paths[1],)).fetchone()[0]
                if which == 'native':
                    c.execute('INSERT INTO books(file_path,title) VALUES(NULL,?)', ('Firmware placeholder',))
                c.execute('INSERT INTO annotations VALUES(?,?)',(bid,'position 72'))
                gid=c.execute('INSERT INTO collection(title,source_id) VALUES(?,?)',('Personal shelf',int(card))).lastrowid
                c.execute('INSERT INTO collections(collection_id,content_id,added_order) VALUES(?,?,0)',(gid,bid))
        else:
            tree=ET.parse(index);r=tree.getroot() if card else tree.find('.//{*}records');b=next(e for e in r.findall('{*}text') if e.get('path')==paths[1]);b.set('page','72')
            nspace=r.tag.rsplit('}',1)[0]+'}';p=ET.SubElement(r,nspace+'playlist',{'title':'Personal shelf','id':'999','sourceid':str(int(card))});ET.SubElement(p,nspace+'item',{'id':b.get('id')});ET.SubElement(r,nspace+'firmware',{'retain':'yes'})
            if which == 'native':
                g=next(e for e in r.findall('{*}playlist') if e.get('title')=='Red')
                ET.SubElement(g,'{urn:reader-extension}item',{'id':b.get('id'),'private':'keep'})
            tree.write(index,encoding='utf-8')
        db=LibraryDatabase(str(lib));a=db.new_api;a.set_field('tags',{1:['Blue']});a.set_field('series_index',{1:0.5});a.set_field('title',{1:'A revised title'});db.close()
        run('reconnect');second=snapshot()
        run('resend',1);third=snapshot()
        run('reconnect');assert snapshot()==third
        if which=='native':
            if model=='PRST1':
                with sqlite3.connect(index) as c:
                    assert c.execute('SELECT count(*) FROM collections x JOIN collection g ON x.collection_id=g._id WHERE g.title="Personal shelf"').fetchone()==(1,)
                    assert c.execute('SELECT title FROM books WHERE file_path IS NULL').fetchall()==[('Firmware placeholder',)]
                    assert c.execute('SELECT bookmark FROM annotations').fetchone()==('position 72',)
            else:
                tree=ET.parse(index);assert tree.find('.//{*}firmware').get('retain')=='yes'
                assert tree.find('.//{*}playlist[@title="Personal shelf"]/{*}item') is not None
                assert tree.find('.//{*}playlist[@title="Red"]/{urn:reader-extension}item').get('private')=='keep'
                assert next(b for b in tree.findall('.//{*}text') if b.get('path')==paths[1]).get('page')=='72'
        return [first_state,second,third]

def invoke(mode,name):
    with tempfile.TemporaryDirectory() as cfg:
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=cfg,CALIBRE_CACHE_DIRECTORY=cfg,LANG='en_US.UTF-8')
        env.pop('CALIBRE_DEVELOP_FROM',None)
        (Path(cfg)/'global.py.json').write_text(json.dumps({'manage_device_metadata':name.split('.')[-1],'numeric_collation':True}))
        debug=Path(env['CALIBRE_BIN_DIR'])/('calibre-debug.exe' if os.name=='nt' else 'calibre-debug')
        cmd=[debug,'-e',Path(__file__).resolve(),'--','execute',mode,name]
        output=subprocess.check_output(cmd,env=env,text=True)
        print(json.dumps(json.loads(output.splitlines()[-1]),sort_keys=True))

if __name__=='__main__':
    if sys.argv[1:2]==['execute']:
        with contextlib.redirect_stdout(io.StringIO()):result=run_case(*sys.argv[2:])
        print(json.dumps(result))
    elif sys.argv[1:2]==['invoke']:invoke(*sys.argv[2:])
    else:
        tool=os.environ.get('RUST_ANYTHING','rust-anything')
        with tempfile.TemporaryDirectory() as scratch:
            wd=Path(scratch);cases=wd/'inputs.jsonl';cases.write_text(''.join(json.dumps({'name':n,'args':[n]})+'\n' for n in CASES))
            args=[sys.executable,str(Path(__file__).resolve()),'invoke']
            subprocess.run([tool,'app','record',wd,'--name','sony-collections','--inputs',cases,'--no-traps','--',*args,'original'],check=True)
            p=subprocess.run([tool,'app','replay',wd,'--build',shlex.join([*args,'native'])])
            if p.returncode:print((wd/'replay-report.md').read_text() if (wd/'replay-report.md').exists() else 'Comparison failed')
            sys.exit(p.returncode)
