"""Checks the Rust command boundary against a real temporary library and a loopback server."""

import ast
import io
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = Path(sys.argv[1]).resolve()
RUNTIME = Path(os.environ['CALIBRE_BIN_DIR']).resolve()


def upstream_tools():
    module = ast.parse((ROOT / 'src/calibre/linux.py').read_text(encoding='utf-8'))
    for node in module.body:
        if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'entry_points' for t in node.targets):
            names = []
            for category in node.value.values:
                for entry in category.elts:
                    if isinstance(entry, ast.Constant):
                        names.append(entry.value.split('=')[0].strip())
                    else:
                        assert isinstance(entry, ast.BinOp) and entry.left.id == '__appname__'
                        names.append('calibre')
            return sorted(names)
    raise AssertionError('missing entry_points')


def workflow(folder):
    env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(folder / 'config'), CALIBRE_CACHE_DIRECTORY=str(folder / 'cache'))
    for key in ('CALIBRE_DEVELOP_FROM', 'CALIBRE_OVERRIDE_DATABASE_PATH'):
        env.pop(key, None)

    def run(*args):
        proc = subprocess.run([LAUNCHER, *args], cwd=folder, env=env, capture_output=True, timeout=90)
        if proc.returncode:
            raise RuntimeError(f'{args[0]} exited {proc.returncode}\n{proc.stderr.decode(errors="replace")}')
        return proc.stdout.decode('utf-8')

    tools = upstream_tools()
    public = sorted(
        set(tools) - {'calibre-customize', 'calibre-debug', 'ebook-edit', 'ebook-polish', 'calibre-parallel', 'web2disk', 'ebook-viewer', 'lrfviewer'}
    )
    assert run('--list-tools').splitlines() == public
    assert all((RUNTIME / (tool + ('.exe' if os.name == 'nt' else ''))).is_file() for tool in public)
    for tool in set(tools) - set(public):
        for spelling in ('--help', '-r'):
            proc = subprocess.run([LAUNCHER, tool, spelling], cwd=folder, env=env, capture_output=True)
            assert proc.returncode == 2 and b'unknown calibre tool' in proc.stderr
    for command in [('ebook-convert', '--list-recipes'), ('ebook-convert', 'Example.recipe', 'out.epub'), ('calibredb', 'annotations', '--help', '1')]:
        proc = subprocess.run([LAUNCHER, *command], cwd=folder, env=env, capture_output=True)
        assert proc.returncode != 0, command

    (folder / 'source.html').write_text(
        '<html><head><title>Night Harbor</title></head><body><h1>Harbor</h1><p>Two boats at sunrise.</p></body></html>', encoding='utf-8'
    )
    run('ebook-convert', 'source.html', 'harbor.epub', '--authors', 'A. Reader', '--title', 'Night Harbor')
    with ZipFile(folder / 'harbor.epub') as ebook:
        assert ebook.read('mimetype') == b'application/epub+zip'
        assert any(b'Two boats at sunrise.' in ebook.read(f) for f in ebook.namelist() if f.endswith(('.xhtml', '.html')))

    subprocess.run(
        [RUNTIME / 'calibre-debug', '-c', "from calibre.db.legacy import LibraryDatabase; LibraryDatabase('Library').close()"], cwd=folder, env=env, check=True
    )
    # The server does not advertise this throwaway library via mDNS.
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    url = f'http://127.0.0.1:{port}'
    with (folder / 'server.log').open('wb') as log:
        # The flag is confined to this child, whose only library was just created in
        # TemporaryDirectory. The UI may already own calibre's per-user writer lock.
        server_env = dict(env, CALIBRE_NO_SI_DANGER_DANGER='1')
        proc = subprocess.Popen(
            [LAUNCHER, 'calibre-server', '--listen-on', '127.0.0.1', '--port', str(port), '--disable-use-bonjour', '--enable-local-write', 'Library'],
            cwd=folder,
            env=server_env,
            stdout=log,
            stderr=log,
        )
        try:
            deadline = time.monotonic() + 60
            last_failure = ''
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise RuntimeError((folder / 'server.log').read_text(errors='replace'))
                try:
                    with urllib.request.urlopen(url + '/ajax/library-info', timeout=2) as response:
                        assert json.load(response)['library_map']
                    break
                except (urllib.error.URLError, TimeoutError) as err:
                    last_failure = str(err)
                    time.sleep(0.1)
            else:
                raise RuntimeError(f'Content server did not start: {last_failure}\n' + (folder / 'server.log').read_text(errors='replace'))

            def db(*args):
                return run('calibredb', *args, '--with-library', url)

            db('add', 'harbor.epub')
            assert db('search', 'title:"=Night Harbor"').strip() == '1'
            db('set_metadata', '1', '--field', 'tags:harbor,journey')
            (item,) = json.loads(db('list', '--for-machine', '--fields', 'title,authors,tags'))
            assert item['id'] == 1 and item['title'] == 'Night Harbor' and sorted(item['tags']) == ['harbor', 'journey']
            db('export', '1', '--to-dir', 'export')
            assert len(list((folder / 'export').rglob('*.epub'))) == 1
            with urllib.request.urlopen(url + '/ajax/book/1', timeout=10) as response:
                assert json.load(response)['title'] == item['title']
            with urllib.request.urlopen(url + '/opds', timeout=10) as response:
                assert ET.fromstring(response.read()).tag == '{http://www.w3.org/2005/Atom}feed'
            with urllib.request.urlopen(url + '/get/EPUB/1', timeout=10) as response:
                with ZipFile(io.BytesIO(response.read())) as ebook:
                    assert ebook.read('mimetype') == b'application/epub+zip'
            db('remove', '1')
            assert json.loads(db('list', '--for-machine')) == []
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp:
        workflow(Path(temp))
    print('Verified built-in command inventory, excluded plugin management, EPUB conversion, library CRUD, export, OPDS and book download.')
