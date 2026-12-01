# Features — behavior, implementation, evidence

What the mod does today, how each feature is wired into the firmware, what was
measured, and what is still open. Mechanisms are catalogued in
[`MECHANISMS.md`](MECHANISMS.md); the road to each one is in
[`HISTORY.md`](HISTORY.md).

## Voice project names

While the native **Create name** field is open, press `SAMPLE RECORD` to start
dictation and press it again to finish. MiniMod takes that key only while the save
screen is on top: it arms on the screen's own paint, which happens when the dialog
is shown and never at startup, and disarms through the dialog's own Cancel or
Do it! buttons. Disarming cannot use paint or repaint of the Sample page, because
the app keeps drawing the page behind the dialog. The earlier design also armed on the `Create name` label, but that
label is assigned while the dialog is *built* at startup, so from boot the mod
believed the dialog was open and swallowed `SAMPLE RECORD` everywhere — the app's
own recording stopped working. No other key starts or stops dictation. A banner identifies recording and transcription,
then clears on completion. MiniMod captures the firmware's active ALSA input
stream through the SDK's successful `snd_pcm_readi` hook, with a 30-second
recording limit. Moonshine Tiny English transcribes on a persistent worker; the
result is converted to an alphanumeric project name and inserted into the open
native field. The normal save controls and project-writing path remain the
firmware's.

Moonshine Tiny English runs locally on the MPC's four Cortex-A55 CPU cores.
The quantized model and ARM64 runtime are downloaded with pinned checksums and
bundled in `mod/build/minimod-dictation.zip`; the larger model files remain on
the SD card while the executable and shared libraries are staged to `/run` at
boot because the card is mounted `noexec`. First-time builds need network
access and about 43 MB of model data. Route the desired source to **AUDIO IN**
in the MPC audio settings. Verified on the physical MPC Sample.

| feature | trigger | state |
|---|---|---|
| 16-Levels pitch shift | `PLUS` / `MINUS` | verified on hardware |
| AutoTrim | `SHIFT` + `STOP` | verified in the emulator (model read-back) |
| External MIDI chromatic | MIDI keyboard, Pad MIDI In on, 16 Levels | verified on hardware |
| SAMPLE OPTIONS menu | `SHIFT` + `DATA` | verified in the emulator |
| HPSS | menu → HPSS | emulator-verified |
| Spectral Chop | menu → Spectral Chop | emulator-verified (exact boundaries) |
| Add Reverb / Vinyl / Lo-Fi | menu → effect | emulator-verified |
| Synth | menu → Synth | host + emulator-verified |
| Recent Samples | Load Sample → External → Back | emulator-verified |

## Recent Samples

**Behavior.** The stock Load Sample browser shows a **Recent Samples** virtual
folder at the SD-card mount root, one level above the browser's MPC-Sample
directory. It contains up to 20 distinct audio files loaded onto pads during
the current run from mounted external media or UserContent Samples, newest
first in MiniMod's entry list. Selecting an entry resolves to its original file
path; MiniMod creates no directory, alias, or audio copy. The firmware may
still make its normal project working copy when loading a sample.

**Implementation.** The SDK interposes the native POSIX directory listing and
file-open calls. The folder appears in the real SD-card root listing, and its
rows map to original source paths. MiniMod observes successful sample opens
and updates the virtual folder in memory.

**Evidence.** `mod/tests/cases/test_recent_samples.py` loads an SD sample through
the native browser, opens it again through Recent Samples, verifies the loaded
name, and confirms no physical Recent Samples directory exists.

---

The mod does not edit project files directly. When a feature uses stock Extract,
the firmware writes the sample WAV into project data. Every action either
reports what it did (`<Action>: copy created`, `Spectral: n slices`) or names
the reason it stopped.

---

## 16-Levels pitch shift

**Behavior.** With 16 LEVELS lit, `PLUS`/`MINUS` move the whole 16-pad pitch row
by ±8 semitones per press (half the grid), up to ±32 semitones; pressing both
resets to the original pitch. The keys are swallowed only while 16 Levels is
active, so they keep their stock meaning elsewhere.

**Implementation.** The offset is added at the app's 16-Levels pitch setter
(`A_PITCH_OFF`, mod `0x27e4400`): `pitch_off(a0, a1, a2, a3)` calls the original
with `a3 + 8*g_octave`. No renderer context object is modified. 16 Levels mode
is tracked from the panel toggle and cleared when the Sample page goes away.

**Evidence.** Verified on hardware. The supported branch is the common 16-Levels
path; a separate firmware branch in the renderer is not hooked.

## Microtonal 16 Levels

**Behavior.** With 16 LEVELS lit, hold `16 LEVELS` and turn `DATA` to halve the
pad grid: each pad is half a semitone above the one before, so the row spans 8
semitones instead of 16. Turning the other way restores whole semitones. The
toast shows the new mode (`Microtonal: half steps` / `Semitones`) and nothing is
shown when the turn does not change it. `PLUS`/`MINUS` keep their eight
semitones, which is one full microtonal row, so a press lands on the next row.

**Implementation.** The firmware's pitch parameter is `Octave`/`Semitones`/`Cents`
and its setter writes exactly one property slot per call: slot 0 is the
semitones (one step per semitone, ±120), slot 1 the fine tune (one step per
**tenth of a semitone**, ±120 steps = ±12 semitones). A half step therefore has
to be five fine steps, never a fraction of a semitone, which the semitone slot
cannot carry. `levels::pitch` keeps everything in half steps and splits each pad
into a semitone and a fine-tune value; the SDK writes the fine slot through
`Mod::on_pitch_fine` only when it is non-zero, so whole-semitone mods never touch
it and the stock behaviour is unchanged.

16 LEVELS is the app's own toggle, so a press while the page is up would leave
16 Levels before the turn arrives. The key is therefore held back: `input`
parks the press, a DATA turn before the release makes it the gesture and the
hold is swallowed, and a plain tap is replayed through the app's own dispatcher
so the page still closes.

**Evidence.** Host tests cover the arithmetic
(`rust/crates/minimod/src/levels.rs`). `mod/tests/emulator_microtonal.py` drives
the real panel and passes: the row goes `(-3, 0) (-2, 0) (-1, 0)` → `(-2, 5)
(-1, 0) (-1, 5)` → back, and the full emulator suite is 19/19 with the hold-back
in place, so leaving 16 Levels with a tap still works.
The audible pitch was measured through the lab's PCM stream: the pad that
writes only semitones rises **+1.00 semitone** (ratio 1.0595) and the pad that
writes five fine steps rises **+1.50 semitones** (ratio 1.0904) — five steps is
half a semitone to sub-bin precision. The same rig measured `PLUS` at 1.5890
against the expected 1.5874, so the measurement is sound. Hardware is not yet
recorded.

---

## AutoTrim

**Behavior.** On any visible Sample sub-page, `SHIFT`+`STOP` trims the selected
pad's sample to its silent edges. The latched trim-tab flag was removed because
it was unreliable; the action resolves the live selected sample. `B3` still
reaches the app.
While `SHIFT` stays held the presses cycle **3 % → 6 % → 9 % of the file peak →
clear**; releasing `SHIFT` resets the cycle. The threshold has a 90-count
absolute floor; `MINIMOD_TRIM_DB` overrides the relative part for the first
step (default 3 % ≈ −30.46 dB). Each step shows a one-second toast
(`Trim 3% of peak`, …). AutoTrim is disabled in Chop mode. The mod draws no
soft-key caption and does not relabel the app's `Filter` button.

**Implementation.** The trim target is the page's native selected instrument
state, matched to the surface pad table; the last physical pad press is only a
fallback when the page has no selected sample. On the B3 press edge (the button
repeats while held) the mod
resolves the pad's sample, reads its audio — the app's in-memory float32 buffer
first, so it also works before a sample is saved, with the WAV as the fallback
for streamed samples — computes the first/last frames above the threshold, and
uses the app's native control handler (`0x1968020`) when a live dispatcher
context is available. Before the first knob event on firmware 1.4, the SDK resolves the live
control context and program from the Sample page and calls the same handler. The native path opens Start
to zero, sets End to `last + 1`, then sets Start to `first`, allowing bounds to
expand when clearing an existing trim.

Sample resolution: pad index (last note-on, default A01) → surface pad vector
`+0x2808/+0x2810` → pad state `+0x22e8` → layer `+0x4a8` → Sample. The WAV path
comes from the sample holder's text pointer (`*(sample+0x30) + 0x120`) first,
then a pointer scan, then a frame-count match in `TempProjects` for unsaved
recordings. The frame count is validated against `TrimParameter+0x1e8`.

WAV parsing walks RIFF chunks (Akai recordings put `JUNK` before `fmt`, so `fmt`
sits at 72, not 20) and handles PCM 16/24/32-bit and IEEE float32, including
`WAVE_FORMAT_EXTENSIBLE` subformats.

**Evidence.**

| measurement | result |
|---|---|
| 15,129-frame kick, 3 / 6 / 9 % | bounds `23..9794`, `62..7731`, `71..5358` |
| float32 A07 (90,197 frames) | `81..60816` |
| float32 A09 (98,280 frames) | `76..83103` |
| current emulator check, 10,501 frames | `14..8159`, `23..7503`, `24..7453`, clear `0..10500`, start mirror consistent, no restart |

The unit tests of [`mpc-sample-sdk/src/platform/{wav,trim}.rs`](https://github.com/ioma8/mpc-sample-sdk/tree/main/src/platform) check the parser and the
scan (PCM16/24/32 + float32, negative full-scale, malformed headers, the
memory path); `mod/tests/emulator_autotrim.py` reads the trim bounds from the
live model (`layer+0x7b8` start, `+0x810` end, `+0x868` mirror) and asserts the
whole cycle.

**Limits.** Real hardware; project save/reload; non-first sample layers;
selection through routes other than a pad press; selection while a sequence
plays. Because the selected pad is the last note-on pad, sequencer playback can
change it — a dedicated UI-selection source would be needed before release.

---

## External MIDI chromatic playback

**Behavior.** With **16 Levels** on and **Pad MIDI In** enabled in MIDI Config,
an external keyboard plays the selected sample chromatically over the whole
keyboard: the sample's **own root note** is the original pitch (C3/MIDI 60 when
the sample carries none), each semitone is one semitone, no wrapping, no
fallback to other pads. This applies **only to notes from outside the app**;
pads played on the device in 16 Levels keep the firmware's own slot mapping
(slot 0 = the sample at its root), exactly as before. Chords, note-offs and sustain
stay in the firmware's own path. With 16 Levels off, events pass through
unchanged.

**Implementation.** The native note dispatcher (`0x211b090`) is hooked **lazily**
when 16 Levels turns on and restored to stock when it turns off or the Sample
page goes away; the first 16 bytes are verified before each swap. For an
external note the mod rebuilds the event for the selected pad (property mask
cleared, `event+0x30 = selected pad`), reads the sample's root note from
`sample+0x130 -> data+0x3e4` (0–127, fallback 60), calls the app's own pitch
setter with `w3 = note − root`, then dispatches once with the physical-pad source
`0x7ffffffa`. Note-offs take the same path with velocity 0.

**Evidence.** A01 `RnB-Kik-Grove1 91V` has root 88 (read from the live model);
the debug readout gives `midirow 67 -> row −21`, where the old fixed-C3 code
produced +7. On a 220 Hz sample whose root is 60: note 48 → 110.4 Hz, 60 →
220.7 Hz, 65 → 293.4 Hz; all notes 36–96 played the selected sample (RMS 161–613
instead of stock 4256/16269). With 16 Levels off the dispatcher's first word is the
stock `d503233f` (hook installed: `155f947c`). Verified on hardware;
`mod/tests/emulator_midi_chromatic.py` is the automated check.

**Limits.** The root is read from the selected pad's sample on every external
note; a sample whose root cannot be read falls back to 60. The root-aware path is
verified end to end in the emulator on A01 (root 88: C3/C#3/G3 →
−28/−27/−21, `emulator_midi_chromatic.py`); a hardware MIDI keyboard on a non-60
sample is still to be checked. Pad MIDI In is not persisted by the app and must
be re-enabled after every start (this is the most common false "it does not
work"). The SampQOL reference also has a
separate chopped-pad mode; MiniMod applies chromatic pitch without a
slice-versus-pitch setting.

---

## SAMPLE OPTIONS menu

**Behavior.** On the Sample page, `SHIFT`+`DATA` opens a seven-row overlay —
HPSS, Spectral Chop, Add Reverb, Vinyl, Lo-Fi (Decimator), Synth, Close.
The DATA wheel moves the highlight, `DATA` confirms, `SHIFT`+`DATA` closes.
While the overlay owns input, other controls are suppressed; a status line
reports the outcome of the last action, and a one-second toast repeats it.

**Implementation.** One navigation source: the mod matches the exact native
integer signal object (`surface+0x2da8`, emitter `0x140dbc0`) and moves by the
delta's sign, consuming the event while the menu or an action owns input. Every
other signal object is forwarded. Identical consecutive deltas are events, not
deduplicated values. A separate decoded-control hook blocks knob/fader controls
while the menu is open and lets DATA through to the firmware's decoder.
`/run` logging is not involved; the release build has no log.

**Evidence.** The unit tests of `rust/crates/minimod/src/{input,menu,routing}.rs`
(repeated signed events, zero, unrelated signals, busy suppression, closed-menu
forwarding) and `mod/tests/emulator_menu.py` (three openings × 32 turns, both
directions, knobs ignored, DATA closes). The menu row geometry is measured from
the rendered screen (row centres 24 px apart, first at y≈55), not assumed.

---

## HPSS

**Behavior.** Splits the selected sample into `HPSS Harmonic` and
`HPSS Percussive` on the next two empty pads through the stock Chop Extract
command. The source is left untouched and never replaced. If fewer than two pads
are free the action reports `HPSS: need 2 pads` and writes nothing; if the
second write fails it keeps the first and reports `HPSS: 1 of 2` (no destructive
rollback — clearing a pad outside the native command made the app delete the
file and report a missing sample on reload).

**Algorithm** (`rust/crates/dsp/src/hpss.rs`, pinned to the original C by the
golden fixtures in `rust/tests/golden`; the full derivation and the tuning record are
in [`../tools/hpss/ALGORITHM.md`](../tools/hpss/ALGORITHM.md)):
STFT 2048 / hop 512, symmetric Hann, reflect padding, time median 41 frames
(`odd(0.476·sr/hop)`), frequency median 17 bins (`odd(366·N/sr)`), power 6,
margin 0.55, complementary masks, `Σw²` overlap-add normalisation, no gate, no
normalisation. `h + p` reconstructs the input.

**Evidence.** Native output matches the Python reference sample-by-sample:

| case | frames × ch | harmonic max err | percussive max err | h+p vs source |
|---|---|---|---|---|
| long mono | 63,906 × 1 | 7.2e-8 | 8.9e-8 | 4.0e-7 |
| short mono | 5,083 × 1 | 8.9e-8 | 7.8e-8 | 4.7e-8 |
| stereo | 44,100 × 2 | 8.9e-7 | 7.2e-7 | 7.4e-7 |
| digital silence | 4,410 × 1 | 0 | 0 | exact |

Python reconstruction error −138.4 … −141.0 dB. Both outputs are playable and
persist across an `ac50` restart; the user-content source hash is unchanged
(`2028b908…`); the app's project working copy may be re-dithered (±2 LSB).
Ordinary `SHIFT+B1` Extract and `SHIFT+STOP` AutoTrim still behave. The
full-sample override was proven with a live chop/trim range of `0..5083` while
HPSS wrote all 63,906 frames.

**Limits.** Real hardware; native undo grouping (two extracts = two commands);
a genuinely full 128-pad project; large-sample memory pressure; navigating away
while the worker runs; the stock writer emits float32.

---

## Spectral Chop

**Behavior.** Cuts the selected pad's sample into **regions, not notes** — a new
chord, a new phrase, a different drum — and rewrites that pad's chop in place at
up to 16 detected frames. It creates no samples, uses no free pads, writes no
file, and kills the previous chop (stock slice edits are not undoable either).
The action opens Chop automatically if needed and leaves it open after the
slices have been written.
The menu reports `Spectral: n slices on this pad`, or the reason it refused
(`no sample on this pad`, `cannot read sample audio`, `no onsets`, `cannot
select Manual chop`, `native marker write failed`). Input is the sample's
in-memory float32 buffer first — so an unsaved recording works — with the WAV as
the fallback for streamed samples.

**Detector** (`rust/crates/dsp/src/spectral.rs`; reference `tools/hpss/spectral_chop.py`):

| step | rule |
|---|---|
| input | mono sum for analysis only; STFT 1024, hop 512, symmetric Hann |
| candidates | every frame with an attack: per-band log flux (bands split at 250 Hz and 2 kHz), threshold `0.1·mean + 2.0·local median(±0.5 s)`, prominence `0.5·mean` above the valley since the previous candidate, 40 ms apart |
| region length | `0.45 / onsets-per-second`, clamped to 0.18–0.75 s — dense material gets short regions, sustained material long ones, one rule |
| keep | slice long enough **and** the sound moved on: chroma cosine distance ≥ 0.05 (12 bins, chord change) **or** 48 log-band distance ≥ 0.15 (different sound); silence on one side counts as a change |
| position | steepest 1 ms step within ±15 ms, backed off to 15 % of the transient peak |
| limits | no cut in the last 120 ms; 16 slices; time order; trailing zero-padded frames ignored |

**Write recipe.** Analysis runs on a worker; model work happens on the UI thread.
Use the initiating button event to open Chop if necessary, then revalidate the
selection; select **Manual** through the chop binding's callback
(`screen+0x168`, `+0x9c == 0`); then `reset` → one `insert-at-frame` per detected
frame → `reconcile` ends and tail → select slice 0; read every boundary back and
only then report success. Because the native API allocates, links listeners and
broadcasts, the Chop view updates itself.

**Evidence.** `mod/tests/emulator_spectral.py` restarts the app, verifies the
deployed library digest, finds the screen through its vtable, reads the chop
model out of `/proc/<pid>/mem`, runs the real menu action and compares exact
frames. Fixture: A13 `GuitPh-Grove3 E85 91V`, 62,259 frames →
`[264, 14187, 30059, 45419, 54635]`, last slice ending at 62,259, chop type
Manual (0). The test also covers three repeats, the Regions and Threshold
starting modes, playback, Chop re-entry and restart; the pid never changes.

**Limits.** The menu is the only entry point (`SHIFT`+`CHOP` is not bound); 16
slices (stock limit); the previous chop is replaced; a user edit during the
operation is detected only through the sample identity check; Manual selection
depends on the binding layout (`+0xd8/+0xc0/+0xe0/+0xe8`) and a firmware change
there produces an explicit refusal; real hardware untested. Threshold mode's
positions and the serialized form of a manual chop remain unknown.

---

## Add Reverb, Vinyl and Lo-Fi

**Behavior.** Each action reads the selected pad's audio (in-memory float32
first, WAV fallback), renders it through the firmware's own H3 effect, and
assigns the copy to the next free pad through stock Extract. **Add Reverb** uses `Air::H3M::StereoReverb` and appends the
generated tail, so the copy is longer than the source; **Vinyl** uses the
firmware's `Vinyl`; **Lo-Fi** the `Decimator` (lower bit depth and sample rate).
The source is not replaced. If there is no free pad, or the selected sample
changes during processing, the action stops without submitting output.

**Implementation.** The input audio is the selected sample's in-memory float32
buffer, with the WAV as the fallback for streamed samples. [`mpc-sample-sdk/src/platform/effect.rs`](https://github.com/ioma8/mpc-sample-sdk/blob/main/src/platform/effect.rs)
creates a standalone effect instance
(factory by mod offset, context `{rate, 0, 512}`, vtable slot 9 setup with the
context pointer, slot 11 per stereo block, slot 1 destroy). Parameters are
written through `*(float**)(effect+0x18)`: Vinyl `Drive 0.18`, `Noise Level
0.12`; Decimator `Bit Depth 0.58`, `Sample Rate 0.70`. The renderer feeds four
seconds of silence and trims the tail at a peak-relative threshold plus a 100 ms
margin; the output peak is limited to 0.98 only if needed. The tail is written
through the Extract writer boundary described in
[`MECHANISMS.md`](MECHANISMS.md#the-writer-boundary): the final source block is
replaced by the remaining rendered buffer and its frame count is raised for that
one call, so the native writer finalises the longer WAV and native Extract still
registers and assigns it. Extract leaves the new reverb pad's trim at the source
range, which would cut most of the tail; after the pad is assigned, minimod sets
its trim end through the app's own control surface to 99% of the rendered frame
count. The reverb copy therefore keeps its whole tail with only a 1% end trim.

**Evidence.**

| action | output |
|---|---|
| Reverb on A01 (10,501 frames) | `Reverb*.wav`, 154,896 frames (+144,395 tail), float32 stereo 44.1 kHz, tail RMS 0.03568, output RMS 0.097476, peak 0.98 |
| reverb tail length | follows the effect's own RT60 (measured 145,333 frames ≈ 3.30 s on the stock patches), trimmed at a peak-relative threshold plus 100 ms |
| Vinyl | same length, RMS 0.315 |
| Lo-Fi | same length, RMS 0.424 |

All three report `copy created`, assign the pad, keep the firmware pid and
`NRestarts=0`. The source's audio differs only by the app's own re-dither
(max 2 LSB), verified by `mod/tests/emulator_bass_sample.py`'s source check;
an earlier backup/restore implementation wrote into the re-serialised file and
corrupted it — see [`HISTORY.md`](HISTORY.md#the-source-restore-mistake-2026-11-08).

**Limits.** Real hardware; the effect parameters are fixed in the mod (no
dry/wet or size control); tail length is fixed at 4 s; output is float32;
native undo grouping not exercised.

---

## Synth characters

**Behavior.** The menu opens a synth parameter page. Pads 1–16 audition
C2–D#3 chromatically and light in one purple hue: pad 1 is off, pad 16 is full
brightness, and the fifteen steps between are linear. `PLUS`/`MINUS` shift the
pad row by 8 semitones per press (four steps each way, both keys reset), exactly
like the 16 Levels shift. The page shows the note the last pad plays. Closing the
page restores the app's native pad colours. The **DATA encoder switches the
character**, and `DATA` renders the last previewed pad's note to the selected pad
through stock Extract; C2 (MIDI 36) is the default when no pad was played. The
new sample's name includes the note, e.g. `Bass D2`. The destination is overwritten whether it already holds a sample
or is empty, including when no pad has a sample; the generated audio is
independent of that pad's old contents. Extract registers the result and writes
a WAV. The page title shows
the selected character and the three knobs change with it:

| character | K1 | K2 | K3 | model |
|---|---|---|---|---|
| **BASS** | BRIGHT | DECAY | FILTER | Karplus-Strong pluck, 0.75 s |
| **PIANO** | BRIGHT | DECAY | TONE | additive hammered harmonics |
| **PADS** | ATTACK | BRIGHT | WIDTH | detuned triangle ensemble |
| **LEAD** | BRIGHT | BITE | FILTER | saw plus square edge |
| **BELLS** | BRIGHT | DECAY | RATIO | two-operator FM |
| **STRINGS** | ATTACK | BRIGHT | WIDTH | detuned bowed ensemble |
| **VOICE** | VOWEL | BRIGHT | FILTER | three formant sines |
| **ORGAN** | DRAWBAR | BRIGHT | FILTER | additive drawbars |

Switching character resets its three knobs to that character's defaults. The
bass keeps its short 0.75 s punch; the other characters use their own lengths
(0.8–1.5 s) so a piano or bell can ring while the bass stays tight.

**Implementation.** `rust/crates/minimod/src/synth_lights.rs` sets the purple
gradient through the SDK's AC50 lighting overrides and restores the native
lights in every close path. The preview and render share the semitone mapping
(`C2 + pad + transpose`); the page draws its note from the last preview pad and
the current transpose. `rust/crates/dsp/src/bass.rs` is the Karplus-Strong bass
(`StringVoice` + SVF subset) and the character table. `rust/crates/dsp/src/synth.rs`
is the shared oscillator/envelope engine for the other seven characters. Both
render centred stereo at the source rate and normalise to peak 0.86. The two
live previews share one singleton and mixer (`rust/crates/dsp/src/preview.rs`),
with a bass voice bank and an oscillator voice bank behind it. The live preview
is mixed into the real output call: the app writes interleaved S32_LE
(4 channels, 44.1 kHz) through `snd_pcm_writei`, and the exported tap
(`backend/audio.rs`) adds the preview to channels 0/1. Four voices are mixed;
pads are consumed at the control-surface event hook while the page is open, so
the firmware never selects or switches the sample underneath. The saved render
is named after the selected character (`Bass C2`, `Piano C2`, …). It goes to the
last pad the user pressed when that pad is empty, otherwise to the first empty
pad; a synth copy never overwrites an existing sample. Extract initially leaves
its new layer inactive, so minimod enables the live
`InstrumentLayer` with SDK `pads::set_layer_active`; the pad plays immediately
and the active state persists in the project.

**Evidence.** On a zero-sample project, Bass C2 rendered 33,075 stereo frames at
44.1 kHz, RMS 0.09215 and a 69 Hz peak. (Re-tested with SDK v0.3.1: the render
still succeeds, but the zero-sample Extract path now reports `Synth: output
failed`; see the known limitation in [PAD-CREATION.md](PAD-CREATION.md).) After layer activation, A01 produced
PCM RMS 495.95 while held; after save/reload it remained active and produced
PCM RMS 495.99. A05 produced PCM RMS 1634.62, confirming the destination index
lookup. Both emulator runs had no app restart. Host tests render all eight
characters and check their declared length, non-silence and normalised peak.
Live preview is checked from the emulator PCM stream: a pad gives an audible
plucked sound that decays and stops with no growth.

**Limits.** The native FMBass instrument is unresolved (see
[`MECHANISMS.md`](MECHANISMS.md#h3-instrument-host-boundary-fmbass)); these are
local synthesis models, not the firmware's instruments. Real hardware untested.
The investigation probe for the native class (`fmbass_sample.c`) was never
shipped and went with the C; it is in `main`.
---

## Build and verification

```sh
cd mod
./build.sh          # .so + .elf/map + SD zip, glibc symbol versions <= 2.39
./pack.sh           # compatibility alias: runs build.sh

# host-side checks (no emulator, no device)
cd ../rust && ./check.sh         # fmt, clippy, rustdoc, unit tests, golden DSP fixtures, aarch64 build
```

The emulator suite builds minimod, prepares an isolated startup project for each
case, and restores the original project and preload. With the lab running:

```sh
uv run --script mod/tests/emulator_suite.py
```

See the [emulator test guide](../mod/tests/README.md) for one-time lab setup,
selecting cases, and writing a new test.

`emulator_autotrim` reads the trim bounds from the live model, so it works with
the release build. `emulator_spectral` and `emulator_reverb` pin a demo fixture
and say so when it is missing. The 16-Levels pitch shift and the MIDI transform
outside 16 Levels are covered by the hardware runs recorded above.
