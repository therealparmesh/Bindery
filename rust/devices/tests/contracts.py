"""Record 9.20 USB profiles twice and replay them against a standalone Rust executable."""
import argparse
import json
import os
from pathlib import Path
import shutil
import shlex
import subprocess
import sys
import tempfile


def original(operation, base):
    from calibre.customize.ui import device_plugins
    from calibre.devices.smart_device_app.driver import SMART_DEVICE_APP
    from calibre.ebooks.metadata.book.base import Metadata
    records=json.loads((base / 'data/drivers.json').read_text())
    simple={r['class'] for r in records if r.get('profile') and (not r['profile']['overrides'] or r['profile']['model_rules'])}
    if operation == 'extensions':
        print(' '.join(SMART_DEVICE_APP.ALL_FORMATS))
        return
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp)
        for dev in device_plugins(True):
            name=type(dev).__module__+'.'+type(dev).__qualname__
            if operation == 'inventory':
                print(name)
                continue
            if name not in simple:
                continue
            prefix=str(root)+os.sep
            dev._main_prefix=dev._card_a_prefix=dev._card_b_prefix=prefix
            if type(dev).__name__ in ('ANDROID','BOOX','TOLINO','NOOK_COLOR','ORIZON'):
                dev.device_being_opened=(0,0,0,'','','')
                import contextlib,io
                with contextlib.redirect_stdout(io.StringIO()):
                    dev.post_open_callback()
            dev.set_progress_reporter(None)
            mi=Metadata('Lumière',['Test Author'])
            mi.author_sort='Author, Test'
            dest=dev._sanity_check({'main':None,'carda':'carda','cardb':'cardb'}[operation],[])
            path=dev.create_upload_path(dest,mi,'Original.txt',create_dirs=False)
            print(name+'\t'+Path(path).relative_to(root).as_posix())


def wrapper():
    op=sys.argv[2] if len(sys.argv)>2 else ''
    if op not in ('inventory','extensions','main','carda','cardb'):
        print('Device contracts: inventory, extensions, main, carda, cardb')
        return
    with tempfile.TemporaryDirectory() as config:
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=config,CALIBRE_IGNORE_CUSTOM_PLUGINS='1')
        env.pop('CALIBRE_DEVELOP_FROM',None)
        env.pop('CALIBRE_RUNE_BUILTINS_ONLY',None)
        exe=Path(env['CALIBRE_BIN_DIR'])/('calibre-debug.exe' if os.name=='nt' else 'calibre-debug')
        result=subprocess.run([exe,Path(__file__).resolve(),'original',op],env=env)
        raise SystemExit(result.returncode)


def replay():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--rust-anything',default=shutil.which('rust-anything') or 'rust-anything')
    args=parser.parse_args()
    crate=Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','device_contract'],check=True)
    meta=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(meta['target_directory'])/'debug/examples'/('device_contract.exe' if os.name=='nt' else 'device_contract')
    with tempfile.TemporaryDirectory() as tmp:
        repo=Path(tmp)
        inputs=repo/'inputs.jsonl'
        inputs.write_text(''.join(json.dumps(dict(name=name,args=[name]))+'\n' for name in ('inventory','extensions','main','carda','cardb')))
        subprocess.run([args.rust_anything,'app','record',repo,'--name','calibre-device-contract','--no-traps','--inputs',inputs,'--',sys.executable,Path(__file__).resolve(),'wrapper'],check=True)
        check=subprocess.run([args.rust_anything,'app','replay',repo,'--build',shlex.quote(str(exe))])
        if check.returncode:
            for f in repo.rglob('*'):
                if f.is_file() and ('diff' in f.name or 'replay' in f.name):
                    print(f.read_text(errors='replace')[:3000])
            raise SystemExit(check.returncode)


if __name__=='__main__':
    if sys.argv[1:2]==['original']:
        original(sys.argv[2],Path(__file__).resolve().parents[1])
    elif sys.argv[1:2]==['wrapper']:
        wrapper()
    else:
        replay()
