"""Exercise the original published source with its actual calibre cover-download worker."""

import hashlib
import io
import json
import os
import sys
from pathlib import Path
from queue import Empty, Queue
from threading import Event, Lock
from zipfile import ZipFile

if not __debug__:
    raise RuntimeError("Reference source verification requires assertions")

from calibre.utils.logging import Log

case_name = sys.argv[-1]
root = Path(os.environ["PROVIDER_CASE_ROOT"])
case = json.loads((root / "cases.json").read_text())[case_name]
with ZipFile(os.environ["KINDLE_REFERENCE_ZIP"]) as z:
    source = z.read("__init__.py")
assert (
    hashlib.sha256(source).hexdigest()
    == "94214d2944c539a2544ca6190eb03f03b906f27a9711b071c8c16cdb78e75805"
)
namespace = {"__name__": "reference_kindle", "_": lambda s: s}
exec(compile(source, "kindle-hi-res-covers-0.5.1.py", "exec"), namespace)

requests = []
lock = Lock()


class Browser:
    def open(self, url, **kwargs):
        self.url = url
        with lock:
            requests.append(url)
        response = case["http"][url]
        data = (
            (root / response["file"]).read_bytes()
            if "file" in response
            else response["html"].encode()
        )
        return io.BytesIO(data)

    open_novisit = open

    def geturl(self):
        return self.url


namespace["browser"] = Browser
kind = namespace["KindleHighResCovers"]
kind.browser = property(lambda self: Browser())
worker = kind(None)
queue = Queue()
worker.download_cover(
    Log(level=Log.ERROR),
    queue,
    Event(),
    case["title"],
    case["authors"].split(" & "),
    case["identifiers"],
)
images = []
while True:
    try:
        images.append(hashlib.md5(queue.get_nowait()[1]).hexdigest())
    except Empty:
        break
print(
    json.dumps(
        {"requests": sorted(requests), "images": sorted(images)},
        sort_keys=True,
        separators=(",", ":"),
    )
)
