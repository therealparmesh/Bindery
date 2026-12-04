"""Exercise the real calibre driver registry, transfer pipeline and Linux USB descriptor parser.

CALIBRE_BIN_DIR=/path/to/calibre/binaries python3 rust/devices/tests/verify.py
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile


crate = Path(__file__).resolve().parents[1]
source = crate.parents[1] / 'src'
extension = '.exe' if os.name == 'nt' else ''


def run(args, env):
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    if result.returncode:
        raise RuntimeError(f'{args[0]} {args[1]} failed: {result.stdout.decode()}\n{result.stderr.decode()}')
    return result.stdout.decode()


def main():
    bindir = os.environ.get('CALIBRE_BIN_DIR')
    debug = str(Path(bindir) / ('calibre-debug' + extension)) if bindir else shutil.which('calibre-debug')
    if not debug:
        raise SystemExit('Set CALIBRE_BIN_DIR to the calibre executable directory')
    bindir = Path(debug).resolve().parent
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        config, library, folder = (root / name for name in ('config', 'library', 'reader'))
        for path in (config, library, folder):
            path.mkdir()
        env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(config), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'),
                   CALIBRE_BIN_DIR=str(bindir), CALIBRE_DEVICE_TEST_ROOT=str(root))
        env['CALIBRE_DEVICE_TEST_SOURCE'] = env.pop('CALIBRE_DEVELOP_FROM', str(source))
        env.pop('CALIBRE_RUST_USB_SCAN', None)
        book = root / 'Original.txt'
        book.write_text('A book on a temporary reader.\n', encoding='utf8')
        run([debug, '-c', 'import sys; from calibre.db.legacy import LibraryDatabase; '
             'from calibre.ebooks.metadata.book.base import Metadata; db=LibraryDatabase(sys.argv[1]); '
             'i=db.new_api.create_book_entry(Metadata("Lumière", ["Test Author"])); '
             'db.new_api.add_format(i, "TXT", sys.argv[2]); db.close()', '--', library, book], env)
        plugin = root / 'driver.zip'
        with zipfile.ZipFile(plugin, 'w') as archive:
            archive.writestr('__init__.py', '''from calibre.devices.usbms.driver import USBMS
class ParityReader(USBMS):
    name = "Rune parity test reader"
    author = "Test"
    version = (1, 0, 0)
    supported_platforms = ["windows", "osx", "linux"]
    description = "Temporary external device driver"
    def initialize(self):
        import os
        from pathlib import Path
        Path(os.environ['CALIBRE_DEVICE_TEST_ROOT'], 'external-loaded').touch()
        return super().initialize()
''')
        customize = bindir / ('calibre-customize' + extension)
        run([customize, '--add-plugin', plugin], env)
        run([customize, '--disable-plugin', 'Rune parity test reader'], env)
        # Independently query the original registry; compare every class in driver priority order.
        raw = run([debug, '-c', 'from calibre.customize.ui import device_plugins,is_disabled; import json; '
                   'print(json.dumps([[type(d).__module__+"."+type(d).__qualname__, d.name, not is_disabled(d)] '
                   'for d in device_plugins(True) if d.installation_type.name == "BUILTIN"]))'], env)
        (root / 'registry.json').write_text(raw.strip().splitlines()[-1])
        marker = root / 'external-loaded'
        assert marker.exists(), 'Baseline must load the external test driver'
        comparison = root / 'oracle-reader'
        comparison.mkdir()
        script = (crate / 'tests/reference_bridge.py').read_text()
        result = run([debug, '-c', "import sys; exec(sys.argv.pop(1), {})", '--', script, 'send', comparison, library, '1', 'txt'], env)
        recorded = next(line.partition('CALIBRE_DEVICE_RESULT ')[2] for line in result.splitlines() if line.startswith('CALIBRE_DEVICE_RESULT '))
        (root / 'folder-reference.json').write_text(recorded)
        marker.unlink()
        run(['cargo', 'test', '--manifest-path', crate / 'Cargo.toml', '--test', 'runtime',
             '--', '--ignored', '--nocapture'], env)
        assert not marker.exists(), 'The Rune device bridge initialized an external driver'
        run(['cargo', 'build', '--manifest-path', crate / 'Cargo.toml', '--bin', 'calibre-device-scan'], env)
        target = Path(json.loads(run(['cargo', 'metadata', '--format-version', '1', '--no-deps',
                                      '--manifest-path', crate / 'Cargo.toml'], env))['target_directory'])
        native = target / 'debug' / ('calibre-device-scan' + extension)
        base = root / 'sys' / 'bus' / 'usb' / 'devices'
        base.mkdir(parents=True)
        complete = dict(bDeviceClass=b'00\n', idVendor=b'1949', idProduct=b'0001', bcdDevice=b'2_00',
                        manufacturer='Tést'.encode(), product=b'\x80', serial=b' device-1\n', busnum=b'01', devnum=b'22\n')
        for i, changes in enumerate([{}, {'idVendor': b'1abe', 'bcdDevice': b'\t_0A\r', 'devnum': b'?'}, {'bDeviceClass': b'09'},
                                     {'idProduct': b'not hex'}, {'bcdDevice': None}, {'serial': None, 'busnum': None},
                                     {'bDeviceClass': None}, {'idVendor': b'12__15'}, {'idProduct': b'12_'}]):
            directory = base / str(i)
            directory.mkdir()
            for attr, val in (complete | changes).items():
                if val is not None:
                    (directory / attr).write_bytes(val)
        # Load the changed scanner.py inside the matching calibre runtime. Calling
        # LinuxScanner directly allows the real Linux parser to run on each OS.
        code = """
import json, runpy, sys
scope = runpy.run_path(sys.argv[1])
s = scope['LinuxScanner']()
if sys.argv[2] == 'original':
    s.rust_scanner = None
rows = sorted([list(x) + [x.busnum, x.devnum] for x in s()])
if sys.argv[2] == 'native' and not s.rust_scanner:
    raise RuntimeError('The helper failed and Python took over')
print(json.dumps(rows))
"""
        env.update(SYSFS_PATH=str(root / 'sys'), CALIBRE_RUST_USB_SCAN=str(native))
        scanner = source / 'calibre/devices/scanner.py'
        original = json.loads(run([debug, '-c', code, '--', scanner, 'original'], env))
        actual = json.loads(run([debug, '-c', code, '--', scanner, 'native'], env))
        assert len(original) == 3 and actual == original, (actual, original)
        env['CALIBRE_RUST_USB_SCAN'] = str(root / 'missing-helper')
        assert json.loads(run([debug, '-c', code, '--', scanner, 'fallback'], env)) == original
        print(f'{len(json.loads((root / "registry.json").read_text()))} built-in registry entries matched. The installed test add-on stayed unloaded.')
        print('Folder upload, metadata, cache reopen, retry and bytes matched. Linux scanner and fallback matched.')


if __name__ == '__main__':
    main()
