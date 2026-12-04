"""Follow OPDS search pages and downloads through both a direct and a proxied catalogue."""

from contextlib import contextmanager
import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.parse import parse_qs, urlsplit
from urllib.request import urlopen
from xml.etree import ElementTree as ET

SETUP = """
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
import io, sys
db = LibraryDatabase(sys.argv[-1])
for i in reversed(range(35)):
    title = 'Tide %02d' % i
    bid = db.new_api.create_book_entry(Metadata(title, ['A. Reader']))
    db.new_api.add_format(bid, 'TXT', io.BytesIO(title.encode()))
db.close()
"""


@contextmanager
def serve(command, lib, env, opts):
    with socket.socket() as sk:
        sk.bind(("127.0.0.1", 0))
        port = sk.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    proc = subprocess.Popen(
        [
            *command,
            "--listen-on",
            "127.0.0.1",
            "--port",
            str(port),
            "--disable-use-bonjour",
            *opts,
            *([lib] if lib is not None else []),
        ],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    try:
        stop = time.monotonic() + 20
        while time.monotonic() < stop:
            try:
                with urlopen(base + "/ajax/library-info", timeout=1):
                    break
            except URLError:
                if proc.poll() is not None:
                    raise RuntimeError(proc.stdout.read().decode())
                time.sleep(0.08)
        else:
            raise RuntimeError("Server did not become ready")
        yield base
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=8)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        proc.stdout.close()


def read(url):
    try:
        with urlopen(url, timeout=10) as reply:
            return reply.status, reply.read()
    except HTTPError as e:
        return e.code, e.read()


def observations(base, prefix, size):
    result = {}
    urls = [
        "/opds/search/Tide",
        "/opds/search/Tide?offset=-2",
        "/opds/search/Tide?offset=3",
        "/opds/search/Tide?offset=34",
        "/opds/search/Tide?offset=35",
        "/opds/search/Tide?offset=bad",
        "/opds/search/MissingTide",
        "/opds/search/Tide?offset=0",
    ]
    for path in urls:
        status, body = read(base + prefix + path)
        if status != 200:
            result[path] = status
            assert status == 404 and (
                "MissingTide" in path or path.endswith(("35", "bad"))
            ), (path, status, body[:80])
            continue
        feed = ET.fromstring(body)
        entries = feed.findall("{*}entry")
        titles = [n.findtext("{*}title") for n in entries]
        links = {
            n.get("rel"): n.get("href")
            for n in feed.findall("{*}link")
            if n.get("rel") in {"first", "last", "next", "previous", "up"}
        }
        assert links.keys() >= {"first", "last", "up"}
        offsets = {
            k: int(parse_qs(urlsplit(v).query).get("offset", ["0"])[0])
            for k, v in links.items()
        }
        for href in links.values():
            assert urlsplit(href).path.startswith(prefix + "/opds"), href
            assert read(base + href)[0] == 200, href
        for node in entries[:1]:
            item = next(
                n.get("href")
                for n in node.findall("{*}link")
                if "acquisition" in n.get("rel", "")
            )
            assert item.startswith(prefix + "/get/"), item
            status, buf = read(base + item)
            assert status == 200 and buf.decode() == node.findtext("{*}title")
        result[path] = [titles, offsets]
    assert len(result[urls[0]][0]) == size
    assert read(base + "/opds/search/Tide")[0] == 200
    if prefix:
        assert read(base + prefix + "wrong/opds/search/Tide")[0] == 404
    return result


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stock", type=Path)
    p.add_argument("cli", type=Path, nargs="?")
    a = p.parse_args()
    with tempfile.TemporaryDirectory() as t:
        root = Path(t)
        lib = root / "Library"
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(root / "config"),
            CALIBRE_CACHE_DIRECTORY=str(root / "cache"),
            CALIBRE_NO_SI_DANGER_DANGER="1",
        )
        subprocess.run(
            [a.stock / "calibre-debug", "-c", SETUP, "--", lib], env=env, check=True
        )
        for opts, prefix, size in [
            ([], "", 30),
            (
                [
                    "--url-prefix",
                    "/books/shelf",
                    "--max-opds-items=2",
                    "--num-per-page=3",
                ],
                "/books/shelf",
                2,
            ),
        ]:
            with serve([a.stock / "calibre-server"], lib, env, opts) as base:
                expected = observations(base, prefix, size)
            print(prefix or "/", "stock:", len(expected), "requests passed", flush=True)
            if a.cli:
                with serve([a.cli, "calibre-server"], lib, env, opts) as base:
                    actual = observations(base, prefix, size)
                    if prefix:
                        status, html = read(base + prefix + "/")
                        assert status == 200 and html.count(b"<li>") == 3
                        assert (prefix + "/get/").encode() in html
                        status, body = read(base + "/opds/search/Tide?offset=1")
                        assert status == 200
                        feed = ET.fromstring(body)
                        assert all(
                            n.get("href", "").startswith(prefix + "/")
                            for n in feed.findall("{*}link")
                        )
                assert expected == actual, (expected, actual)
                print(
                    prefix or "/", "Rust:", len(actual), "requests matched", flush=True
                )
