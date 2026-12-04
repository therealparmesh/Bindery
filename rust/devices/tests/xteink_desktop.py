"""Exercise stock X4 DeviceManager and the standalone Rune UI on the same firmware.

CALIBRE_BIN_DIR points to a stock calibre installation, XTEINK_SOURCE to its
xteink source checkout, RUNE_DESKTOP to the compiled standalone GUI. Every
library, profile, reader and file modified by this test is temporary.
"""
import hashlib
import io
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from types import SimpleNamespace
from zipfile import ZipFile
from xml.etree import ElementTree as ET


def stock():
    from calibre.customize.ui import device_plugins
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.gui2.device import DeviceManager
    from calibre_plugins.xteink_calibre_plugin import prefs
    root = Path(os.environ['XTEINK_TEST_WORK'])
    db = LibraryDatabase(str(root/'library')).new_api
    book = db.create_book_entry(Metadata('Hôtel', ['Cam Lee']))
    db.add_format(book, 'EPUB', str(root/'unit.epub'))
    mi = db.get_metadata(book)
    stored = str(root/'stock-export.epub')
    db.copy_format_to(book, 'EPUB', stored)
    driver = next(p for p in device_plugins() if p.name == 'XTEINK Calibre plugin')
    prefs['endpoint'] = os.environ['XTEINK_TEST_PEER']
    prefs['directory'] = '/Shelf'
    driver.startup()
    try:
        driver.open(driver.probe(), db.library_id)
        proxy = SimpleNamespace(connected_device=driver, device_or_fail=lambda: driver)
        [(remote, size)] = DeviceManager._upload_books(proxy, [stored], ['book.epub'], metadata=[mi], plugboards={})
        [matched] = [b for b in driver.books() if b.path == remote]
        assert matched.uuid == mi.uuid and size == Path(stored).stat().st_size
        received = io.BytesIO()
        driver.get_file(remote, received)
        assert received.getvalue() == Path(stored).read_bytes()
        (root/'stock.json').write_text(json.dumps(dict(path=remote, uuid=mi.uuid, library=db.format_abspath(book, 'EPUB'))))
        driver.delete_books([remote])
        driver.eject()
    finally:
        driver.shutdown()
        db.close()


def epub(data):
    with ZipFile(io.BytesIO(data)) as z:
        opf = ET.fromstring(z.read(next(n for n in z.namelist() if n.lower().endswith('.opf'))))
        ns = {'dc': 'http://purl.org/dc/elements/1.1/'}
        return [opf.findtext('.//dc:' + k, namespaces=ns) for k in ('title','creator')], {
            n: z.read(n) for n in z.namelist() if n.endswith('.html') or n.endswith('.xhtml')
        }


def main():
    repo = Path(__file__).resolve().parents[3]
    source = Path(os.environ.get('XTEINK_SOURCE') or repo.parent/'calibre-plugins/xteink')
    stock_bin = Path(os.environ['CALIBRE_BIN_DIR'])
    desktop = Path(os.environ.get('RUNE_DESKTOP') or repo/'rust/desktop/target/debug/calibre-rune')
    sys.path.insert(0,str(source/'tests'))
    from test_reader import simulated_reader
    with tempfile.TemporaryDirectory() as temp, simulated_reader() as (peer, card):
        root = Path(temp)
        profile=root/'stock-profile'
        env=dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(profile), QT_QPA_PLATFORM='offscreen',
                 XTEINK_TEST_WORK=temp, XTEINK_TEST_PEER=peer, CALIBRE_CACHE_DIRECTORY=str(root/'cache'))
        env.pop('CALIBRE_RUNE_BUILTINS_ONLY',None)
        env.pop('CALIBRE_DEVELOP_FROM',None)
        def run(args, **kwargs):
            subprocess.run(args,env=env,timeout=120,check=True,stdout=subprocess.DEVNULL,**kwargs)
        (root/'source.html').write_text('<html><head><title>Original</title></head><body><p>Shared page payload.</p></body></html>')
        run([stock_bin/'ebook-convert',root/'source.html',root/'unit.epub'])
        card.files.update({'/Shelf/Visitor - A Reader.txt':b'Visitor text from the reader.','/System':None,
            '/System/Firmware.txt':b'private', '/.history':None,'/.history/Hidden.txt':b'private'})
        zipfile=root/'xteink.zip'
        with ZipFile(zipfile,'w') as z:
            for f in (source/'plugin').glob('*'):
                if f.is_file():z.write(f,f.name)
        run([stock_bin/'calibre-customize','-a',zipfile])
        run([stock_bin/'calibre-debug','-e',Path(__file__).resolve(),'--','--stock'])
        oracle=json.loads((root/'stock.json').read_text())
        library_epub=Path(oracle['library'])
        original=library_epub.read_bytes()
        original_members=epub(original)[1]
        assert oracle['path']=='/Shelf/Hôtel - Cam Lee.epub'
        assert card.posts==1 and oracle['path'] not in card.files
        native_profile=root/'native-profile'
        env['CALIBRE_CONFIG_DIRECTORY']=str(native_profile)
        (native_profile/'plugins').mkdir(parents=True)
        (native_profile/'plugins/xteink_wifi.json').write_text(json.dumps(dict(endpoint=peer,directory='/Shelf')))
        click=lambda t,key:dict(t=t,type='click',key=key)
        def ui(events, expected, end):
            script=root/'ui.json'
            tree=root/'tree.json'
            script.write_text(json.dumps([click(.2,'devices'),click(.5,'xteink-panel'),*events]))
            run([desktop,'--library',root/'library','--script',script,'--tree',tree,'--at',str(end),'--snap',root/'view.png','--realtime','--fps','10'])
            contents=tree.read_text()
            assert all(word in contents for word in expected), (expected,contents[-4200:])
            assert 'Firmware.txt' not in contents and 'Hidden.txt' not in contents
        ui([click(1,'xteink-send')],['Sent and verified','Hôtel','Visitor'],3.3)
        assert card.posts==2
        exported=card.files[oracle['path']]
        assert epub(exported)==epub((root/'stock-export.epub').read_bytes())
        assert epub(exported)[0]==['Hôtel','Cam Lee'] and epub(exported)[1]==original_members
        assert library_epub.read_bytes()==original
        cache_path=native_profile/'plugins/xteink_wifi_books'/(hashlib.sha256(b'test-reader').hexdigest()+'.json')
        assert json.loads(cache_path.read_text())[oracle['path']]==dict(title='Hôtel',authors=['Cam Lee'],uuid=oracle['uuid'],size=len(exported))
        ui([click(.9,'xteink-book-1'),click(1.2,'xteink-match')],['Hôtel','Edit metadata'],2.3)
        saved=root/'received.epub'
        ui([click(1,'xteink-book-1'),click(1.3,'xteink-save'),dict(t=1.6,type='file-dialog',path=str(saved)),
            click(2.4,'xteink-book-0'),click(2.7,'xteink-import')],['Visitor'],4.5)
        assert saved.read_bytes()==exported
        with sqlite3.connect(root/'library/metadata.db') as db:
            [directory,stem]=db.execute("SELECT b.path,d.name FROM books b JOIN data d ON d.book=b.id WHERE d.format='TXT'").fetchone()
        assert (root/'library'/directory/(stem+'.txt')).read_bytes()==card.files['/Shelf/Visitor - A Reader.txt']
        ui([click(.9,'xteink-book-1'),click(1.1,'xteink-remove'),click(1.4,'xteink-keep'),
            click(1.8,'xteink-remove'),click(2.1,'xteink-confirm')],['Deleted Hôtel'],3.6)
        assert oracle['path'] not in card.files
        card.files['/Shelf/Delete me']=None
        card.files['/Shelf/Delete me/nested.bin']=b'only delete this subtree'
        ui([click(.9,'xteink-browse'),click(1.3,'xteink-enter-1'),click(2,'xteink-file-remove-0'),
            click(2.3,'xteink-confirm'),click(3,'xteink-up'),click(3.6,'xteink-eject')],['X4 ejected'],5)
        assert '/Shelf/Delete me' not in card.files and '/Shelf/Delete me/nested.bin' not in card.files
        assert card.files['/System/Firmware.txt']==b'private' and card.files['/.history/Hidden.txt']==b'private'
        print('Stock XTEINK and Rune matched EPUB metadata and chapter bytes. Rune verified, listed, backloaded, imported, deleted and ejected through its normal controls.')


if __name__=='__main__':
    if '--stock' in sys.argv: stock()
    else: main()
