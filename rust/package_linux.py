"""Bundle the native Linux Rune desktop, helpers, and matching unpacked calibre runtime."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


RUST = Path(__file__).resolve().parent
ROOT = RUST.parent
PROGRAMS = {
    'calibre-rune': 'desktop',
    'calibre-compat': 'app',
    'calibre-device-scan': 'devices',
    'calibre-palmdoc': 'palmdoc',
    'calibre-textile': 'textile-punctuation',
}


def build(program, crate):
    manifest = RUST / crate / 'Cargo.toml'
    args = ['cargo', 'build', '--locked', '--release', '--manifest-path', manifest, '--bin', program]
    if program == 'calibre-textile':
        args.append('--no-default-features')
    subprocess.run(args, check=True)
    meta = subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1', '--manifest-path', manifest])
    return Path(json.loads(meta)['target_directory']) / 'release' / program


def launcher(program):
    return f'''#!/bin/sh
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || exit 1
export CALIBRE_BIN_DIR="$root/runtime"
export CALIBRE_DEVELOP_FROM="$root/src"
export CALIBRE_RUST_USB_SCAN="$root/bin/calibre-device-scan"
export CALIBRE_PALMDOC_HELPER="$root/bin/calibre-palmdoc"
export CALIBRE_TEXTILE_HELPER="$root/bin/calibre-textile"
export CALIBRE_IGNORE_CUSTOM_PLUGINS=1
export CALIBRE_RUNE_BUILTINS_ONLY=1
export CALIBRE_NO_LIVE_MODULES=1
exec "$root/bin/{program}" "$@"
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('runtime', type=Path, help='Original calibre 9.20.0 Linux distribution, unpacked')
    parser.add_argument('--output', type=Path, default=RUST / 'dist/Calibre-Rune')
    parser.add_argument('--bin-dir', type=Path, help='Directory of the five prebuilt native binaries to bundle')
    args = parser.parse_args()
    if not sys.platform.startswith('linux'):
        parser.error('Build on Linux with the runtime for the same architecture.')
    output = args.output.absolute()
    runtime = args.runtime.resolve()
    if output.exists() or output.is_symlink():
        parser.error(f'Output already exists: {output}')
    for inputs in (runtime, ROOT / 'src', ROOT / 'resources/content-server'):
        if output.resolve().is_relative_to(inputs.resolve()):
            parser.error(f'Choose an output directory outside the package inputs: {inputs}')
    debug = runtime / 'calibre-debug'
    if not debug.is_file():
        parser.error(f'Missing runtime executable: {debug}')
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as scratch:
        tmp = Path(scratch)
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(tmp / 'config'), CALIBRE_CACHE_DIRECTORY=str(tmp / 'cache'),
                   CALIBRE_IGNORE_CUSTOM_PLUGINS='1', CALIBRE_RUNE_BUILTINS_ONLY='1', QT_QPA_PLATFORM='offscreen')
        env.pop('CALIBRE_DEVELOP_FROM', None)
        version = subprocess.check_output([debug, '--version'], env=env, text=True).strip()
        if version not in {'calibre-debug (calibre 9.20)', 'calibre-debug (calibre 9.20.0)'}:
            parser.error(f'Expected calibre 9.20.0, got {version}')
        package = tmp / 'package'
        binaries = package / 'bin'
        binaries.mkdir(parents=True)
        for program, crate in PROGRAMS.items():
            source = args.bin_dir / program if args.bin_dir else build(program, crate)
            shutil.copy2(source, binaries / program)
        ignore = shutil.ignore_patterns('__pycache__', '*.pyc', '.DS_Store')
        shutil.copytree(ROOT / 'src', package / 'src', symlinks=True, ignore=ignore)
        shutil.copytree(runtime, package / 'runtime', symlinks=True)
        shutil.copy2(ROOT / 'LICENSE', package / 'LICENSE')
        # Compile the distribution's own content-server interface inside the
        # staging tree so even a read-only source checkout can be packaged.
        assets = package / 'resources/content-server'
        shutil.copytree(ROOT / 'resources/content-server', assets, ignore=shutil.ignore_patterns('index-generated.html', '*.map'))
        (package / 'imgsrc').symlink_to(ROOT / 'imgsrc', target_is_directory=True)
        env['CALIBRE_DEVELOP_FROM'] = str(package / 'src')
        subprocess.run([debug, '-c', 'import os; from calibre.build_forms import build_forms; '
                        'build_forms(os.environ["CALIBRE_DEVELOP_FROM"], check_icons=False)'],
                       check=True, env=dict(env, CALIBRE_FORCE_BUILD_UI_FORMS='1'), cwd=package)
        (package / 'src/.calibre-rune-prebuilt-forms').touch()
        subprocess.run([debug, '-c', 'from calibre.utils.rapydscript import compile_srv; compile_srv()'],
                       check=True, env=env, cwd=package)
        (package / 'imgsrc').unlink()
        for executable in ('calibre-rune', 'calibre-compat'):
            script = package / executable
            script.write_text(launcher(executable))
            script.chmod(0o755)
        package.rename(output)
    print(output)


if __name__ == '__main__':
    main()
