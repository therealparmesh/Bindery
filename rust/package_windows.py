"""Build the Windows x64 companion ZIP with a matching calibre runtime on the build host."""
import argparse
import json
import os
import shutil
import struct
import subprocess
import tempfile
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

from package_linux import PROGRAMS

RUST = Path(__file__).resolve().parent
ROOT = RUST.parent
NAME = 'Calibre-Rune-Windows-x64'
README = '''Calibre Rune for Windows x64

Install the 64-bit Windows release of calibre 9.20.0 and fully extract this ZIP.
Open calibre-rune.cmd. To pick a library explicitly, run this in Command Prompt:

    calibre-rune.cmd --library "C:\\Books\\Calibre Library"

For the compatibility command line:

    calibre-compat.cmd calibredb --version

The launchers look in %ProgramFiles%\\Calibre2. For a different installation,
set CALIBRE_BIN_DIR to its executable directory in the same shell before launch.
The runtime is checked before opening the desktop or invoking a calibre command.
Keep the bin, src and resources directories next to both launchers when moving
the application. The bundle uses calibre's normal library and settings paths.

This archive was cross-built for Windows x64. Windows desktop rendering and
physical USB/MTP devices still need on-device testing.
'''


def build(program: str, crate: str, target: str) -> Path:
    manifest = RUST / crate / 'Cargo.toml'
    args = ['cargo', 'build', '--locked', '--release', '--target', target, '--manifest-path', manifest, '--bin', program]
    if program == 'calibre-textile':
        args.append('--no-default-features')
    subprocess.run(args, env=dict(os.environ, CARGO_PROFILE_RELEASE_STRIP='symbols'), check=True)
    metadata = subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1', '--manifest-path', manifest])
    return Path(json.loads(metadata)['target_directory']) / target / 'release' / (program + '.exe')


def check_executable(path: Path) -> None:
    with path.open('rb') as f:
        if f.read(2) != b'MZ':
            raise ValueError(f'Expected a Windows executable at {path}')
        f.seek(0x3c)
        f.seek(int.from_bytes(f.read(4), 'little'))
        if f.read(6) != b'PE\0\0' + struct.pack('<H', 0x8664):
            raise ValueError(f'Expected an AMD64 PE executable at {path}')
        f.seek(18, 1)
        if f.read(2) != struct.pack('<H', 0x20b):
            raise ValueError(f'Expected a PE32+ image at {path}')


def launcher(program: str) -> str:
    lines = [
        '@echo off',
        'setlocal EnableExtensions DisableDelayedExpansion',
        'if not defined CALIBRE_BIN_DIR if defined ProgramW6432 set "CALIBRE_BIN_DIR=%ProgramW6432%\\Calibre2"',
        'if not defined CALIBRE_BIN_DIR set "CALIBRE_BIN_DIR=%ProgramFiles%\\Calibre2"',
        'set "CALIBRE_DEVELOP_FROM=%~dp0src"',
        'set "CALIBRE_PALMDOC_HELPER=%~dp0bin\\calibre-palmdoc.exe"',
        'set "CALIBRE_TEXTILE_HELPER=%~dp0bin\\calibre-textile.exe"',
        'set "CALIBRE_RUNE_BUILTINS_ONLY=1"',
        'set "CALIBRE_IGNORE_CUSTOM_PLUGINS=1"',
        'set "CALIBRE_NO_LIVE_MODULES=1"',
    ]
    if program == 'calibre-rune':
        lines += [
            '"%~dp0bin\\calibre-compat.exe" calibredb --version >nul',
            'if errorlevel 1 exit /b 1',
        ]
    lines += [f'"%~dp0bin\\{program}.exe" %*', 'exit /b %errorlevel%']
    return '\r\n'.join(lines) + '\r\n'


def compile_interface(package: Path, debug: Path, scratch: Path) -> None:
    env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(scratch / 'config'), CALIBRE_CACHE_DIRECTORY=str(scratch / 'cache'),
               CALIBRE_IGNORE_CUSTOM_PLUGINS='1', CALIBRE_RUNE_BUILTINS_ONLY='1', CALIBRE_NO_LIVE_MODULES='1',
               PYTHONDONTWRITEBYTECODE='1', QT_QPA_PLATFORM='offscreen')
    env.pop('CALIBRE_DEVELOP_FROM', None)
    version = subprocess.check_output([debug, '--version'], env=env, text=True).strip().replace('calibre-debug.exe ', 'calibre-debug ')
    if version not in {'calibre-debug (calibre 9.20)', 'calibre-debug (calibre 9.20.0)'}:
        raise ValueError(f'Expected calibre 9.20.0 for resource compilation, found {version}')
    src = package / 'src'
    ignore = shutil.ignore_patterns('__pycache__', '*.pyc', '.DS_Store', '.calibre-rune-prebuilt-forms')
    shutil.copytree(ROOT / 'src', src, ignore=ignore)
    web = package / 'resources/content-server'
    shutil.copytree(ROOT / 'resources/content-server', web, ignore=shutil.ignore_patterns('index-generated.html', '*.map'))
    shutil.copytree(ROOT / 'imgsrc/srv', package / 'imgsrc/srv', ignore=ignore)
    env['CALIBRE_DEVELOP_FROM'] = str(src)
    subprocess.run([debug, '-c', ('import os; from calibre.build_forms import build_forms; '
                    'build_forms(os.environ["CALIBRE_DEVELOP_FROM"], check_icons=False, summary=True)')],
                   env=dict(env, CALIBRE_FORCE_BUILD_UI_FORMS='1'), cwd=package, check=True)
    forms = list((src / 'calibre/gui2').rglob('*.ui'))
    if not forms or not all(f.with_name(f.stem + '_ui.py').is_file() for f in forms):
        raise ValueError('Missing compiled calibre UI forms')
    # PyQt's generated header embeds the absolute scratch directory.
    for form in forms:
        compiled = form.with_name(form.stem + '_ui.py')
        header, newline, content = compiled.read_bytes().partition(b'\n')
        if header.startswith(b'# Form implementation generated from reading ui file '):
            relative = form.relative_to(package).as_posix()
            compiled.write_bytes(f'# Form implementation generated from reading ui file {relative!r}'.encode() + newline + content)
    subprocess.run([debug, '-c', 'from calibre.utils.rapydscript import compile_srv; compile_srv()'],
                   env=dict(env, CALIBRE_WORKER='1'), cwd=package, check=True)
    if not all((web / name).is_file() for name in ('index-generated.html', 'index.js.map')):
        raise ValueError('Missing compiled content-server resources')
    # External RapydScript writes absolute build paths into its source map.
    source_map = web / 'index.js.map'
    mapping = json.loads(source_map.read_bytes())
    for i, entry in enumerate(mapping['sources']):
        path = entry.replace('\\', '/')
        if '/src/pyj/' in path:
            mapping['sources'][i] = '../../src/pyj/' + path.rsplit('/src/pyj/', 1)[1]
        elif '/rapydscript-ng/src/lib/' in path:
            mapping['sources'][i] = 'rapydscript-ng/src/lib/' + path.rsplit('/rapydscript-ng/src/lib/', 1)[1]
    source_map.write_text(json.dumps(mapping, separators=(',', ':')), encoding='utf-8')
    (src / '.calibre-rune-prebuilt-forms').touch()
    subprocess.run([debug, '-c',
                    ('import os; from pathlib import Path; from calibre.constants import rune_prebuilt_assets; '
                    'from calibre.utils.resources import get_path; '
                    'src = Path(os.environ["CALIBRE_DEVELOP_FROM"]); '
                    'assert rune_prebuilt_assets and (src / ".calibre-rune-prebuilt-forms").is_file(); '
                    'html = Path(get_path("content-server/index-generated.html")); '
                    'assert html.samefile(src.parent / "resources/content-server/index-generated.html"); '
                    'assert b"is_rune" in html.read_bytes()')],
                   env=env, cwd=package, check=True)
    shutil.rmtree(package / 'imgsrc')
    print(f'Compiled {len(forms)} interface forms and verified the content-server interface')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('calibre_debug', type=Path, help='Runnable calibre 9.20.0 calibre-debug executable on this build host')
    parser.add_argument('--target', choices=['x86_64-pc-windows-gnu', 'x86_64-pc-windows-msvc'], default='x86_64-pc-windows-gnu')
    parser.add_argument('--output', type=Path, default=RUST / 'dist' / (NAME + '.zip'))
    args = parser.parse_args()
    output = args.output.absolute()
    if output.exists():
        parser.error(f'Output already exists: {output}. Choose a new --output.')
    debug = args.calibre_debug.resolve()
    if not debug.is_file():
        parser.error(f'Missing executable: {debug}')
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        scratch = Path(work)
        package = scratch / NAME
        binaries = package / 'bin'
        binaries.mkdir(parents=True)
        compile_interface(package, debug, scratch)
        for program, crate in PROGRAMS.items():
            binary = build(program, crate, args.target)
            check_executable(binary)
            shutil.copy2(binary, binaries / binary.name)
        for program in ('calibre-rune', 'calibre-compat'):
            (package / (program + '.cmd')).write_bytes(launcher(program).encode('ascii'))
        (package / 'README.txt').write_bytes(README.replace('\n', '\r\n').encode('ascii'))
        shutil.copy2(ROOT / 'LICENSE', package)
        archive = scratch / output.name
        with ZipFile(archive, 'w', compression=ZIP_DEFLATED, compresslevel=6) as z:
            for p in sorted(package.rglob('*')):
                if p.is_file() and p.suffix != '.pyc' and '__pycache__' not in p.parts:
                    z.write(p, p.relative_to(package).as_posix())
        with ZipFile(archive) as z:
            damaged = z.testzip()
            if damaged:
                raise ValueError(f'ZIP verification failed for {damaged}')
        archive.rename(output)
    print(output)


if __name__ == '__main__':
    main()
