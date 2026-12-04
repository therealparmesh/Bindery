"""Record calibre 9.20's exported filenames and file bytes, then replay the native CLI."""

import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile

from export_files import SETUP
from kepub_library import edition, stock_cli

TEMPLATES = {
    "empty-default": "{series:ifempty(No series)|[|]}",
    "nonempty-default": "{series:ifempty(No series)}",
    "literal-comma": "{author_sort:count(,)} authors",
    "list-item": r"{tags:list_item(-1,\,)}",
    "sublist": r"{tags:sublist(0,1,\,)}",
    "shorten": "{title:shorten(3,..,4)}",
    "substr": "{title:substr(-6,0)}",
    "select": "{identifiers:select(isbn)}",
    "lookup": "{series:lookup(archive,#shelf,title)}",
    "regex": r"{title:re((Ledger),Volume \1)}",
    "switch": "{tags:switch(Tide,Coastal,Books,Shelves,Fallback)}",
    "center": "{title:*^25s}",
    "field-program": """{authors:'uppercase(list_item($, 0, "&"))'|[|]}""",
    "display-program": """{id:03d:'$ + 1'}""",
    "program-literal": "program: 'Books' & '/' & $title",
    "program-assign": "program: a = $author_sort; strcat(a, '/', ifempty($series, 'Loose'), '/', $title)",
    "program-numeric": "program: if $series_index >=# 2 && $rating ># 0 then 'Series/' & $series else 'Other' fi",
    "program-elif": "program: if $series == 'no' then 'wrong' elif $series then 'series' else 'standalone' fi",
    "program-missing": "program: if !$series then 'Standalone/' & $title fi",
    "program-fields": "program: $title & ' -- ' & $$title",
    "program-custom": "program: field('#shelf') & '/' & $title",
    "program-contains": "program: if '^ti' inlist $tags then 'Tide' else 'No' fi",
    "program-loop": "program: s=''; for t in 'tags': s=s & '[' & t & ']' rof; s",
    "program-separator": "program: s=''; for t in 'red|blue' separator '|': s=s & uppercase(t) rof; s",
    "program-lazy": "program: test($series, 'Series', 1/0)",
    "program-precedence": "program: 'Index-' & (2 + 3 * 4)",
    "program-format": "program: finish_formatting($series_index, '.1f', '[', ']')",
    "program-comments": "program:\n# choose a folder\ns = 'Guide'; s & '/' & $title",
    "program-unicode": "program: substr('é本📖fin', 1, -1)",
    "local-default": "program: def label(t, p='Shelf'): p & '-' & t fed; label($title)",
    "local-scope": "program: t='outer'; def label(t): t='inner'; return t; 1/0 fed; label('x') & t",
    "early-return": "program: if $series then return $series fi; 1/0",
    "numeric-range": "program: s=''; for i in range(2, 8, 2): s=s & i rof; s",
    "negative-range": "program: s=''; for i in range(3,0,-1): s=s & i rof; s",
    "skip-and-stop": "program: s=''; for i in range(8): if i ==# 1 then continue fi; if i ==# 4 then break fi; s=s & i rof; s",
    "return-from-loop": "program: for t in 'tags': if t == 'Books' then return uppercase(t) fi rof; 'none'",
    "user-calls-user": "program: def a(v): v & 'a' fed; def b(v): a(v) & 'b' fed; b('x')",
    "field-escaped-comma": r"{title:test(yes\,value,no)}",
}
SECOND_BOOK = {"empty-default", "program-missing"}


def command(mode, label):
    cli = stock_cli(Path(os.environ["CALIBRE_BIN_DIR"])) if mode == "stock" else [os.environ["CALIBRE_NATIVE_CLI"], "calibredb"]
    with tempfile.TemporaryDirectory() as tmp:
        target = Path(tmp) / "export"
        library = Path(tmp) / "Library"
        shutil.copytree(os.environ["TEMPLATE_TEST_LIBRARY"], library)
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=str(Path(tmp) / "cfg"),
            CALIBRE_CACHE_DIRECTORY=str(Path(tmp) / "cache"),
            CALIBRE_NO_SI_DANGER_DANGER="template-comparison",
        )
        subprocess.run(
            [
                *cli,
                "export",
                "2" if label in SECOND_BOOK else "1",
                "--with-library",
                library,
                "--to-dir",
                target,
                "--formats",
                "TXT",
                "--dont-update-metadata",
                "--dont-write-opf",
                "--dont-save-cover",
                "--dont-save-extra-files",
                "--dont-asciiize",
                "--template",
                TEMPLATES[label],
            ],
            capture_output=True,
            check=True,
            env=env,
            timeout=40,
        )
        files = {p.relative_to(target).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest() for p in target.rglob("*.txt")}
        assert len(files) == 1, (label, files)
        print(json.dumps(files, ensure_ascii=False, sort_keys=True))


def run(root):
    root.mkdir(parents=True, exist_ok=True)
    lib = root / "Library"
    os.environ.update(TEMPLATE_TEST_LIBRARY=str(lib), CALIBRE_CONFIG_DIRECTORY=str(root / "config"), CALIBRE_CACHE_DIRECTORY=str(root / "cache"))
    script = [sys.executable, str(Path(__file__).resolve())]
    tool = os.environ.get("RUST_ANYTHING", "rust-anything")
    cases = root / "inputs.jsonl"
    if not lib.exists():
        epub = edition(root / "source.epub", "Keep the chapter.")
        subprocess.run([Path(os.environ["CALIBRE_BIN_DIR"]) / "calibre-debug", "-c", SETUP, "--", lib, epub], check=True)
    if sys.argv[1] == "record":
        cases.write_text("".join(json.dumps({"name": k, "args": [k]}) + "\n" for k in TEMPLATES))
        subprocess.run([tool, "app", "record", root, "--inputs", cases, "--no-traps", "--", *script, "stock"], check=True)
        for k in TEMPLATES:
            assert json.loads((root / "rust/app-cases" / (k + ".stdout")).read_text()), k
    else:
        subprocess.run([tool, "app", "replay", root, "--build", shlex.join([*script, "native"])], check=True)


if __name__ == "__main__":
    if sys.argv[1] in ("record", "replay"):
        run(Path(sys.argv[2]).resolve())
    else:
        command(sys.argv[1], sys.argv[2])
