"""Compare the public OPDS announcement and the advertised catalogue against stock calibre."""

from pathlib import Path
import argparse
import json
import os
import socket
import subprocess
import tempfile
import time
import urllib.request
from xml.etree import ElementTree as ET

RESOLVE = """
import json,sys
from calibre.utils.mdns import create_service
from zeroconf import IPVersion,Zeroconf
port=int(sys.argv[-2])
timeout=int(sys.argv[-1])
expected=create_service('Books in calibre','_calibre._tcp', port, {'path':'/opds'}, True, '127.0.0.1')
with Zeroconf(interfaces=['127.0.0.1'],ip_version=IPVersion.V4Only) as browser:
    found=browser.get_service_info(expected.type, expected.name,timeout=timeout)
print(json.dumps(None if found is None else {'name':found.name,'port':found.port,'addresses':found.parsed_addresses(),'path':found.properties[b'path'].decode(),'type':found.type,'host':found.server}))
"""


def observe(stock, server, options):
    with tempfile.TemporaryDirectory() as w:
        root = Path(w)
        lib = root / "Library"
        env = dict(
            os.environ,
            CALIBRE_NO_SI_DANGER_DANGER="1",
            CALIBRE_CONFIG_DIRECTORY=str(root / "config"),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
        )
        subprocess.run(
            [
                stock,
                "-c",
                "from calibre.db.legacy import LibraryDatabase; import sys; LibraryDatabase(sys.argv[-1]).close()",
                "--",
                lib,
            ],
            env=env,
            check=True,
        )
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        args = [*server, "--listen-on", "127.0.0.1", "--port", str(port), *options, lib]
        with (root / "out").open("w") as log:
            proc = subprocess.Popen(args, env=env, stdout=log, stderr=log)
            announced = False
            try:
                end = time.monotonic() + 15
                while time.monotonic() < end:
                    try:
                        with urllib.request.urlopen(
                            f"http://127.0.0.1:{port}/opds", timeout=1
                        ) as response:
                            assert ET.fromstring(response.read()).tag.endswith("feed")
                            break
                    except OSError:
                        if proc.poll() is not None:
                            raise RuntimeError((root / "out").read_text())
                        time.sleep(0.1)
                else:
                    raise RuntimeError("Catalogue did not start")
                found = json.loads(
                    subprocess.check_output(
                        [stock, "-c", RESOLVE, "--", str(port), "5500"],
                        env=env,
                        text=True,
                    )
                )
                if "--disable-use-bonjour" in options:
                    assert found is None, found
                    return "disabled"
                assert (
                    found
                    and found["type"] == "_calibre._tcp.local."
                    and found["port"] == port
                    and found["path"]
                    == (
                        options[options.index("--url-prefix") + 1]
                        if "--url-prefix" in options
                        else ""
                    )
                    + "/opds"
                    and "127.0.0.1" in found["addresses"]
                ), found
                found["port"] = 0
                found["name"] = found["name"].replace(f" port {port})", " port PORT)")
                announced = True
                return found
            finally:
                proc.terminate()
                try:
                    proc.wait(8)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stock", type=Path)
    p.add_argument("cli", type=Path, nargs="?")
    a = p.parse_args()
    for options in (
        [],
        ["--enable-use-bonjour"],
        ["--disable-use-bonjour"],
        ["--url-prefix", "/books/shelf"],
    ):
        stock = observe(a.stock, [a.stock.with_name("calibre-server")], options)
        print("stock", options, stock, flush=True)
        if a.cli:
            native = observe(a.stock, [a.cli, "calibre-server"], options)
            assert stock == native, (stock, native)
            print("native", options, native, flush=True)
