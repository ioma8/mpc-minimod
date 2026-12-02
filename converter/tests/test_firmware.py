from argparse import Namespace
from pathlib import Path

import numpy as np
import soundfile as sf

from mpc2stems import cli, firmware, model, xpj
from mpc2stems.exact import write_int24
from mpc2stems.wav import PCM24_SCALE

PROJECT = Path(__file__).parents[1] / "project1" / "bapap1.xpj"


def test_isolation_keeps_voices_and_song_events(tmp_path):
    project = model.load(PROJECT)
    assert firmware.song_pads(project).keys() == {0, 1, 2, 9, 10, 13, 14, 16, 17, 18, 20, 27}
    variant = tmp_path / "pad.xpj"
    firmware.write_isolated_project(project, variant, keep=9)
    original = project.data
    isolated = xpj.read_project(variant).document["data"]
    for field in ("sequences", "songs", "samples"):
        assert isolated[field] == original[field]
    original_pads = original["tracks"][0]["program"]["drum"]["instruments"]
    isolated_pads = isolated["tracks"][0]["program"]["drum"]["instruments"]
    for index, (before, after) in enumerate(zip(original_pads, isolated_pads, strict=True)):
        if index != 9:
            before = {**before, "mixable": {**before["mixable"], "volume": 0.0}}
        assert after == before
    for track in isolated["tracks"]:
        effects = track["program"]["mixable"]["inserts"]["effects"]
        assert all(not effect["enable"] for effect in effects)


def test_native_sum_preserves_pad_pcm_and_detects_one_lsb_change(tmp_path):
    stems = tmp_path / "stems"
    stems.mkdir()
    mix = tmp_path / "mix.wav"
    # Two positive stems over one full scale. The full mix is negative, so
    # their correction needs more than 24 significant bits at some samples.
    pad = np.array([[8_388_607, 8_388_605], [2, -3]], dtype=np.int64)
    full_mix = np.array([[-8_388_607, -8_388_606], [-10, 6]], dtype=np.int64)
    write_int24(stems / "pad1.wav", pad)
    write_int24(stems / "pad2.wav", pad)
    write_int24(mix, full_mix)

    report = firmware.finish_mix(stems, mix, pad * 2)
    assert report["sum_matches_firmware"]
    correction = stems / report["mix_interaction"]
    assert sf.info(correction).subtype == "DOUBLE"
    args = Namespace(reference=mix, stems=stems)
    assert cli.cmd_verify(args) == 0
    assert np.array_equal(firmware.pcm_units(stems / "pad1.wav"), pad)

    audio, rate = sf.read(correction)
    audio[0, 0] += 1 / PCM24_SCALE
    sf.write(correction, audio, rate, subtype="DOUBLE")
    assert cli.cmd_verify(args) == 1
