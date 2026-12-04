"""Drive the published stores.py against a captured HTTP transport inside calibre."""

import dataclasses
import hashlib
import importlib.util
import io
import json
import os
import sys
from pathlib import Path
from urllib.error import HTTPError

if not __debug__:
    raise RuntimeError("Reference source verification requires assertions")

root = Path(os.environ["PROVIDER_CASE_ROOT"])
original = Path(os.environ["REPAIR_REFERENCE_DIR"])


def load(name, digest):
    f = original / (name + ".py")
    assert hashlib.sha256(f.read_bytes()).hexdigest() == digest
    module = "calibre_plugins.ebook_metadata_repair_calibre_plugin." + name
    spec = importlib.util.spec_from_file_location(module, f)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[module] = mod
    spec.loader.exec_module(mod)
    return mod


load("edition", "058e75db3e3b79f13300fc0f9da0b8d9eccb74b11ea8d86eccacd20fe61be643")
stores = load(
    "stores", "d652978f5273debe9e63f15cd5ee2f69b3046d3d73dfb2aa6fd38e098e148762"
)
c = json.loads((root / "cases.json").read_text())[sys.argv[-1]]
requests = []
results = []
if "amazon" in c:
    result = stores.amazon_detail(
        (root / c["amazon"]).read_bytes(), c["asin"], c["expected"]
    )
    results.append([dataclasses.asdict(r) for r in result])
else:

    class Opener:
        def open(self, req, timeout):
            url = req.full_url
            requests.append(
                [url, any(k.lower() == "x-goog-api-key" for k in req.unredirected_hdrs)]
            )
            reply = c["http"][url]
            status = reply.get("status", 200)
            if status != 200:
                raise HTTPError(
                    url,
                    status,
                    "fixture",
                    {"Retry-After": reply["retry_after"]}
                    if "retry_after" in reply
                    else {},
                    None,
                )
            data = (
                (root / reply["file"]).read_bytes()
                if "file" in reply
                else reply["body"].encode()
            )
            return io.BytesIO(data)

    stores.build_opener = lambda handler: Opener()
    stores.preferences = lambda: dict(google_key="fixture" if c["google_key"] else "")
    batch = stores.BatchSources()
    for op in c["lookups"]:
        try:
            results.append([dataclasses.asdict(r) for r in batch.lookup(*op)])
        except HTTPError as e:
            results.append(dict(http=e.code))
print(
    json.dumps(
        dict(requests=requests, results=results), separators=(",", ":"), sort_keys=True
    )
)
