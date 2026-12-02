"""Start the prepared stock firmware in a disposable headless QEMU session."""

from __future__ import annotations

import os
import random
import re
import runpy
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack, contextmanager, suppress
from pathlib import Path

RUNTIME_FILES = (
    "lab.py",
    "panel/server.py",
    "panel/controls.json",
    "out/kernel/Image",
    "out/initramfs.cpio.gz",
    "out/emmc.base.qcow2",
    "out/lab-layer.ext4",
    "out/fw/cmdline.txt",
    "out/keys/id_ed25519",
)


def available_offset(ports: list[int]) -> int:
    for offset in random.sample(range(10000, 50000), 50):
        with ExitStack() as sockets:
            try:
                for port in ports:
                    probe = sockets.enter_context(socket.socket())
                    probe.bind(("127.0.0.1", port + offset))
                return offset
            except OSError:
                continue
    raise RuntimeError("could not allocate local ports for the firmware VM")


def enable_port_offset(path: Path) -> None:
    text = path.read_text()
    if "MPCLAB_PORT_OFFSET" in text:
        return
    line = re.search(r"^PORTS = \{[^\n]+\}$", text, re.MULTILINE)
    if line is None:
        raise ValueError(f"{path}: unsupported firmware launcher port configuration")
    offset = '\nPORTS = {key: port + int(os.environ.get("MPCLAB_PORT_OFFSET", "0")) for key, port in PORTS.items()}'
    path.write_text(text[:line.end()] + offset + text[line.end():])


@contextmanager
def boot(source: Path):
    source = source.resolve()
    for name in RUNTIME_FILES:
        if not (source / name).is_file():
            raise ValueError(f"{source}: missing {name} in the prepared firmware runtime")
    if sys.platform == "win32":
        raise ValueError("the headless firmware runtime requires QEMU with a 9p share")
    missing = [tool for tool in ("qemu-system-aarch64", "qemu-img", "ssh") if not shutil.which(tool)]
    if missing:
        raise ValueError(f"missing runtime tools: {', '.join(missing)}")

    with tempfile.TemporaryDirectory(prefix="mpc2stems-vm-") as directory:
        root = Path(directory).resolve()
        for name in RUNTIME_FILES:
            target = root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            if name == "lab.py" or name.startswith("panel/"):
                shutil.copyfile(source / name, target)
            else:
                target.symlink_to(source / name)
        (root / "share").mkdir()
        staged_launcher = root / "lab.py"
        enable_port_offset(staged_launcher)
        env = os.environ.copy()
        env["MPC_FIRMWARE"] = "1.3.0.12"  # Flat runtime layout.
        launcher = runpy.run_path(str(staged_launcher))
        inherited_offset = int(os.environ.get("MPCLAB_PORT_OFFSET", "0"))
        ports = {name: port - inherited_offset for name, port in launcher["PORTS"].items()}
        offset = available_offset(list(ports.values()))
        env["MPCLAB_PORT_OFFSET"] = str(offset)
        env["PYTHONUNBUFFERED"] = "1"
        env.pop("LAB_GDB", None)
        env.pop("MPCLAB_SSH_CONTROL_PATH", None)
        qmp = launcher["qmp"]
        qmp_port = ports["qmp"] + offset
        disk = str(root / "out" / "run" / "emmc.qcow2")

        def owns_qemu() -> bool:
            try:
                drives = qmp("query-block", port=qmp_port).get("return", [])
            except (OSError, ValueError):
                return False
            return any(drive.get("inserted", {}).get("image", {}).get("filename") == disk
                       for drive in drives)

        print("Starting a disposable stock firmware VM", file=sys.stderr)
        log_path = root / "boot.log"
        with log_path.open("w") as log:
            process = subprocess.Popen(
                [sys.executable, str(root / "lab.py"), "run", "--headless"],
                cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            try:
                deadline = time.monotonic() + 30
                while process.poll() is None and time.monotonic() < deadline:
                    if owns_qemu():
                        yield root, env
                        return
                    time.sleep(0.25)
                log_tail = "\n".join(log_path.read_text(errors="replace").splitlines()[-12:])
                raise RuntimeError(f"headless firmware VM failed to start\n{log_tail}".rstrip())
            finally:
                if process.poll() is None:
                    if owns_qemu():
                        qmp("quit", port=qmp_port)
                    else:
                        # The panel inherits the launcher process group. If QEMU
                        # never opened its monitor, stop both launcher and panel.
                        with suppress(ProcessLookupError):
                            os.killpg(process.pid, signal.SIGTERM)
                    process.wait(timeout=15)
