# /// script
# requires-python = ">=3.10"
# dependencies = ["numpy"]
# ///
"""A loaded pad keeps sounding after repeated taps on the normal Sample page."""
from emulator import Emulator
from emulator_microtonal_pitch import Pcm

PROJECT = 'populated'


def main():
    mpc = Emulator()
    pid = mpc.process()
    mpc.tap('STOP')
    pcm = Pcm(mpc.lab.PORTS['pcm'])
    try:
        # The startup fixture's A01 is a short kick. Each capture window
        # outlasts it, so the next tap cannot pass on the preceding hit's audio.
        pcm.pump(0.5)
        for hit in range(1, 25):
            pcm.parts.clear()
            mpc.tap('PAD 1')
            pcm.pump(0.45)
            samples = pcm.samples()
            assert samples.size, f'Hit {hit}: no PCM received'
            assert abs(samples).max() > 200, f'Hit {hit}: pad A01 was silent'
        assert mpc.process() == pid, 'Firmware restarted during the repeated taps'
    finally:
        pcm.close()
    print('PASS: all 24 consecutive A01 taps played audio in Sample mode', flush=True)


if __name__ == '__main__':
    main()
