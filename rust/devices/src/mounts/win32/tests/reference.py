"""Record calibre 9.20.0's Windows PnP and storage-number join with controlled OS calls.

Run from the repository root using calibre-debug -e <this file>. The Windows-only
ctypes binding is replaced by a device tree, volume records and two same-model USB units.
"""

import ast
import os
import string
from collections import defaultdict, namedtuple
from operator import itemgetter
from pathlib import Path
from types import SimpleNamespace

source = Path("src/calibre/devices/winusb.py").read_text()
names = {"iterdescendants", "get_storage_number_map", "get_drive_letters_for_device_single"}
definitions = [
    n for n in ast.parse(source).body if isinstance(n, ast.FunctionDef) and n.name in names
]
assert len(definitions) == len(names)
code = compile(
    "from __future__ import annotations\n" + "\n".join(ast.unparse(f) for f in definitions),
    "winusb.py",
    "exec",
)
Storage = namedtuple("Storage", "kind number partition")
Node = namedtuple("Node", "parent instance kind number")
Drive = namedtuple("Drive", "letter kind number partition type readonly")
a = Node(-1, r"USB\VID_2237&PID_4232\ONE", 0, 0)
b = Node(-1, r"USB\VID_2237&PID_4232\TWO", 0, 0)
bridge = Node(0, r"USB\VID_2237&PID_4232&MI_01\ONE", 0, 0)
disk = Node(2, r"USBSTOR\DISK\SERIAL1", 7, 10)
other = Node(1, r"USBSTOR\DISK\SERIAL2", 7, 11)
card = Node(2, r"SCSI\DISK\LUN2", 7, 12)
nodes = [a, b, bridge, disk, other, card]
volumes = [
    Drive("F", 7, 11, 1, 2, 0),
    Drive("Z", 7, 10, 1, 2, 0),
    Drive("D", 7, 10, 2, 2, 0),
    Drive("E", 7, 12, 1, 3, 0),
]
cases = [
    ("identical-reader-one", 0, nodes, volumes),
    ("identical-reader-two", 1, nodes, volumes),
    ("composite-interface", 2, nodes, volumes),
    ("no-card-mounted", 0, nodes, volumes[:3]),
    ("wrong-storage-type", 0, nodes, [Drive("H", 2, 10, 1, 3, 0)]),
    ("network-and-cd", 0, nodes, [Drive("N", 7, 10, 1, 4, 0), Drive("M", 7, 10, 2, 5, 0)]),
    ("read-only-card", 0, nodes, [Drive("Q", 7, 12, 1, 2, 1), Drive("H", 7, 10, 1, 3, 0)]),
    ("device-without-volumes", 0, nodes, []),
]
lines = []
for name, root, tree, drives in cases:
    table = {v.letter: v for v in drives}

    def storage(path):
        if path.startswith("disk:"):
            node = tree[int(path[5:])]
            return Storage(node.kind, node.number, 0)
        v = table[path[-2]]
        return Storage(v.kind, v.number, v.partition)

    env = dict(
        DRIVE_REMOVABLE=2,
        DRIVE_FIXED=3,
        os=os,
        string=string,
        defaultdict=defaultdict,
        itemgetter=itemgetter,
        GUID_DEVINTERFACE_DISK="disks",
        GetLogicalDrives=lambda: sum(1 << (ord(k) - 65) for k in table),
        GetDriveType=lambda p: table[p[0]].type,
        is_readonly=lambda p: bool(table[p].readonly),
        get_storage_number=storage,
        iterchildren=lambda i: [j for j, v in enumerate(tree) if v.parent == i],
        DeviceSet=lambda _: SimpleNamespace(
            interfaces=lambda: [
                (SimpleNamespace(DevInst=j), "disk:" + str(j)) for j, v in enumerate(tree) if v.kind
            ]
        ),
    )
    exec(code, env)
    value = env["get_drive_letters_for_device_single"](
        SimpleNamespace(devinst=root), env["get_storage_number_map"]()
    )
    expected = "".join(v for v in value["drive_letters"] if v not in value["readonly_drives"])
    lines.append(
        "\t".join([
            name,
            str(root),
            ";".join(",".join(map(str, v)) for v in tree),
            ";".join(",".join(map(str, v)) for v in drives),
            "letters=" + expected,
        ])
    )
Path(__file__).with_name("reference.tsv").write_text("\n".join(lines) + "\n")
print(f"Recorded {len(lines)} stock Windows volume associations.")
