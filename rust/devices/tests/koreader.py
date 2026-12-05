"""Exercise a released KOReader Linux client using its normal Connect wireless action on Docker Desktop."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import socket
import sqlite3
import subprocess
import tempfile
import time
import uuid
from zipfile import ZipFile

START_CLIENT = """local ui = require("ui/uimanager")
ui:scheduleIn(2, function()
    ui:broadcastEvent(require("ui/event"):new("StartWirelessConnection"))
end)
"""

@contextmanager
def host(fixture, root, env):
    child = subprocess.Popen([fixture, root], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    try:
        port = json.loads(child.stdout.readline())['port']
        def command(op, **args):
            child.stdin.write(json.dumps(dict(op=op, **args)) + '\n')
            child.stdin.flush()
            if not select.select([child.stdout], [], [], 30)[0]:
                raise TimeoutError(op)
            reply = json.loads(child.stdout.readline())
            if isinstance(reply, dict) and 'error' in reply:
                raise RuntimeError(reply['error'])
            return reply
        yield port, command
    finally:
        child.terminate()
        child.wait(timeout=15)


@contextmanager
def reader(image, root, port, command=None):
    config = root / 'client'
    (config/'patches').mkdir(parents=True, exist_ok=True)
    (config/'patches/2-connect.lua').write_text(START_CLIENT)
    (config/'settings.reader.lua').write_text(
        'return { language="en_US", inbox_dir="/work/inbox", calibre_wireless_url={address="host.docker.internal",port=%d}, '
        'calibre_wireless_password="wire-test", start_with="filemanager", lastdir="/work/inbox" }' % port)
    name = 'calibre-rune-koreader-' + uuid.uuid4().hex[:12]
    with (root/'reader.log').open('w') as log:
        proc = subprocess.Popen(['docker','run','--rm','--name',name,'-v',str(root)+':/work',
            '-e','KO_HOME=/work/client','-e','HOME=/work/home','-e','SDL_AUDIODRIVER=dummy',
            '-e','SDL_VIDEODRIVER=dummy','-e','SDL_RENDER_DRIVER=software',image,'/usr/bin/koreader','/work/inbox'],
            stdout=log,stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 80
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise RuntimeError((root/'reader.log').read_text()[-2000:])
                if command is None:
                    if 'calibre: connected' in (root/'reader.log').read_text(errors='replace'):
                        yield
                        return
                    time.sleep(.1)
                    continue
                try:
                    event = command('event')
                except RuntimeError as e:
                    if 'timed out' in str(e):continue
                    raise
                if isinstance(event,dict) and 'connected' in event:
                    assert 'KOReader' in event['connected'] and 'epub' in event['formats']
                    yield event
                    return
            raise TimeoutError('KOReader could not pair: '+(root/'reader.log').read_text()[-2000:])
        finally:
            if proc.poll() is None:
                subprocess.run(['docker','stop','-t','2',name],capture_output=True,timeout=20)
                proc.wait(10)


def verify(fixture, cli, image, root):
    env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root/'host-config'), CALIBRE_CACHE_DIRECTORY=str(root/'host-cache'))
    inbox = root/'inbox'
    inbox.mkdir()
    (root/'original.txt').write_text('A real KOReader wireless transfer.\n'*9400)
    epub = root/'book.epub'
    def run(*args):
        subprocess.run([cli,*args],cwd=root,env=env,stdout=subprocess.PIPE,check=True,timeout=30)
    run('ebook-convert',root/'original.txt',epub)
    def db(*args): run('calibredb',*args,'--with-library',root/'Fixture Library')
    db('create');db('add',epub,'--title','Tidal Atlas','--authors','A. Reader')
    with host(fixture,root,env) as (port,cmd), reader(image,root,port,cmd):
        assert cmd('send') is True
        (text,) = inbox.rglob('*.txt')
        assert text.read_bytes() == (root/'original.txt').read_bytes()
        before=text.stat().st_mtime_ns
        assert cmd('update',uuid='e844fc05-0534-4bbb-b0a2-da73e448a079') is True
        assert text.stat().st_mtime_ns == before
        assert cmd('send_library') is True
        (book,) = inbox.rglob('*.epub')
        with ZipFile(book) as z:assert z.read('mimetype')==b'application/epub+zip'
        assert cmd('receive',path=book.relative_to(inbox).as_posix()) is True
        assert (root/'received.txt').read_bytes() == book.read_bytes()
        assert cmd('eject') is True
    with host(fixture,root,env) as (port,cmd), reader(image,root,port,cmd) as event:
        assert len(event['books'])==2,event
        persisted=json.loads((inbox/'.metadata.calibre').read_text())
        assert any(b.get('title')=='Revised title' and b.get('authors')==['Updated Author'] for b in persisted), persisted
        for f in [book,text]:
            assert cmd('delete',path=f.relative_to(inbox).as_posix()) is True
        assert cmd('eject') is True
    assert not text.exists() and not book.exists()
    print('Released KOReader paired twice, accepted TXT, EPUB and metadata updates, returned the exact EPUB, restored its two-book inventory and removed both titles.')


def desktop_startup(desktop, cli, image, root):
    config=root/'host-config'
    config.mkdir()
    (config/'plugins').mkdir()
    (config/'plugins/xteink_wifi.json').write_text('{"endpoint":"127.0.0.1:1"}')
    (root/'inbox').mkdir()
    library=root/'Library'
    env=dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(config), CALIBRE_CACHE_DIRECTORY=str(root/'host-cache'))
    env.pop('CALIBRE_RUNE_LIBRARY',None)
    subprocess.run([cli,'calibredb','create','--with-library',library],env=env,check=True)
    source=root/'Reader proof.txt'
    source.write_text('Generic wireless auto-start.\n'*512)
    subprocess.run([cli,'calibredb','add',source,'--with-library',library],env=env,check=True)
    for late in (False,True):
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1',0))
            port=reservation.getsockname()[1]
        prefs=[True,'','wire-test','',True,str(port),False,'','','',False,'127.0.0.1']
        (config/'device_drivers_SMART_DEVICE_APP.py.json').write_text(json.dumps({'extra_customization':prefs}))
        (config/'calibre-rune.json').unlink(missing_ok=True)
        events=[]
        if late: events.extend([dict(t=.25,type='click',key='open'),dict(t=.55,type='file-dialog',path=str(library))])
        events.append(dict(t=1.5,type='click',key='devices'))
        events.append(dict(t=12,type='click',key='send-wireless'))
        script=root/'ui.json'
        tree=root/'tree.json'
        script.write_text(json.dumps(events))
        app=subprocess.Popen([desktop,*([] if late else ['--library',library]),'--script',script,
                              '--tree',tree,'--at','16','--fps','8','--realtime'],env=env)
        try:
            # Use calibre's UDP discovery on loopback to wait for this exact
            # listener without consuming a SmartDevice connection.
            with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as probe:
                probe.settimeout(.1)
                deadline=time.monotonic()+50
                ready=False
                while time.monotonic()<deadline and app.poll() is None:
                    for udp in (54982,48123,39001,44044,59678):
                        probe.sendto(b'hi there',('127.0.0.1',udp))
                        try:ready=probe.recv(512).decode().endswith(','+str(port))
                        except TimeoutError:continue
                        if ready:break
                    if ready:break
                assert ready,'The generic listener failed to start for the library'
            with reader(image,root,port):
                assert app.wait(timeout=85)==0
            assert 'KOReader' in tree.read_text()
            [(sent)]=(root/'inbox').rglob('*.txt')
            assert sent.read_bytes()==source.read_bytes()
            sent.unlink()
        finally:
            if app.poll() is None:
                app.terminate()
                app.wait(timeout=10)
    print('Released KOReader paired with the generic startup listener both at app launch and after opening a library. Both UI sends arrived byte-for-byte.')


def released_desktop_startup(desktop, reference, image, root):
    config = root / "config"
    config.mkdir()
    inbox = root / "inbox"
    inbox.mkdir()
    library = root / "Library"
    env = dict(
        os.environ, CALIBRE_CONFIG_DIRECTORY=str(config), CALIBRE_CACHE_DIRECTORY=str(root / "cache")
    )
    subprocess.run([reference / "calibre-debug", "-c", "import sys; from calibre.db.legacy import LibraryDatabase; LibraryDatabase(sys.argv[1]).close()", "--", library], env=env, check=True)
    env["CALIBRE_RUNE_LIBRARY"] = str(library)
    with sqlite3.connect(library / "metadata.db") as db:
        library_id = db.execute("SELECT uuid FROM library_id").fetchone()[0]
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    settings = [True, "", "wire-test", "", True, str(port), False, "", "", "", False, "127.0.0.1"]
    (config / "device_drivers_SMART_DEVICE_APP.py.json").write_text(
        json.dumps({"extra_customization": settings})
    )
    store_id = None
    previous_connection = None
    for _ in range(2):
        desktop_process = subprocess.Popen([desktop], env=env)
        try:
            with reader(image, root, port):
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline and desktop_process.poll() is None:
                    drives = list(inbox.glob("*driveinfo.calibre"))
                    if drives:
                        try:
                            info = json.loads(drives[0].read_bytes())
                        except (FileNotFoundError, json.JSONDecodeError):
                            time.sleep(0.1)
                            continue
                        if (
                            info.get("last_library_uuid") == library_id
                            and info.get("date_last_connected") != previous_connection
                        ):
                            break
                    time.sleep(0.1)
                else:
                    raise AssertionError("KOReader did not save the paired library identity")
                assert info["device_store_uuid"]
                if store_id is not None:
                    assert info["device_store_uuid"] == store_id
                store_id = info["device_store_uuid"]
                previous_connection = info["date_last_connected"]
        finally:
            desktop_process.terminate()
            desktop_process.wait(timeout=15)
    print("Released KOReader paired twice with the packaged desktop startup listener and retained its device identity.")


if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('fixture',type=Path);p.add_argument('cli',type=Path)
    group=p.add_mutually_exclusive_group()
    group.add_argument('--released-desktop', action='store_true', help='Test a normal packaged desktop launch and a second pairing after restarting both apps')
    group.add_argument('--desktop',action='store_true',help='The first executable is the Rune desktop. Exercise generic wireless autostart.')
    p.add_argument('--reader-image',required=True,help='Linux image containing a released /usr/bin/koreader; Docker Desktop provides host.docker.internal')
    a=p.parse_args()
    check = verify
    if a.released_desktop:
        check = released_desktop_startup
    elif a.desktop:
        check = desktop_startup
    with tempfile.TemporaryDirectory() as d:
        check(a.fixture.resolve(), a.cli.resolve(), a.reader_image, Path(d))
