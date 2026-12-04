"""Exercise the standalone Rust driver against the same independent reader as calibre."""
import base64
import json
import os
from pathlib import Path
import socket
import sys
import subprocess
import tempfile
from wireless import Reader, read_command


def main():
    crate = Path(__file__).resolve().parents[1]
    subprocess.run(['cargo', 'build', '--quiet', '--manifest-path', crate/'Cargo.toml', '--example', 'wireless_fixture'], check=True)
    metadata = json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1','--manifest-path',crate/'Cargo.toml']))
    exe = Path(metadata['target_directory']) / 'debug/examples' / ('wireless_fixture.exe' if os.name=='nt' else 'wireless_fixture')
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        payload = bytes(range(256)) * 150
        (root/'original.txt').write_bytes(payload)
        # Valid 1×1 PNG; calibre detects the cover encoding from the bytes.
        (root/'cover.jpg').write_bytes(base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC'))
        env=dict(os.environ,CALIBRE_CACHE_DIRECTORY=str(root/'cache'),CALIBRE_CONFIG_DIRECTORY=str(root/'config'))
        with subprocess.Popen([exe, root], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as server:
            def request(op, **kwargs):
                server.stdin.write(json.dumps(dict(op=op, **kwargs))+'\n')
                server.stdin.flush()
                return json.loads(server.stdout.readline())
            service=json.loads(server.stdout.readline())
            try:
                endpoint = ('127.0.0.1', service['port'])
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
                    udp.settimeout(3)
                    udp.sendto(b'hi there', ('127.0.0.1',service['udp']))
                    assert udp.recv(512).decode().endswith(','+str(service['port']))
                if '--mdns' in sys.argv:
                    from zeroconf import IPVersion, Zeroconf
                    suffix=f" port {service['port']})"
                    host=socket.gethostname().split('.')[0]
                    prefix=f"calibre smart device client (on {host}".encode()[:63-len(suffix)].decode(errors='ignore')
                    typ='_calibresmartdeviceapp._tcp.local.'
                    with Zeroconf(interfaces=['127.0.0.1'],ip_version=IPVersion.V4Only) as browser:
                        found=browser.get_service_info(typ,prefix+suffix+'.'+typ,timeout=6000)
                        assert found and found.port==service['port'] and found.parsed_addresses()==['127.0.0.1'], (service,found)
                reader=Reader()
                reader.connect(endpoint, 'wrong')
                assert 'password' in request('event')['disconnected'].lower()
                reader.join()
                reader.connect(endpoint, 'wire-test')
                paired=request('event')
                assert paired['connected']=='Fixture Reader' and paired['formats']==['epub','txt'] and paired['books']==[]
                assert reader.library['libraryName']=='Fixture library'
                with socket.create_connection(endpoint, 3) as second, second.makefile('rb') as stream:
                    code, busy=read_command(stream)
                    assert code==18 and busy['otherDevice']=='Fixture Reader'
                sent=request('send')
                assert sent is True, sent
                [book]=request('event')['books']
                path=book['path']
                assert reader.store[path][1] == payload and reader.metadata_updates==1
                width,height,jpeg=reader.store[path][0]['thumbnail']
                assert (width,height)==(10,20) and base64.b64decode(jpeg)[:2]==bytes.fromhex('ffd8')
                assert request('receive', path=path) is True
                assert (root/'received.txt').read_bytes()==payload
                (root/'received.txt').write_bytes(b'saved copy')
                reader.disconnect_during_download=True
                assert 'error' in request('receive',path=path)
                assert (root/'received.txt').read_bytes()==b'saved copy'
                assert 'disconnected' in request('event')
                reader.join()
                reader.use_cache=True
                reader.connect(endpoint, 'wire-test')
                assert request('event')['books']==[book]
                # A following command flushes the no-response cache-count frame.
                assert request('receive',path=path) is True
                assert reader.cache_requests[-1]==0
                reader.store[path][0]['last_modified']='2020-02-03T04:05:06+00:00'
                assert request('refresh') is True
                assert request('event')['books']==[book] and reader.cache_requests[-1]==1
                assert request('receive',path=path) is True and (root/'received.txt').read_bytes()==payload
                assert request('eject') is True and 'disconnected' in request('event')
                reader.join()
                reader.cache_paths=False
                reader.connect(endpoint,'wire-test')
                assert request('event')['books']==[book] and request('receive',path=path) is True
                assert reader.cache_requests[-1]==0
                assert 'error' in request('update',uuid='unrelated-library-book')
                sends=reader.opcodes.count(8)
                assert request('update',uuid=reader.store[path][0]['uuid']) is True
                [changed]=request('event')['books']
                assert changed['title']=='Revised title' and changed['authors']==['Updated Author']
                assert changed['path']==path and reader.store[path][1]==payload and reader.opcodes.count(8)==sends
                assert request('delete',path=path) is True and request('event')['books']==[]
                assert request('eject') is True and 'disconnected' in request('event')
                reader.join()
            finally:
                server.stdin.close()
        with subprocess.Popen([exe,root,''],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as server:
            service=json.loads(server.stdout.readline())
            reader=Reader()
            reader.ack=False
            reader.uuid_names=True
            reader.connect(('127.0.0.1',service['port']), '')
            assert request('event')['connected']=='Fixture Reader'
            assert request('send') is True
            [book]=request('event')['books']
            assert book['path']=='e844fc05-0534-4bbb-b0a2-da73e448a079.txt' and reader.store[book['path']][1]==payload
            assert request('eject') is True and 'disconnected' in request('event')
            reader.join()
            server.stdin.close()
        with subprocess.Popen([exe,root,''],env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as server:
            service=json.loads(server.stdout.readline())
            reader.use_cache=True
            reader.cache_paths=False
            reader.connect(('127.0.0.1',service['port']), '')
            assert request('event')['books']==[book] and request('receive', path=book['path']) is True
            assert reader.cache_requests[-1]==0
            assert request('eject') is True and 'disconnected' in request('event')
            reader.join()
            server.stdin.close()
        print('Native wireless passed: UDP, Bonjour when requested, busy peer, passwordless and no-ack sessions, cover size negotiation, password rejection and pairing, identity, formats, listing, metadata, byte-exact upload and download, interrupted download preserving existing file, reconnect, retry, delete and eject.')


if __name__=='__main__':
    main()
