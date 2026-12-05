"""Record and replay Calibre 9.20 device path shortening and transfer hardening via rust-anything."""

import argparse
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

CASES = [
    "shorten-component-matrix",
    "shorten-components-to-250",
    "shorten-components-to-tight-budget",
    "shorten-components-kepub-ext",
]

STOCK_SCRIPT = r"""
import json, sys
from calibre.utils.filenames import shorten_component, shorten_components_to

case = sys.argv[1]
if case == "shorten-component-matrix":
    pairs = [
        ("A Very Long Book Title About Maritime Navigation", 10),
        ("Short", 10),
        ("Abcdefghij", 4),
        ("Exact", 5),
        ("Harbour Lantern Chronicle", 15),
    ]
    out = [shorten_component(s, n) for s, n in pairs]
elif case == "shorten-components-to-250":
    author = "Author_" + ("A" * 140)
    title = "Title_" + ("B" * 150) + ".epub"
    res = shorten_components_to(250, [author, title], last_has_extension=True)
    out = {
        "fits": len("/".join(res)) <= 250,
        "ext": res[-1].endswith(".epub"),
        "parts": res,
    }
elif case == "shorten-components-to-tight-budget":
    parts = ["Author Name Long Directory", "Series Name Very Long", "The Complete Chronicles of the Northern Harbour.azw3"]
    res = shorten_components_to(60, parts, last_has_extension=True)
    out = {
        "fits": len("/".join(res)) <= 60,
        "ext": res[-1].endswith(".azw3"),
        "parts": res,
    }
elif case == "shorten-components-kepub-ext":
    parts = ["Long Author Directory Name " + ("X" * 90), "Long Book Title Name " + ("Y" * 120) + ".epub"]
    res = shorten_components_to(120, parts, last_has_extension=True)
    out = {
        "fits": len("/".join(res)) <= 120,
        "ext": res[-1].endswith(".epub"),
        "parts": res,
    }
else:
    raise SystemExit(f"unknown case {case}")

print(json.dumps(out, sort_keys=True, ensure_ascii=True, separators=(",", ":")))
"""


def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="cmd", required=True)
    inv = sub.add_parser("invoke")
    inv.add_argument("mode", choices=("stock", "native"))
    inv.add_argument("case")
    sub.add_parser("compare")
    args = p.parse_args()

    if args.cmd == "invoke":
        if args.mode == "stock":
            stock = Path(os.environ["CALIBRE_BIN_DIR"]).resolve() / "calibre-debug"
            with tempfile.TemporaryDirectory() as td:
                env = dict(
                    os.environ,
                    CALIBRE_CONFIG_DIRECTORY=str(Path(td) / "cfg"),
                    CALIBRE_CACHE_DIRECTORY=str(Path(td) / "cache"),
                )
                env.pop("CALIBRE_DEVELOP_FROM", None)
                cp = subprocess.run(
                    [stock, "-c", STOCK_SCRIPT, "--", args.case],
                    env=env,
                    check=True,
                    stdout=subprocess.PIPE,
                    text=True,
                )
            print(cp.stdout.splitlines()[-1])
        else:
            cp = subprocess.run(
                [os.environ["TRANSFER_HARDENING_FIXTURE"], args.case],
                check=True,
                stdout=subprocess.PIPE,
                text=True,
            )
            print(cp.stdout.splitlines()[-1])
        return

    tool = os.environ.get("RUST_ANYTHING", "rust-anything")
    script = Path(__file__).resolve()
    with tempfile.TemporaryDirectory() as td:
        work = Path(td)
        inputs = work / "inputs.jsonl"
        inputs.write_text(
            "".join(json.dumps({"name": c, "args": [c]}) + "\n" for c in CASES),
            encoding="utf-8",
        )
        subprocess.run(
            [
                tool,
                "app",
                "record",
                work,
                "--name",
                "device-transfer-hardening",
                "--inputs",
                inputs,
                "--no-traps",
                "--",
                sys.executable,
                str(script),
                "invoke",
                "stock",
            ],
            check=True,
        )
        subprocess.run(
            [
                tool,
                "app",
                "replay",
                work,
                "--build",
                shlex.join([sys.executable, str(script), "invoke", "native"]),
            ],
            check=True,
        )


if __name__ == "__main__":
    main()
