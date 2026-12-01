# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow", "websocket-client"]
# ///
"""Verify native region playback after repeated physical pad hits.

Close the lab panel tab while this test runs: QEMU serves the PCM stream to one
client, and the panel's audio worker can hold that connection.
"""
from emulator import Emulator
from PIL import Image
import io
import array
import math
import threading
import time
import websocket

PROJECT = 'populated'


def cursor_changes(first, second, pad):
    left = 15 + (pad - 1) * 72
    return sum(
        first.getpixel((x, y)) != second.getpixel((x, y))
        for x in range(left + 3, left + 69)
        for y in range(92, 176)
    )


def main():
    mpc = Emulator()
    name = 'Alvin Cash - The Get Away.wav'
    remote = f'/media/MPC SAMPLE/MPC-Sample/Samples/{name}'
    socket = None
    try:
        # Use the known 16-second fixture already on the card. Writing a new
        # file through QEMU's FAT emulation does not reliably refresh its list.
        mpc.tap('PAD 1')
        mpc.tap('SAMPLE SELECT')
        mpc.tap('SCREEN 2')
        mpc.control('DATA', 'turn', 1)
        mpc.tap('DATA')
        mpc.control('DATA', 'turn', -1)  # The folder selection carries into the list.
        loaded = ''
        for attempt in range(128):
            mpc.tap('DATA')
            time.sleep(.5)
            mpc.tap('SAMPLE')
            time.sleep(.2)
            layout = mpc.firmware_layout()
            screen = mpc.u64(mpc.symbol_address('g_screen'))
            binding = mpc.u64(screen + layout.page_binding)
            state = mpc.u64(binding + 0x60)
            layer = mpc.u64(state + layout.state_layers)
            sample = mpc.u64(layer + 0x4a8)
            holder = mpc.u64(sample + 0x30)
            path = mpc.u64(holder + 0x120)
            loaded = mpc.read(path, 512).split(b'\0', 1)[0].decode()
            if name.removesuffix('.wav') in loaded:
                break
            if attempt == 127:
                raise AssertionError(f'Card sample was not selectable; last loaded: {loaded}')
            mpc.tap('SAMPLE SELECT')
            mpc.control('DATA', 'turn', 1)
        mpc.tap('CHOP')
        time.sleep(1)
        mpc.control('K3', 'set', 32)  # Regions 4
        time.sleep(.5)
        try:
            socket = websocket.create_connection(
                f'ws://{mpc.lab.HOST}:{mpc.lab.PORTS["pcm"]}', timeout=5)
        except (OSError, websocket.WebSocketException) as error:
            raise RuntimeError(
                'Could not open the lab PCM stream; close the lab panel tab and retry'
            ) from error
        chunks = []

        def read_audio():
            while True:
                try:
                    data = socket.recv()
                except (OSError, websocket.WebSocketException):
                    return
                if isinstance(data, bytes):
                    chunks.append((time.monotonic(), data))

        threading.Thread(target=read_audio, daemon=True).start()

        for round_number in range(21):
            for pad in range(1, 5):
                if round_number in (0, 20):
                    mpc.tap('STOP')
                    time.sleep(4.5 if round_number == 20 else .25)
                start = time.monotonic()
                mpc.control(f'PAD {pad}', 'press', 100)
                if round_number in (0, 20):
                    time.sleep(.2)
                    first = Image.open(io.BytesIO(mpc.screenshot())).convert('RGB')
                    time.sleep(.35)
                    second = Image.open(io.BytesIO(mpc.screenshot())).convert('RGB')
                    changes = cursor_changes(first, second, pad)
                    assert changes > 150, f'Round {round_number + 1}, pad {pad}: cursor did not move in its region ({changes} changed pixels)'
                    if round_number == 20:
                        samples = array.array('h')
                        for timestamp, data in chunks:
                            if start + .1 < timestamp < time.monotonic() and len(data) % 2 == 0:
                                samples.frombytes(data)
                        assert samples, f'No emulator audio received for pad {pad}'
                        rms = math.sqrt(sum(value * value for value in samples) / len(samples))
                        assert rms > 500, f'Pad {pad} was silent after repeated chops (RMS {rms:.0f})'
                else:
                    time.sleep(.3)
                mpc.control(f'PAD {pad}', 'release')
            print(f'Round {round_number + 1}: played four regions', flush=True)
        print('PASS: all four regions play audio and move their cursors after 21 rounds')
    finally:
        if socket is not None:
            socket.close()


if __name__ == '__main__':
    main()
