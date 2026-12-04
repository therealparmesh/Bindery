"""Compare the bytes from both Kindle transports against stock 9.20 APNXBuilder."""
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile


def variant(raw, kind):
    """Reuse stock MOBI records, altering only compression or markup for a controlled fixture."""
    data=bytearray(raw)
    count=struct.unpack_from('>H',data,76)[0]
    offsets=[struct.unpack_from('>I',data,78+8*i)[0] for i in range(count)]
    first=offsets[0]
    if kind=='encrypted-marker':
        struct.pack_into('>H',data,first+12,1)
    elif kind=='no-break':
        n=struct.unpack_from('>H',data,first+8)[0]
        start,end=offsets[1],offsets[n+1]
        data[start:end]=data[start:end].replace(b'pagebreak',b'linebreak')
    elif kind=='huff':
        # One eight-bit prefix per literal. The stock decoder independently reads this table.
        table=b'HUFF'+struct.pack('>IIIII',24,24,1048,0,0)+struct.pack('>I',0xff88)*256+b'\0'*256
        phrases=b''.join(struct.pack('>HB',0x8001,255-n) for n in range(256))
        dictionary=b'CDIC'+struct.pack('>III',16,256,8)+b''.join(struct.pack('>H',512+3*i) for i in range(256))+phrases
        struct.pack_into('>H',data,first,0x4448)
        struct.pack_into('>II',data,first+0x70,count,2)
        for i,o in enumerate(offsets):
            struct.pack_into('>I',data,78+8*i,o+16)
        struct.pack_into('>H',data,76,count+2)
        data[78+8*count:78+8*count]=struct.pack('>IIII',len(data)+16,0,len(data)+16+len(table),0)
        data.extend(table+dictionary)
    return bytes(data)


def main():
    original=Path(os.environ['CALIBRE_BIN_DIR']).resolve()
    crate=Path(__file__).resolve().parents[1]
    build=json.loads(subprocess.check_output(['cargo','metadata','--format-version','1','--no-deps','--manifest-path',crate/'Cargo.toml']))
    subprocess.run(['cargo','build','--quiet','--locked','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    exe=Path(build['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp);(root/'cfg').mkdir()
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(root/'cfg'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'),APNX_MTP_FIXTURE=str(root))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        src=root/'fixture.html'
        src.write_text('<html><head><title>Map fixture</title></head><body>'+''.join(
            '<h1 style="page-break-before:always">Part %d</h1>'%j+
            ('<p>Résumé – '+('This is a paragraph with <b>some</b> markup and several lines. '*4)+'</p>')*(9+j) for j in range(9))+'</body></html>',encoding='utf8')
        fixtures=[]
        for name,ext,args in [('palm','mobi',['--mobi-file-type','old']),('plain','mobi',['--mobi-file-type','old','--dont-compress']),('kf8','azw3',[]),('combo','mobi',['--mobi-file-type','both'])]:
            f=root/(name+'.'+ext)
            subprocess.run([original/'ebook-convert',src,f,*args],env=env,check=True,stdout=subprocess.DEVNULL)
            fixtures.append(f)
        for name in ['huff','no-break','encrypted-marker']:
            f=root/(name+'.mobi');f.write_bytes(variant((root/'plain.mobi').read_bytes(),name));fixtures.append(f)
        setup="""
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
from pathlib import Path
import sys
root=Path(sys.argv[1]); db=LibraryDatabase(str(root/'library'))
db.create_custom_column('pages','Pages','int',False); db.create_custom_column('pagemethod','Page method','text',False);db.close()
db=LibraryDatabase(str(root/'library'))
for j,p in enumerate(map(Path,sys.argv[2:]),1):
 i=db.new_api.create_book_entry(Metadata('Fixture '+p.stem,['Fixture Author']));assert j==i
 db.new_api.add_format(i,p.suffix[1:].upper(),str(p))
 db.new_api.set_field('#pages',{i:17});db.new_api.set_field('#pagemethod',{i:'Accurate'})
db.close()
"""
        subprocess.run([original/'calibre-debug','-c',setup,'--',root,*fixtures],env=env,check=True)
        cases=[]; checks=[]
        for idx,f in enumerate(fixtures,1):
            for label,method,count_key,method_key in [('fast','fast','',''),('accurate','accurate','',''),('pagebreak','pagebreak','',''),('exact','pagebreak','#pages','#pagemethod'),('method-column','pagebreak','','#pagemethod'),('missing-column','accurate','','#missing')]:
                opts=[True,method,count_key,method_key,True];name=f.stem+'-'+label
                cases.append((name,idx,opts))
                checks.append((name,f.name,17 if count_key else 0,'accurate' if method_key=='#pagemethod' else method))
                (root/'cfg/device_drivers_KINDLE2.py.json').write_text(json.dumps({'extra_customization':opts}))
                mount=root/'usb'/name;(mount/'documents/current.sdr').mkdir(parents=True)
                subprocess.run([exe,'KINDLE2',mount,root/'library'],env=dict(env,FIXTURE_BOOK_ID=str(idx)),stdout=subprocess.DEVNULL,check=True)
        (root/'cases.json').write_text(json.dumps(cases));(root/'checks.json').write_text(json.dumps(checks))
        subprocess.run(['cargo','test','--quiet','--locked','--manifest-path',crate/'Cargo.toml','--lib','virtual_kindle_page_methods','--','--ignored'],env=env,check=True)
        oracle="""
from calibre.constants import numeric_version
from calibre.devices.kindle.apnx import APNXBuilder
from calibre.devices.kindle.driver import APNXOpts,KINDLE2
from calibre.devices.mtp.driver import MTP_DEVICE
from calibre.db.legacy import LibraryDatabase
from types import SimpleNamespace
from pathlib import Path
import json,re,struct,sys,uuid
assert numeric_version==(9,20,0)
root=Path(sys.argv[1]);pages={};db=LibraryDatabase(str(root/'library'))
cases={name:(book_id,opts) for name,book_id,opts in json.loads((root/'cases.json').read_text())}
class Recipient:
 def ensure_parent(self,storage,parts):return storage
 def put_file(self,parent,name,stream,size):
  data=stream.read();assert len(data)==size;(parent/name).write_bytes(data)
globals().update(locals())
for label,filename,count,method in json.loads((root/'checks.json').read_text()):
 for transport in ('usb','mtp'):
  maps=list((root/transport/label).rglob('*.apnx'));assert len(maps)==1,(label,transport,maps)
  data=maps[0].read_bytes();guid=re.search(br'"contentGuid":"([a-f0-9]{8})"',data)[1].decode()
  # The random per-device file GUID is the only nondeterministic input.
  uuid.uuid4=lambda g=guid:uuid.UUID(hex=g+'0'*24)
  dest=root/'ref.apnx';APNXBuilder().write_apnx(str(root/filename),str(dest),method='fast' if transport=='mtp' and label.endswith('-missing-column') else method,page_count=count)
  ref=dest.read_bytes()
  book_id,opts=cases[label];mi=db.new_api.get_metadata(book_id);driver_out=root/'actual_driver.apnx'
  driver_out.unlink(missing_ok=True)
  if transport=='usb':
   driver=KINDLE2(None);driver.sidecar_apnx=False
   driver.settings=lambda opts=opts,s=SimpleNamespace:s(extra_customization=opts)
   driver.upload_apnx(str(root),'actual_driver',mi,str(root/filename))
  else:
   MTP_DEVICE.upload_apnx(Recipient(),('documents','actual_driver.'+filename.split('.')[-1]),root,mi,str(root/filename),APNXOpts(*opts))
  assert driver_out.read_bytes()==ref,(label,transport,'stock driver setting resolution')

  assert data==ref,(label,transport,len(data),len(ref),next((i for i,(a,b) in enumerate(zip(data,ref)) if a!=b),None))
  off=struct.unpack_from('>I',ref,4)[0];hdr,n=struct.unpack_from('>HH',ref,off+2);pages[label]=struct.unpack_from('>'+str(n)+'I',ref,off+8+hdr)
assert len({pages['palm-'+m] for m in ('fast','accurate','pagebreak','exact')})==4
assert len(pages['palm-exact'])==17 and pages['palm-method-column']==pages['palm-accurate']
assert pages['no-break-pagebreak']==pages['no-break-fast']
assert pages['encrypted-marker-accurate']==pages['encrypted-marker-fast']
assert pages['huff-accurate']==pages['plain-accurate'] and pages['huff-pagebreak']==pages['plain-pagebreak']
db.close()
"""
        subprocess.run([original/'calibre-debug','-c',f"exec(compile({oracle!r}, 'stock-apnx-check', 'exec', optimize=0))",'--',root],env=env,check=True)
        print(f'{len(cases)*2} APNX files matched calibre 9.20 byte-for-byte on mounted and virtual MTP Kindles, including all page offsets. Stock-generated MOBI6, KF8, combo and uncompressed books plus HUFF/CDIC, no-break and protected-header variants exercised all methods and both custom-column overrides.')
if __name__=='__main__':main()
