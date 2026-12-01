# /// script
# requires-python = ">=3.10"
# ///
"""Verify PLUS and MINUS move Tune by eight pads in every native scale."""
import argparse
import json
import os
import struct
import subprocess
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def main():
    import sys
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--lab', type=Path, default=Path(__file__).resolve().parents[3] / 'virtual-mpc-sample')
    args = parser.parse_args()
    sys.path.insert(0, str(args.lab))
    import lab

    pid = int(lab.guest('pidof "MPC Sample"').decode().split()[0])
    maps = lab.guest(f'cat /proc/{pid}/maps').decode().splitlines()
    first = next(line for line in maps if line.endswith('/run/mpclab-preload/minimod.so'))
    base = int(first.split('-')[0], 16)
    symbols = {}
    for line in subprocess.check_output(['nm', '-a', str(ROOT / 'build/minimod.elf')], text=True).splitlines():
        fields = line.split()
        if len(fields) >= 3:
            symbols[fields[-1]] = int(fields[0], 16)

    def read(name, fmt, offset=0):
        address = base + symbols[name] + offset
        raw = lab.guest(f'dd if=/proc/{pid}/mem bs=1 skip={address} count=4 2>/dev/null')
        return struct.unpack(fmt, raw)[0]

    def control(name, action, value=0):
        request = urllib.request.Request(
            f'http://127.0.0.1:{lab.PORTS["panel"]}/control',
            json.dumps({'name': name, 'action': action, 'value': value}).encode(),
            {'Content-Type': 'application/json'},
        )
        with urllib.request.urlopen(request, timeout=5) as response:
            assert json.load(response)['ok']
        time.sleep(.04)

    def tap(name):
        control(name, 'press', 100)
        control(name, 'release')

    def next_scale():
        control('16 LEVELS', 'press', 127)
        time.sleep(3.2)
        control('DATA', 'turn', 1)
        control('16 LEVELS', 'release')

    def wait_for(predicate, message):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if result := predicate():
                return result
            time.sleep(.02)
        raise AssertionError(message)

    def play_pad(pad):
        before = read('g_levels_pitch_calls', '<I')
        tap(f'PAD {pad}')
        wait_for(lambda: read('g_levels_pitch_calls', '<I') != before,
                 f'PAD {pad} did not reach the Tune pitch hook')
        return (read('g_levels_pitch_result', '<i'), read('g_levels_fine_result', '<i'))

    tap('SAMPLE')
    tap('PAD 1')
    tap('SCREEN 2')  # Tune tab
    tap('16 LEVELS')

    if os.environ.get('MINIMOD_FIRMWARE') == '1.3':
        baseline, fine = play_pad(1)
        tap('PLUS')
        assert play_pad(1) == (baseline + 8, fine)
        tap('MINUS')
        assert play_pad(1) == (baseline, fine)
        print('PASS: 1.3 chromatic pitch shift')
        return

    # Start on Chromatic. Compare pitches on the overlapping halves of the
    # shifted and unshifted grids, including the Microtonal fine-tune slots.
    for index in range(20):
        if index:
            next_scale()
        baseline = {pad: play_pad(pad) for pad in (1, 4, 9, 12)}
        tap('PLUS')
        for pad in (1, 4):
            assert (actual := play_pad(pad)) == baseline[pad + 8], (
                f'scale {index}: PLUS PAD {pad} returned {actual}, expected {baseline[pad + 8]}')
        tap('MINUS')
        assert play_pad(1) == baseline[1], f'scale {index}: MINUS did not undo PLUS'
        tap('MINUS')
        for pad in (9, 12):
            assert (actual := play_pad(pad)) == baseline[pad - 8], (
                f'scale {index}: MINUS PAD {pad} returned {actual}, expected {baseline[pad - 8]}')
        tap('PLUS')
        assert play_pad(12) == baseline[12], f'scale {index}: PLUS did not undo MINUS'
        print(f'PASS: scale {index} shifts eight pads in both directions', flush=True)


if __name__ == '__main__':
    main()
