"""Exercise calibre's built-in wireless driver against an independent reader on loopback.

CALIBRE_BIN_DIR=/path/to/calibre/binaries python3 rust/devices/tests/wireless.py
"""
from __future__ import annotations

import hashlib
import io
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time
from unittest.mock import patch


def packet(stream, payload, code=0):
    data = json.dumps([code, payload], ensure_ascii=True).encode('ascii')
    stream.write(str(len(data)).encode('ascii') + data)


def read_command(stream):
    size = bytearray()
    while True:
        b = stream.read(1)
        if not b:
            return None
        if b == b'[':
            break
        assert b.isdigit()
        size.extend(b)
    payload = stream.read(int(size) - 1)
    return json.loads(b'[' + payload)


class Reader:
    """A wire peer with its own framing, reader-side book store and opcode handling."""
    def __init__(self):
        self.store = {}
        self.info = {}
        self.opcodes = []
        self.worker = None
        self.failure = None
        self.library = None
        self.password_errors = 0
        self.metadata_updates = 0
        self.uuid_names = False
        self.ack = True
        self.available = 1024 ** 3
        self.reject = False
        self.use_cache = False
        self.cache_paths = True
        self.cache_requests = []
        self.accepted_extensions = ['epub', 'txt']
        self.capabilities = {}
        self.inventory_requests = []
        self.messages = []
        self.disconnect_during_download = False

    def connect(self, address, password):
        self.worker = threading.Thread(target=self.run, args=(address, password), daemon=True)
        self.worker.start()

    def join(self):
        self.worker.join(8)
        assert not self.worker.is_alive(), 'Reader did not disconnect'
        if self.failure:
            raise self.failure

    def run(self, address, password):
        try:
            with socket.create_connection(address, timeout=6) as sock, sock.makefile('rwb') as stream:
                while (command := read_command(stream)) is not None:
                    opcode, data = command
                    self.opcodes.append(opcode)
                    if opcode == 9:
                        assert data['serverProtocolVersion'] == 1
                        challenge = data['passwordChallenge']
                        assert bool(challenge) == bool(password)
                        packet(stream, dict(versionOK=True, maxBookContentPacketLen=4096,
                                            canStreamBooks=True, canStreamMetadata=True, canReceiveBookBinary=True,
                                            canDeleteMultipleBooks=True, canSendOkToSendbook=self.ack, useUuidFileNames=self.uuid_names, coverHeight=20, coverWidth=10,
                                            canAcceptLibraryInfo=True, canUseCachedMetadata=self.use_cache, cacheUsesLpaths=self.cache_paths, acceptedExtensions=self.accepted_extensions,
                                            passwordHash=hashlib.sha1((password + challenge).encode()).hexdigest() if password else '',
                                            deviceName='Fixture Reader', appName='Loopback reader', **self.capabilities))
                    elif opcode == 17:
                        if data['messageKind'] == 1:
                            self.password_errors += 1
                        else:
                            assert data['messageKind'] == 3
                            self.messages.append(data['message'])
                        packet(stream, {})
                    elif opcode == 3:
                        packet(stream, dict(device_info=self.info, device_version='1', version='1'))
                    elif opcode == 1:
                        self.info = data
                        packet(stream, {})
                    elif opcode == 19:
                        self.library = data
                        packet(stream, {})
                    elif opcode in (4, 5):
                        key = 'free_space_on_device' if opcode == 5 else 'total_space_on_device'
                        packet(stream, {key: self.available})
                    elif opcode == 6:
                        self.inventory_requests.append(data.copy())
                        packet(stream, {'count': len(self.store)})
                        for metadata, _ in self.store.values():
                            if data['willUseCachedMetadata']:
                                key = {'lpath':metadata['lpath']} if self.cache_paths else {'extension':Path(metadata['lpath']).suffix}
                                packet(stream, dict(uuid=metadata['uuid'], priKey=metadata['lpath'], **key,
                                                    last_modified=metadata['last_modified'], **{k: v for k, v in metadata.items() if k in ('_format_mtime_', '_sync_type_', '_is_read_', '_last_read_date_')}))
                            else:
                                packet(stream, metadata)
                    elif opcode == 8:
                        if self.reject:
                            packet(stream, {'message':'Reader refused the upload'},20)
                            stream.flush()
                            continue
                        assert data['willStreamBinary'] and data['wantsSendOkToSendbook'] == self.ack
                        path = data['lpath']
                        if self.ack:
                            packet(stream, {'lpath': path})
                            stream.flush()
                        body = stream.read(data['length'])
                        assert len(body) == data['length']
                        self.store[path] = [data['metadata'], body]
                    elif opcode == 14:
                        body = self.store[data['lpath']][1]
                        assert data['canStreamBinary'] and data['position'] == 0
                        packet(stream, {'fileLength': len(body)})
                        if self.disconnect_during_download:
                            self.disconnect_during_download = False
                            stream.write(body[:4096])
                            stream.flush()
                            return
                        stream.write(body)
                    elif opcode == 7:
                        assert data['willStreamMetadata']
                    elif opcode == 16:
                        item = data['data']
                        for pref, attr in (('isReadSyncCol', '_is_read_'), ('isReadDateSyncCol', '_last_read_date_')):
                            key = self.capabilities.get(pref)
                            if key and key in item.get('user_metadata', {}):
                                value = item['user_metadata'][key]['#value#']
                                item[attr] = None if value == 'None' else value
                        self.store[item['lpath']][0] = item
                        self.metadata_updates += 1
                    elif opcode == 13:
                        packet(stream, {})
                        for path in data['lpaths']:
                            metadata, _ = self.store.pop(path)
                            packet(stream, {'uuid': metadata['uuid']})
                    elif opcode == 12:
                        if 'count' in data:
                            self.cache_requests.append(data['count'])
                        elif 'priKey' in data:
                            packet(stream, self.store[data['priKey']][0])
                        else:
                            packet(stream, {})
                    else:
                        raise AssertionError(f'Unexpected protocol operation {opcode}')
                    stream.flush()
        except BaseException as err:
            self.failure = err


def accept(driver):
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        detected = driver.detect_managed_devices([])
        if detected:
            return detected
        time.sleep(.025)
    raise AssertionError('Driver failed to detect loopback reader')


def start_from_manager(driver, password, port):
    from qt.core import QDialog, QWidget
    from calibre.gui2 import ensure_app
    from calibre.gui2.actions.device import ConnectShareAction, ShareConnMenu
    from calibre.gui2.device import DeviceManager
    from calibre.gui2.dialogs.smartdevice import SmartdeviceDialog
    from calibre.gui2.ui import Main

    ensure_app()
    window = QWidget()
    manager = DeviceManager.__new__(DeviceManager)
    # Populate the manager with only our isolated wireless driver, so opening
    # the dialog never starts a system USB scan.
    manager.dynamic_plugins = {'smartdevice': driver}
    window.device_manager = manager
    action = ConnectShareAction(window, None)
    action.share_conn_menu = ShareConnMenu(window)
    window.iactions = {'Connect Share': action}

    def submit(dialog):
        assert dialog.ip_addresses.text() == '127.0.0.1'
        assert dialog.password_box.text() == password
        assert int(dialog.fixed_port.text()) == port
        assert dialog.use_fixed_port.isChecked()
        dialog.accept()
        assert dialog.result() == QDialog.DialogCode.Accepted

    with patch.object(SmartdeviceDialog, 'exec', submit):
        Main.handle_url_action(window, 'rune-wireless', '', {})
    assert driver.is_running()
    Main.handle_url_action(window, 'rune-wireless', '', {})
    assert action.share_conn_menu.isVisible() and driver.is_running()
    action.share_conn_menu.close()


def exercise(folder):
    from calibre.customize.ui import device_plugins
    from calibre.db.legacy import LibraryDatabase
    from calibre.devices.errors import ControlError, OpenFailed
    from calibre.devices.smart_device_app import driver as smart
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.utils import mdns
    from zeroconf import IPVersion, Zeroconf

    driver = next(d for d in device_plugins() if type(d) is smart.SMART_DEVICE_APP)
    driver.startup()
    driver.settings()
    driver.set_option('force_ip_address', '127.0.0.1')
    password = secrets.token_hex(12)
    driver.set_option('password', password)
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    driver.set_option('use_fixed_port', True)
    driver.set_option('port_number', str(port))
    reader = Reader()
    store = folder / 'Library'
    store.mkdir()
    db = LibraryDatabase(str(store))
    mi = Metadata('La lumière', ['June Reader'])
    payload = b'Intro\n' + bytes(range(256)) * 96
    book_id = db.new_api.create_book_entry(mi)
    db.new_api.add_format(book_id, 'TXT', io.BytesIO(payload), run_hooks=False)
    book = db.new_api.get_metadata(book_id)
    input_file = folder / 'book.txt'
    db.new_api.copy_format_to(book_id, 'TXT', str(input_file))
    # Bind both Bonjour endpoints to loopback. The driver's real publish, resolve
    # and unpublish routines run; no multicast is sent on a LAN interface.
    publisher = Zeroconf(interfaces=['127.0.0.1'], ip_version=IPVersion.V4Only)
    with Zeroconf(interfaces=['127.0.0.1'], ip_version=IPVersion.V4Only) as browser, \
            patch.object(mdns, '_server', publisher), patch.object(mdns, 'get_external_ip', return_value='127.0.0.1'), \
            patch.object(socket, 'gethostname', return_value='wireless-device-test-with-a-long-hostname'), \
            patch.object(smart, 'get_all_ips', return_value={'lo': [{'addr': '127.0.0.1'}]}):
        try:
            start_from_manager(driver, password, port)
            assert driver.is_running()
            service = mdns.create_service('calibre smart device client', '_calibresmartdeviceapp._tcp',
                                          port, {}, True, use_ip_address='127.0.0.1')
            resolved = browser.get_service_info(service.type, service.name, timeout=6000)
            assert resolved and resolved.port == port and resolved.parsed_addresses() == ['127.0.0.1'], resolved
            tcp = driver.listen_socket.getsockname()
            udp = driver.broadcast_socket.getsockname()
            assert tcp == ('127.0.0.1', port) and udp[0] == '127.0.0.1' and udp[1] in driver.BROADCAST_PORTS
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as discover:
                discover.settimeout(4)
                discover.sendto(b'hi there', udp)
                info = discover.recvfrom(512)[0].decode()
                assert info.startswith('calibre wireless device client (on ') and info.endswith(',' + str(port)), info

            reader.connect(tcp, 'incorrect-test-password')
            try:
                driver.open(accept(driver), db.new_api.library_id)
            except OpenFailed:
                pass
            else:
                raise AssertionError('Driver accepted a wrong password')
            reader.join()
            assert reader.password_errors == 1 and not driver.is_connected
            assert 8 not in reader.opcodes

            reader.connect(tcp, password)
            driver.open(accept(driver), db.new_api.library_id)
            driver.set_progress_reporter(None)
            assert driver.is_connected and 'Fixture Reader' in driver.get_device_information()[0]
            driver.set_library_info('Fixture library', db.new_api.library_id, db.new_api.field_metadata)
            assert reader.library['libraryUuid'] == db.new_api.library_id
            assert driver.total_space()[0] == driver.free_space()[0] == 1024 ** 3
            assert driver.settings().format_map == ['epub', 'txt']
            lists = (driver.books(), driver.books('carda'), driver.books('cardb'))
            assert not any(lists)
            locations = driver.upload_books([str(input_file)], ['book.txt'], metadata=[book])
            [(path, size)] = locations
            assert size == len(payload)
            driver.add_books_to_metadata(locations, [book], lists)
            lists[0][0].title = 'La lumière révisée'
            lists[0][0].set('_force_send_metadata_', True)
            driver.sync_booklists(lists)
            fetched = io.BytesIO()
            driver.get_file(path, fetched)
            assert fetched.getvalue() == payload
            assert reader.store[path][1] == payload and reader.metadata_updates == 1
            assert reader.store[path][0]['title'] == 'La lumière révisée'
            driver.eject()
            reader.join()

            reader.use_cache = True
            reader.connect(tcp, password)
            driver.open(accept(driver), db.new_api.library_id)
            driver.get_device_information()
            [book_again] = driver.books()
            assert book_again.lpath == path and book_again.uuid == book.uuid and book_again.title == 'La lumière révisée'
            # Synchronize client and driver, including the no-response NOOP
            # frames that communicate how many metadata packets should follow.
            driver.free_space()
            assert reader.cache_requests[-1] == 0, reader.cache_requests
            reader.store[path][0]['last_modified'] = '2020-02-03T04:05:06+00:00'
            assert driver.books()[0].uuid == book.uuid
            assert reader.cache_requests[-1] == 1
            # A reader can go to sleep halfway through a transfer. The driver
            # must release the connection and report the partial copy as failed.
            reader.disconnect_during_download = True
            try:
                driver.get_file(path, io.BytesIO())
            except ControlError:
                pass
            else:
                raise AssertionError('An interrupted transfer was reported as complete')
            reader.join()
            assert not driver.is_connected
            reader.connect(tcp, password)
            driver.open(accept(driver), db.new_api.library_id)
            driver.get_device_information()
            resumed = io.BytesIO()
            driver.get_file(path, resumed)
            assert resumed.getvalue() == payload
            driver.delete_books([path])
            assert not driver.books()
            driver.eject()
            reader.join()

            # Passwordless sessions are a separately supported upstream setting.
            driver.set_option('password', '')
            reader.connect(tcp, '')
            driver.open(accept(driver), db.new_api.library_id)
            assert driver.is_connected
            driver.eject()
            reader.join()
        finally:
            if driver.is_running():
                driver.stop_plugin()
            db.close()
        assert not driver.is_running()
        publisher.close()
    print('Wireless loopback passed: device manager start dialog and running menu, UDP discovery, loopback mDNS resolution, incorrect/correct/empty passwords, '
          'library identity, format negotiation, listing, bidirectional multi-packet transfer, metadata sync, '
          'cached and uncached metadata, interrupted transfer and reconnect, deletion, eject and stop.')


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == '--fixture':
        exercise(Path(sys.argv[2]))
    else:
        bin_dir = Path(os.environ['CALIBRE_BIN_DIR'])
        debug = bin_dir / ('calibre-debug.exe' if os.name == 'nt' else 'calibre-debug')
        with tempfile.TemporaryDirectory() as root:
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(Path(root) / 'config'),
                       CALIBRE_CACHE_DIRECTORY=str(Path(root) / 'cache'), CALIBRE_RUNE_BUILTINS_ONLY='1',
                       CALIBRE_IGNORE_CUSTOM_PLUGINS='1',
                       CALIBRE_DEVELOP_FROM=os.environ.get('CALIBRE_DEVELOP_FROM', str(Path(__file__).resolve().parents[3] / 'src')))
            # Frozen calibre may run Python with optimizations. Keep fixture assertions enabled.
            runner = ("import sys; from pathlib import Path; p=Path(sys.argv.pop(1)); "
                      "exec(compile(p.read_bytes(), str(p), 'exec', optimize=0), {'__name__':'__main__', '__file__':str(p)})")
            test = subprocess.run([debug, '-c', runner, '--', Path(__file__).resolve(), '--fixture', root], env=env, cwd=root, timeout=65, capture_output=True, text=True)
            if test.returncode:
                print(test.stdout[-4000:], file=sys.stderr)
                raise SystemExit(test.stderr)
            print(test.stdout.strip().splitlines()[-1])
