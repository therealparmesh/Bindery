"""Build the local Rune application with the exact matching calibre macOS runtime."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile

RUST = Path(__file__).resolve().parent
ROOT = RUST.parent


def build(crate, binary, extra=()):
    manifest = RUST / crate / 'Cargo.toml'
    subprocess.run(['cargo', 'build', '--locked', '--release', '--manifest-path', manifest, '--bin', binary, *extra], check=True)
    data = subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1', '--manifest-path', manifest])
    return Path(json.loads(data)['target_directory']) / 'release' / binary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('runtime', type=Path, help='Original calibre 9.20.0 .app')
    parser.add_argument('--output', type=Path, default=RUST / 'dist' / 'Calibre Rune.app')
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('macOS is required')
    runtime = args.runtime.resolve()
    output = args.output.absolute()
    if output.exists():
        parser.error(f'Output exists: {output}. Choose a new --output to keep the existing build.')
    debug = runtime / 'Contents/MacOS/calibre-debug'
    with tempfile.TemporaryDirectory() as config:
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=config, CALIBRE_IGNORE_CUSTOM_PLUGINS='1')
        env.pop('CALIBRE_DEVELOP_FROM', None)
        version = subprocess.check_output([debug, '--version'], env=env, text=True).strip()
        if version not in {'calibre-debug (calibre 9.20)', 'calibre-debug (calibre 9.20.0)'}:
            parser.error(f'Expected calibre 9.20.0, got {version}')
        env.update(CALIBRE_DEVELOP_FROM=str(ROOT / 'src'), QT_QPA_PLATFORM='offscreen')
        compile_resources = (
            'import os; from calibre.build_forms import build_forms; '
            'build_forms(os.environ["CALIBRE_DEVELOP_FROM"], summary=True, check_icons=False); '
            'from calibre.utils.rapydscript import compile_srv; compile_srv()'
        )
        subprocess.run([debug, '-c', compile_resources], env=env, cwd=ROOT, check=True)
    programs = {
        'calibre-rune-bin': build('desktop', 'calibre-rune'),
        'calibre-compat': build('app', 'calibre-compat'),
        'calibre-palmdoc': build('palmdoc', 'calibre-palmdoc'),
        'calibre-textile': build('textile-punctuation', 'calibre-textile', ('--no-default-features',)),
    }
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as stage:
        app = Path(stage) / 'Calibre Rune.app'
        mac = app / 'Contents/MacOS'
        resources = app / 'Contents/Resources'
        mac.mkdir(parents=True)
        resources.mkdir()
        for name, binary in programs.items():
            shutil.copy2(binary, mac / name)
        subprocess.run(['/usr/bin/ditto', runtime, resources / 'calibre.app'], check=True)
        shutil.copytree(ROOT / 'src', resources / 'calibre-src', symlinks=True, ignore=shutil.ignore_patterns('__pycache__', '*.pyc', '.DS_Store'))
        source = resources / 'calibre-src'
        for form in (source / 'calibre/gui2').rglob('*.ui'):
            if not form.with_name(form.stem + '_ui.py').is_file():
                raise RuntimeError(f'Missing compiled form for {form.name}')
        (source / '.calibre-rune-prebuilt-forms').touch()
        # The upstream resource resolver falls back to the original bundle for the rest.
        web = resources / 'resources/content-server'
        web.mkdir(parents=True)
        for filename in ('index-generated.html', 'index.js.map'):
            shutil.copy2(ROOT / 'resources/content-server' / filename, web)
        shutil.copy2(runtime / 'Contents/Resources/calibre.icns', resources)
        shutil.copy2(ROOT / 'LICENSE', resources / 'calibre-LICENSE')
        plist = dict(CFBundlePackageType='APPL', CFBundleDisplayName='Calibre Rune',
                     CFBundleName='Calibre Rune', CFBundleIdentifier='local.calibre.rune',
                     CFBundleShortVersionString='0.1.0', CFBundleVersion='1',
                     CFBundleIconFile='calibre.icns', CFBundleExecutable='calibre-rune',
                     NSHighResolutionCapable=True, NSLocalNetworkUsageDescription='Connect to your wireless ebook reader and advertise the calibre device connection.',
                     NSBonjourServices=['_calibresmartdeviceapp._tcp', '_calibre._tcp', '_stanza._tcp'])
        (app / 'Contents/Info.plist').write_bytes(plistlib.dumps(plist))
        launcher = mac / 'calibre-rune'
        launcher.write_text('''#!/bin/sh
bin=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 1
export CALIBRE_BIN_DIR="$bin/../Resources/calibre.app/Contents/MacOS"
export CALIBRE_DEVELOP_FROM="$bin/../Resources/calibre-src"
export CALIBRE_PALMDOC_HELPER="$bin/calibre-palmdoc"
export CALIBRE_TEXTILE_HELPER="$bin/calibre-textile"
export CALIBRE_IGNORE_CUSTOM_PLUGINS=1
export CALIBRE_RUNE_BUILTINS_ONLY=1
exec "$bin/calibre-rune-bin" "$@"
''')
        launcher.chmod(0o755)
        subprocess.run(['codesign', '--force', '--sign', '-', app], check=True)
        subprocess.run(['codesign', '--verify', '--strict', app], check=True)
        app.rename(output)
    print(output)


if __name__ == '__main__':
    main()
