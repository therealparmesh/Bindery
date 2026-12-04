"""Exercise both Sony catalogues, retries, prior records and main/SD transfers."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from xml.etree import ElementTree as ET


def main():
    bins=Path(os.environ['CALIBRE_BIN_DIR'])
    crate=Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    cfg=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(cfg['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(root/'cfg'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        lib=root/'Library';txt=root/'Book.txt';txt.write_text('Original text on Sony.\n')
        dbsetup="""
import sys,io
from pathlib import Path
from PIL import Image
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
root=Path(sys.argv[1]);db=LibraryDatabase(str(root/'Library'));m=Metadata('Sony Fixture',['Reader Author']);m.tags=['Shelf A'];i=db.new_api.create_book_entry(m);db.new_api.add_format(i,'TXT',str(root/'Book.txt'));cover=io.BytesIO();Image.new('RGB',(200,320),'red').save(cover,'JPEG');db.new_api.set_cover({i:cover.getvalue()});db.close()
"""
        subprocess.run([bins/'calibre-debug','-c',dbsetup,'--',root],env=env,check=True)
        for model in ('PRST1','PRS505'):
            main_store=root/model/'main'; card=root/model/'card'
            for i,volume in enumerate((main_store,card)):
                volume.mkdir(parents=True)
                dev_env=dict(env)
                if i:dev_env.update(FIXTURE_READER_CARD='yes',FIXTURE_SONY_MAIN=str(main_store))
                if model=='PRST1':
                    dbpath=volume/'Sony_Reader/database/books.db';dbpath.parent.mkdir(parents=True)
                    with sqlite3.connect(dbpath) as db:
                        db.executescript("""CREATE TABLE books(_id INTEGER PRIMARY KEY, file_path TEXT UNIQUE,title,author,source_id,added_date,modified_date,file_name,file_size,mime_type,corrupted,prevent_delete,thumbnail);
                        CREATE TABLE collection(_id INTEGER PRIMARY KEY,title,source_id); CREATE TABLE collections(content_id,collection_id,added_order);
                        INSERT INTO books(_id,file_path,title,author) VALUES (2,'Keep.txt','Keep','Existing'); INSERT INTO collection VALUES(3,'Existing shelf',0); INSERT INTO collections VALUES(2,3,1);""")
                else:
                    dbpath=volume/('database/cache/media.xml' if not i else 'Sony Reader/database/cache.xml');dbpath.parent.mkdir(parents=True)
                    body='<text id="2" path="Keep.txt" title="Keep" author="Existing" sourceid="1"/><playlist id="3" title="Existing shelf"><item id="2"/></playlist><unrelated keep="true"/>'
                    dbpath.write_text('<database xmlns="http://www.sony.com/xmlns/product/prs/device/1" nextID="9"><records>'+body+'</records></database>' if not i else '<cache xmlns="http://www.kinoma.com/FskCache/1"></cache>')
                (volume/'Keep.txt').write_text('Existing book.')
                for _ in range(2):
                    [sent]=json.loads(subprocess.check_output([exe,model,volume,lib],env=dev_env))
                    assert txt.read_bytes()==(volume/sent['path']).read_bytes()
                listed=json.loads(subprocess.check_output([exe,model,volume],env=dev_env))
                [received]=[b for b in listed if b['title']=='Sony Fixture']
                assert received['collections']==['Shelf A']
                if model=='PRST1':
                    with sqlite3.connect(dbpath) as db:
                        [bid,count,thumb]=db.execute("SELECT _id,count(*),thumbnail FROM books WHERE title='Sony Fixture'").fetchone()
                        assert count==1 and (not i or bid>=2**32) and (volume/thumb).is_file()
                        assert db.execute('SELECT count(*) FROM collections WHERE content_id=?',(bid,)).fetchone()==(1,)
                        assert db.execute("SELECT title FROM books WHERE _id=2").fetchone()==('Keep',)
                else:
                    if not i:
                        assert ET.parse(dbpath).find('.//{*}unrelated').attrib=={'keep':'true'}
                    assert sent['path'].endswith('_1.txt')
                    (volume/'expected-path').write_text(sent['path'])
        sony_reader="""
from calibre.devices.prs505.sony_cache import XMLCache
from pathlib import Path
import sys
r=Path(sys.argv[1]);main,card=r/'PRS505/main',r/'PRS505/card'
cache=XMLCache({0:str(main/'database/cache/media.xml'),1:str(card/'Sony Reader/database/cache.xml')},{},{0:str(main),1:str(card)},False)
for i,root in enumerate([main,card]):
 groups=cache.build_id_playlist_map(i);assert groups[(root/'expected-path').read_text()]==['Shelf A'],groups
assert cache.build_id_playlist_map(0)['Keep.txt']==['Existing shelf']
"""
        subprocess.run([bins/'calibre-debug','-c',sony_reader,'--',root],env=env,check=True)
        print('Sony SQLite and XML main and card storage passed book, cover, playlist, existing-record and retry checks. Calibre read the native Sony XML playlists on both volumes.')


if __name__=='__main__':
    main()
