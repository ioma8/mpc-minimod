import plistlib
import struct

import numpy as np
import pytest

from mpc2stems import garageband
from mpc2stems.wav import read_pcm24_ints, write_pcm24


@pytest.mark.parametrize("stem_count", [1, 12, 32])
def test_project_embeds_and_places_each_stem(tmp_path, stem_count):
    stems = tmp_path / "stems"
    stems.mkdir()
    names = [f"{index:02d}-pad.wav" for index in range(stem_count)]
    for index, name in enumerate(names):
        source = stems / name
        write_pcm24(source, np.array([[index / 64, -0.5], [0.25, 0.5]]), 44100)
        # Reproduce the firmware's advertised RIFF length omitting a chunk.
        blob = source.read_bytes()
        source.write_bytes(blob[:36] + b"atem\x04\x00\x00\x00test" + blob[36:])
    (stems / "mix-interaction.wav").write_bytes(b"not a pad stem")

    project = garageband.create_garageband_project(stems, "Pads", tmp_path / "Pads.band")
    audio = project / "Media/Audio Files"
    assert sorted(path.name for path in audio.iterdir()) == names
    for name in names:
        np.testing.assert_array_equal(read_pcm24_ints(audio / name), read_pcm24_ints(stems / name))

    alternative = project / "Alternatives/000"
    _, records = garageband._parse((alternative / "ProjectData").read_bytes())
    song = records[0]["payload"]
    assert song[0xE0] & 1 == song[0x39C] & 1 == 0
    assert song[0xDE] & 2 == song[0xF0] & 1 == 0
    track_group = [record for record in records if garageband._group(record) == garageband.TRACK_FOLDER]
    track_records = [record for record in track_group if record["tag"] == "Trak" and record["payload"]]
    assert [garageband._u32(record["header"], 0x12) for record in track_records] == list(range(len(track_records)))
    assert len({bytes(record["payload"][24:40]) for record in track_records}) == len(track_records)
    folder = [record["payload"] for record in track_group if record["tag"] == "MSeq"][-1]
    name_size = garageband._u16(folder, 0x10)
    assert garageband._u32(folder, 0x1C + name_size + (name_size & 1)) == len(track_records) * 60

    events = [record["payload"] for record in track_group if record["tag"] == "EvSq" and record["payload"][0] == 0x24]
    tracks = garageband._audio_tracks(records)
    mixer = [record for record in records if garageband._group(record) == 0x240000]
    channels = {
        garageband._u32(record["header"], 0x0E): record["payload"]
        for record in mixer if record["tag"] == "AuCO"
    }
    config = next(record["payload"] for record in mixer if record["tag"] == "AuCn")
    assert garageband._u16(config, 0x1A) == len(channels) - 1
    assert garageband._u16(config, 0x1C) >= stem_count
    for index, (_, _, _, strip) in enumerate(tracks[:stem_count]):
        payload = strip["payload"]
        name_size = payload[0x9E]
        channel = garageband._u16(payload, 0xA3 + name_size + (name_size & 1))
        assert channel == index
        assert struct.unpack_from("<HH", channels[channel], 4) == (0x40, index)
    assert [
        struct.unpack_from("<IB", events[0], offset + 0x10)
        for offset in range(0, len(events[0]) - 16, 80)
    ] == [(strip, number) for number, strip, _, _ in tracks[:stem_count]]
    metadata = plistlib.loads((alternative / "MetaData.plist").read_bytes())
    assert metadata["NumberOfTracks"] == len(tracks)


def test_failed_export_leaves_no_partial_project(tmp_path):
    (tmp_path / "pad.wav").write_bytes(b"invalid")
    project = tmp_path / "Pads.band"
    with pytest.raises(ValueError, match="pad.wav"):
        garageband.create_garageband_project(tmp_path, "Pads", project)
    assert sorted(path.name for path in tmp_path.iterdir()) == ["pad.wav"]
