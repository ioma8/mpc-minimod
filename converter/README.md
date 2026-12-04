# mpc2stems

Convert an Akai MPC Sample project (`.xpj` + `[ProjectData]`) into per-pad DAW
stems that sum back to the device's Song export.

A separate tool that lives here; it is independent of the MiniMod.

## Desktop app

Run this from `converter/` with Python Tk, QEMU, and OpenSSH available.

```bash
uv run mpc2stems gui
```

Choose the stock 1.4.0.8 updater ZIP and your `.xpj` project, then click
**Render stems**. The window shows progress and enables **Open output folder**
when separation is complete. It saves results beside the project in
`<project>-stems`, adding a number if that folder already exists. The app
uses the same firmware cache and boot kit as the command line.

After rendering, **Create GarageBand project** saves a `.band` in the output
folder, with each pad WAV on its own track starting at bar 1. The project uses
the bundled GarageBand 10.4 template's tempo and starts with the metronome off.
It embeds the per-pad WAVs. The firmware mix and optional mix-interaction stem
stay in the output folder.

## Render with stock firmware 1.4

With QEMU (`qemu-system-aarch64` and `qemu-img`) and OpenSSH on your path,
pass the stock MPC Sample 1.4.0.8 macOS updater ZIP or extracted `.app`.
Run from `converter/` with the `.xpj` and its sibling
`<project>_[ProjectData]` folder in place.

```bash
uv run mpc2stems convert project1/bapap1.xpj \
  --firmware-updater "/path/to/MPC Sample 1.4.0 Updater.app.zip" --out out-native
uv run mpc2stems verify out-native/stems out-native/firmware-mix.wav
```

A cold cache uses a local boot kit in the gitignored
`out-firmware-kit/` directory. The converter reads the stock updater,
verifies its partitions, and assembles the disk image with `qemu-img`.
The completed runtime is cached in `out-firmware-runtime/` by firmware
hash. The converter starts and stops QEMU and creates a fresh disk overlay
for each conversion. The workflow runs offline with QEMU and OpenSSH.

To save a reusable boot kit from your existing cached 1.4.0.8 runtime, run
`uv run mpc2stems runtime-kit`. Copy the kit alongside the converter to use
the updater on another machine with an empty cache. Boot-kit generation uses
`qemu-img` and `qemu-io`, both shipped with QEMU.

A prepared 1.4.0.8 runtime is also accepted as `--firmware-runtime DIR`.
See [runtime layout](docs/MPC2STEMS.md#headless-runtime-layout) for the files
needed to run from a separate directory.

The converter runs the firmware's Song exporter on temporary project copies.
It writes one 24-bit stereo WAV per pad used in the song, the original
`firmware-mix.wav`, and a report. Import the WAVs in `stems/` at the same
timeline position and at unity gain. The optional `mix-interaction.wav`
carries the difference from shared effects, clipping, and rounding. With it
included, the sum matches the firmware export sample for sample.

Firmware rendering supports a Song arrangement with one drum program on track
0. Use a fresh output directory. To reuse an already running 1.4.0.8 lab, pass
`--lab PATH` in place of `--firmware-runtime PATH` and keep the lab idle
during the render. Plain `convert` uses the offline model.

## Docs

- [`docs/MPC2STEMS.md`](docs/MPC2STEMS.md) — native render, accuracy, and offline model options
- [`CONVERTER-HANDOFF.md`](CONVERTER-HANDOFF.md) — historical offline model findings
- [`docs/FORMAT.md`](docs/FORMAT.md) — the `.xpj` format, field by field
- [`docs/FINDINGS.md`](docs/FINDINGS.md) — the evidence log
- [`docs/DEVICE-PROBE.md`](docs/DEVICE-PROBE.md) — getting ground truth off a real device
- [`USER-TASK.md`](USER-TASK.md) — historical procedure for manual firmware 1.3 captures
