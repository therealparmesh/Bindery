"""Compare all mounted-reader deletion profiles eligible for file-only removal with calibre 9.20."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def stock(base):
    from calibre.customize.ui import device_plugins
    from calibre.devices.folder_device.driver import FOLDER_DEVICE_FOR_CONFIG
    from calibre.constants import numeric_version
    assert numeric_version == (9, 20, 0)
    models = {d._config_base_name(): d for d in device_plugins(True) if hasattr(d, '_config_base_name')}
    models['Folder'] = FOLDER_DEVICE_FOR_CONFIG(None)
    for model, rel in json.loads((base/'cases.json').read_text()):
        d = models[model]
        root = base/model/'reference'
        d._main_prefix = str(root) + os.sep
        d.report_progress = lambda *args: None
        d.delete_books([str(root/rel)])


def main():
    crate = Path(__file__).resolve().parents[1]
    subprocess.run(['cargo','build','--quiet','--manifest-path',crate/'Cargo.toml','--example','mounted_fixture'],check=True)
    build=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe=Path(build['target_directory'])/'debug/examples'/('mounted_fixture.exe' if os.name=='nt' else 'mounted_fixture')
    original=Path(os.environ['CALIBRE_BIN_DIR'])/'calibre-debug'
    platform='windows' if os.name=='nt' else ('osx' if sys.platform=='darwin' else 'linux')
    profiles=[r['profile'] for r in json.loads((crate/'data/drivers.json').read_text()) if 'profile' in r and platform in r['platforms']]
    profiles.append(dict(config='Folder',scan_main=[''],formats=['epub'],delete_exts=[],cache='.metadata.calibre'))
    with tempfile.TemporaryDirectory() as tmp:
        base=Path(tmp)
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=str(base/'config'),CALIBRE_CACHE_DIRECTORY=str(base/'cache'))
        env.pop('CALIBRE_DEVELOP_FROM',None)
        cases=[]
        for p in profiles:
            model=p['config']
            if model in ('PRST1','PRS505','KOBO','KOBOTOUCH'):continue
            r=base/model/'native'
            folder=(p['scan_main'] or [''])[0]
            ext=p['formats'][0]
            rel=Path(folder)/('Example.'+ext)
            book=r/rel
            book.parent.mkdir(parents=True,exist_ok=True)
            book.write_bytes(b'removable book')
            (book.parent/('Other.'+ext)).write_bytes(b'preserve')
            for suffix in p['delete_exts']:
                for prefix in (book,book.with_suffix('')):
                    side=Path(str(prefix)+suffix)
                    if side==book:continue
                    if suffix=='.sdr':
                        side.mkdir(exist_ok=True)
                        (side/'page.apnx').write_bytes(b'page map')
                    else:side.write_bytes(b'companion')
            if model in ('ALEX','AZBOOKA'):
                (book.parent/'covers').mkdir(exist_ok=True)
                (book.parent/'covers/Example.png').write_bytes(b'cover')
            (r/p['cache']).write_text(json.dumps([dict(lpath=rel.as_posix(),title='Example',authors=[])]))
            shutil.copytree(r,base/model/'reference')
            cases.append((model,rel.as_posix()))
        (base/'cases.json').write_text(json.dumps(cases))
        subprocess.run([original,str(Path(__file__).resolve()),'stock',base],check=True,env=env)
        for model,rel in cases:
            r=base/model/'native'
            subprocess.run([exe,model,r],check=True,env=dict(env,FIXTURE_REMOVE_BOOK=rel))
            def files(folder):
                return {p.relative_to(folder).as_posix():p.read_bytes() for p in folder.rglob('*') if p.is_file() and not p.name.endswith('metadata.calibre') and p.name!='.rune-device.lock'}
            assert files(r)==files(base/model/'reference'),model
            assert not list(r.glob('.rune-remove-*')),model
        print(f'{len(cases)} mounted removals matched original book and companion files. Unrelated book bytes survived in every case.')


if __name__=='__main__':
    if 'stock' in sys.argv:stock(Path(sys.argv[-1]))
    else:main()
