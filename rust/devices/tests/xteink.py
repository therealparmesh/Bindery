"""Compare stock X4 firmware behavior through the original driver and native reader.

Set XTEINK_SOURCE to checkout/xteink, and XTEINK_FIXTURE to the cargo-built
xteink_fixture example for native runs. Each case opens a new loopback reader.
"""
import hashlib
import io
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

source = Path(os.environ.get('XTEINK_SOURCE') or Path(__file__).resolve().parents[4] / 'calibre-plugins/xteink')
sys.path.insert(0, str(source / "tests"))
from test_reader import simulated_reader
from reader import connect


def run(case):
    with simulated_reader() as (endpoint, server), tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        body = b'PK' + bytes(range(256)) * 1500
        book = directory / 'source.epub'
        book.write_bytes(body)
        name = 'Café #1 & 2.epub'
        path = '/Shelf/' + name
        if case == 'legacy':
            server.identity = {}
            server.info = b'Version:XTOS 5<br>ID:abc123STA-MAC:00<br>AP-MAC:11'
        if case == 'offline-card':
            server.identity['isOk'] = False
        if case == 'unsafe-name':
            server.files['/..'] = None
        if case == 'unknown-size':
            server.report_size = False
        proc = None
        native = os.environ.get('XTEINK_FIXTURE')
        if native:
            proc = subprocess.Popen([native, endpoint, tmp], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env={**os.environ, "CALIBRE_CONFIG_DIRECTORY": tmp})

        def action(op, **args):
            nonlocal reader, identity
            if proc:
                print(json.dumps(dict(op=op, **args)), file=proc.stdin, flush=True)
                reply = json.loads(proc.stdout.readline())
                return reply.get('value', 'error')
            try:
                if op == 'connect':
                    reader, identity = connect(endpoint)
                    return identity
                if op == 'check':
                    return True if reader.identify() == identity else 'error'
                if op == 'files':
                    return [[x.name, x.folder, x.size] for x in reader.files(args['directory'])]
                if op == 'upload':
                    with book.open('rb') as stream:
                        return reader.upload(args['directory'], args['name'], stream)
                if op == 'download':
                    out = io.BytesIO()
                    reader.download(path, out, expected_size=len(body))
                    return hashlib.sha256(out.getvalue()).hexdigest()
                if op == 'remove':
                    entry = reader.lookup(args['directory'], args['name'])
                    reader.delete(args['directory'], entry)
                    return True
                raise AssertionError(op)
            except (ValueError, OSError, __import__('http.client').client.HTTPException):
                return 'error'

        reader = identity = None
        try:
            values = [action('connect')]
            if case == 'identity-change':
                server.identity['id'] = 'another-reader'
                values += [action('check')]
            elif case == 'unsafe-name':
                values += [action('files', directory='/')]
            elif case not in ('legacy', 'offline-card'):
                if case == 'missing-folder':
                    server.files.clear()
                if case in ('silent failure', 'short write', 'drop connection', 'error', 'corrupt'):
                    server.behavior = case
                values += [action('upload', directory='/Shelf', name=name)]
                if case in ('roundtrip', 'unknown-size'):
                    values += [action('upload', directory='/Shelf', name=name),
                               action('upload', directory='/Shelf', name=name.upper()),
                               action('files', directory='/Shelf'), action('download')]
                    if case == 'unknown-size':
                        server.behavior = 'silent failure'
                        values += [action('remove', directory='/Shelf', name=name)]
                        server.behavior = 'ok'
                    values += [action('remove', directory='/', name='Shelf')]
            return {'output': values, 'posts': server.posts, 'card': {
                p: hashlib.sha256(data).hexdigest() if data is not None else None
                for p, data in sorted(server.files.items())
            }}
        finally:
            if proc:
                proc.stdin.close()
                assert proc.wait(timeout=5) == 0


CASES = ['roundtrip', 'unknown-size', 'legacy', 'offline-card', 'identity-change', 'missing-folder', 'unsafe-name',
         'silent failure', 'short write', 'drop connection', 'error', 'corrupt']

if __name__ == '__main__':
    if '--compare' in sys.argv:
        crate=Path(__file__).resolve().parents[1]
        native=Path(os.environ.get('XTEINK_FIXTURE') or crate/'target/debug/examples/xteink_fixture').resolve()
        if '--rust-anything' in sys.argv:
            import shlex
            import shutil
            tool=sys.argv[sys.argv.index('--rust-anything')+1]
            with tempfile.TemporaryDirectory() as temp:
                root=Path(temp)
                script=shutil.copy2(__file__,root/'xteink.py')
                inputs=root/'cases.jsonl'
                inputs.write_text(''.join(json.dumps(dict(name=n.replace(' ','-'),args=[n]))+'\n' for n in CASES))
                env={**os.environ,'XTEINK_SOURCE':str(source.resolve())}
                env.pop('XTEINK_FIXTURE',None)
                subprocess.run([tool,'app','record',root,'--name','xteink','--no-traps','--inputs',inputs,'--',sys.executable,'xteink.py'],env=env,check=True)
                env['XTEINK_FIXTURE']=str(native)
                subprocess.run([tool,'app','replay',root,'--build',shlex.join([sys.executable,'xteink.py'])],env=env,check=True)
        else:
            for case in CASES:
                os.environ.pop('XTEINK_FIXTURE',None)
                original=run(case)
                os.environ['XTEINK_FIXTURE']=str(native)
                actual=run(case)
                assert actual==original, (case,original,actual)
            print(f'{len(CASES)} stock firmware cases matched.')
    else:
        print(json.dumps(run(sys.argv[1]), ensure_ascii=True, sort_keys=True))
