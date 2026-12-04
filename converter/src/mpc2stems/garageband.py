"""Write a GarageBand 10.4 .band package around rendered stereo pad stems.

GarageBand's ProjectData format is undocumented. This writer uses a small,
GarageBand-created donor project and preserves its records while adding audio
slots in the format documented by the attributed gb-mcp reference.
"""

from __future__ import annotations

import plistlib
import shutil
import struct
import tempfile
import uuid
from pathlib import Path

import numpy as np

from .garageband_template import (
    FILE_HEADER, FILE_PAYLOAD, META_HEADER, META_PAYLOAD, PLACEMENT, REGION_HEADER,
    REGION_PAYLOAD,
)
from .wav import WAVE_FORMAT_PCM, riff_chunks

DONOR = Path(__file__).parent / "data" / "garageband-donor.band"
ROOT_HEADER = 24
RECORD_HEADER = 36
REGION_GROUP = 0x40000
TRACK_FOLDER = 0x40000
MIXER_GROUP = 0x240000
EVENT_SIZE = 80
TAIL_SIZE = 16
TRACK_SLOT_SIZE = 60


def _u16(data: bytes | bytearray, at: int) -> int:
    return struct.unpack_from("<H", data, at)[0]


def _u32(data: bytes | bytearray, at: int) -> int:
    return struct.unpack_from("<I", data, at)[0]


def _set16(data: bytearray, at: int, value: int) -> None:
    struct.pack_into("<H", data, at, value)


def _set32(data: bytearray, at: int, value: int) -> None:
    struct.pack_into("<I", data, at, value)


def _tag(header: bytes) -> str:
    return header[:4][::-1].decode("ascii")


def _record(tag: str, header: bytes, payload: bytes) -> dict:
    h = bytearray(header)
    _set32(h, 28, len(payload))
    return {"tag": tag, "header": h, "payload": bytearray(payload)}


def _parse(data: bytes) -> tuple[bytearray, list[dict]]:
    if data[:4] != bytes.fromhex("2347c0ab") or _u32(data, 16) != len(data) - ROOT_HEADER:
        raise ValueError("Invalid GarageBand donor ProjectData")
    root = bytearray(data[:ROOT_HEADER])
    records = []
    at = ROOT_HEADER
    while at < len(data):
        header = data[at:at + RECORD_HEADER]
        size = _u32(header, 28)
        if at + RECORD_HEADER + size > len(data):
            raise ValueError("Truncated GarageBand donor ProjectData")
        records.append(_record(_tag(header), header, data[at + RECORD_HEADER:at + RECORD_HEADER + size]))
        at += RECORD_HEADER + size
    return root, records


def _serialize(root: bytearray, records: list[dict]) -> bytes:
    chunks = [root]
    for record in records:
        header = bytearray(record["header"])
        _set32(header, 28, len(record["payload"]))
        chunks.extend((header, record["payload"]))
    out = bytearray().join(chunks)
    _set32(out, 16, len(out) - ROOT_HEADER)
    return bytes(out)


def _group(record: dict) -> int:
    return _u32(record["header"], 8)


def _set_song_length(records: list[dict], ticks: int) -> None:
    song = records[0]["payload"]
    old = _u32(song, 0x180) - 38400
    for offset in (0x180, 0x43C):
        _set32(song, offset, 38400 + ticks)
    for record in records:
        if record["tag"] != "MSeq" or _group(record) != TRACK_FOLDER or len(record["payload"]) < 0x50:
            continue
        name_len = _u16(record["payload"], 0x10)
        at = 0x10 + 2 + name_len + (name_len & 1) + 0x3C
        if at + 4 <= len(record["payload"]) and _u32(record["payload"], at) == old:
            _set32(record["payload"], at, ticks)


def _disable_click_track(song: bytearray) -> None:
    # GarageBand's disk export includes the metronome when enabled.
    for offset in (0xE0, 0x39C):
        song[offset] &= ~1
    song[0xDE] &= ~2
    song[0xF0] &= ~1


def _tempo(records: list[dict]) -> float:
    event = next((r for r in records if r["tag"] == "EvSq" and r["payload"][:1] == b"\x60" and len(r["payload"]) >= 0x14), None)
    return _u32(event["payload"], 0x10) / 10000 if event else 120.0


def _wav_info(path: Path) -> tuple[int, int, int, int, bytes]:
    try:
        chunks = dict(riff_chunks(path.read_bytes(), strict=True))
    except ValueError as exc:
        raise ValueError(f"{path.name}: {exc}") from exc
    fmt, data = chunks.get("fmt "), chunks.get("data")
    if fmt is None or len(fmt) < 16 or data is None:
        raise ValueError(f"WAV is missing its format or audio data: {path.name}")
    encoding, channels, rate, _byte_rate, block_align, bits = struct.unpack_from("<HHIIHH", fmt)
    if encoding != WAVE_FORMAT_PCM or channels not in (1, 2) or bits not in (16, 24):
        raise ValueError(f"GarageBand needs 16- or 24-bit PCM WAV: {path.name}")
    width = bits // 8
    if rate <= 0 or block_align != channels * width or not data or len(data) % block_align:
        raise ValueError(f"Invalid or empty WAV: {path.name}")
    return len(data) // block_align, rate, channels, width, data


def _with_overview(frames: int, rate: int, channels: int, width: int, pcm: bytes) -> bytes:
    raw = bytearray(44 + len(pcm))
    raw[:12] = b"RIFF\0\0\0\0WAVE"
    raw[12:16] = b"fmt "
    struct.pack_into("<IHHIIHH", raw, 16, 16, 1, channels, rate, rate * channels * width, channels * width, width * 8)
    raw[36:40] = b"data"
    struct.pack_into("<I", raw, 40, len(pcm))
    raw[44:] = pcm
    if len(pcm) % 2:
        raw.append(0)
    peaks = bytearray()
    samples = np.frombuffer(pcm, dtype=np.uint8).reshape(frames, channels, width)
    for start in range(0, frames, 256):
        block = samples[start:start + 256]
        if width == 2:
            values = block.view("<i2").astype(np.int32)
        else:
            packed = block.astype(np.int32)
            values = packed[:, :, 0] | (packed[:, :, 1] << 8) | (packed[:, :, 2] << 16)
            values = (values ^ 0x800000) - 0x800000
            values >>= 8
        peak = int(np.max(np.abs(values), initial=0))
        peaks.extend(struct.pack("<H", min(peak, 32767)))
    chunk = struct.pack("<II", frames, 0) + peaks
    raw.extend(b"LGWV" + struct.pack("<I", len(chunk)) + chunk)
    struct.pack_into("<I", raw, 4, len(raw) - 8)
    return bytes(raw)


def _audio_payload(template: bytes, filename: str, frames: int, rate: int, channels: int, bits: int, size: int) -> bytes:
    old_chars = _u16(template, 8)
    name = filename.encode("utf-16le")
    payload = bytearray(template[:10] + name + template[10 + old_chars * 2:])
    _set16(payload, 8, len(name) // 2)
    wave_at = payload.find(b"EVAW")
    if wave_at < 0:
        raise ValueError("Invalid audio slot template")
    _set32(payload, wave_at + 12, frames)
    _set32(payload, wave_at + 20, rate)
    _set16(payload, wave_at + 24, channels)
    _set16(payload, wave_at + 26, bits)
    _set32(payload, wave_at - 0x32, size)
    folder_at = wave_at - 0x13E
    payload[folder_at:wave_at - 0x62] = b"\0" * (0x13E - 0x62)
    payload[folder_at:folder_at + len(b"Audio Files")] = b"Audio Files"
    return bytes(payload)


def _region_payload(template: bytes, name: str, frames: int) -> bytes:
    payload = bytearray(template)
    old_len = _u16(payload, 0x4A)
    old_span = 2 + old_len + (old_len & 1)
    encoded = name.encode("ascii", errors="replace")
    span = 2 + len(encoded) + (len(encoded) & 1)
    payload = payload[:0x4A] + bytearray(struct.pack("<H", len(encoded))) + bytearray(encoded) + bytearray(span - 2 - len(encoded)) + payload[0x4A + old_span:]
    _set32(payload, 0x16, frames)
    name_end = 0x4A + span
    payload[0x2A:0x2E] = uuid.uuid4().bytes[:4]
    payload[name_end + 0x56:name_end + 0x5A] = uuid.uuid4().bytes[:4]
    payload[name_end + 0x5E:name_end + 0x66] = uuid.uuid4().bytes[:8]
    return bytes(payload)


def _audio_tracks(records: list[dict]) -> list[tuple[int, int, dict, dict]]:
    envi = {_group(r) >> 16: r for r in records if r["tag"] == "Envi"}
    out = []
    number = 0
    for r in records:
        if r["tag"] != "Trak" or _group(r) != TRACK_FOLDER or len(r["payload"]) < 12 or _u32(r["payload"], 0) & 0xFFFF != 1:
            continue
        strip = _u32(r["payload"], 8)
        e = envi.get(strip)
        if not e or len(e["payload"]) <= 0xA0 or e["payload"][0x60] & 0x80:
            continue
        number += 1
        out.append((number, strip, r, e))
    return out


def _ensure_audio_channels(records: list[dict], count: int) -> None:
    config = next(
        r["payload"] for r in records if r["tag"] == "AuCn" and _group(r) == MIXER_GROUP
    )
    existing = _u16(config, 0x1C)
    if count <= existing:
        return

    # Audio strips occupy the first mixer slots. Keep input, aux, output,
    # and bus objects (and their plug-in records) together as they move.
    added = count - existing
    mixer = [
        (i, r) for i, r in enumerate(records)
        if r["tag"] in ("AuCO", "AuCU") and _group(r) == MIXER_GROUP
    ]
    insertion = next(i for i, r in mixer if _u32(r["header"], 0x0E) == existing)
    template = next(
        r for _, r in mixer if r["tag"] == "AuCO" and r["payload"][0x3D:0x44] == b"Audio 6"
    )
    for _, record in mixer:
        position = _u32(record["header"], 0x0E)
        if position >= existing:
            _set32(record["header"], 0x0E, position + added)

    channels = []
    for channel in range(existing, count):
        record = _record("AuCO", template["header"], template["payload"])
        _set32(record["header"], 0x0E, channel)
        _set16(record["payload"], 6, channel)
        name = f"Audio {channel + 1}".encode("ascii")
        record["payload"][0x3D:0x4C] = name.ljust(15, b"\0")
        channels.append(record)
    records[insertion:insertion] = channels
    _set16(config, 0x1A, _u16(config, 0x1A) + added)
    _set16(config, 0x1C, count)
    config.extend(b"\x01\x00\x00\x00" * added)


def _add_tracks(records: list[dict], count: int) -> None:
    tracks = _audio_tracks(records)
    if not tracks:
        raise ValueError("The donor has no audio tracks")
    if count <= len(tracks):
        return
    template = tracks[-1]
    track_record, envi_record = template[2], template[3]
    next_strip = max(_group(r) >> 16 for r in records if r["tag"] == "Envi") + 4
    _ensure_audio_channels(records, count)
    track_additions: list[dict] = []
    envi_additions: list[dict] = []
    for i in range(len(tracks) + 1, count + 1):
        strip = next_strip
        next_strip += 4
        channel = i - 1
        name = f"Pad {i:02d}".encode("ascii")
        trak = _record("Trak", track_record["header"], bytes(track_record["payload"]))
        _set32(trak["header"], 0x12, i - 1)
        _set32(trak["payload"], 0, 1)
        _set32(trak["payload"], 8, strip)
        trak["payload"][24:40] = uuid.uuid4().bytes
        envi = _record("Envi", envi_record["header"], bytes(envi_record["payload"]))
        _set32(envi["header"], 8, strip << 16)
        _set32(envi["payload"], 16, strip)
        old_len = envi["payload"][0x9E]
        envi["payload"][0xA0:0xA0 + old_len] = name[:old_len].ljust(old_len, b" ")
        name_end = 0xA0 + old_len + (old_len & 1)
        envi["payload"][name_end] = i
        _set16(envi["payload"], name_end + 3, channel)
        track_additions.append(trak)
        envi_additions.append(envi)
    at = max(i for i, record in enumerate(records) if record["tag"] == "Envi") + 1
    records[at:at] = envi_additions

    master = next(
        i for i, record in enumerate(records)
        if record["tag"] == "Trak" and _group(record) == TRACK_FOLDER
        and len(record["payload"]) >= 4 and _u32(record["payload"], 0) & 0xFFFF == 3
    )
    _set32(records[master]["header"], 0x12, count)
    folder = next(
        record["payload"] for record in reversed(records[:master])
        if record["tag"] == "MSeq" and _group(record) == TRACK_FOLDER
    )
    name_length = _u16(folder, 0x10)
    byte_count = 0x1C + name_length + (name_length & 1)
    # GarageBand uses this table size to resolve placements to tracks.
    _set32(folder, byte_count, TRACK_SLOT_SIZE * (count + 1))
    records[master:master] = track_additions


def create_garageband_project(stems_dir: Path, project_name: str, destination: Path) -> Path:
    """Create a fresh .band package; the destination must not already exist."""
    stem_files = sorted(p for p in stems_dir.glob("*.wav") if p.name != "mix-interaction.wav")
    if not stem_files:
        raise ValueError(f"No per-pad WAV stems found in {stems_dir}")
    if destination.exists() or destination.is_symlink():
        raise FileExistsError(destination)
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".mpc2stems-", dir=destination.parent) as stage_dir:
        stage = Path(stage_dir) / "project.band"
        shutil.copytree(DONOR, stage)
        _build_project(stem_files, project_name, stage)
        if destination.exists() or destination.is_symlink():
            raise FileExistsError(destination)
        stage.rename(destination)
    return destination


def _build_project(stem_files: list[Path], project_name: str, destination: Path) -> None:
    root, records = _parse((DONOR / "Alternatives/000/ProjectData").read_bytes())
    _disable_click_track(records[0]["payload"])
    _add_tracks(records, len(stem_files))
    if len(stem_files) < sum(r["tag"] == "AuFl" for r in records):
        records = [
            r for r in records
            if not (r["tag"] in ("AuFl", "AuRg") and _group(r) >= len(stem_files) * REGION_GROUP)
            and not (r["tag"] == "GenM" and _group(r) >= (len(stem_files) + 1) * REGION_GROUP)
        ]
    list_record = next((r for r in records if r["tag"] == "EvSq" and _group(r) == TRACK_FOLDER and r["payload"][:1] in (b"\x20", b"\x24")), None)
    if not list_record:
        raise ValueError("The donor has no audio placement list")
    existing_events = [bytes(list_record["payload"][i:i + EVENT_SIZE]) for i in range(0, len(list_record["payload"]) - TAIL_SIZE, EVENT_SIZE) if list_record["payload"][i] == 0x24]
    if len(existing_events) < min(5, len(stem_files)):
        raise ValueError("The GarageBand donor has too few audio slots")
    audio_records = [r for r in records if r["tag"] == "AuFl"]
    region_records = [r for r in records if r["tag"] == "AuRg"]
    for index in range(len(audio_records), len(stem_files)):
        file_header = bytearray(FILE_HEADER)
        region_header = bytearray(REGION_HEADER)
        metadata_header = bytearray(META_HEADER)
        metadata_payload = bytearray(META_PAYLOAD)
        _set32(file_header, 8, index * REGION_GROUP)
        _set32(region_header, 8, index * REGION_GROUP)
        _set32(metadata_header, 8, (index + 1) * REGION_GROUP)
        _set32(metadata_payload, 0x0C, index * 4)
        file_record = _record("AuFl", file_header, FILE_PAYLOAD)
        region_record = _record("AuRg", region_header, REGION_PAYLOAD)
        metadata_record = _record("GenM", metadata_header, metadata_payload)
        last_region = max((i for i, r in enumerate(records) if r["tag"] == "AuRg"), default=-1)
        if last_region < 0:
            last_region = max(i for i, r in enumerate(records) if r["tag"] == "TxSt")
        records[last_region + 1:last_region + 1] = [file_record, region_record]
        last_meta = max(i for i, r in enumerate(records) if r["tag"] == "GenM")
        records.insert(last_meta + 1, metadata_record)
        audio_records.append(file_record)
        region_records.append(region_record)
    audio_dir = destination / "Media" / "Audio Files"
    audio_dir.mkdir(parents=True, exist_ok=True)
    tempo = _tempo(records)
    longest_ticks = 0
    for i, stem in enumerate(stem_files):
        frames, rate, channels, width, pcm = _wav_info(stem)
        longest_ticks = max(longest_ticks, int(frames * tempo * 960 / (rate * 60) + 0.999999))
        bits = width * 8
        file_name = f"{stem.stem}.wav"
        audio = _with_overview(frames, rate, channels, width, pcm)
        (audio_dir / file_name).write_bytes(audio)
        file_record = audio_records[i]
        file_record["payload"] = bytearray(_audio_payload(FILE_PAYLOAD, file_name, frames, rate, channels, bits, len(audio)))
        region = region_records[i]
        region["payload"] = bytearray(_region_payload(REGION_PAYLOAD, stem.stem, frames))
    # Fresh placements, one stem per visible audio track, all beginning at bar 1.
    events = []
    tracks = _audio_tracks(records)
    for i in range(len(stem_files)):
        ev = bytearray(PLACEMENT)
        track_no, strip, _, _ = tracks[i]
        _set32(ev, 0x10, strip)
        ev[0x14] = track_no
        _set32(ev, 0x2C, i * 4)
        events.append(ev)
    # Remove old audio placements, preserve any non-audio entries and the 16-byte trailer.
    payload = list_record["payload"]
    keep = [payload[i:i + EVENT_SIZE] for i in range(0, len(payload) - TAIL_SIZE, EVENT_SIZE) if payload[i] != 0x24]
    list_record["payload"] = bytearray(b"".join(keep + events) + bytes(payload[-TAIL_SIZE:]))
    for _, _, trak, _ in tracks[:len(stem_files)]:
        _set32(trak["payload"], 0, 0x00140001)
    # Link the file chain across every audio record.
    for i, rec in enumerate(audio_records):
        payload = rec["payload"]
        at = payload.find(b"EVAW")
        if at >= 0:
            payload[at + 0x38] = (i + 1) & 0xFF
            _set32(payload, at + 0x3E, (i + 1) * 4 if i + 1 < len(audio_records) else 0xFFFFFFFF)
    _set_song_length(records, longest_ticks)
    data_path = destination / "Alternatives/000/ProjectData"
    data_path.parent.mkdir(parents=True, exist_ok=True)
    data_path.write_bytes(_serialize(root, records))
    metadata = plistlib.loads((DONOR / "Alternatives/000/MetaData.plist").read_bytes())
    metadata["AudioFiles"] = [f"Audio Files/{p.stem}.wav" for p in stem_files]
    metadata["UnusedAudioFiles"] = []
    metadata["NumberOfTracks"] = len(tracks)
    meta_path = destination / "Alternatives/000/MetaData.plist"
    meta_path.write_bytes(plistlib.dumps(metadata, fmt=plistlib.FMT_BINARY))
    resources = destination / "Resources"
    resources.mkdir(parents=True, exist_ok=True)
    info = plistlib.loads((DONOR / "Resources/ProjectInformation.plist").read_bytes())
    info["VariantNames"] = {"0": project_name}
    info["VariantNamesV2"] = {"0": project_name}
    (resources / "ProjectInformation.plist").write_bytes(plistlib.dumps(info, fmt=plistlib.FMT_XML))
