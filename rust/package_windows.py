"""Build the standalone native Windows x64 Calibre Rune desktop and CLI archive."""
import argparse
import json
import os
import shutil
import struct
import subprocess
import tempfile
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

from package_notices import write_notices

RUST = Path(__file__).resolve().parent
ROOT = RUST.parent
NAME = 'Calibre-Rune-Standalone-Windows-x64'
PROGRAMS = {'calibre-rune': 'desktop', 'calibre-cli': 'app'}
README = '''Calibre Rune for Windows x64

Extract this folder and open calibre-rune.exe. To select an existing library,
open a terminal in the extracted folder and run:

    calibre-rune.exe --library "D:\\Books\\Calibre Library"

The desktop and command line are standalone Rust programs. To see the command-line
tools included in this build:

    calibre-cli.exe --list-tools

The binaries were cross-compiled for Windows x64. Windows GUI rendering and
physical USB/MTP/wireless transfers require testing on actual Windows systems.
'''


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
            raise ValueError(f'Expected a PE32+ executable at {path}')


def build(target: str, stage: Path) -> None:
    env = dict(os.environ, CARGO_PROFILE_RELEASE_STRIP='symbols')
    env.setdefault('CARGO_TARGET_DIR', str(RUST / 'desktop/target'))
    for binary, crate in PROGRAMS.items():
        manifest = RUST / crate / 'Cargo.toml'
        subprocess.run(['cargo', 'build', '--locked', '--release', '--target', target, '--manifest-path', manifest, '--bin', binary],
                       env=env, check=True)
        metadata = subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1', '--manifest-path', manifest], env=env)
        exe = Path(json.loads(metadata)['target_directory']) / target / 'release' / (binary + '.exe')
        check_executable(exe)
        shutil.copy2(exe, stage / exe.name)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', choices=['x86_64-pc-windows-gnu', 'x86_64-pc-windows-msvc'], default='x86_64-pc-windows-gnu')
    parser.add_argument('--output', type=Path, default=RUST / 'dist' / 'Standalone' / 'Windows' / (NAME + '.zip'))
    args = parser.parse_args()
    output = args.output.absolute()
    if output.exists():
        parser.error(f'Output already exists: {output}. Choose a new --output.')
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        scratch = Path(work)
        stage = scratch / NAME
        stage.mkdir()
        build(args.target, stage)
        write_notices(stage / "Third-party notices.txt", args.target)
        shutil.copy2(ROOT / 'LICENSE', stage)
        shutil.copy2(RUST / 'formats/assets/Inter-LICENSE.txt', stage)
        (stage / 'README.txt').write_bytes(README.replace('\n', '\r\n').encode('ascii'))
        archive = scratch / 'package.zip'
        with ZipFile(archive, 'w', compression=ZIP_DEFLATED, compresslevel=6) as z:
            for path in sorted(stage.iterdir()):
                z.write(path, path.name)
        with ZipFile(archive) as z:
            damaged = z.testzip()
            if damaged:
                raise ValueError(f'ZIP verification failed for {damaged}')
        archive.rename(output)
    print(output)


if __name__ == '__main__':
    main()
