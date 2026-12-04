"""Exercise native DOCX properties with stock-generated documents and independent stock readback."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile
from xml.etree import ElementTree as ET
from zipfile import ZipFile
import json


def verify(native, stock, work):
    env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(work/'config'),CALIBRE_CACHE_DIRECTORY=str(work/'cache'),CALIBRE_IGNORE_CUSTOM_PLUGINS='1')
    env.pop('CALIBRE_DEVELOP_FROM',None)
    def run(*args):
        result=subprocess.run(args,cwd=work,env=env,timeout=90,capture_output=True)
        assert result.returncode==0,(args,result.stderr,result.stdout)
        return result.stdout
    (work/'document.txt').write_text("A document body that must survive metadata editing.")
    run(stock/'ebook-convert','document.txt','original.docx')
    picture=Path(__file__).resolve().parents[3]/'resources/images/lt.png'
    for missing in (False,True):
        name=work/('missing.docx' if missing else 'edited.docx')
        with ZipFile(work/'original.docx') as src, ZipFile(name,'w') as dest:
            for item in src.infolist():
                data=src.read(item)
                if missing:
                    if item.filename=='docProps/core.xml':
                        continue
                    if item.filename in ('_rels/.rels','[Content_Types].xml'):
                        doc=ET.fromstring(data)
                        for child in list(doc):
                            if 'core-properties' in str(child.attrib):doc.remove(child)
                        data=ET.tostring(doc)
                dest.writestr(item,data)
        with ZipFile(name) as z:
            body={n:z.read(n) for n in z.namelist() if n.startswith('word/')}
        run(native,'ebook-meta',name,'--title','Café & Co.','--authors','Jane Reader & M. García',
            '--publisher','Paper & Ink','--tags','Ocean, Cartography','--language','fra',
            '--comments','Coastal voyage','--cover',picture)
        raw=run(stock/'calibre-debug','-c',"""import sys,json
from calibre.ebooks.metadata.docx import get_metadata
with open(sys.argv[1],'rb') as f:
    m=get_metadata(f)
print(json.dumps([m.title,m.authors,m.publisher,m.tags,m.languages,m.comments]))""",'--',name)
        assert json.loads(raw.splitlines()[-1])==['Café & Co.',['Jane Reader','M. García'],'Paper & Ink',['Ocean','Cartography'],['fra'],'Coastal voyage'],raw
        out=work/'thumb.png'
        run(native,'ebook-meta',name,'--get-cover',out)
        assert out.read_bytes()==picture.read_bytes()
        with ZipFile(name) as z:
            assert {n:z.read(n) for n in z.namelist() if n.startswith('word/')}==body
        run(native,'ebook-meta',name,'--cover','')
        with ZipFile(name) as z:
            assert not any(r.get('Type','').endswith('/thumbnail') for r in ET.fromstring(z.read('_rels/.rels')))
    print('Stock calibre read all six DOCX metadata fields after native edits. The designated package thumbnail round-tripped and all Word document parts stayed byte-identical.')


if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('cli',type=Path);p.add_argument('stock',type=Path)
    a=p.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        verify(a.cli.resolve(),a.stock.resolve(),Path(tmp))
