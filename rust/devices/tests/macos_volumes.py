"""Replay stock macOS BSD disk selection and mount mapping against the native resolver."""

import json
import os
import plistlib
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

CASES = {
    "whole-device": ([(11, "disk12")], {"/dev/disk12": "/Volumes/Reader"}),
    "partition-order": (
        [(11, "disk12s2"), (11, "disk12s1")],
        {"/dev/disk12s1": "/Volumes/Main", "/dev/disk12s2": "/Volumes/Card"},
    ),
    "whole-disk-first": (
        [(11, "disk2s1"), (11, "disk12")],
        {"/dev/disk2s1": "/Volumes/Card", "/dev/disk12": "/Volumes/Main"},
    ),
    "two-similar-readers": (
        [(12, "disk8"), (11, "disk9s1")],
        {"/dev/disk8": "/Volumes/Other", "/dev/disk9s1": "/Volumes/Reader"},
    ),
    "file-system-url": ([(11, "disk4s1")], {"fat://disk4s1/Café & books": "/Volumes/Café & books"}),
    "direct-node-wins": (
        [(11, "disk4s1")],
        {"fat://disk4s1/old": "/Volumes/Old", "/dev/disk4s1": "/Volumes/Active"},
    ),
    "unmounted-main-with-card": (
        [(11, "disk4s1"), (11, "disk5s1")],
        {"/dev/disk5s1": "/Volumes/Card"},
    ),
    "other-unrelated-volume": ([(11, "disk4s1")], {"/dev/disk40s1": "/Volumes/Unrelated"}),
}


def stock(name):
    from calibre.devices.usbms.driver import USBMS
    from calibre.devices.usbms.device import USBDevice
    from calibre.devices.errors import DeviceError
    from calibre_extensions import usbobserver
    from unittest.mock import patch
    from contextlib import redirect_stdout
    from io import StringIO

    records, mounts = CASES[name]
    driver = USBMS(None)
    driver.detected_device = USBDevice((1, 2, 3, "Maker", "Model", "11"))
    driver.osx_get_usb_drives = lambda: [
        ("/dev/" + dev, 1, 2, 3, "Maker", "Model", str(owner)) for owner, dev in records
    ]
    driver.osx_bsd_names = driver._osx_bsd_names
    with (
        patch.object(usbobserver, "get_mounted_filesystems", return_value=mounts.copy()),
        redirect_stdout(StringIO()),
    ):
        try:
            driver.open_osx()
        except DeviceError:
            return []
    return [
        p.rstrip("/")
        for p in (driver._main_prefix, driver._card_a_prefix, driver._card_b_prefix)
        if p
    ]


def invoke(mode, name):
    if mode == "original":
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(
                os.environ,
                CALIBRE_CONFIG_DIRECTORY=tmp,
                CALIBRE_CACHE_DIRECTORY=tmp,
                CALIBRE_IGNORE_CUSTOM_PLUGINS="1",
                CALIBRE_NO_LIVE_MODULES="1",
            )
            env.pop("CALIBRE_DEVELOP_FROM", None)
            result = subprocess.check_output(
                [
                    Path(env["CALIBRE_BIN_DIR"]) / "calibre-debug",
                    "-e",
                    Path(__file__).resolve(),
                    "--",
                    "stock",
                    name,
                ],
                env=env,
                text=True,
            )
            print(json.dumps(json.loads(result)))
    else:
        media, mounts = CASES[name]
        env = dict(
            os.environ,
            CALIBRE_MAC_MOUNT_FIXTURE=json.dumps(dict(owner=11, media=media, mounts=mounts)),
        )
        output = subprocess.check_output(
            [env["MAC_MOUNT_BINARY"], "--exact", "tests::recorded_mount_case", "--nocapture"],
            text=True,
            env=env,
        )
        print(
            json.dumps(
                json.loads(
                    next(
                        line.removeprefix("MOUNT_RESULT ")
                        for line in output.splitlines()
                        if line.startswith("MOUNT_RESULT ")
                    )
                )
            )
        )


def test_disk_image(binary, temp):
    image = temp / "reader.dmg"
    mount = (temp / "FAT reader").resolve()
    mount.mkdir()
    subprocess.run(
        [
            "hdiutil",
            "create",
            "-quiet",
            "-size",
            "32m",
            "-fs",
            "MS-DOS",
            "-volname",
            "RUNEREADER",
            image,
        ],
        check=True,
    )
    attached = subprocess.check_output([
        "hdiutil",
        "attach",
        "-plist",
        "-nobrowse",
        "-mountpoint",
        mount,
        image,
    ])
    try:
        entity = next(
            item
            for item in plistlib.loads(attached)["system-entities"]
            if item.get("mount-point") == str(mount)
        )
        device = Path(entity["dev-entry"])
        stock = Path(os.environ["CALIBRE_BIN_DIR"]) / "calibre-debug"
        code = (
            "from calibre_extensions.usbobserver import get_mounted_filesystems;"
            "import json; print(json.dumps(get_mounted_filesystems()))"
        )
        stock_mounts = json.loads(
            subprocess.check_output(
                [stock, "-c", code],
                env=dict(
                    os.environ,
                    CALIBRE_CONFIG_DIRECTORY=str(temp / "config"),
                    CALIBRE_CACHE_DIRECTORY=str(temp / "cache"),
                ),
                text=True,
            )
        )
        assert any(
            dest == str(mount)
            and (source == str(device) or device.name in source.split("/")[-2:-1])
            for source, dest in stock_mounts.items()
        )
        subprocess.run(
            [binary, "--exact", "tests::checks_a_mounted_disk_image"],
            env=dict(
                os.environ,
                CALIBRE_TEST_DISK_IMAGE_VOLUME=str(mount),
                CALIBRE_TEST_DISK_IMAGE_BSD_NAME=device.name,
            ),
            check=True,
        )
        print("Stock and native found the same temporary FAT volume. USB discovery excluded it.")
    finally:
        subprocess.run(["hdiutil", "detach", "-quiet", mount], check=True)


def replay():
    script = Path(__file__).resolve()
    manifest = script.parents[1] / "src/mounts/mac/Cargo.toml"
    build = subprocess.check_output(
        [
            "cargo",
            "test",
            "--locked",
            "--manifest-path",
            manifest,
            "--no-run",
            "--message-format=json",
        ],
        text=True,
    )
    binary = next(
        j["executable"] for j in map(json.loads, build.splitlines()) if j.get("executable")
    )
    env = dict(os.environ, MAC_MOUNT_BINARY=binary)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        if "--disk-image" in sys.argv:
            test_disk_image(binary, root)
        inputs = root / "inputs.jsonl"
        inputs.write_text(
            "".join(json.dumps(dict(name=name, args=[name])) + "\n" for name in CASES)
        )
        cli = os.environ.get("RUST_ANYTHING", "rust-anything")
        prefix = [sys.executable, str(script), "invoke"]
        subprocess.run(
            [
                cli,
                "app",
                "record",
                root,
                "--name",
                "mac-reader-volumes",
                "--inputs",
                inputs,
                "--no-traps",
                "--",
                *prefix,
                "original",
            ],
            env=env,
            check=True,
        )
        subprocess.run(
            [cli, "app", "replay", root, "--build", shlex.join([*prefix, "native"])],
            env=env,
            check=True,
        )


if __name__ == "__main__":
    if sys.argv[1:2] == ["stock"]:
        print(json.dumps(stock(sys.argv[2])))
    elif sys.argv[1:2] == ["invoke"]:
        invoke(sys.argv[2], sys.argv[3])
    else:
        replay()
