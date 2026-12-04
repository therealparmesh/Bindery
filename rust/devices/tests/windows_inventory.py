"""Compare every Windows registration and default USB path with official calibre 9.20.

On Windows pass --calibre-debug C:\\...\\calibre-debug.exe. On macOS or Linux,
supply --wine /path/to/wine and the extracted official Windows executable.
All configuration and simulated main/card volumes are temporary.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--calibre-debug',required=True,type=Path)
    parser.add_argument('--wine',type=Path)
    args=parser.parse_args()
    crate=Path(__file__).resolve().parents[1]
    manifest=crate/'Cargo.toml'
    subprocess.run(['cargo','build','--locked','--manifest-path',manifest,'--example','device_contract'],check=True)
    metadata=json.loads(subprocess.check_output(['cargo','metadata','--format-version','1','--no-deps','--manifest-path',manifest]))
    fixture=Path(metadata['target_directory'])/'debug/examples'/('device_contract.exe' if os.name=='nt' else 'device_contract')
    cmd=[args.wine.resolve(),args.calibre_debug.resolve()] if args.wine else [args.calibre_debug.resolve()]
    windows_path=lambda p: ('Z:'+str(p).replace('/','\\')) if args.wine else str(p)
    with tempfile.TemporaryDirectory() as tmp:
        root=Path(tmp).resolve()
        env=dict(os.environ,CALIBRE_CONFIG_DIRECTORY=windows_path(root/'profile'),
                 CALIBRE_CACHE_DIRECTORY=windows_path(root/'cache'),CALIBRE_IGNORE_CUSTOM_PLUGINS='1')
        env.pop('CALIBRE_DEVELOP_FROM',None)
        env.pop('CALIBRE_RUNE_BUILTINS_ONLY',None)
        if args.wine:
            env.update(WINEPREFIX=str(root/'wine'),WINEDEBUG='-all',WINEDLLOVERRIDES='mscoree,mshtml,winemenubuilder.exe=d')
            subprocess.run([args.wine,'wineboot','-i'],cwd=root,env=env,check=True,timeout=180,stdout=subprocess.DEVNULL)
        def original(code):
            return subprocess.check_output([*cmd,'-c',code],cwd=root,env=env,text=True,encoding='utf-8',timeout=150)
        try:
            version=original('from calibre.constants import numeric_version;print(list(numeric_version))')
            assert '[9, 20, 0]' in version
            for case in ('inventory','main','carda','cardb'):
                code=f'import runpy;from pathlib import Path;runpy.run_path({windows_path(crate/"tests/contracts.py")!r})["original"]({case!r},Path({windows_path(crate)!r}))'
                stock=[s for s in original(code).splitlines() if s.startswith('calibre.devices.')]
                native=subprocess.check_output([fixture,case],text=True,env={**os.environ,'CALIBRE_CONTRACT_PLATFORM':'windows'}).splitlines()
                assert len(stock)==(106 if case=='inventory' else 103),(case,len(stock))
                assert stock==native,(case,[p for p in zip(stock,native) if p[0]!=p[1]][:5])
                print(f'Windows {case}: all {len(stock)} matched, including MiBuk Wolder.',flush=True)
        finally:
            if args.wine:subprocess.run([args.wine.resolve().parent/'wineserver','-k'],env=env,timeout=30)


if __name__=='__main__':
    main()
