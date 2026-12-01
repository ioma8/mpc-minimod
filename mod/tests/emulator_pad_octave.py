# /// script
# requires-python = ">=3.10"
# ///
"""Verify PLUS shifts a physical 16 Levels pad by eight semitones."""
import argparse
import json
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

    def tap(name):
        for action in ('press', 'release'):
            request = urllib.request.Request(
                f'http://127.0.0.1:{lab.PORTS["panel"]}/control',
                json.dumps({'name': name, 'action': action, 'value': 100}).encode(),
                {'Content-Type': 'application/json'},
            )
            urllib.request.urlopen(request, timeout=5).read()
            time.sleep(.02)

    def wait_for(predicate, message):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if result := predicate():
                return result
            time.sleep(.02)
        raise AssertionError(message)

    def play_pad():
        before = read('g_levels_pitch_calls', '<I')
        tap('PAD 1')
        wait_for(lambda: read('g_levels_pitch_calls', '<I') > before,
                 'physical pad did not reach pitch hook')
        return read('g_levels_pitch_result', '<i')

    tap('SAMPLE')
    tap('PAD 1')
    if read('g_midi', '<i', 4) == 0:  # first field is the dispatcher flag; level flag follows at +4
        tap('16 LEVELS')
        wait_for(lambda: read('g_midi', '<i', 4) != 0, '16 Levels did not become active')
    baseline = play_pad()

    tap('PLUS')
    shifted = play_pad()
    assert shifted - baseline == 8, f'PLUS should add 8 semitones: {baseline} -> {shifted}'

    tap('MINUS')
    lowered = play_pad()
    assert lowered == baseline, f'MINUS should undo PLUS: {shifted} -> {lowered}'
    print(f'PASS: physical PAD 1 pitch offset, PLUS +8 and MINUS -8 ({baseline}, {shifted}, {lowered})')


if __name__ == '__main__':
    main()
