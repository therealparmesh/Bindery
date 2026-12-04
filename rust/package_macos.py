"""Package the native Rust desktop and command-line programs for the current Mac."""
import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
from package_notices import write_notices

RUST = Path(__file__).resolve().parent
ROOT = RUST.parent


def build(crate, binary):
    manifest = RUST / crate / 'Cargo.toml'
    env = dict(os.environ)
    env.setdefault('CARGO_TARGET_DIR', str(RUST / 'desktop/target'))
    subprocess.run(['cargo', 'build', '--locked', '--release', '--manifest-path', manifest,
                    '--bin', binary], env=env, check=True)
    metadata = subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1',
                                        '--manifest-path', manifest], env=env)
    return Path(json.loads(metadata)['target_directory']) / 'release' / binary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, default=RUST / 'dist/Standalone/macOS/Calibre Rune.app')
    args = parser.parse_args()
    if sys.platform != 'darwin':
        parser.error('Build this bundle on macOS.')
    output = args.output.absolute()
    if output.exists():
        parser.error(f'Output exists: {output}. Choose a new --output.')
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as stage:
        app = Path(stage) / output.name
        mac = app / 'Contents/MacOS'
        resources = app / 'Contents/Resources'
        mac.mkdir(parents=True)
        resources.mkdir()
        for crate, binary in [('desktop', 'calibre-rune'), ('app', 'calibre-cli')]:
            shutil.copy2(build(crate, binary), mac / binary)
            subprocess.run(['codesign', '--force', '--sign', '-', mac / binary], check=True)
        tools = subprocess.check_output([mac / 'calibre-cli', '--list-tools'], text=True)
        for name in tools.splitlines():
            if Path(name).name != name:
                raise ValueError(f'Invalid command name: {name}')
            (mac / name).symlink_to('calibre-cli')
        write_notices(resources / 'Third-party notices.txt')
        shutil.copy2(ROOT / 'LICENSE', resources)
        shutil.copy2(RUST / 'formats/assets/Inter-LICENSE.txt', resources)
        icons = Path(stage) / 'calibre.iconset'
        icons.mkdir()
        for size in (16, 32, 128, 256, 512):
            for scale, suffix in [(1, ''), (2, '@2x')]:
                pixels = str(size * scale)
                subprocess.run(['sips', '-z', pixels, pixels, ROOT / 'resources/images/lt.png',
                                '--out', icons / f'icon_{size}x{size}{suffix}.png'],
                               stdout=subprocess.DEVNULL, check=True)
        subprocess.run(['iconutil', '-c', 'icns', icons, '-o', resources / 'calibre.icns'], check=True)
        info = dict(CFBundlePackageType='APPL', CFBundleDisplayName='Calibre Rune',
                    CFBundleName='Calibre Rune', CFBundleIdentifier='local.calibre.rune',
                    CFBundleShortVersionString='0.2.0', CFBundleVersion='2',
                    CFBundleIconFile='calibre.icns', CFBundleExecutable='calibre-rune',
                    NSHighResolutionCapable=True,
                    NSLocalNetworkUsageDescription='Connect to an ebook reader and share your library.',
                    NSBonjourServices=['_calibresmartdeviceapp._tcp', '_calibre._tcp', '_stanza._tcp'])
        (app / 'Contents/Info.plist').write_bytes(plistlib.dumps(info))
        subprocess.run(['codesign', '--force', '--sign', '-', app], check=True)
        subprocess.run(['codesign', '--verify', '--deep', '--strict', app], check=True)
        app.rename(output)
    print(output)


if __name__ == '__main__':
    main()
