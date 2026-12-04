"""Compare sideloaded main/card Kobo database removals to the actual 9.20 drivers."""
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile


def main():
    crate=Path(__file__).resolve().parents[1]
    original=Path(os.environ['CALIBRE_BIN_DIR'])/'calibre-debug'
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    build=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(build['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    with tempfile.TemporaryDirectory() as scratch:
        root=Path(scratch);env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(root/'cfg'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        for model,version in [('KOBO',53),('KOBO',170),('KOBOTOUCH',53),('KOBOTOUCH',222)]:
            store=root/f'{model}-{version}'
            main=store/'main';sd=store/'card';sd.mkdir(parents=True)
            control=main/'.kobo';control.mkdir(parents=True);dbpath=control/'KoboReader.sqlite'
            tables=dict(volume_shortcovers='volumeid',content_keys='volumeid',Bookmark='VolumeID',ShelfContent='ContentID',content_settings='ContentID',ratings='ContentID',Activity='Id')
            ids=['file:///mnt/onboard/Target.epub','file:///mnt/sd/Target.epub','file:///mnt/onboard/Purchased.epub','purchased-other']
            with sqlite3.connect(dbpath) as db:
                db.executescript(f'CREATE TABLE dbversion(version INTEGER); INSERT INTO dbversion VALUES({version}); CREATE TABLE content(ContentID TEXT,BookID TEXT,ContentType INTEGER,Title TEXT,Attribution TEXT,MimeType TEXT,Accessibility INTEGER,IsDownloaded,ImageID TEXT,ReadStatus,FirstTimeReading,___PercentRead,___ExpirationStatus);')
                for table,col in tables.items():
                    db.execute(f'CREATE TABLE {table}({col} TEXT,Note TEXT'+(',ShelfName TEXT,_IsDeleted' if table=='ShelfContent' else '')+')')
                for i,cid in enumerate(ids):
                    values=[cid,None,6 if model=='KOBOTOUCH' else 16,'Target','Author','application/epub+zip',-1 if i<2 else 1,'true',f'cover-{i}',2,'false',75,None]
                    db.execute('INSERT INTO content VALUES('+','.join('?'*len(values))+')',values)
                    values[:2]=[cid+'#chapter',cid]
                    db.execute('INSERT INTO content VALUES('+','.join('?'*len(values))+')',values)
                    for table,col in tables.items():db.execute(f'INSERT INTO {table}({col},Note) VALUES(?,?)',(cid,f'data {i}'))
            for v in [main,sd]:(v/'Target.epub').write_bytes(b'target')
            (main/'Purchased.epub').write_bytes(b'keep')
            covers=control/'images';covers.mkdir()
            for i in range(4):(covers/f'cover-{i} - N3_FULL.parsed').write_bytes(b'cover')
            oracle=store/'oracle.db';shutil.copy2(dbpath,oracle)
            def native(vol,p,ok):
                e=dict(env,FIXTURE_REMOVE_BOOK=p,FIXTURE_SONY_MAIN=str(main))
                if vol==sd:e['FIXTURE_READER_CARD']='1'
                proc=subprocess.run([exe,model,vol],env=e,capture_output=True,text=True)
                assert (proc.returncode==0)==ok,(model,version,p,proc.stderr)
            native(main,'Purchased.epub',False)
            assert (main/'Purchased.epub').read_bytes()==b'keep'
            with sqlite3.connect(dbpath) as db:
                db.execute("INSERT INTO content(ContentID,BookID,Accessibility,IsDownloaded) VALUES (?,NULL,1,'true')",[ids[0]])
            native(main,'Target.epub',False)
            assert (main/'Target.epub').read_bytes()==b'target'
            with sqlite3.connect(dbpath) as db:
                db.execute("DELETE FROM content WHERE ContentID=? AND Accessibility=1",[ids[0]])
            with sqlite3.connect(dbpath) as db:db.execute('UPDATE dbversion SET version=999')
            native(main,'Target.epub',False)
            assert (main/'Target.epub').read_bytes()==b'target'
            with sqlite3.connect(dbpath) as db:db.execute('UPDATE dbversion SET version=?',(version,))
            script="""
from calibre.devices.kobo.driver import KOBO,KOBOTOUCH
import sqlite3,sys
m,v,p=sys.argv[1:4]
dev=(KOBO if m=='KOBO' else KOBOTOUCH)(None);dev.dbversion=int(v)
dev.database_transaction=lambda p=p,connect=sqlite3.connect:connect(p)
for cid in sys.argv[4:]:dev.delete_via_sql(cid,16 if m=='KOBO' else 6)
"""
            subprocess.run([original,'-c',script,'--',model,str(version),oracle,*ids[:2]],env=env,check=True)
            native(main,'Target.epub',True);native(sd,'Target.epub',True)
            with sqlite3.connect(dbpath) as actual,sqlite3.connect(oracle) as ref:
                for table in ['content',*tables]:
                    q=f'SELECT * FROM {table} ORDER BY rowid'
                    assert list(actual.execute(q))==list(ref.execute(q)),(model,version,table)
            assert not (main/'Target.epub').exists() and not (sd/'Target.epub').exists()
            assert {p.name for p in covers.iterdir()}=={'cover-2 - N3_FULL.parsed','cover-3 - N3_FULL.parsed'}
        print('Kobo removal matched original databases on main and card for KOBO versions 53/170 and KOBOTOUCH 53/222. Confirmed target cover cleanup, store-title protection, firmware rejection and unrelated bookmarks/ratings/shelves.')
if __name__=='__main__':main()
