"""Compare precise Kobo shelf writes with stock code on three firmware-era schemas."""
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile


def main():
    bins=Path(os.environ['CALIBRE_BIN_DIR']);crate=Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    cfg=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(cfg['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp);config=root/'config';config.mkdir()
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(config),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        for ver in (53,170,222):
            volume=root/str(ver);sd=volume/'sd';sd.mkdir(parents=True);mainvol=volume/'main'; dbdir=mainvol/'.kobo';dbdir.mkdir(parents=True)
            rel='Books/My book.epub';(mainvol/'Books').mkdir();(mainvol/rel).write_bytes(b'sideloaded')
            (sd/'Books').mkdir();(sd/rel).write_bytes(b'different sideloaded')
            main_id='file:///mnt/onboard/'+rel; sd_id='file:///mnt/sd/'+rel
            dbpath=dbdir/'KoboReader.sqlite';integer=ver==222
            f,t=(0,1) if integer else ('false','true')
            with sqlite3.connect(dbpath) as db:
                db.executescript(f"""CREATE TABLE dbversion(version INTEGER); INSERT INTO dbversion VALUES ({ver});
                CREATE TABLE content(ContentId TEXT PRIMARY KEY,BookID TEXT,Title TEXT,Attribution TEXT,MimeType TEXT,IsDownloaded, Accessibility INTEGER);
                CREATE TABLE Shelf(CreationDate TEXT,InternalName TEXT,LastModified TEXT,Name TEXT PRIMARY KEY,_IsDeleted,_IsVisible,_IsSynced{',Id TEXT, Type TEXT' if ver>=64 else ''});
                CREATE TABLE ShelfContent(ShelfName TEXT,ContentId TEXT,DateModified TEXT,_IsDeleted,_IsSynced,PRIMARY KEY(ShelfName,ContentId));
                CREATE TABLE Bookmark(Id,Note);INSERT INTO Bookmark VALUES (1,'Keep');""")
                for content_id in (main_id,sd_id,'purchased-uuid','file:///mnt/onboard/part','file:///mnt/onboard/Bought.epub'):
                    db.execute("INSERT INTO content VALUES (?,?,?,?,?,?,?)",(content_id,'parent' if content_id.endswith('/part') else None,'Title','Author','application/epub+zip',t,1 if content_id.endswith('Bought.epub') or content_id=='purchased-uuid' else -1))
                for name in ('My existing shelf','System shelf','Unrelated shelf','Resurrect'):
                    db.execute("INSERT INTO Shelf(Name,InternalName,_IsDeleted,_IsVisible,_IsSynced) VALUES(?,?,?,?,?)",(name,'Shortlist' if name=='System shelf' else name, f,t,t))
                for (name,id,deleted) in [('Unrelated shelf','purchased-uuid',f),('My existing shelf',main_id,f),('System shelf',main_id,f),('Resurrect',main_id,t)]:
                    db.execute("INSERT INTO ShelfContent VALUES(?,?,?,?,?)",(name,id,'previous',deleted,t))
            oracle=volume/'stock.sqlite';shutil.copy2(dbpath,oracle)
            product=0x5237 if integer else 0x4162
            def op(action,name,path=rel,card=False,ok=True):
                e=dict(env,FIXTURE_USB_PRODUCT=str(product),FIXTURE_SHELF_ACTION=action,FIXTURE_SONY_MAIN=str(mainvol))
                if card:e['FIXTURE_READER_CARD']='1'
                proc=subprocess.run([exe,'KOBOTOUCH',sd if card else mainvol,path,name],env=e,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
                assert (proc.returncode==0)==ok,(proc.stderr,action,name,ver)
                return proc.stdout
            (mainvol/'Bought.epub').write_bytes(b'Purchased')
            op('create','Protected',path='Bought.epub',ok=False)
            op('add','Absent',ok=False);op('add','System shelf',ok=False)
            op('create','New shelf');op('add','New shelf');op('add','Resurrect')
            op('create','Card shelf',card=True)
            oracle_code="""
import apsw,sys
from types import SimpleNamespace
from calibre.devices.kobo.driver import KOBOTOUCH
from calibre.devices.kobo.db import row_factory
db=apsw.Connection(sys.argv[1]);db.set_row_trace(row_factory)
driver=KOBOTOUCH(None);driver.dbversion=int(sys.argv[2]);driver.detected_device=SimpleNamespace(idProduct=int(sys.argv[3]));driver.device_model_id='fixture';driver.debugging_title=''
for name,id in [('New shelf',sys.argv[4]),('New shelf',sys.argv[4]),('Resurrect',sys.argv[4]),('Card shelf',sys.argv[5])]:
 driver.check_for_bookshelf(db,name);driver.set_bookshelf(db,SimpleNamespace(contentID=id,title='Fixture',current_shelves=[]),name)
db.close()
"""
            subprocess.run([bins/'calibre-debug','-c',oracle_code,'--',oracle,str(ver),str(product),main_id,sd_id],check=True,env=env)
            def snapshot(p):
                with sqlite3.connect(p) as db:
                    return [db.execute(q).fetchall() for q in ['SELECT Name,InternalName,_IsDeleted,_IsVisible,_IsSynced'+(',Id,Type' if ver>=64 else '')+' FROM Shelf ORDER BY Name','SELECT ShelfName,ContentId,_IsDeleted,_IsSynced FROM ShelfContent ORDER BY ShelfName,ContentId','SELECT * FROM content ORDER BY ContentId','SELECT * FROM Bookmark']]
            assert snapshot(dbpath)==snapshot(oracle),(ver,snapshot(dbpath),snapshot(oracle))
            (mainvol/'metadata.calibre').write_text(json.dumps([{'lpath':rel,'title':'My book','tags':['My existing shelf','No implicit create'],'series':'New shelf'}]))
            (config/'device_drivers_KOBOTOUCH.py.json').write_text(json.dumps({'collections_columns':'tags, series','create_collections':False}))
            op('configured','');assert snapshot(dbpath)==snapshot(oracle)
            op('remove','New shelf')
            with sqlite3.connect(dbpath) as db:
                assert db.execute("SELECT count(*) FROM ShelfContent WHERE ContentId=? AND ShelfName='New shelf'",(main_id,)).fetchone()==(0,)
                assert db.execute("SELECT count(*) FROM Shelf WHERE Name='New shelf'").fetchone()==(1,)
                assert db.execute("SELECT count(*) FROM ShelfContent WHERE ContentId='purchased-uuid'").fetchone()==(1,)
                db.execute('UPDATE dbversion SET version=999')
            raw=dbpath.read_bytes()
            op('create','Newer schema',ok=False);op('create','Protected',path='.kobo/kepub/purchased-uuid',ok=False)
            assert raw==dbpath.read_bytes()
        print('Kobo versions 53, 170 and 222 matched stock shelf rows and membership flags on main and card. Protected store books, unrelated shelves, shelf definitions, bookmarks and unsupported firmware remained intact.')


if __name__=='__main__':
    main()
