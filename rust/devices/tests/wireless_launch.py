"""Click Rune's native wireless controls and transfer a book to an independent loopback reader."""
import base64
import io
import json
import os
from pathlib import Path
import socket
import subprocess
import sqlite3
import sys
import zipfile
from xml.etree import ElementTree as ET
import tempfile
import time

from wireless import Reader


def assert_embedded(source,payload,source_cover,metadata,body):
    assert source.read_bytes()==payload
    assert metadata['title']=='Edited title' and metadata['authors']==['Edited Author']
    with zipfile.ZipFile(io.BytesIO(body)) as received:
        data=ET.fromstring(received.read('OEBPS/book.opf'))
        dc='{http://purl.org/dc/elements/1.1/}'
        assert data.find('.//'+dc+'title').text=='Edited title'
        assert [n.text for n in data.findall('.//'+dc+'creator')]==['Edited Author']
        assert {n.text for n in data.findall('.//'+dc+'subject')}=={'Travel','Urban'}
        assert data.find('.//*[@id="retain"]').text=='Unrelated series metadata'
        assert received.read('OEBPS/other-resource.dat')==b'Preserved resource'
        assert any(received.read(n)==source_cover for n in received.namelist())
    print('Independent reader opened updated title, authors, tags and original-resolution cover; unrelated OPF nodes and resources survived and the stored library EPUB remained byte-identical.')


def exercise():
    repo = Path(__file__).resolve().parents[3]
    suffix = '.exe' if os.name == 'nt' else ''
    ui = Path(os.environ.get('CALIBRE_RUNE_DESKTOP', repo / ('rust/desktop/target/debug/calibre-rune' + suffix)))
    cli = Path(os.environ.get('CALIBRE_RUNE_CLI', repo / ('rust/app/target/debug/calibre-cli' + suffix)))
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch).resolve()
        config = root / 'config'
        config.mkdir()
        library = root / 'Fixture Library'
        env = dict(os.environ, CALIBRE_BIN_DIR=str(root / 'absent-runtime'),
                   CALIBRE_CONFIG_DIRECTORY=str(config), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'))
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            port = reservation.getsockname()[1]
        prefs = [None] * 12
        prefs[2], prefs[4], prefs[5], prefs[11] = 'wire-test', True, str(port), '127.0.0.1'
        (config / 'device_drivers_SMART_DEVICE_APP.py.json').write_text(json.dumps({'extra_customization': prefs}))
        inp = root / 'Fixture.txt'
        payload = ('Standalone Rune book.\n' * 8192).encode()
        inp.write_bytes(payload)
        epub='--epub' in sys.argv
        if epub:
            inp=root/'Fixture.epub'
            with zipfile.ZipFile(inp,'w') as archive:
                archive.writestr('mimetype','application/epub+zip')
                archive.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="OEBPS/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
                archive.writestr('OEBPS/book.opf','<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" version="3.0" unique-identifier="id"><metadata><dc:identifier id="id">urn:uuid:6ec69ad9-030f-4ada-b348-1bc03fb94573</dc:identifier><dc:title>Original</dc:title><dc:creator>Original Author</dc:creator><dc:language>en</dc:language><meta property="belongs-to-collection" id="retain">Unrelated series metadata</meta></metadata><manifest><item id="ch" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch"/></spine></package>')
                archive.writestr('OEBPS/chapter.xhtml',b'<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Fixture</title></head><body><p>Preserved text.</p></body></html>')
                archive.writestr('OEBPS/other-resource.dat',b'Preserved resource')
            payload=inp.read_bytes()
        def db(*args):
            return subprocess.check_output([cli, 'calibredb', *args, '--with-library', library], env=env)
        db('create')
        db('add', inp)
        stock_fields='--stock-fields' in sys.argv
        if stock_fields:
            db('add_custom_column','themes','Themes','text','--is-multiple')
            db('set_custom','themes','1','Cities,Food')
            db('add_custom_column','sequence','Sequence','series')
            db('set_custom','sequence','1','Fixture sequence [2.5]')
            db('add_custom_column','points','Points','int')
            db('set_custom','points','1','7')
            reference="""
import json,sys
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.json_codec import JsonCodec
db=LibraryDatabase(sys.argv[1]); mi=db.new_api.get_metadata(1)
print(json.dumps([db.new_api.field_metadata.all_metadata(),JsonCodec().encode_metadata_attr(mi,'user_metadata')],default=str))
db.close()
"""
            oracle=Path(os.environ['CALIBRE_BIN_DIR'])/'calibre-debug'
            ref_env=dict(env);ref_env.pop('CALIBRE_DEVELOP_FROM',None)
            fields,user_values=json.loads(subprocess.check_output([oracle,'-c',reference,'--',library],env=ref_env).decode().splitlines()[-1])
        if epub:
            artwork=root/'cover.png'
            artwork.write_bytes(base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC'))
            db('set_metadata','1','--field','title:Edited title','--field','authors:Edited Author','--field','tags:Travel,Urban','--field','cover:'+str(artwork))
            with sqlite3.connect(library/'metadata.db') as dbfile:
                [folder,stem]=dbfile.execute('SELECT b.path,d.name FROM books b JOIN data d ON b.id=d.book WHERE b.id=1').fetchone()
            source=library/folder/(stem+'.epub')
            source_cover=(library/folder/'cover.jpg').read_bytes()
            assert source.read_bytes()==payload
        if '--protocol' in sys.argv:
            assert epub
            crate=repo/'rust/devices'
            subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','wireless_fixture'],check=True)
            cfg=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
            fixture=Path(cfg['target_directory'])/'debug/examples'/('wireless_fixture'+suffix)
            with subprocess.Popen([fixture,root],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,env=env) as proc:
                def ask(command):
                    proc.stdin.write(json.dumps({'op':command})+'\n');proc.stdin.flush()
                    return json.loads(proc.stdout.readline())
                service=json.loads(proc.stdout.readline())
                reader=Reader()
                reader.connect(('127.0.0.1',service['port']),'wire-test')
                assert ask('event')['connected']=='Fixture Reader'
                sent=ask('send_library'); assert sent is True,sent
                assert len(ask('event')['books'])==1
                [(metadata,body)]=reader.store.values()
                assert_embedded(source,payload,source_cover,metadata,body)
                assert ask('eject') is True
                reader.join()
                proc.stdin.close()
            return
        script = root / 'navigation.json'
        open_later = '--open-later' in sys.argv
        automatic = '--autostart' in sys.argv or open_later
        if automatic:
            # Enable the stock SmartDevice launch preference in the normal Wireless controls. The second process must start the listener on its own.
            (config/'plugins').mkdir(exist_ok=True)
            (config/'plugins/xteink_wifi.json').write_text(json.dumps({'endpoint':'127.0.0.1:1','directory':'/'}))
            script.write_text(json.dumps([{'t':t,'type':'click','key':k} for t,k in
                                         [(.2,'devices'),(.8,'wireless-autostart')]]))
            first_tree=root/'first.json'
            subprocess.run([ui,'--library',library,'--script',script,'--tree',first_tree,
                            '--at','2','--realtime','--fps','20'],env=env,check=True,timeout=30)
            saved=json.loads((config/'device_drivers_SMART_DEVICE_APP.py.json').read_text())['extra_customization']
            assert saved[0] is True and saved[2]=='wire-test' and saved[11]=='127.0.0.1'
            assert 'Waiting for your reader' in first_tree.read_text()
        actions=[(.2,'open'),(.6,'devices')] if open_later else [(.2,'devices')]
        if open_later:
            (config/'calibre-rune.json').unlink(missing_ok=True)
            env.pop('CALIBRE_RUNE_LIBRARY',None)
        if automatic: actions.append((2.8,'wireless-autostart'))

        if not automatic: actions.append((.8,'wireless-device'))
        actions.extend([(3.5, 'send-wireless'), (4.4,'wireless-update-metadata'), (5., 'reader-book-0'),
                        (5.6, 'wireless-import'), (7.5, 'wireless-eject'), (8.5, 'stop-wireless')])
        events=[{'t':t,'type':'click','key':key} for t,key in actions]
        if open_later: events.insert(1,dict(t=.38,type='file-dialog',path=str(library)))
        script.write_text(json.dumps(events))
        tree = root / 'tree.json'
        reader = Reader()
        proc = subprocess.Popen([ui, *([] if open_later else ['--library',library]), '--script', script, '--tree', tree,
                                 '--at', '9', '--realtime', '--fps', '20'], env=env)
        try:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline and proc.poll() is None:
                reader.failure = None
                reader.connect(('127.0.0.1', port), 'wire-test')
                reader.worker.join(.1)
                if not isinstance(reader.failure, ConnectionRefusedError):
                    break
                time.sleep(.02)
            proc.wait(timeout=30)
            assert proc.returncode == 0 and tree.exists(), (proc.returncode,reader.failure,reader.opcodes)
            reader.join()
            if automatic:
                prefs=json.loads((config/'device_drivers_SMART_DEVICE_APP.py.json').read_text())['extra_customization']
                assert prefs[0] is False
            assert reader.library and reader.library['libraryName'] == library.name, tree.read_text()[-3000:]
            assert len(reader.store) == 1 and reader.metadata_updates == 2, (reader.opcodes, tree.read_text()[-3000:])
            [(metadata, body)] = reader.store.values()
            if stock_fields:
                advertised=reader.library['fieldMetadata']
                for k in ('#themes','#sequence','#sequence_index','#points','title','ondevice'):
                    assert advertised[k]==fields[k], (k,advertised[k],fields[k])
                assert metadata['user_metadata']==user_values,(metadata['user_metadata'],user_values)
                print('Stock calibre confirmed the library field descriptions, record indices, series position, multivalue and numeric custom metadata on the reader.')
            if epub:
                assert_embedded(source,payload,source_cover,metadata,body)
            else:
                assert body == payload, metadata
            assert 14 in reader.opcodes, ('no download requested', reader.opcodes)
            assert len(json.loads(db('list', '--for-machine'))) == 2, 'Reader book was not imported'
            print('Rune started a loopback reader service, paired, sent the selected book, imported the byte-exact copy, ejected and stopped.')
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


if __name__ == '__main__':
    exercise()
