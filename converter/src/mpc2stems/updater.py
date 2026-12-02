"""Prepare and cache a headless runtime from the stock 1.4.0.8 updater."""

from __future__ import annotations

import hashlib
import lzma
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
from contextlib import contextmanager
from pathlib import Path
from typing import BinaryIO

from .vm import RUNTIME_FILES

FIRMWARE = "1.4.0.8"
UPDATE_SIZE = 242_687_968
UPDATE_SHA256 = "c9a3adeb23e247e702b11974e982b82f3e95cc9e33f3e176bdf6411939a3d280"
CACHE_NAME = f"v2-{UPDATE_SHA256}"
DEFAULT_CACHE = Path("out-firmware-runtime")
DEFAULT_KIT = Path("out-firmware-kit")
BASE_DISK = "out/emmc.base.qcow2"
TEMPLATE_DISK = "out/emmc.template.qcow2"
BOOT_FILES = tuple(name for name in RUNTIME_FILES if name != BASE_DISK)
DISK_SIZE = 8 << 30
SECTOR = 512
ROOT_VERITY = "31f23561d7de23e4f75c5eccc09856236f30e58b97eb5c4d6c5f218484e315fc"

# Slot locations in the verified QEMU eMMC layout, in 512-byte sectors.
# The AZ0x update stores recovery first, then boot, then rootfs.
PARTITIONS = (
    (b"PARR", 9, 414720, 676863, "31c92ac2cd4f687d15028a9a1707fc1516e02b7b8af03435e7030c4bd44f514e"),
    (b"PART", 8, 152576, 414719, "62acb85dabc61d5ac9adaa5f7971fd66211c94b2119d6044ac8717ea4f3fb03e"),
    (b"PART", 10, 676864, 2774015, "c24727870ed2c817c8a6d793d85d593cccf4fb4967b124adb6af34befcd01f33"),
)


@contextmanager
def open_image(updater: Path):
    if updater.is_dir() and updater.suffix.lower() == ".app":
        with (updater / "Contents" / "Resources" / "Update.img").open("rb") as image:
            if os.fstat(image.fileno()).st_size != UPDATE_SIZE:
                raise ValueError("the updater does not contain the supported stock 1.4.0.8 image")
            yield image
        return
    try:
        with zipfile.ZipFile(updater) as archive:
            members = [
                info for info in archive.infolist()
                if info.filename.endswith(".app/Contents/Resources/Update.img")
                and not info.filename.startswith("__MACOSX/")
            ]
            if len(members) != 1 or members[0].file_size != UPDATE_SIZE:
                raise ValueError("the ZIP must contain one stock MPC Sample 1.4.0.8 updater image")
            with archive.open(members[0]) as image:
                yield image
    except zipfile.BadZipFile as exc:
        raise ValueError(f"{updater}: invalid updater ZIP") from exc


def copy_boot_files(source: Path, target: Path) -> None:
    for name in BOOT_FILES:
        path = target / name
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source / name, path)


def verify_kit(source: Path, disk_name: str) -> None:
    for name in (*BOOT_FILES, disk_name):
        path = source / name
        if not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"{source}: missing {name}")
    if ROOT_VERITY not in (source / "out" / "fw" / "cmdline.txt").read_text():
        raise ValueError(f"{source}: expected boot support for stock firmware {FIRMWARE}")


def run_qemu_tool(*command: str) -> None:
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip() or f"{command[0]} failed")


def create_kit(source: Path, kit: Path) -> None:
    """Save boot support and a blank eMMC template from a prepared runtime."""
    verify_kit(source, BASE_DISK)
    if kit.exists() or kit.is_symlink():
        raise ValueError("choose a new output directory for the boot kit")
    kit.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="kit-", dir=kit.parent) as work:
        stage = Path(work) / "kit"
        copy_boot_files(source, stage)
        working_disk = Path(work) / "scratch.qcow2"
        run_qemu_tool("qemu-img", "convert", "-f", "qcow2", "-O", "qcow2",
                      str(source / BASE_DISK), str(working_disk))
        # Clear factory and firmware partitions and user data. Keep the GPT and
        # the content filesystem from the clean runtime built by the converter.
        ranges = ((21504 * SECTOR, 2774016 * SECTOR),
                  (11162624 * SECTOR, DISK_SIZE - 34 * SECTOR))
        for start, stop in ranges:
            for offset in range(start, stop, 1 << 30):
                length = min(stop - offset, 1 << 30)
                run_qemu_tool("qemu-io", "-f", "qcow2", "-c",
                              f"write -z -u {offset} {length}", str(working_disk))
        run_qemu_tool("qemu-img", "convert", "-f", "qcow2", "-O", "qcow2",
                      str(working_disk), str(stage / TEMPLATE_DISK))
        stage.rename(kit)


def write_firmware(image: BinaryIO, disk: BinaryIO) -> None:
    disk.seek(SECTOR)
    header = disk.read(92)
    if header[:8] != b"EFI PART":
        raise ValueError("boot kit disk has no GPT")
    table, count, entry_size = struct.unpack_from("<QII", header, 72)
    if table != 2 or count < 10 or entry_size != 128:
        raise ValueError("boot kit disk has an unexpected GPT layout")

    image.seek(0xD0)  # Skip the raw BOOT entry.
    entries = [struct.unpack("<4sIQQQ32s", image.read(64)) for _ in PARTITIONS]
    for entry, (tag, number, first, last, expected) in zip(entries, PARTITIONS):
        actual, compression, offset, remaining, _, _ = entry
        disk.seek(table * SECTOR + (number - 1) * entry_size + 32)
        if struct.unpack("<QQ", disk.read(16)) != (first, last):
            raise ValueError(f"boot kit disk has the wrong geometry for partition {number}")
        if actual != tag or compression != 1 or offset + remaining > UPDATE_SIZE:
            raise ValueError(f"invalid firmware partition {number}")

        image.seek(offset)
        disk.seek(first * SECTOR)
        limit = (last + 1) * SECTOR
        decoder = lzma.LZMADecompressor(format=lzma.FORMAT_XZ)
        digest = hashlib.sha256()
        while remaining:
            chunk = image.read(min(remaining, 1 << 20))
            if not chunk:
                raise ValueError(f"incomplete firmware partition {number}")
            remaining -= len(chunk)
            decoded = decoder.decompress(chunk)
            if disk.tell() + len(decoded) > limit:
                raise ValueError(f"firmware partition {number} exceeds its disk slot")
            disk.write(decoded)
            digest.update(decoded)
            if decoder.eof:
                break
        if remaining or not decoder.eof or decoder.unused_data or digest.hexdigest() != expected:
            raise ValueError(f"firmware partition {number} failed validation")


def build_runtime(image: BinaryIO, kit: Path, complete: Path) -> None:
    verify_kit(kit, TEMPLATE_DISK)
    copy_boot_files(kit, complete)
    raw = complete.parent / "emmc.raw"
    run_qemu_tool("qemu-img", "convert", "-f", "qcow2", "-O", "raw",
                  str(kit / TEMPLATE_DISK), str(raw))
    if raw.stat().st_size != DISK_SIZE:
        raise ValueError("boot kit disk has an unexpected size")
    with raw.open("r+b") as disk:
        write_firmware(image, disk)
    run_qemu_tool("qemu-img", "convert", "-f", "raw", "-O", "qcow2",
                  str(raw), str(complete / BASE_DISK))


def prepare(updater: Path, cache: Path = DEFAULT_CACHE, kit: Path = DEFAULT_KIT) -> Path:
    if sys.platform == "win32":
        raise ValueError("the firmware updater requires QEMU with a 9p share")
    import fcntl

    with open_image(updater) as image:
        digest = hashlib.file_digest(image, "sha256").hexdigest()
        if digest != UPDATE_SHA256:
            raise ValueError("the updater image does not match the supported stock 1.4.0.8 build")
        cache = cache.resolve()
        runtime = cache / CACHE_NAME
        cache.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (cache / ".build.lock").open("ab") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            if all((runtime / name).is_file() and (runtime / name).stat().st_size
                   for name in RUNTIME_FILES):
                print(f"Using cached stock firmware runtime in {runtime}", file=sys.stderr)
                return runtime
            if not kit.is_dir():
                raise ValueError(
                    f"missing boot kit at {kit}; create one with 'mpc2stems runtime-kit' "
                    "from a prepared runtime or copy an existing boot kit"
                )
            print(f"Preparing stock firmware runtime in {cache}", file=sys.stderr)
            with tempfile.TemporaryDirectory(prefix="build-", dir=cache) as work:
                complete = Path(work) / "runtime"
                build_runtime(image, kit.resolve(), complete)
                if runtime.exists() or runtime.is_symlink():
                    runtime.rename(Path(work) / "incomplete")
                complete.rename(runtime)
        return runtime
