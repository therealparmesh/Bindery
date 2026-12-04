"""Compare Kobo main/SD sideloads to the original upload planner and KEPUB transform."""
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import zipfile


def spans(book):
    with zipfile.ZipFile(book) as z:
        pages = [z.read(k) for k in z.namelist() if k.lower().endswith(('.html','.xhtml','.htm'))]
        return any(re.search(rb'\bid=["\']kobo\.\d+\.\d+["\']',p) for p in pages)


def main():
    bins = Path(os.environ['CALIBRE_BIN_DIR'])
    crate = Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    cfg=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(cfg['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        config=root/'config'
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(config),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        html=root/'Source.html'
        html.write_text('<html><head><title>Kobo source</title></head><body><p>One sentence. Another sentence.</p></body></html>')
        epub=root/'Original.epub'
        subprocess.run([bins/'ebook-convert',html,epub],env=env,stdout=subprocess.PIPE,check=True)
        library=root/'library'
        reference="""
import os,json,sys
from pathlib import Path
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
from calibre.devices.kobo.driver import KOBO,KOBOTOUCH
from calibre.ebooks.oeb.polish.kepubify import kepubify_path
library,epub,root=map(Path,sys.argv[1:])
db=LibraryDatabase(str(library)); i=db.new_api.create_book_entry(Metadata('Fixture% Title!', ['Test Reader'])); db.new_api.add_format(i,'EPUB',str(epub)); m=db.new_api.get_metadata(i);db.close()
for cls in (KOBO,KOBOTOUCH):
 d=cls(None); d._main_prefix=d._card_a_prefix=d._card_b_prefix=str(root)+os.sep
 d.files_to_rename_to_kepub={m.uuid} if cls is KOBOTOUCH else set()
 for slot in (None,'carda'):
  dest=d._sanity_check(slot,[])
  print('PATH '+json.dumps([cls.__name__,slot,Path(d.create_upload_path(dest,m,'Original.epub',create_dirs=False)).relative_to(root).as_posix()]))
kepubify_path(str(epub),outpath=str(root/'stock.kepub.epub'))
"""
        out=subprocess.check_output([bins/'calibre-debug','-c',reference,'--',library,epub,root],env=env,text=True)
        paths=[json.loads(ln[5:]) for ln in out.splitlines() if ln.startswith('PATH ')]
        assert len(paths)==4 and spans(root/'stock.kepub.epub')
        for model,slot,path in paths:
            folder=root/(model+str(slot))
            folder.mkdir()
            dbpath=folder/'.kobo/KoboReader.sqlite'
            dbpath.parent.mkdir()
            with sqlite3.connect(dbpath) as db:
                db.executescript("CREATE TABLE content(ContentID, BookID, Title, Attribution, MimeType); CREATE TABLE ShelfContent(ContentId, ShelfName, _IsDeleted); INSERT INTO ShelfContent VALUES('unrelated','Keep','false');")
            raw_db=dbpath.read_bytes()
            dev_env=dict(env)
            if slot:
                dev_env['FIXTURE_READER_CARD']='yes'
            [sent]=json.loads(subprocess.check_output([exe,model,folder,library],env=dev_env))
            assert sent['path']==path,(sent,path)
            if model=='KOBOTOUCH':
                assert path.endswith('.kepub.epub') and spans(folder/path)
            else:
                assert not spans(folder/path)
            [listed]=json.loads(subprocess.check_output([exe,model,folder],env=dev_env))
            assert listed['title']=='Fixture% Title!' and listed['path']==path
            assert dbpath.read_bytes()==raw_db
        print('Kobo and KoboTouch matched stock main and SD upload paths. Plain EPUB stayed in EPUB format; both KEPUB transforms produced indexed Kobo spans. Reader database bytes were preserved.')


if __name__=='__main__':
    main()
