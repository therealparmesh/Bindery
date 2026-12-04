"""Round-trip stock HTMLZ and TXTZ metadata without disturbing text/HTML resources."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
from zipfile import ZipFile


def verify(native,stock,work):
    env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(work/'config'),CALIBRE_CACHE_DIRECTORY=str(work/'cache'),CALIBRE_IGNORE_CUSTOM_PLUGINS='1')
    env.pop('CALIBRE_DEVELOP_FROM',None)
    def run(*args):
        p=subprocess.run(args,cwd=work,env=env,timeout=90,capture_output=True)
        assert p.returncode==0,(args,p.stderr,p.stdout)
        return p.stdout
    (work/'book.txt').write_text("Native archive metadata keeps this paragraph intact.")
    image=Path(__file__).resolve().parents[3]/'resources/images/lt.png'
    for fmt in ('txtz','htmlz'):
        path=work/('book.'+fmt)
        run(stock/'ebook-convert',work/'book.txt',path)
        with ZipFile(path) as f:
            contents={n:f.read(n) for n in f.namelist() if not n.endswith('.opf')}
        run(native,'ebook-meta',path,'--title','The Estuary','--authors','A. Reader','--series','Coasts','--index','3.5','--cover',image)
        proof=run(stock/'calibre-debug','-c',"""import json,sys,hashlib
from calibre.ebooks.metadata.extz import get_metadata
with open(sys.argv[1],'rb') as f: m=get_metadata(f)
print(json.dumps([m.title,m.authors,m.series,m.series_index,hashlib.sha256(m.cover_data[1]).hexdigest()]))""",'--',path)
        import hashlib
        assert json.loads(proof.splitlines()[-1])==['The Estuary',['A. Reader'],'Coasts',3.5,hashlib.sha256(image.read_bytes()).hexdigest()]
        exported=work/'cover.png'
        run(native,'ebook-meta',path,'--get-cover',exported)
        assert exported.read_bytes()==image.read_bytes()
        with ZipFile(path) as f:
            assert all(f.read(n)==content for n,content in contents.items())
        run(native,'ebook-meta',path,'--cover','')
    print('Stock calibre read back bibliographic metadata and exact cover bytes from both archive formats, with all original book resources preserved.')


if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('cli',type=Path);p.add_argument('stock',type=Path)
    a=p.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        verify(a.cli.resolve(),a.stock.resolve(),Path(tmp))
