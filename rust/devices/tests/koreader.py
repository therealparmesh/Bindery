"""Exercise a released KOReader Linux client using its normal Connect wireless action on Docker Desktop."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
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
def reader(image, root, port, command):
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


if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('fixture',type=Path);p.add_argument('cli',type=Path)
    p.add_argument('--reader-image',required=True,help='Linux image containing a released /usr/bin/koreader; Docker Desktop provides host.docker.internal')
    a=p.parse_args()
    with tempfile.TemporaryDirectory() as d:
        verify(a.fixture.resolve(),a.cli.resolve(),a.reader_image,Path(d))
