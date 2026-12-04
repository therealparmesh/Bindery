"""Compare native Kindle transfers, thumbnails, APNX and collections with calibre 9.20."""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile


def kfx_fixture(content_id, extra_metadata=()):
    # Encode just the original metadata entity. The stock KFX reader verifies it.
    def number(n):
        b=bytes([128|(n&127)])
        while n>>7:
            n >>= 7
            b=bytes([n&127])+b
        return b
    def value(t,data):
        n=len(data)
        return bytes([16*t+min(n,14)])+(number(n) if n>=14 else b'')+data
    def obj(fields): return value(13,b''.join(number(k)+v for k,v in fields))
    def seq(values): return value(11,b''.join(values))
    def pair(k,v):return obj([(492,value(8,k.encode())),(307,value(8,v.encode()))])
    pairs=[pair('ASIN','B00MTPTST1'),pair('cde_content_type','EBOK')]
    if content_id:pairs.append(pair('content_id','fixture-content-id'))
    pairs.extend(pair(k,v) for k,v in extra_metadata)
    marker=bytes.fromhex('e00100ea')
    ion=marker+obj([(491,seq([obj([(258,seq(pairs))])]))])
    entity=struct.pack('<4sHI',b'ENTY',1,10)+ion
    return struct.pack('<4sHI8xIIQQ',b'CONT',1,46,1,490,0,len(entity))+marker+entity


def main():
    bins=Path(os.environ['CALIBRE_BIN_DIR'])
    crate=Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    meta=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(meta['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(root/'conf'),CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        src=root/'test.html'
        src.write_text('<html><head><title>Kindle Fixture</title></head><body><p>'+'Mapping some pages. '*2600+'</p></body></html>')
        mobi=root/'fixture.mobi'
        subprocess.run([bins/'ebook-convert',src,mobi,'--mobi-file-type','old','--title','Kindle Fixture','--authors','Fixture Reader'],env=env,stdout=subprocess.PIPE,check=True)
        library=root/'library'
        r=root/'reader'
        (r/'system/thumbnails').mkdir(parents=True)
        (r/'documents/existing.sdr').mkdir(parents=True)
        (r/'documents/existing.sdr/asset.azw3').write_bytes(b'ignored')
        for i,content_id in enumerate([True,False],2):
            (root/f'fixture-{i}.kfx').write_bytes(kfx_fixture(content_id))
        oracle="""
import io,json,sys
from pathlib import Path
from PIL import Image
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
from calibre.devices.kindle.apnx import APNXBuilder
from calibre.devices.kindle.driver import thumbnail_filename,get_apnx_opts
from calibre.devices.mtp.driver import MTP_DEVICE
from calibre.devices.mtp.defaults import DeviceDefaults
from types import SimpleNamespace
from calibre.constants import iswindows
from calibre.utils.img import scale_image
globals().update(locals())
library,mobi,root=map(Path,sys.argv[1:])
mi=Metadata('Kindle Fixture',['Fixture Reader'])
db=LibraryDatabase(str(library));i=db.new_api.create_book_entry(mi);db.new_api.add_format(i,'MOBI',str(mobi))
img=io.BytesIO();Image.new('RGB',(600,800),(128,24,32)).save(img,'JPEG');db.new_api.set_cover({i:img.getvalue()})
for j in (2,3):
    mi2=Metadata('KFX '+str(j),['Fixture Reader']);idx=db.new_api.create_book_entry(mi2)
    assert idx==j
    db.new_api.add_format(idx,'KFX',str(root/f'fixture-{j}.kfx'))
    db.new_api.set_cover({idx:img.getvalue()})
db.close()
APNXBuilder().write_apnx(str(mobi), str(root/'expected.apnx'),method='fast')
with mobi.open('rb') as f: print('THUMB '+thumbnail_filename(f))
class StockTransport:
    MAX_PATH_LEN=MTP_DEVICE.MAX_PATH_LEN
    NEWS_IN_FOLDER=MTP_DEVICE.NEWS_IN_FOLDER
    save_template='{title} - {authors}'
    def ensure_parent(self,storage,path):
        parent=storage.joinpath(*path[:-1]);parent.mkdir(parents=True,exist_ok=True);return parent
    def put_file(self,parent,name,stream,size):
        data=stream.read();assert len(data)==size;(parent/name).write_bytes(data)
rec=StockTransport()
defaults,*_=DeviceDefaults()(r'VID_1949&PID_9981' if iswindows else SimpleNamespace(vendor_id=0x1949,product_id=0x9981),None)
(root/'formats.json').write_text(json.dumps(defaults['format_map']))
dest=MTP_DEVICE.create_upload_path(rec,defaults['send_to'][0],mi,mobi.name,{})
(root/'mtp-path.json').write_text(json.dumps(dest))
mi.thumbnail=scale_image(img.getvalue(),width=500,height=500)
with mobi.open('rb') as f:MTP_DEVICE.upload_kindle_thumbnail(rec,None,tuple(x.lower() for x in dest),root/'mtp-oracle',mi,f)
MTP_DEVICE.upload_apnx(rec,dest,root/'mtp-oracle',mi,str(mobi),get_apnx_opts())
for j in (2,3):
    mi2=Metadata('KFX '+str(j),['Fixture Reader']);mi2.thumbnail=mi.thumbnail
    filename=root/f'fixture-{j}.kfx'
    dest2=MTP_DEVICE.create_upload_path(rec,defaults['send_to'][0],mi2,filename.name,{})
    with filename.open('rb') as f:
        assert thumbnail_filename(f)
        MTP_DEVICE.upload_kindle_thumbnail(rec,None,tuple(x.lower() for x in dest2),root/'mtp-oracle',mi2,f)
    (root/f'kfx-path-{j}.json').write_text(json.dumps(dest2))
"""
        output=subprocess.check_output([bins/'calibre-debug','-c',oracle,'--',library,mobi,root],env=env,text=True)
        thumb=next(line.removeprefix('THUMB ') for line in output.splitlines() if line.startswith('THUMB '))
        assert thumb,output
        [book]=json.loads(subprocess.check_output([exe,'KINDLE2',r,library],env=env))
        target=r/book['path']
        # The GUI updates public metadata and cover records in the outgoing copy.
        # Its Palm text records and the library's original remain byte-identical.
        from send_metadata import records
        before, after = records(mobi), records(target)
        count = struct.unpack_from('>H', before[0], 8)[0]
        assert target.read_bytes() != mobi.read_bytes() and before[1:count+1] == after[1:count+1]
        assert next(library.rglob('*.mobi')).read_bytes() == mobi.read_bytes()
        applied=target.with_suffix('.sdr')/(target.stem+'.apnx')
        def parse(data):
            magic,off,length=struct.unpack('>III',data[:12]);assert magic==65537 and off==12+length
            hdr=json.loads(data[12:off]);hdr.pop('contentGuid')
            return hdr,data[off:]
        assert parse(applied.read_bytes())==parse((root/'expected.apnx').read_bytes())
        cover=(r/'system/thumbnails'/thumb)
        cache=(r/'amazon-cover-bug'/thumb)
        assert cover.read_bytes()==cache.read_bytes() and cover.read_bytes()[:2]==bytes.fromhex('ffd8')
        cover.unlink()
        sha=hashlib.sha1(('/mnt/us/'+book['path']).encode()).hexdigest()
        (r/'system/collections.json').write_text(json.dumps({'Reading List@en-US':{'items':['*'+sha]}}))
        [listed]=json.loads(subprocess.check_output([exe,'KINDLE2',r],env=env))
        assert listed['collections']==['Reading List'] and cover.read_bytes()==cache.read_bytes()
        subprocess.run(['cargo','test','--quiet','--manifest-path',crate/'Cargo.toml','--lib','virtual_kindle_transfers_stock_books_and_sidecars','--','--ignored'],env=dict(env,CALIBRE_MTP_KINDLE_FIXTURE=str(root)),check=True)
        mtp=root/'mtp'
        dest=mtp.joinpath(*json.loads((root/'mtp-path.json').read_text()))
        assert dest.read_bytes()==(root/'mtp-downloaded.mobi').read_bytes()==target.read_bytes()
        golden=root/'mtp-oracle'
        sidecars={p.relative_to(golden) for p in golden.rglob('*') if p.is_file()}
        assert len(sidecars)==10
        target_books={dest.relative_to(mtp)}
        for j in (2,3):
            target=Path(*json.loads((root/f'kfx-path-{j}.json').read_text()))
            assert (mtp/target).read_bytes()==(root/f'fixture-{j}.kfx').read_bytes()
            target_books.add(target)
        reader_cache=Path('metadata.calibre')
        assert {b['lpath'] for b in json.loads((mtp/reader_cache).read_text())}=={str(p).replace(os.sep,'/').lower() for p in target_books}
        assert {p.relative_to(mtp) for p in mtp.rglob('*') if p.is_file()}==sidecars|target_books|{reader_cache}
        for path in sidecars:
            actual=(mtp/path).read_bytes();expected=(golden/path).read_bytes()
            if path.suffix=='.apnx': assert parse(actual)==parse(expected)
            elif path.suffix=='.jpg':
                from struct import unpack
                def dimensions(jpeg):
                    pos=jpeg.index(bytes.fromhex('ffc0'))
                    return unpack('>HH',jpeg[pos+5:pos+9])
                assert dimensions(actual)==dimensions(expected)
            else: assert actual==expected
        removal_oracle="""
from types import SimpleNamespace
from pathlib import Path
import json,sys
from calibre.devices.mtp.driver import MTP_DEVICE
from calibre.devices.mtp.defaults import DeviceDefaults
from calibre.constants import iswindows
from calibre.ebooks.metadata.book.base import Metadata
root=Path(sys.argv[1]);golden=root/'mtp-oracle'
class Disk:
    def find_path(self,path):
        target=golden.joinpath(*path)
        return target if target.is_file() else None
    def get_mtp_file(self,obj,out):out.write(obj.read_bytes())
    def delete_file_or_folder(self,obj):obj.unlink()
globals().update(locals())
dest=json.loads((root/'mtp-path.json').read_text())
MTP_DEVICE.delete_kindle_cover_thumbnail_for(Disk(),Disk(),tuple(v.lower() for v in dest))
mi=Metadata('Kindle Fixture',['Fixture Reader'])
routes=[]
driver=MTP_DEVICE(None)
for label,v,p,folders in [('nook',0x2080,1,['NOOK/My Files','NOOK/My Books']),('supernote',0x2207,7,['Books','Document']),('generic',0x1234,1,['eBooks','Books'])]:
    device=fr'VID_{v:04X}&PID_{p:04X}' if iswindows else SimpleNamespace(vendor_id=v,product_id=p)
    dd,*_=DeviceDefaults()(device,None)
    defaults=dict(driver.prefs.defaults);defaults.update(dd or {})
    storage=SimpleNamespace(find_path=lambda parts,folders=folders:'/'.join(parts) in folders or None)
    adapter=SimpleNamespace(location_paths=None,_main_id=1,_carda_id=None,_cardb_id=None,filesystem_cache=SimpleNamespace(storage=lambda _,storage=storage:storage),get_pref=lambda k,defaults=defaults:defaults[k])
    prefix=MTP_DEVICE.prefix_for_location(adapter,None)
    path=MTP_DEVICE.create_upload_path(SimpleNamespace(save_template=defaults['send_template'],MAX_PATH_LEN=driver.MAX_PATH_LEN,NEWS_IN_FOLDER=driver.NEWS_IN_FOLDER),prefix,mi,'fixture.pdf',{})
    routes.append(dict(label=label,vendor=v,product=p,folders=folders,formats=defaults['format_map'],path='/'.join(path)))
(root/'routes.json').write_text(json.dumps(routes))
"""
        subprocess.run([bins/'calibre-debug','-c',removal_oracle,'--',root],env=env,check=True)
        (root/'fixture.pdf').write_bytes(b'%PDF-1.4\nreader routing fixture\n%%EOF')
        subprocess.run(['cargo','test','--quiet','--manifest-path',crate/'Cargo.toml','--lib','virtual_mtp_stock_remove_and_routes','--','--ignored'],env=dict(env,CALIBRE_MTP_KINDLE_FIXTURE=str(root)),check=True)
        remaining={p.relative_to(golden) for p in golden.rglob('*') if p.is_file()}
        assert len(remaining)==7
        assert {p.relative_to(mtp) for p in mtp.rglob('*') if p.is_file()}==remaining|(target_books-{dest.relative_to(mtp)})|{reader_cache}
        assert {b['lpath'] for b in json.loads((mtp/reader_cache).read_text())}=={str(p).replace(os.sep,'/').lower() for p in target_books-{dest.relative_to(mtp)}}
        print('MTP removal matched the stock Kindle cover cleanup, retaining the separate page-map folder and unrelated books. NOOK, Supernote and generic MTP format orders and file placement matched their stock drivers.')
        print('MTP Kindle matched stock preferred formats, destination path, MOBI and two KFX cover identities/sizes, backups, SHA-1 indices and MOBI APNX pages after two sends, download and reconnect.')
        print('Kindle matched stock MOBI thumbnail name, APNX headers and every page position. Cached cover restored, collections resolved, and .sdr assets excluded.')


if __name__=='__main__':
    main()
