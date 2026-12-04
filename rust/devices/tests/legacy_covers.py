"""Compare actual model thumbnail paths and dimensions, including Bookeen's packed pixels."""
import json
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    bins=Path(os.environ['CALIBRE_BIN_DIR']);crate=Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    cfg=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(cfg['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(root/'conf'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        src=root/'Source.html';src.write_text('<html><body><p>Cover fixture.</p></body></html>')
        epub=root/'input.epub'; mobi=root/'input.mobi'
        for book in (epub,mobi):
            subprocess.run([bins/'ebook-convert',src,book],env=env,stdout=subprocess.PIPE,check=True)
        library=root/'lib'
        setup="""
from pathlib import Path
import sys,io
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
from PIL import Image
root=Path(sys.argv[1]); db=LibraryDatabase(str(root/'lib'));i=db.new_api.create_book_entry(Metadata('Cover Fixture',['Device Author']))
for fmt in ('epub','mobi'): db.new_api.add_format(i,fmt.upper(),str(root/('input.'+fmt)))
img=io.BytesIO();Image.new('RGB',(192,288),(88,88,88)).save(img,'JPEG');db.new_api.set_cover({i:img.getvalue()});db.close()
"""
        subprocess.run([bins/'calibre-debug','-c',setup,'--',root],env=env,check=True)
        models=('CYBOOK','MUSE','DIVA','ORIZON','PDNOVEL','PDNOVEL_KOBO','ALEX','LUMIREAD','NOOK','WEBOS')
        for m in models:
            mount=root/m; mount.mkdir()
            [book]=json.loads(subprocess.check_output([exe,m,mount,library],env=env))
            (mount/'path').write_text(book['path'])
        # Compare each real driver's output path with the actual file produced by the native route.
        oracle="""
import sys
from pathlib import Path
from PIL import Image
from calibre.customize.ui import device_plugins
from calibre.db.legacy import LibraryDatabase
from calibre.utils.img import scale_image
root=Path(sys.argv[1])
db=LibraryDatabase(str(root/'lib'))
for d in device_plugins(True):
 model=type(d).__name__; native=root/model
 if not native.is_dir(): continue
 rel=Path((native/'path').read_text())
 reference=root/'expected'/model
 dest=reference/rel;dest.parent.mkdir(parents=True); (dest.parent/'coverCache').mkdir(exist_ok=True)
 m=db.new_api.get_metadata(1)
 m.thumbnail=scale_image(db.new_api.cover(1),getattr(d,'THUMBNAIL_WIDTH',d.THUMBNAIL_HEIGHT),d.THUMBNAIL_HEIGHT,preserve_aspect_ratio=not hasattr(d,'THUMBNAIL_WIDTH'))
 d.upload_cover(str(dest.parent), dest.stem,m,str(dest))
 files=[x.relative_to(reference) for x in reference.rglob('*') if x.is_file()]
 assert files,model
 for name in files:
  a=reference/name;b=native/name
  if name.suffix in ('.thn','.t2b'): assert a.read_bytes()==b.read_bytes(), (model,name)
  else:
   with Image.open(a) as x,Image.open(b) as y: assert x.size==y.size and x.format==y.format,(model,name,x.size,y.size)
 print(model, 'verified')
db.close()
"""
        subprocess.run([bins/'calibre-debug','-c',oracle,'--',root],env=env,check=True)
        print('Ten reader families produced matching sidecar filenames and dimensions; Bookeen packed thumbnails matched byte-for-byte.')


if __name__=='__main__':
    main()
