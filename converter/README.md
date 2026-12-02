# mpc2stems

Convert an Akai MPC Sample project (`.xpj` + `[ProjectData]`) into per-pad DAW
stems that sum back to the device's Song export.

A separate tool that lives here; it is independent of the MiniMod.

## Render with stock firmware 1.4

Start a [virtual MPC Sample lab](../docs/EMULATOR.md) running stock 1.4.0.8.
Then run these commands from `converter/` with the `.xpj` and its sibling
`<project>_[ProjectData]` folder in place.

```bash
uv run mpc2stems convert project1/bapap1.xpj --lab ../../virtual-mpc-sample --out out-native
uv run mpc2stems verify out-native/stems out-native/firmware-mix.wav
```

The converter runs the firmware's Song exporter on temporary project copies.
It writes one 24-bit stereo WAV per pad used in the song, the original
`firmware-mix.wav`, and a report. Import the WAVs in `stems/` at the same
timeline position and at unity gain. The optional `mix-interaction.wav`
carries the difference from shared effects, clipping, and rounding. With it
included, the sum matches the firmware export sample for sample.

This mode needs a running lab with the 9p share and no app preload. It supports
projects with a Song arrangement and one drum program on track 0. Keep the
lab idle while the converter reloads projects and writes the exports. Use a
fresh output directory. The old model-based workflow is available through
`convert` without `--lab`.

## Docs

- [`docs/MPC2STEMS.md`](docs/MPC2STEMS.md) — native render, accuracy, and offline model options
- [`CONVERTER-HANDOFF.md`](CONVERTER-HANDOFF.md) — historical offline model findings
- [`docs/FORMAT.md`](docs/FORMAT.md) — the `.xpj` format, field by field
- [`docs/FINDINGS.md`](docs/FINDINGS.md) — the evidence log
- [`docs/DEVICE-PROBE.md`](docs/DEVICE-PROBE.md) — getting ground truth off a real device
- [`USER-TASK.md`](USER-TASK.md) — historical procedure for manual firmware 1.3 captures
