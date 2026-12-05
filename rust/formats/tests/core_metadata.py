"""Record stock calibre 9.20 metadata read/write parity across all core ebook formats via rust-anything.

Covers EPUB 2, EPUB 3, KEPUB, AZW3, MOBI, DOCX, HTMLZ, and TXTZ:
- Records stock Calibre 9.20 `set_metadata` + `get_metadata` for each format
- Replays native Rust `calibre_formats::edit_library_metadata` + `read_metadata`
- Verifies BOTH stock Calibre's readback of Rust-written files AND Rust's readback match stock 9.20!
"""

import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

CASES = [
    "epub2",
    "epub3",
    "kepub",
    "azw3",
    "mobi",
    "docx",
    "htmlz",
    "txtz",
]

FIELDS = dict(
    title="Coastal Édition",
    authors="Ada North & Rodrigo Silva Costa",
    publisher="Quay Press",
    tags="Harbour, Birds",
    comments="<p>Shelf <strong>notes</strong> and guide.</p>",
    series="Field Atlas",
    series_index="2.5",
    pubdate="2012-03-04",
    languages="fra",
    identifiers="isbn:9780306406157",
)

HERE = Path(__file__).resolve().parent
FIXTURE = HERE / "fixtures" / "harbour.epub"


def make_cover(path: Path) -> None:
    from PIL import Image

    im = Image.new("RGB", (120, 180), (42, 136, 74))
    im.save(path, format="PNG")


def sample_color(data: bytes) -> str:
    from io import BytesIO
    from PIL import Image

    with Image.open(BytesIO(data)) as im:
        rgb = im.convert("RGB").getpixel((im.width // 2, im.height // 2))
        return "rgb"[max(range(3), key=lambda i: rgb[i])]


def prepare_input(root: Path, name: str) -> Path:
    import contextlib, io
    from calibre.ebooks.conversion.cli import main as convert_main

    ext = "epub" if name in ("epub2", "epub3") else name
    out = root / f"book.{ext}"
    if name == "epub2":
        shutil.copyfile(FIXTURE, out)
        return out
    args = ["ebook-convert", str(FIXTURE), str(out)]
    if name == "epub3":
        args.append("--epub-version=3")
    old_argv = sys.argv
    try:
        sys.argv = args
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            convert_main()
    finally:
        sys.argv = old_argv
    return out


def read_stock(path: Path, name: str) -> dict:
    from calibre.ebooks.metadata.meta import get_metadata
    from calibre.utils.localization import canonicalize_lang

    fmt = "epub" if name in ("epub2", "epub3") else name
    with path.open("rb") as fh:
        m = get_metadata(fh, fmt, force_read_metadata=True)
    obs = dict(
        title=m.title,
        authors=list(m.authors),
    )
    if name != "docx":
        obs["publisher"] = m.publisher or ""
        obs["tags"] = sorted(m.tags)
        obs["languages"] = [canonicalize_lang(v) for v in (m.languages or [])]
        obs["identifiers"] = {k: v for k, v in (m.get_identifiers() or {}).items() if k == "isbn"}
    else:
        obs["tags"] = sorted(m.tags)
    if name in ("epub2", "epub3", "kepub", "htmlz", "txtz"):
        obs["series"] = m.series or ""
        obs["series_index"] = float(m.series_index) if m.series_index is not None else None
        obs["year"] = m.pubdate.year if m.pubdate else None
    if m.cover_data and m.cover_data[1]:
        obs["cover_color"] = sample_color(m.cover_data[1])
    else:
        obs["cover_color"] = None
    return obs


def edit_stock(path: Path, root: Path, name: str) -> None:
    from datetime import datetime, timezone
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.ebooks.metadata.meta import set_metadata

    fmt = "epub" if name in ("epub2", "epub3") else name
    m = Metadata(FIELDS["title"], FIELDS["authors"].split(" & "))
    m.publisher = FIELDS["publisher"]
    m.tags = [t.strip() for t in FIELDS["tags"].split(",")]
    m.comments = FIELDS["comments"]
    m.series = FIELDS["series"]
    m.series_index = float(FIELDS["series_index"])
    m.pubdate = datetime(2012, 3, 4, tzinfo=timezone.utc)
    m.languages = [FIELDS["languages"]]
    m.set_identifiers({"isbn": "9780306406157"})
    m.cover_data = ("png", (root / "new.png").read_bytes())
    with path.open("r+b") as fh:
        set_metadata(fh, m, fmt)


def run(engine: str, name: str) -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        make_cover(root / "new.png")
        path = prepare_input(root, name)
        if engine == "stock":
            edit_stock(path, root, name)
        else:
            (root / "case.json").write_text(
                json.dumps(
                    {
                        "filename": path.name,
                        "edit": True,
                        "fields": FIELDS,
                        "cover": True,
                    }
                )
            )
            cmd = [
                os.environ["CALIBRE_FORMAT_TEST"],
                "--ignored",
                "--exact",
                "gui_metadata_fixture",
            ]
            subprocess.run(
                cmd,
                env=dict(os.environ, CALIBRE_PUBLICATION_FIXTURE=str(root)),
                check=True,
                capture_output=True,
                timeout=120,
            )
        obs = read_stock(path, name)
        if engine != "stock":
            native = json.loads((root / "native.json").read_text())
            assert native["title"] == obs["title"], (name, "title", native["title"], obs["title"])
            assert native["authors"] == obs["authors"], (name, "authors", native["authors"], obs["authors"])
            if "publisher" in obs:
                assert (native["publisher"] or "") == obs["publisher"], (name, "publisher", native["publisher"], obs["publisher"])
            if "tags" in obs:
                assert sorted(native["tags"]) == obs["tags"], (name, "tags", native["tags"], obs["tags"])
            if "series" in obs:
                assert (native["series"] or "") == obs["series"], (name, "series", native["series"], obs["series"])
                assert native["series_index"] == obs["series_index"], (name, "series_index", native["series_index"], obs["series_index"])
            if obs["cover_color"] is not None:
                native_cov = root / "native-cover"
                assert native_cov.exists(), (name, "native read_metadata missed cover")
                assert sample_color(native_cov.read_bytes()) == obs["cover_color"], (name, "cover_color")
        print(json.dumps(obs, sort_keys=True, ensure_ascii=False))


if __name__ in ("__main__", "site"):
    if len(sys.argv) > 1:
        run(*sys.argv[1:])
    else:
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            inputs = p / "inputs.jsonl"
            inputs.write_text(
                "".join(json.dumps({"name": n, "args": [n]}) + "\n" for n in CASES)
            )
            stock = Path(os.environ["CALIBRE_BIN_DIR"]) / "calibre-debug"
            runner = 'import sys;p=sys.argv.pop(1);sys.argv[0]=p;exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))'
            py = [str(stock), "-c", runner, "--", str(Path(__file__).resolve())]
            tool = os.environ.get("RUST_ANYTHING", "rust-anything")
            subprocess.run(
                [
                    tool,
                    "app",
                    "record",
                    tmp,
                    "--inputs",
                    inputs,
                    "--no-traps",
                    "--timeout",
                    "120",
                    "--",
                    *py,
                    "stock",
                ],
                check=True,
            )
            subprocess.run(
                [
                    tool,
                    "app",
                    "replay",
                    tmp,
                    "--build",
                    shlex.join([*py, "native"]),
                    "--timeout",
                    "120",
                ],
                check=True,
            )
