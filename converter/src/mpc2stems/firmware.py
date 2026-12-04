"""Render per-pad stems through the stock MPC Sample 1.4 Song exporter."""

from __future__ import annotations

import json
import math
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
from collections.abc import Callable
from contextlib import contextmanager, nullcontext
from pathlib import Path

import numpy as np
import soundfile as sf

from . import model, updater, vm, xpj
from .wav import PCM24_SCALE, WAVE_FORMAT_IEEE_FLOAT, WAVE_FORMAT_PCM, read_wav

FIRMWARE_SHA256 = "473fb7260e597e61cc55d9d30595eb9d9aa1304ff1b88960e633ad19457dc91a"
TEMP_PROJECTS = "/data/TempProjects"
EXPORT_DIR = "/data/UserContent/Samples/User/Export"
WORK_NAME = ".mpc2stems-render"
WORK_DIR = f"/data/{WORK_NAME}"
SAMPLE_RATE = 44100


def song_pads(project: model.Project) -> dict[int, str]:
    tracks = project.drum_track_indices()
    if tracks != [0]:
        raise ValueError("firmware rendering requires a single drum program at track 0")
    pads = project.pads[0]
    by_index = project.sequence_by_index
    used = {note.pad_index for seq in project.song for note in by_index[seq].notes}
    labels = {}
    for index in sorted(used):
        layers = pads[index].unmuted_layers
        if layers and not pads[index].mute:
            layer = layers[0]
            labels[index] = layer.sample_name or layer.sample_file
    if not labels:
        raise ValueError("the project needs a Song arrangement with at least one sampled pad")
    return labels


def write_isolated_project(project: model.Project, path: Path, keep: int | None) -> None:
    document = project.container.document
    data = document["data"]
    for index, instrument in enumerate(data["tracks"][0]["program"]["drum"]["instruments"]):
        if index != keep:
            # Keep note events, loaded layers and voice allocation so other
            # pads still take part in the engine's choke and polyphony logic.
            instrument["mixable"]["volume"] = 0.0
    # Keep pad processing, faders, routing and timing. Render shared inserts
    # only in the full export, where their input is the complete mix.
    for mix in [data["mixer"], *(t["program"]["mixable"] for t in data["tracks"])]:
        for insert in mix.get("inserts", {}).get("effects", []):
            insert["enable"] = False
    xpj.write_project(path, project.container, document)


def pcm_units(path: Path, *, native: bool = False) -> np.ndarray:
    wav = read_wav(path)
    if wav.sample_rate != SAMPLE_RATE or wav.channels != 2 or not wav.frames:
        raise ValueError(f"{path}: expected non-empty 44.1 kHz stereo WAV")
    if wav.format_tag == WAVE_FORMAT_PCM and wav.bits_per_sample == 24:
        return (wav.samples * PCM24_SCALE).astype(np.int64)
    if not native and wav.format_tag == WAVE_FORMAT_IEEE_FLOAT:
        scaled = wav.samples * PCM24_SCALE
        limit = (2**53 - 1) // 128
        if np.all(np.abs(scaled) <= limit) and np.all(scaled == np.rint(scaled)):
            return scaled.astype(np.int64)
    raise ValueError(f"{path}: expected PCM24 or a lossless mix-interaction stem")


def finish_mix(stems: Path, mix: Path, summed: np.ndarray) -> dict:
    reference = pcm_units(mix, native=True)
    if reference.shape != summed.shape:
        raise ValueError("stem and mix export lengths differ")
    delta = reference - summed
    peak = int(np.abs(delta).max())
    interaction = None
    if peak:
        interaction = stems / "mix-interaction.wav"
        audio = delta / PCM24_SCALE
        # Float WAV leaves room for a correction above digital full scale.
        subtype = "FLOAT" if np.array_equal(audio, audio.astype(np.float32)) else "DOUBLE"
        sf.write(interaction, audio, SAMPLE_RATE, subtype=subtype)
        if not np.array_equal(summed + pcm_units(interaction), reference):
            raise ValueError("mix-interaction WAV failed its sample-accurate round trip")
    return {
        "frames": len(reference),
        "mix_interaction": interaction.name if interaction else None,
        "max_difference_before_interaction_lsb": peak,
        "mix_interaction_rms": float(np.sqrt(np.mean((delta / PCM24_SCALE) ** 2))),
        "sum_matches_firmware": True,
    }


class Lab:
    def __init__(self, path: Path, startup_wait: float, env: dict[str, str] | None = None):
        self.path = path.resolve()
        self.env = env
        if not math.isfinite(startup_wait) or startup_wait < 0:
            raise ValueError("--startup-wait must be a nonnegative number")
        self.startup_wait = startup_wait
        if not (self.path / "lab.py").is_file() or not (self.path / "share").is_dir():
            raise ValueError("--lab must point to a built virtual-mpc-sample checkout")
        port = 8765 + int((env if env is not None else os.environ).get("MPCLAB_PORT_OFFSET", "0"))
        self.panel = f"http://127.0.0.1:{port}/control"

    def ssh(self, command: str, *, timeout: float = 120) -> str:
        result = subprocess.run(
            [sys.executable, str(self.path / "lab.py"), "ssh", command],
            cwd=self.path, env=self.env, capture_output=True, text=True, timeout=timeout,
        )
        if result.returncode:
            raise RuntimeError(result.stderr.strip() or f"lab SSH failed: {command}")
        return result.stdout.strip()

    def wait_ready(self) -> None:
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            try:
                self.ssh(
                    "mountpoint -q /lab && systemctl is-active --quiet ac50 "
                    "&& mkdir -p /data/TempProjects",
                    timeout=5,
                )
                return
            except (RuntimeError, subprocess.TimeoutExpired):
                time.sleep(1)
        raise RuntimeError("the headless firmware guest did not become ready in 120 seconds")

    def control(self, name: str, action: str) -> None:
        payload = {"name": name, "action": action}
        if name == "PAD 12" and action == "press":
            payload["value"] = 100
        request = urllib.request.Request(
            self.panel, data=json.dumps(payload).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(request, timeout=5) as response:
            response.read()
        time.sleep(0.10)

    @contextmanager
    def workspace(self, shared: Path):
        guest = shlex.quote(f"/lab/{shared.name}")
        digest = self.ssh('sha256sum "/usr/bin/MPC Sample"').split()
        if not digest or digest[0] != FIRMWARE_SHA256:
            raise ValueError("firmware renderer requires the stock 1.4.0.8 lab binary")
        self.ssh(f"""set -e
            test -r {guest}/Temp-Project.xpj
            test -d {TEMP_PROJECTS}
            if systemctl show -p Environment --value ac50 | grep -q LD_PRELOAD; then
                echo 'Remove the lab preload before rendering' >&2
                exit 1
            fi
            if grep -Fq -e ' {TEMP_PROJECTS} ' -e ' {EXPORT_DIR} ' /proc/self/mountinfo; then
                echo 'The lab already has a project or export mount' >&2
                exit 1
            fi
            mkdir {WORK_DIR}""")
        try:
            self.ssh(f"""set -e
                mkdir {WORK_DIR}/project {WORK_DIR}/export
                systemctl stop ac50
                if ! test -d {EXPORT_DIR}; then
                    mkdir -p {EXPORT_DIR}
                    touch {WORK_DIR}/created-export-directory
                fi
                mount --bind {WORK_DIR}/project {TEMP_PROJECTS}
                mount --bind {WORK_DIR}/export {EXPORT_DIR}""")
            yield guest
        finally:
            self.ssh(f"""set -e
                systemctl stop ac50
                if grep -Fq ' /{WORK_NAME}/project {TEMP_PROJECTS} ' /proc/self/mountinfo; then
                    umount {TEMP_PROJECTS}
                fi
                if grep -Fq ' /{WORK_NAME}/export {EXPORT_DIR} ' /proc/self/mountinfo; then
                    umount {EXPORT_DIR}
                fi
                if test -f {WORK_DIR}/created-export-directory; then
                    rmdir {EXPORT_DIR} 2>/dev/null || true
                fi
                rm -rf {WORK_DIR}
                systemctl start ac50""")

    def render(self, guest: str, shared: Path, project: Path, target: Path) -> None:
        source = f"{guest}/{shlex.quote(project.name)}"
        self.ssh(f"""set -e
            systemctl stop ac50
            rm -f {EXPORT_DIR}/Song.wav
            rm -rf '{TEMP_PROJECTS}/Temp-Project_[ProjectData]'
            cp {source} {TEMP_PROJECTS}/Temp-Project.xpj
            cp -R {guest}/samples '{TEMP_PROJECTS}/Temp-Project_[ProjectData]'
            systemctl start ac50""")
        time.sleep(self.startup_wait)
        self.control("SHIFT", "press")
        try:
            self.control("PAD 12", "press")
            self.control("PAD 12", "release")
        finally:
            self.control("SHIFT", "release")
        for button in ("SCREEN 1", "SCREEN 2", "SCREEN 3"):
            time.sleep(0.25)
            self.control(button, "press")
            self.control(button, "release")

        spool = shared / "mix.wav"
        self.ssh(f"""set -e
            wav={EXPORT_DIR}/Song.wav
            for i in $(seq 1 1800); do
                if test -s "$wav"; then
                    pid=$(systemctl show -p MainPID --value ac50)
                    if ! ls -l "/proc/$pid/fd" | grep -q " -> $wav$"; then
                        cp "$wav" {guest}/mix.wav
                        exit 0
                    fi
                fi
                sleep 0.1
            done
            echo 'Song export did not finish in the lab' >&2
            exit 1""", timeout=200)
        shutil.move(spool, target)


def convert(
    project_path: Path, out: Path, lab_path: Path,
    slug: Callable[[str], str], startup_wait: float, *, headless: bool = False,
    from_updater: bool = False,
) -> dict:
    project = model.load(project_path)
    labels = song_pads(project)
    if not project.root.is_dir():
        raise ValueError(f"missing project sample folder: {project.root}")
    for pad in labels:
        for layer in project.pads[0][pad].unmuted_layers:
            if not (project.root / layer.sample_file).is_file():
                raise ValueError(f"pad {pad}: missing sample {layer.sample_file!r}")
    if out.exists():
        raise ValueError("choose a new output directory for the firmware render")
    out.parent.mkdir(parents=True, exist_ok=True)
    if from_updater:
        lab_path = updater.prepare(lab_path)
        headless = True
    runtime = vm.boot(lab_path) if headless else nullcontext((lab_path, None))
    with runtime as (path, env):
        lab = Lab(path, startup_wait, env)
        if headless:
            lab.wait_ready()
        return _render_project(project_path, project, labels, out, lab, slug)


def _render_project(
    project_path: Path, project: model.Project, labels: dict[int, str],
    out: Path, lab: Lab, slug: Callable[[str], str],
) -> dict:
    with (
        tempfile.TemporaryDirectory(prefix="mpc2stems-", dir=lab.path / "share") as share_dir,
        tempfile.TemporaryDirectory(prefix=".mpc2stems-", dir=out.parent) as stage_dir,
    ):
        shared = Path(share_dir)
        stage = Path(stage_dir) / "output"
        stems = stage / "stems"
        stems.mkdir(parents=True)
        original = shared / "Temp-Project.xpj"
        shutil.copyfile(project_path, original)
        shutil.copytree(project.root, shared / "samples")
        variant = shared / "isolated.xpj"
        mix = stage / "firmware-mix.wav"
        names = {}
        with lab.workspace(shared) as guest:
            print("Rendering the full song on stock firmware", file=sys.stderr)
            lab.render(guest, shared, original, mix)
            reference = pcm_units(mix, native=True)
            control = shared / "all-muted.wav"
            write_isolated_project(project, variant, None)
            lab.render(guest, shared, variant, control)
            silence = pcm_units(control, native=True)
            if silence.shape != reference.shape or np.any(silence):
                raise ValueError("all-muted firmware export did not yield aligned silence")
            summed = np.zeros_like(reference)
            for index, label in labels.items():
                print(f"Rendering pad {index:02d} on stock firmware", file=sys.stderr)
                name = f"{index:02d}-{slug(label)}.wav"
                write_isolated_project(project, variant, index)
                lab.render(guest, shared, variant, stems / name)
                samples = pcm_units(stems / name, native=True)
                if samples.shape != summed.shape:
                    raise ValueError(f"{name}: firmware export length differs from the full song")
                summed += samples
                names[index] = name
        report = finish_mix(stems, mix, summed)
        report.update(project=str(project_path), firmware="1.4.0.8", mix=mix.name, pads=names)
        (stage / "report.json").write_text(json.dumps(report, indent=2) + "\n")
        stage.rename(out)
    return report
