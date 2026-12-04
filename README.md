# MPC Sample MiniMod — written in Rust

**A Rust `LD_PRELOAD` mod for the Akai MPC Sample, built on the open
[mpc-sample-sdk](https://github.com/ioma8/mpc-sample-sdk).**

I was annoyed by the complete reworks by other custom firmwares. I want the
original MPC Sample experience, with just small fixes that enhance it for better flow. Thus I made this minimal MINIMOD for the **Akai MPC Sample** on firmware **1.3.0.12** and **1.4.0.8**. It adds only a few features which help me enjoy it more. Can be easily reverted by removing from SD card.

▶ **[Watch the intro](https://youtu.be/bnnkfryecPY)**

[![minimod — intro video](https://img.youtube.com/vi/bnnkfryecPY/maxresdefault.jpg)](https://youtu.be/bnnkfryecPY)

## Screens

<table>
<tr>
<td align="center"><img src="docs/images/autotrim.png" width="300" alt="AutoTrim on the trim screen with the Trim 3% of peak toast"><br><sub>AutoTrim on the trim screen; the toast shows the current threshold.</sub></td>
<td align="center"><img src="docs/images/menu.png" width="300" alt="SAMPLE OPTIONS custom menu"><br><sub>SAMPLE OPTIONS; turn DATA to select, press DATA to run.</sub></td>
</tr>
<tr>
<td align="center"><img src="docs/images/synth.png" width="300" alt="Synth page with the current note"><br><sub>Synth page; NOTE follows the last previewed pad and DATA renders it.</sub></td>
<td align="center"><img src="docs/images/looper.png" width="300" alt="Live Looper fullscreen view"><br><sub>Live Looper; every pad is a record/play/overdub slot.</sub></td>
</tr>
</table>

## Written in Rust on the open SDK

The MiniMod firmware mod is a Rust `cdylib`, built on
**[mpc-sample-sdk](https://github.com/ioma8/mpc-sample-sdk)**, a memory-safe Rust
SDK for the Akai MPC Sample made by the same author. The SDK
owns the firmware finding and verification, the in-memory hooks, the event
plumbing, audio/MIDI, drawing and typed access to the app's own objects, so
custom mods can be written in **safe Rust** with typed SDK APIs. The feature code
uses only small, documented `unsafe` blocks where an SDK API requires a lifetime,
thread-ownership or exclusivity contract; see
[the Rust port notes](docs/RUST-PORT.md).

The optional dictation package also bundles a small C++ bridge to the
Moonshine ARM64 runtime; the MiniMod itself and its firmware hooks remain Rust.

The SDK is public and documented for anyone who wants to build their own MPC
Sample mod:
**https://github.com/ioma8/mpc-sample-sdk** ·
[hands-on guide](https://github.com/ioma8/mpc-sample-sdk/blob/main/docs/README.md).

## Convert MPC projects to stems

This repository also includes **mpc2stems**, a standalone desktop tool for
turning an MPC Sample song into separate WAV files for its used pads. It renders
with stock firmware 1.4.0.8, so the stems follow the device's Song export. It
can also package the pad WAVs into a GarageBand project with one track per pad.
The converter is separate from MiniMod and does not install anything on the MPC.

From the converter directory, run:

```sh
cd converter
uv run mpc2stems gui
```

Choose the stock MPC Sample 1.4.0.8 updater and an `.xpj` project, then render.
When rendering finishes, create the GarageBand project from the same window.
The output folder contains the per-pad WAVs, firmware mix and report. This
workflow requires Python 3.12+, `uv`, QEMU and OpenSSH. GarageBand is needed to
open or export the generated `.band` project.

See the [converter guide](converter/README.md) for command-line usage, setup,
output details and limitations.

The SDK ships a ready-to-use **`build-mod.sh`**; minimod's `mod/build.sh` is a
thin wrapper around it. For a host build, install `uv` and `zig` first. The optional dictation
build downloads Moonshine Tiny English's quantized model (about 43 MB) and
bundles it with its ARM64 runtime. First-time builds need network access.
Build from the root:

```sh
cd mod
./build.sh
```

That writes `mod/build/minimod.so` for `LD_PRELOAD`, `mod/build/minimod.zip`
for the SD-card `autorun` install, plus the ELF and symbol map used by the
emulator tests. To install the built zip, copy its `autorun` folder to the top
level of the SD card and power on; see [Install](#install).

| what | how |
| --- | --- |
| **AutoTrim** — trims the selected sample to its silent edges; each further press tightens it (3 %, 6 %, 9 %), the fourth removes the trim; only on the trim screen | `SHIFT` + `STOP` |
| **Pitch shift** in 16 Levels Tune mode — eight pads in the selected scale on firmware 1.4 | `PLUS` / `MINUS` keys (both = reset) |
| **Microtonal 16 Levels** (firmware 1.4 only) — adds **Microtonal** as the last item in the native Scale list; each pad is half a semitone above the previous one. Hold `16 LEVELS` ~3 s, turn `DATA` one detent back from `Chromatic`, then release to play. Turning forward returns to `Chromatic`; all stock scales remain | 16 Levels on: hold `16 LEVELS` ~3 s, `DATA` backward, release |
| **External MIDI chromatic playback** of the selected sample while in 16 Levels, in the sample's own key (C3 when it has no root note) | Enable **Pad MIDI In** in MIDI Config, then play a MIDI keyboard |
| **HPSS** — splits the selected sample into harmonic and percussive copies on two empty pads; the source sample is left untouched | `SHIFT` + `DATA`, choose **HPSS**, `DATA` |
| **Spectral Chop** — cuts the selected sample into musical regions — a new chord, a new phrase, a different drum — and chops that same pad at those boundaries (Manual slice markers, up to 16) | `SHIFT` + `DATA`, choose **Spectral Chop**, `DATA` |
| **Add Reverb** — adds the firmware's stereo reverb and a rendered tail to a new pad copy | `SHIFT` + `DATA`, choose **Add Reverb**, `DATA` |
| **Vinyl / Lo-Fi** — applies the firmware's Vinyl or Decimator effect to a new pad copy | `SHIFT` + `DATA`, choose **Vinyl** or **Lo-Fi**, `DATA` |
| **Synth** — eight characters (bass, piano, pads, lead, bells, strings, voice, organ); previews C2–D#3 from pads 1–16 with a purple 1→16 brightness gradient, `PLUS`/`MINUS` shift the pads by 8 semitones, the page shows the played note, and `DATA` renders the last pressed pad's note to a new pad (C2 when none was played) | `SHIFT` + `DATA`, choose **Synth**; turn `DATA` to switch character, K1/K2/K3 shape it |
| **Live Looper** — a fullscreen 16-pad looper: each pad records a loop from the selected input source and plays it back; overdub, per-pad clear, stop-all, sync pulse with loop-length quantization and latency compensation; pads light by state (empty dim, recording red, overdub amber, playing green, stopped dim green) | `SHIFT` + `DATA`, choose **Live Looper**; pads record/play/stop, `SHIFT`+pad overdubs, `ERASE`+pad clears, `STOP` stops all, `LOOP` syncs, `SHIFT`+`DATA` exits |
| **Recent Samples** — the native Load Sample browser includes a virtual folder at the SD-card root with up to 20 samples loaded onto pads during the current run; selecting one opens its original path, with no alias or audio files copied by MiniMod | `SAMPLE SELECT` → External → Back → **Recent Samples** |
| **Voice project names** — captures the active ALSA input, transcribes with Moonshine Tiny English on the MPC's four A55 CPU cores, and inserts the recognized name into the open Save Project field; a banner shows recording or transcription and clears when finished | On **Create name**, press `SAMPLE RECORD` to start and press it again to finish |

The trim and pitch changes confirm themselves on screen for a second. HPSS,
Spectral Chop, Add Reverb, Vinyl, Lo-Fi and Synth are in the small
**SAMPLE OPTIONS** menu; turn the DATA encoder to choose an action, press DATA
to confirm, or press `SHIFT+DATA` to close. HPSS needs two empty pads and
creates `HPSS Harmonic` and `HPSS Percussive`.
Spectral Chop slices the pad into **regions, not notes**: it cuts where the
music changes identity — a new chord, a new phrase, a different drum — so the
pieces stay recombable instead of being one pad per hit. Every boundary still
lands on a real attack: the detector proposes candidates from the attack
function, and a candidate is kept only when the slice is long enough and the
sound has moved on since the last cut (chroma for harmony, log bands for
timbre). The shortest slice follows the material — dense drums give short
slices, a sustained pad gives long ones — so one rule covers both, up to 16
slices on the same pad. It uses the firmware's own slice API (reset,
insert-at-frame, reconcile), sets the chop type to Manual through the binding's
model callback, and verifies every boundary by reading it back before it
reports. It never creates samples or uses free pads. Details:
[`docs/FEATURES.md`](docs/FEATURES.md#spectral-chop); the slice API and chop
binding: [`docs/MECHANISMS.md`](docs/MECHANISMS.md#5-the-slice-container-and-a-slice).

The **Live Looper** is a separate fullscreen view, not a sample action: every pad
records a loop from the source the sampler itself hears (the selected input),
plays it through the app's audio output, and keeps it in RAM until the app
restarts. Pressing a pad records, pressing it again plays, another press stops;
`SHIFT`+pad overdubs and returns to playback; `ERASE`+pad clears one loop and
`STOP` stops them all; `LOOP` starts a sync pulse from the last loop's length,
after which new loops are quantized to whole pulse lengths (the metronome click
is off by default, `SHIFT`+`LOOP` toggles it). Recordings compensate the device's
input latency (`buffer - period`, 896 frames at 44.1 kHz) and overdubs compensate
input + output. There is no manual latency trim. The latency has not been proven
sample-accurate for every physical input and output. The MAIN VOLUME is kept in
`/data/minimod-looper.cfg`; the loops follow `MAIN VOLUME` like the rest of the
app. Pads are blocked from the app while the view is open and
`SHIFT`+`DATA` closes it. The physical pads follow the looper state: empty pads are dim, a recording pad is red, an overdub is amber, a playing loop is bright green and a stopped loop is dim green; closing the view restores the app's native pad colours. Details: [`docs/LIVE-LOOPER.md`](docs/LIVE-LOOPER.md).

External MIDI plays the selected sample chromatically over the whole keyboard
while 16 Levels is active, measured from the sample's own root note (C3 when it
has none): exact semitones, no wrapping. Enable **Pad MIDI In** in MIDI Config —
it resets to Off on every start. Details:
[`docs/FEATURES.md`](docs/FEATURES.md#external-midi-chromatic-playback).

## Install

1. Download the ZIP for your firmware and dictation preference from the
   [latest release](https://github.com/ioma8/mpc-minimod/releases/latest).
2. Extract the ZIP contents directly to the **top level** of the SD card,
   including the `autorun` folder and the top-level `autorun.sh`.
3. Put the card in the MPC Sample and power it on.

To go back to stock, remove `autorun` and `autorun.sh` from the card, or boot without it.

## Building

```sh
cd mod
./build.sh standard  # smaller package without dictation
./build.sh dictation # optional voice dictation package
./pack.sh           # compatibility alias; does the same
```

That writes the release packages `mod/build/minimod.zip` and
`mod/build/minimod-dictation.zip`, plus `minimod.so` for the lab and `minimod.elf`/
`minimod.map` for the emulator tests.

The build is delegated to the SDK's `build-mod.sh`; minimod does not maintain a
second copy of the cross-compile, strip, glibc or autorun logic.

### Docker release builds

From the repository root, Docker Buildx builds and exports all four release ZIPs
under `dist/`.

```sh
docker buildx bake
docker buildx bake minimod-1-4-dictation  # build only one package
```

| Firmware | Without dictation | With Moonshine dictation |
| --- | --- | --- |
| 1.3.0.12 | `minimod-1-3-standard` | `minimod-1-3-dictation` |
| 1.4.0.8 | `minimod-1-4-standard` | `minimod-1-4-dictation` |

The builder runs on Linux ARM64. On x86-64, Docker needs ARM64 emulation.
The GitHub Actions **Release builds** workflow runs the same command on an ARM64
runner for `v*` tags and manual runs. Download the four ZIPs from that run's
`minimod-release-packages` artifact.

### Firmware profile

Builds target firmware 1.4.0.8 by default. Set `MINIMOD_FIRMWARE=1.3` to build
for 1.3.0.12; set it to `1.4` to select 1.4 explicitly. The build script selects
the matching SDK feature and autorun firmware hash together:

```sh
MINIMOD_FIRMWARE=1.3 ./mod/build.sh standard
MINIMOD_FIRMWARE=1.4 ./mod/build.sh standard
```

The equivalent direct Cargo builds use `cargo build -p minimod
--no-default-features --features fw-1-3` or `cargo build -p minimod
--no-default-features --features fw-1-4`. Do not enable both firmware features
in one build. The emulator suite in this repository targets the 1.4.0.8 lab image.

The preload library is Rust: [`mpc-sample-sdk`](https://github.com/ioma8/mpc-sample-sdk) is the universal SDK
(firmware image, hooks, input/audio/MIDI, drawing, typed platform objects),
`rust/crates/minimod` is the feature code built on that SDK, and
`rust/crates/dsp` is the host-testable audio DSP. The optional dictation package
also builds a small C++ bridge to Moonshine's ARM64 runtime. `rust/check.sh` runs formatting, strict clippy (all +
pedantic + cargo, warnings denied), a rustdoc build with warnings denied, the
host tests including the golden DSP fixtures, and the aarch64 cross build. Layout, lint policy and the proof method:
[`docs/RUST-PORT.md`](docs/RUST-PORT.md).
Release description format and the complete feature overview are in
[`RELEASE-NOTES.md`](RELEASE-NOTES.md).

## Emulator tests

The emulator suite exercises the real firmware through the virtual panel and
checks features including AutoTrim, Spectral Chop, effects, MIDI, the synth and
the looper. Each case starts from an isolated populated or empty project; the
runner restores the lab's project, preload and app state afterward.

With the [virtual MPC Sample lab](https://github.com/orrpunk-art/virtual-mpc-sample)
running, build minimod and run the suite from the repository root:

```sh
uv run --script mod/tests/emulator_suite.py
uv run --script mod/tests/emulator_suite.py --list      # discover cases
uv run --script mod/tests/emulator_suite.py spectral   # run one case
```

The [test guide](mod/tests/README.md) covers one-time lab setup and adding a
new automatically discovered scenario.

## Docs

- [`docs/README.md`](docs/README.md) — index, reading order and conventions
- [`docs/FEATURES.md`](docs/FEATURES.md) — what every feature does, how it is wired, what was measured, known limits
- [`docs/MECHANISMS.md`](docs/MECHANISMS.md) — the firmware internals we mapped: loader, screen/paint, pad state, sample, slices, chop binding, properties, input, MIDI, sample pool/Extract, effects, threading
- [`docs/RE-METHOD.md`](docs/RE-METHOD.md) — how the reverse engineering is done, what paid off, blind paths, hardening rules
- [`docs/TOOLING.md`](docs/TOOLING.md) — Ghidra bridge and scripts, kuna/r2, emulator lab, in-process probes, harnesses
- [`docs/MODDING.md`](docs/MODDING.md) — boot chain, autorun protocol, hooking technique, packaging, ecosystem
- [`docs/EMULATOR.md`](docs/EMULATOR.md) — the virtual MPC Sample
- [`docs/DEVICE-NOTES.md`](docs/DEVICE-NOTES.md) — hardware, Bluetooth, WiFi, the hidden touch Preferences UI
- [`docs/HISTORY.md`](docs/HISTORY.md) — investigations, reversals and open work
- [`docs/FIRMWARE-1.4.md`](docs/FIRMWARE-1.4.md) — what firmware 1.4.0 changes against the 1.3.0.12 this mod targets
- [`docs/ADDIN-ECOSYSTEM.md`](docs/ADDIN-ECOSYSTEM.md) — the 2026 addin projects, their loading rules and what we can reuse
- [`docs/LIVE-LOOPER.md`](docs/LIVE-LOOPER.md) — the Live Looper: state machine, latency, sync
- [`docs/RUST-PORT.md`](docs/RUST-PORT.md) — the Rust rewrite: layout, lint policy, what is ported and how it is proven
- [SDK autonomous emulator loop](https://github.com/ioma8/mpc-sample-sdk/blob/main/docs/23-autonomous-development.md) — fast build → preload → test loop for agents
- [`mod/README.md`](mod/README.md) — controls, anchors, build
- [`tools/hpss/`](tools/hpss/) — Python reference implementations and WAV helpers
- [`converter/`](converter/) — separate tool for converting MPC Sample projects to per-pad WAV stems, with a desktop GUI and GarageBand export. Start with the [converter README](converter/README.md).
