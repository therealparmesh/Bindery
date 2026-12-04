"""Package the standalone Linux Rust desktop and command-line tools."""
import argparse
import json
import os
import platform
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

from package_notices import write_notices

RUST = Path(__file__).resolve().parent
COMMANDS = ('calibredb', 'ebook-convert', 'ebook-meta', 'fetch-ebook-metadata',
            'calibre-server', 'calibre-smtp', 'calibre-import', 'calibre-repair', 'ebook-device', 'markdown-calibre', 'calibre-complete')
PROGRAMS = {'calibre-rune': 'desktop', 'calibre-cli': 'app'}
MACHINES = {'aarch64': 183, 'x86_64': 62}


def build(name, crate, target):
    manifest = RUST / crate / 'Cargo.toml'
    opts = ['--target', target] if target else []
    subprocess.run(['cargo', 'build', '--locked', '--release', '--manifest-path', manifest,
                    '--bin', name, *opts], check=True)
    raw = subprocess.check_output(['cargo', 'metadata', '--format-version', '1', '--no-deps', '--manifest-path', manifest])
    root = Path(json.loads(raw)['target_directory'])
    return root / (target or '') / 'release' / name


def check_elf(binary, arch):
    with binary.open('rb') as handle:
        header = handle.read(20)
    if len(header) != 20 or header[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<H', header, 18)[0] != MACHINES[arch]:
        raise ValueError(f'{binary} is not a 64-bit Linux {arch} executable')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', choices=tuple(a + '-unknown-linux-gnu' for a in MACHINES))
    parser.add_argument('--bin-dir', type=Path, help='Directory containing previously built, target-native executables')
    parser.add_argument('--output', type=Path, help='Output .tar.gz archive')
    args = parser.parse_args()
    arch = args.target.split('-')[0] if args.target else platform.machine()
    if arch not in MACHINES or (sys.platform != 'linux' and not args.target):
        parser.error('Specify the Linux target, or build on a supported Linux host.')
    folder = f'calibre-rune-standalone-linux-{arch}'
    archive = (args.output or RUST / 'dist' / 'Standalone' / 'Linux' / (folder + '.tar.gz')).absolute()
    archive.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=archive.parent) as scratch:
        stage = Path(scratch) / folder
        stage.mkdir()
        for name, crate in PROGRAMS.items():
            binary = args.bin_dir / name if args.bin_dir else build(name, crate, args.target)
            check_elf(binary, arch)
            dest = stage / name
            shutil.copyfile(binary, dest)
            dest.chmod(0o755)
        for command in COMMANDS:
            (stage / command).symlink_to('calibre-cli')
        shutil.copyfile(RUST.parent / 'LICENSE', stage / 'LICENSE')
        shutil.copyfile(RUST / 'LINUX.md', stage / 'README.md')
        write_notices(stage / 'Third-party notices.txt', args.target or f'{arch}-unknown-linux-gnu')
        temp_archive = Path(scratch) / 'package.tar.gz'
        with tarfile.open(temp_archive, 'w:gz', compresslevel=6) as out:
            out.add(stage, arcname=folder)
        os.replace(temp_archive, archive)
    print(archive)


if __name__ == '__main__':
    main()
