# Rust port

**The port is complete.** The mod is Rust: `mod/build.sh` builds the `minimod` crate as
a `cdylib` and cross-links it; no C or C++ is compiled and none is left in the tree (the
C sources are in git history, before the commit that removed them).  The crate is
clippy-clean, the DSP is host-tested against fixtures
recorded from the original C, and all six emulator suites (`mod/tests/emulator_*.py`)
pass on the shipped `.so`.

Everything below the "Final state" section is the dated working record of how the port
was done, round by round, including dead ends.  It describes the C that existed at the
time; where it contradicts this section, this section is right.

## Final state

| | |
|---|---|
| Crates | `mpc-sample-sdk` (the universal SDK), `minimod` (the features, built only on the SDK), `dsp` (pure audio DSP) |
| Build | `mod/build.sh` -> `build/minimod.so` (Rust `cdylib`, linked by `zig cc`, which only drives the cross linker) |
| Exported symbols | 24: the 4 ALSA taps (`snd_pcm_*`, which the app resolves by name) and 20 `g_*` statics the device tests read by symbol |
| Gate | `rust/check.sh`: fmt, clippy `all`+`pedantic`+`cargo` `-D warnings`, rustdoc `-D warnings`, host tests, aarch64 cross build |
| Device | `mod/tests/emulator_{looper,bass_sample,hpss,midi_chromatic,reverb,spectral}.py` |

### The SDK split

The hands-on SDK guide is
[`mpc-sample-sdk/docs/README.md`](https://github.com/ioma8/mpc-sample-sdk/blob/main/docs/README.md).

`mpc-sample-sdk` is the part another mod would reuse unchanged.  It owns the
firmware image, the hooks, the event plumbing and the process-wide state
(`state::Global`, `export_static!`). Its current safety contracts make raw
firmware calls explicitly `unsafe`; the feature crate keeps those to small,
documented boundary blocks. It owns:

* finding the app with `dl_iterate_phdr`, verifying the 36 firmware words, and
  refusing a different image;
* the in-memory hook engine, all 16 sites, and the displaced originals (a mod
  never stores or types one);
* the event decoding for pads, the surface, the encoder, buttons, control
  changes and MIDI, and the `Mod` trait the feature code implements;
* the ALSA taps, the `OutputInfo` a mod mixes against, and the latency it
  implies;
* drawing on the app's `Graphics` object, the toast, the page's screen, the
  screen vtable's paint slot and the repaint pump;
* the generic `task::Task<T>` worker and the `render::RenderJob`/`RenderOutput`
  audio job, including source identity and pad-room checks;
* typed access to the app's objects: `image`, `page`, `selection`, `sample`,
  `pads`, `slice`, `trim`, `wav`, `paths`, `status`, `clock`, the writer, the
  control surface, the effect renderer and the Extract command.

`minimod` implements `Mod` (`src/module.rs`), installs itself with
`mpc_sample_sdk::export_mod!(Minimod)`, and contains only the features: the
SAMPLE OPTIONS menu, AutoTrim, HPSS, Spectral Chop, the effects and bass synth,
16 Levels, external MIDI chromatic playback and the Live Looper.  Its
`src/lib.rs` aliases the SDK modules under the names the feature code already
used, so the feature modules stayed diff-small while every platform call moved
behind the SDK.

Where the C went (most of it was `mod/src/minimod.c`, one translation unit):

| the C area | now |
|---|---|
| hook engine, trampolines | SDK `hook.rs`, `sites.rs`, `loader.rs` |
| firmware image, memory window | SDK `image.rs` |
| site table, install, the `.init_array` constructor | SDK `sites.rs`, `loader.rs`; the mod emits one `export_mod!` |
| button dispatcher, SHIFT/ERASE/B3 | `buttons.rs` (decision ladder), `ui.rs` (state and effects), SDK `event.rs` (hold state) |
| control changes, master/trim/knobs | `routing.rs` (decision), `cc.rs` (effects), SDK `control.rs` (the setter) |
| note, pad and encoder hooks | `input.rs`, `midi.rs`, `levels.rs`, SDK `event.rs`/`sites.rs` |
| effects menu, bass page, status line | `menu.rs`, `overlay.rs`, SDK `platform/status.rs`, `draw.rs` |
| render jobs (HPSS, effects, bass) | `actions.rs`, `jobflow.rs`, SDK `task.rs` + `render.rs`, `platform/{effect,extract,writer}.rs` |
| Spectral Chop | `spectral.rs`, `spectral_machine.rs`, SDK `platform/slice.rs`, `dsp/spectral.rs` |
| AutoTrim | `autotrim.rs`, SDK `platform/{trim,wav,control}.rs` |
| audio taps, ring geometry, latency, preview mix | SDK `audio.rs` (`OutputInfo::latency`, `add_planes_i32`), `dsp/bass.rs`, mod `backend/audio.rs` |
| live looper | `dsp/looper.rs`, `backend/looper.rs`, `looper_view.rs`, `settings.rs` |
| page and sample accessors | SDK `platform/{page,selection,sample,pads,paths}.rs` |
| repaint pump, screen and toast | SDK `draw.rs` (`start_repaint_pump`) |
| HPSS, FFT, DSP primitives | `dsp/hpss.rs`, `dsp/fft.rs`, `dsp/sample.rs` |

The old `*_ffi.rs` names are gone.  The DSP adapters are grouped under
`minimod/src/backend/` (`hpss`, `bass`, `looper`, `audio`); `actions.rs` maps an
action code to those backends and `jobflow.rs` keeps only the feature workflow.
They are ordinary Rust modules over the SDK and the DSP crate, with no
`extern "C"` hook tables and no language boundary to cross.

Things worth knowing that the journal below does not say plainly:

* **The SDK records every original.** `sites::install` patches the 16 sites and
  stores each trampoline in one table; the site adapter decodes the event, calls
  the mod, and forwards through that table when the mod returns `Forward`.  A mod
  cannot call a displaced function by accident because none is exposed.
* **A hook returns what the original returns.** The app's slice `execute` returns
  a status its caller checks; a hook typed `-> ()` hands back register garbage,
  the app reports "Extract slice failed" after succeeding, and aborts its source
  re-encode halfway (corrupt WAVs).  The SDK's sites preserve the return values
  of the command constructor and the control setter.
* **The feature crate is safe except at explicit boundaries.**
  `crates/minimod/src` has only small, documented `unsafe` blocks where the SDK
  now requires a lifetime, thread-ownership or exclusivity contract: drawing,
  raw object handles, Extract and the repaint pump. Every block carries a
  `SAFETY:` comment and `clippy::undocumented_unsafe_blocks` is denied. Hooks,
  displaced functions and exported statics still live behind SDK items.
* **Exports are deliberate.** Only `snd_pcm_*` and the `g_*` statics the tests
  read are exported; the feature crate declares them through
  `mpc_sample_sdk::export_static!`, so its source has no `#[unsafe(no_mangle)]`.
  the SDK's `build-mod.sh` (called by `mod/build.sh`) refuses a build that
  leaves any unresolved symbol of its own.
* **The golden fixtures are the reference now.** `rust/tests/golden/*.bin` were
  recorded from the original C; the generators went with the C.  Change a
  fixture only on purpose.
* **AutoTrim** is a silent no-op no more: the SDK's control site records the
  surface, the mod's cycle drives the same setter, and
  `mod/tests/emulator_autotrim.py` reads the trim bounds from the live model and
  asserts all four presses.

## Layout

```
rust/
  mpc-sample-sdk (GitHub) universal SDK: image, hooks, sites, input/audio/MIDI,
                         drawing, and typed platform objects.
  crates/minimod         the LD_PRELOAD library: the `Mod` impl and the features.
  crates/dsp             audio DSP.  Pure computation over slices: no firmware
                         addresses, no globals, no FFI, host-testable.
  tests/golden           fixtures recorded from the original C implementation (the
                         generators went with the C; they are in git history).
  scripts                the aarch64 cross linker driver (zig).
  check.sh               fmt + clippy + docs + tests + cross build, one command.
```

The SDK is validated on the host where it can be (decoders, trim, WAV, status,
the materialised plan), and on the device through the mod.  The DSP crate is
where the arithmetic risk lives (sample-exact behaviour), so it is validated
first and independently of the firmware glue.

## Lint policy

`check.sh` runs `cargo clippy --all-targets --workspace -- -D warnings` with
`clippy::all`, `clippy::pedantic`, `clippy::cargo` and a few extra `rustc` lints
(`missing_docs`, `unsafe_op_in_unsafe_fn`, `unreachable_pub`,
`unused_qualifications`) denied, then `cargo doc --no-deps --workspace` with
`RUSTDOCFLAGS=-D warnings`, so a private or broken doc link fails the gate.

There are two documented call-site exceptions, both required by the exported
static layout: `Global::get_mut` suppresses `mut_from_ref` (the cell is
single-threaded and its access is documented) and `export_static!` suppresses
`non_upper_case_globals` for the exported names (`g_menu`, `g_midi`, …). No other
`#[allow(clippy::…)]` or `#[expect(clippy::…)]` exists. Two lints are turned off
once, in the workspace lint table, because they describe the audio boundary
rather than a style choice:

* `cast_possible_truncation` — the device hands over signed 32-bit PCM frames
  and every buffer inside is `f32`; narrowing is required;
* `cast_precision_loss` — buffer lengths and frame indices become `f32` for the
  analysis windows.

They are allowed for the workspace rather than at each call site, so those two
conversions are audited by reading them, not enforced by the compiler: the audio
conversions with documented rounding live in `crates/dsp/src/sample.rs` and
`num.rs`, and the remaining `as` casts are exact by construction (an index into a
buffer sized from the same value) or bounded by a clamp before the cast.
`cast_sign_loss` and `cast_possible_wrap` stay denied, which is why conversions
from `i64`/`f32` to unsigned sizes go through explicit `try_from(...).unwrap_or(...)`.

`clippy::nursery` is deliberately **not** enabled. Its `suboptimal_flops` lint
rewrites `a + b * c` as `mul_add`, which changes the rounding of the DSP; the
golden fixtures require the reference's exact arithmetic, and the looper selects
`mul_add` only where the reference contracts. `clippy::undocumented_unsafe_blocks`
is denied in the workspace table, so every unsafe block and `unsafe impl` states
its contract in a `SAFETY` comment. A lib-only
`unwrap_used`/`expect_used`/`panic` pass is clean as well; that one is not in the
table because the tests use all three freely.

Panics are not allowed to reach the firmware: `panic = "abort"` in the release
profile, and the FFI layer validates every pointer and length before it forms a
slice.

## Status

| part | state | proof |
| --- | --- | --- |
| FFT (radix-2, forward/inverse) | ported | round-trip and pure-tone tests |
| HPSS split | ported | golden fixture, peak < 1e-4 |
| Spectral Chop onsets | ported | golden fixture, positions identical |
| Live looper engine | ported | golden fixture, **bit-identical** over 122 542 frames |
| Sample conversion (S32 ↔ f32) | ported | golden fixture, bit-identical |
| Firmware core: load base, `/proc/self/mem` access, branch hooks | ported | unit tests for the encodings; the loader walk cross-checks the C base on the device |
| Firmware effects: reverb, vinyl, decimator | ported | all three emulator effect tests |
| Bass synth: Karplus string, SVF, DC blocker, crossfade, dust | ported | golden fixture, **bit-identical** over 132 300 samples; emulator bass test |
| Realtime bass preview (4 voices, 16 pads) | ported | unit test: a strike is audible, decays, both channels match |
| `fmbass_sample.c` (FM bass preset renderer) | removed | never compiled and never called; the Bass Synth action renders with `bass_sample_render` |
| WAV reading, source backup/restore | ported | 5 host tests over synthetic files; the effects and bass device tests run on it |
| Sample-path resolution (object graph, unique/newest file) | ported | 6 host tests; the effects and bass device tests run on it |
| Status line (action names, formatted messages) | ported | 3 host tests; the bass device test reads the string out of the process |
| Sample/instrument geometry accessors | ported | rate-range test; Reverb device test runs the paint path that uses them |
| Trim sample scale (`pcm_at`) | ported | 6 assertions over 16/24/float scaling and clamping; Vinyl and Bass Synth device tests run the paths around it |
| Trim edge scan (`wav_edges`) | ported | 3 host tests over synthesised takes (padded, silent, over-threshold); Bass Synth device test runs on the build |
| Looper settings file | ported | 4 host tests; the device writes and reloads its own trim |
| Pad occupancy (`hpss_free_pad`, `hpss_free_count`) | ported | offset test; the Bass Synth device test waits on the pad count to detect the assignment |
| Monotonic clock (`now_ms`) | ported | real-time test; every deadline the looper and spectral paths use runs on it |
| Slice list (`slice_count_of`, `spectral_verify`) | ported | layout test; the Spectral Chop device test asserts "exact 5 boundaries" through the verifier |
| Selected-sample walk (`hpss_read_sample`) | ported | vtable/range test; Bass Synth and Spectral Chop both start from it |
| Slice writer (`spectral_write_markers`) | ported | the Spectral Chop device test writes and verifies its 5 boundaries through it |
| Manual chop mode (`spectral_manual`) | ported | the spectral test asserts "Manual" after the chop |
| Page predicates (`sample_page_visible`, chop mode) | ported | the looper and spectral tests both gate on them |
| Hook installation (pages, slots, trampolines, patching) | ported | the whole device suite runs on 40+ hooks installed by the Rust engine |
| Substitute writer (rendered buffer for the app) | ported | Reverb (154k frames incl. tail) renders through it; progress/arm tests |
| Stream geometry (`audio_channels`) | ported | offset test + stereo fallback; the bass preview path reads it every block |
| Audio writer (preview into the app's block) | ported | Bass Synth renders its whole pluck through it; looper passes on the same build |
| Hook-site guard (`midi_hook_site_ok`) | ported | the MIDI prologue is a documented constant; the chromatic test runs the hook it guards |
| MIDI note decoding (`midi::decode`) | ported | 5 rule tests (external ids, note on/off, row); the chromatic test drives the hook that uses it |
| 16 Levels event replay (`midi::replay`) | ported | the chromatic test plays through it: note in, transposed pad event out |
| Control-change routing (`routing::route`) | ported | 6 ladder tests; the looper test drives the master/trim paths and the bass test the three knobs |
| MIDI note hook (`midi::handle`) | ported | the chromatic test drives the whole hook: replay, pass-through, 16 Levels state |
| 16 Levels octave shift (`levels`) | ported | 3 tests: clamping, 8 semitones per press, the toast text |
| 16 Levels hook trampolines (ctor/proc/pitch) | ported | the chromatic MIDI test drives all three through the 16 Levels path |
| `minimod.c` (hooks, features, UI glue) | removed | ported piece by piece, then deleted; all six device suites pass on the Rust-only build |

Everything in the table is Rust and is what the device runs.

## How the looper is proven

The golden fixtures were recorded by compiling the **shipped C sources** (since
removed; see git history) and replaying a scripted performance: record, stop, replay, overdub, sync pulse, a quantised
second loop, stop-all, half master volume, clear, close. It writes the input
frames, the rendered output, both loop buffers and the final `looper_view`.

`cargo test` replays exactly the same call sequence through the Rust engine and
compares:

* the loop buffers sample for sample,
* the whole output trace **bit for bit**,
* the `looper_view` struct field by field, and its size and offsets against the C
  struct (`332` bytes, pads at `76`), because the paint hook reads it across the
  C ABI.

That is the strongest check available without hardware: if the engine made a
different decision, mixed at a different level, captured one frame less of the
latency tail or quantised a length differently, the trace differs.

## Merging `main` into the port (November 2026)

`main` kept fixing the C while this branch deleted it, so a textual merge was
impossible: the branch took `main`'s consolidated docs and its tests, and every C
fix was re-implemented in the crates.  What came across, and where:

| `main` change | in the crates |
|---|---|
| Bass preview: envelope (0.5 level, 1.2 s, per-voice decay), `reset`, finite velocity | `dsp/bass.rs` (`PREVIEW_LENGTH`, `Voice::decay`, `preview_reset`, a unit test that the note dies) |
| Bass preview: real output path | `backend/audio.rs::mix_preview` inside the exported `snd_pcm_writei` tap; the planar writer hook (site `0x3f398f0`) is **gone**, so the site table has 16 sites. The C patched the PLT stub because it concluded an unversioned symbol does not interpose; the emulator reaches the tap, so the stub patch was not needed (see `HISTORY.md` section 10) |
| Bass preview: pads consumed at the control surface, always swallowed while the page is open, re-enabled by the paint tick, enable+reset before `active` | `input.rs::bass_pad_event`, `input.rs` note-on, SDK `sites.rs::page_paint`, `backend/bass.rs::preview_set_active` |
| No source backup/restore for effects and the bass synth | removed from `jobflow.rs`, `job.rs`, `wav.rs`, `wav_ffi.rs` |
| In-memory audio for AutoTrim, the transforms and spectral | SDK `platform/sample.rs::memory` (+ `Memory::read`), `platform/trim.rs::memory_edges`, `platform/selection.rs` (`Selection::read_audio`), `spectral.rs`, `autotrim.rs::bounds` |
| Root-aware chromatic MIDI | SDK `platform/sample.rs::root_note`, `autotrim.rs::pad_root`, `midi.rs` |
| AutoTrim candidate files must match channels and rate | `paths::for_sample` already filtered; AutoTrim now uses it |
| Hook engine: `B.cond`, read-back | SDK `hook.rs` |
| Arm lifetime, writer quiescence, bounded substitution, independent range restore | SDK `platform/extract.rs`, `platform/writer.rs` |
| Spectral deadline, off-page cancel/finalize, CHOP press only from a captured button | `spectral.rs`, `overlay.rs::poll_offpage`, `ui.rs`/`input.rs` hooks |
| H3 effect object validation | SDK `platform/effect.rs` |
| Spectral channels 1-2 only | `dsp/spectral.rs` |
| glibc 2.39 guard in `build-mod.sh` | SDK `build-mod.sh`, called by `mod/build.sh` |
| `g_surface` for the root-note test | exported from SDK `platform/control.rs` |

Not ported on purpose: the debug-only probes and `/run` commands, the dead C2
renderer, `fmbass_sample.c`, the malloc interposer, and `mod/tests/{hook_engine,
wav_edges,menu_input}.py` (they compiled the C; the equivalents are unit tests).

## How the glue moved (historical)

`minimod.c` is one translation unit with shared state, so it cannot be split
along module lines.  Instead, self-contained areas move out one at a time and the
C keeps calling them through a small header of C prototypes
(`src/wav_ffi.h` is the first): the call sites do not change, the C definitions
are deleted, and the header disappears with the file.  Each area is chosen so an
existing emulator test already covers it — the WAV layer, for instance, is on the
path of every sample action, so the Reverb and Bass Synth tests validate it on
the device.

## What was deleted rather than ported

Two kinds of code in the glue were never going to be Rust:

* the `#if MINIMOD_DEBUG` forensic scaffolding (probes, watch points, heap and
  broadcast dumps) - 1 050 lines that the release build already compiled out;
* the 63 functions and globals the compiler proved unreachable once that
  scaffolding was gone (~1 270 lines), which were the leftovers of the
  reverse-engineering sessions.

Both passes were checked by rebuilding: the resulting `.so` is **byte-identical**
(`b47b7971c7ee8ac2`) before and after, so 2 320 lines left the glue and not one
instruction changed. The device artifact is the same binary the round-6 tests ran
against.

## The looper volume: solved, and the mod was right all along

Every level in the looper test was measured from the **device output tap**, which
carries the app's playback and its live input monitor on top of the loops.  With
a tone routed in, the tap is dominated by a signal that cannot follow the loop's
master, so the ratio wandered between 0.78 and 0.94 depending on the loop phase
and the tone level - and the same code could pass three times and fail later.

The mixer now keeps a loop-only ring, `g_looptap` / `g_looptap_w`, written from
exactly `add[i] * gain` - the loops' contribution after the mod's master and
before the app's mixer.  With every level assertion in the test pointed at it:

```
vol_half / vol_full  -> 0.35..0.65   (was 0.78..0.94)
loop level           -> 0.150 rms, 441 Hz
stop / STOP          -> silent
overdub              -> audible
```

Two consecutive runs pass, and the historical `0.150 rms` is back - the 0.63
readings were the monitored tone, not the loop.  The lesson is in the code now:
a level that is meant to describe the loops must be measured where only the loops
are.

## Closed: the looper volume "regression"

The Live Looper test's MAIN VOLUME assertion failed twice with a ratio of 0.78
where 0.35 to 0.65 was expected.  It was the *test*, not the mod: it inferred the
volume from the audio and waited for the RMS to stop changing, which is not the
same as the knob having arrived.  The mod now exports the value the mixer
actually uses (`g_looper_master`) and the test asserts it after each panel move:

```python
control('MAIN VOLUME', 'set', 64)
while master_now() != 64 and time.monotonic() < deadline: ...
assert master_now() == 64
```

With that, two consecutive runs pass, and the CC path is proven end to end: the
panel move reaches `cc_capture`, `looper_set_master`, and the mixer.  The lesson
is recorded here because it is the second time a flaky assertion looked like a
regression in the ported code.

## Findings from the port

**Fused multiply-add.** The C build contracts `add[i] += sample * gain` into an
FMA (`fmla`, verified in the object file), so mixing two loops rounds once, not
twice. The Rust engine uses `f32::mul_add` for the same expression; without it
the golden trace differs by one ulp on ~22 % of the frames in the two-loop
segment — inaudible, but a real behavioural difference. `mul_add` is also a
single instruction, so the port is faster.

**Globals the tests read.** The emulator test resolves symbol offsets in
`minimod.elf` and reads memory through `/proc/<pid>/mem`, so the engine keeps
exporting `g_pads`, `g_pad_stride`, `g_open`, `g_click`, `g_sync` and
`g_sync_frames` under their original names (`#[unsafe(export_name = …)]`). The
pad layout stays `#[repr(C)]` with `state`, `len`, `rec`, `lat` as the first four
words of each 40-byte entry.

**`char` is unsigned on aarch64 Linux.** `looper_notice(const char *)` takes
`*const c_char`, not `*const i8`; the host build hides the difference, the cross
build does not.

**A bug the port exposed.** `hpss_finalize` demanded a *source* restore after
every action, but only the Bass Synth path ever takes a source backup — the
effect path left the path empty, so `open("")` failed and every Reverb, Vinyl
and Lo-Fi action reported "source restore failed" and did nothing.  The restore
is now guarded by the backup's presence, the same way the bass path already was,
and all three effects pass again.

**A mask fix in the hook classifier.** The reference `pc_relative` masked only
bit 10 for `RET`, which matches `ret x0` and no real `ret` (the register field
sits in bits 5-9).  The port masks the register field, so `ret` and `ret xN` are
both refused as trampoline material.  That can only make the displacement window
shorter, never wrong.

**The note frequency is a bit pattern.** `bass_sample.cpp` tunes to
`65.4063913f`; writing `65.40639` in Rust is one ulp lower, and that one ulp
detunes the whole string (the delay is derived from it), which showed up as a
1e-6 offset in every sample of the golden trace.  `NOTE_HZ` is therefore
`f32::from_bits(0x4282_d013)` with a comment saying why.

**The reference has to be built without FMA contraction to be comparable.** The
Rust port never contracts `a * b + c`; clang does at `-O2`.  For the synth
fixture the reference is compiled with `-ffp-contract=off` so both sides evaluate
the same expression, which is what makes a bit-exact comparison meaningful.  (The
looper fixture goes the other way: its reference *is* contracted, and the Rust
mix uses `mul_add` to match it.)

**Firmware calls need one careful helper per signature.** Rust has no variadic
FFI, so every distinct firmware signature the glue calls (void of pointer, void of
pointer+value, four-argument insert returning an int, ...) is one documented
`transmute` in `firmware`.  The call sites stay readable and the unsafe stays
countable.

**Firmware calls need one careful helper.** `firmware::int_of_pointer` is the
single place that turns an address into a callable `extern "C"` function.  Every
remaining glue port that talks to the app goes through it, so the unsafe
transmute exists once and is documented once, instead of at each call site.

**The unwinder is needed even with `panic = "abort"`.** The Rust standard library
object references `_Unwind_Resume` and friends from its panic hook's backtrace
path.  Without `-lunwind` the library links but the firmware refuses to start the
app (`undefined symbol: _Unwind_Resume`, exit 127).  Linking it costs ~20 KB
after `--gc-sections` and strip.

**A dead branch was hiding in the path lookup.** `holder_wav_path` asked for a
WAV with *zero* frames, which no file can satisfy, so the branch in
`find_displayed_sample` that used it could never fire; it is removed rather than
ported, and the function now reports only the frame count it can actually read.

**The sampler's own recordings are not at fixed offsets.** They carry a `JUNK`
chunk in front of `fmt `, so both the format and the data chunk have to be found
by walking the RIFF chunks, and the `fmt ` payload can be 16 or 40 bytes
(`WAVE_FORMAT_EXTENSIBLE` stores the real tag in its sub-format GUID).  The Rust
parser shares one walk between the header question and the decode, which is what
makes the two answers impossible to disagree.

**Linker noise.** rustc asks the linker for `-Wl,-O1`; lld has deprecated it and
zig forwards it verbatim, so every cross build printed a warning. The cross
driver in `scripts/` drops that argument — it changes nothing in the output —
which keeps the build silent without touching a lint.

## Working on it

```sh
rust/check.sh                       # fmt, clippy, tests, cross build
cd mod && ./build.sh                # .so + SD package via the SDK script
```

The emulator suite for a feature is the acceptance gate for a change to it; see
`HANDOFF.md` for how to run the lab.

## The spectral state machine

`spectral_machine.rs` owns the three-phase machine (open Manual chop, write the
boundaries through the app's slice calls, verify what it kept) and returns a
`Step`: idle, started, continue, done with the slice count, or failed with a
message.

The first wiring resolved the sample's path *inside* the machine and failed on
the device in the "repeat again" case - boundaries starting at 886 instead of
264 - because `paths::for_sample` falls back to `unique(TEMP_PROJECTS, ...)` and
on a repeat that picks another file with the same geometry.  The fix was not to
tighten the resolver but to move the read out: the glue keeps doing
`hpss_sample_now` + `hpss_path_for` + `wav_read_f32` (exactly what the C did) and
hands the samples to `minimod_spectral_begin`.  The machine then detects, opens
Manual chop and keeps the state; `minimod_spectral_step` advances it.

General lesson, from two reverts now: **a port inherits its dependencies'
behaviour, so diff the helpers it calls, not only its own body** - or, better,
pass the data in so the port cannot resolve it differently.

## The menu state

`menu` holds the effects menu's state machine (open, close, activate a row,
restore the chop) as functions over a `State` struct with its own tests.  An
earlier attempt moved the glue's five menu flags into it while the encoder path
still consumed the turn first, and the bass control page stopped taking the
knobs; it was reverted because the flags and the encoder path had to move
**together**.  The final wiring does that: `g_menu` is the one state, the encoder
hook moves its `selection`, and the button entry, paint and job flow all read it.

## The paint hook

Drawing and the toast are ported (`paint`) and wired.  The crash that blocked it
was not the drawing at all: `minimod_set_base` was declared and implemented but
**never called**, so `firmware::base()` returned 0 and every Rust draw jumped to
`0 + offset`.  One line in the constructor fixed it (`base = found;
minimod_set_base(base);`) and all six device tests pass with the Rust draws.

## The spectral tick

`spectral` holds the chop's frame state (the request flag, the phase, the three
second deadline, the sample it is working on) and runs the whole tick - read the
page's sample, resolve its WAV, hand it to the machine, close the menu, show the
result.  The glue keeps only the trampoline that presses the app's CHOP key.

The port cost four device runs, and the cause was worth the time: the machine
calls the press hook **with no arguments**, and the glue was handing it the
app's button hook, which takes the event pointer.  It read whatever was in the
argument register as an event and the app died in the first frame.  A logging
build narrowed it to the phase-0 path; the signature was the difference.

## The memory window

`rd` and `mapped` look like the easiest two functions in the file: read process
memory, answer whether an address is mapped.  Pointing the glue's names at the
crate's own `firmware::read` and `props::mapped` broke the button path - the menu
stopped opening - even though both pairs look equivalent on the page.

So they are **not** equivalent in one respect that matters: the crate's reader is
the one the *mod* uses for the app's image, and the glue's is the one used for the
app's *live objects* (events, pages, selection).  Whatever the difference is - a
bounds check, a cached descriptor, the range table - it is load-bearing, and the
next attempt starts by reading both implementations side by side rather than by
assuming.

Reverted; looper green.

## The constructor

The last C piece is the constructor: ~200 lines that are an install table, the
environment flags, and one assignment per hook for the displaced function.

An attempt at moving it whole ran into three things worth writing down before the
next try:

* the handlers the table names must be *global* symbols - half of them are still
  `static` in the glue, so Rust cannot take their address until they are not;
* the C helpers still need six originals back (buttons, repaint, control set,
  MIDI note, bass writer, slice constructor), so the install has to hand them over
  rather than keep them;
* clippy's 100-line limit bites: the table wants to be several small functions
  from the start.

The attempt was reverted rather than half-landed; the glue is unchanged and green.

Second attempt, with the handled parts:

* `g_screen` **did** have to move to Rust - with the C constructor gone nothing in
  C made it observable and the linker dropped it (`g_screen missing from the
  build`).  That is done and certified: the paint state owns the page it painted.
* the install table itself now compiles clean, split into `install_input`,
  `install_midi`, `install_ui` and `install_hpss`.

It still failed: with the constructor replaced, the app **does not start**
(`NRestarts=5`, no pid).  So the Rust install is producing something the loader
cannot run - the prime suspect is doing allocation or `std::env` work inside a
constructor that runs before the Rust runtime is up, or a site being patched with a
handler whose C signature does not match the one declared for it.

The logging build did its job in one run: the install **completes** - steps 1 to 9,
`install done`, the app gets a pid - once the handlers it names are global.  The
start-up failure was `undefined symbol: midi_note_event`: six C handlers were still
`static`, and a `static` is not a symbol the Rust install can name.

With them global the app starts and the install finishes, but the clean build still
loses the app on first interaction (`NRestarts=1`), so something the diagnostic
build masked is still wrong - most likely one of the four `safe`/`debug`/`mask`
statics that the old constructor used to set and nothing sets now.

Setting the three statics from the constructor did **not** fix it: the clean build
crashes on start (`NRestarts=14`), while the same code with `-DMINIMOD_LOG=1` starts
and installs fine.

That difference is the clue: with logging the install is slow enough that nothing
runs before it finishes.  Without it, a hook goes live while the originals are still
being recorded - `install_input` patches the sites *first* and records their
originals at the end - and a hook that fires in that window finds nothing.

So the ordering has to change, not the logging: record each original **immediately
after** patching its site, per hook, before moving to the next.  That is a small,
mechanical change to the four install functions.

## The button entry point

`ui` runs one button event end to end: it keeps what the dispatcher remembers
(SHIFT and ERASE under the looper, the trim cycle's step, the octave keys, the
marks, the last press object, the replayed event) and applies `buttons::dispatch`
through a hook table.

Three things had to be right, and each cost a round:

* **the state must be Rust's** while a dozen C readers keep their names - done with
  accessor macros, as for `g_menu` and `g_input`;
* **the event is not just forwarded**: the old dispatcher also stored it and
  derived `data_target` from its context pointer, so the entry point does too;
* **the hook table is a `#[repr(C)]` contract**: adding four fields to the Rust
  struct and appending them to the C one misaligned every field after them, which
  read as "the menu opens on every press".  Fields go in the same order on both
  sides or the app misbehaves in ways no compiler sees.

One more the tests caught: `looper_button` takes the raw key *value*, not "was it a
press" - passing the boolean made every key in the view a release.

## The probe hooks were dead code too

`trim_probe`, `sync_probe`, `loc_bounds`, `setctl_probe`, `obs_set` and `probe_node`
were installed as hooks and did nothing but record registers and addresses into a
log that release builds do not write.  `do_poke` poked a debug value behind an env
variable.  All gone, with their registrations and their original-pointer plumbing:
317 lines, and the hook table is seven entries shorter.

## The trim cluster was dead code

While preparing to port `commit_trim` I traced what feeds it: `g_trim_v0`/`v1` are
never assigned, and `g_pending_cc` - the flag the paint hook checks before calling
it - is only ever set *inside* `commit_trim` itself.  Nothing enters the loop.  It
was research scaffolding from the tracing work, kept alive by its own helpers.

So it was deleted rather than ported, with everything only it used: `commit_trim`,
`cc_replay`, `cc_inject`, `learned_prop`, `broadcast_prop`, `param_from_prop` and
`bcast_hook` (whose captured records `broadcast_prop` read).  The AutoTrim feature
is unaffected: it applies the trim through the app's control surface, never
through this path.

483 lines gone; all six device tests pass.

## AutoTrim

`autotrim` is the `SHIFT`+`STOP` press on the Sample page: it walks the surface's pad tables to the
sample, resolves the WAV, asks `trim` for the audible bounds and applies them
through the app's own control surface, so the page redraws exactly as if the
markers had been moved.  The fourth press clears the trim.

It is wired and the cycle runs four times with the app stable.  An earlier
version of `emulator_autotrim.py` compared screenshots through a QMP screendump
aimed at a different lab, so it proved nothing here; the current test reads the
trim start, end and start mirror out of the live model and asserts the whole
cycle (clear, 3/6/9 %, monotone tightening, clear again).  The `trim` unit tests
cover the scan itself.

## What the last 3 287 lines are

The glue that is left is one unit, and it is worth being precise about why it
cannot be taken a function at a time:

* the trim cluster (`commit_trim`, `trim_probe`, `do_autotrim`, `find_knob_props`,
  `prop_of_param`, `param_from_prop`, `prop_references`) reads the broadcast
  records that `bcast_hook` captures.  Removing `bcast_hook` as "debug
  scaffolding" breaks the trim - tried, reverted;
* `ranges_load` and `rd`/`wr` (the `/proc/self/mem` window) are used by both the
  trim probes and `firmware_ok`;
* the constructor installs ~30 hooks over handlers that still live in this file,
  so it can only move once they all have Rust counterparts.

So the remaining work is: move the last state structs (trim, spectral, hooks),
port the trim cluster against them, port the small hook bodies and the
constructor, then delete the file and link the crate as the cdylib.

## Certified after the paint port

`453b866` is the last fully device-certified build: all six device tests pass with
the Rust draws and toast (Live Looper, Bass Synth, chromatic MIDI, Spectral Chop,
HPSS, Reverb).

## Certified after the input port

`2c11ef0` was certified: Live Looper, Bass Synth,
chromatic MIDI, Spectral Chop, HPSS and Reverb all pass on it.

Two bugs the device found in the recent ports, both fixed:

* the audio writer's 128 KiB `thread_local!` scratch landed in `.tbss` and pushed
  `.bss` **past the last load segment**, so the mod's globals were addressed
  outside its image (this is what made the tests' `/proc/<pid>/mem` reads fail -
  it was not a harness fault);
* `jobflow` restored the bass synth's source backup only on the success path, so
  a cancelled job left the user's sample overwritten.

## State at the "no emulator" checkpoint

After round 55 the device suite was last run green on `3ccef7e` (looper, bass,
HPSS, reverb, MIDI, spectral).  The work after that was done without the
emulator, so everything below is build- and test-verified only:

* `jobflow` owns the whole job lifecycle (start, worker, finish) and the bass
  action's source backup;
* `paint` holds the drawing primitives and the toast, and is **wired**: the glue's
  `draw_colour`/`draw_rect`/`draw_text` and `toast` are shims, and the toast's
  text and deadline moved into the module so the paint hook asks for them;
* `firmware` gained the five-, eight-argument and colour call helpers plus the
  cached image base.

Remaining glue at this checkpoint: 2 651 lines in 91 functions, of which the big
ones are `commit_trim` (359), `buttons` (179), `trim_probe` (154),
`screen_paint` (143), `cc_capture` (78), `looper_draw` (76), `hpss_draw_menu`
(75) and `do_autotrim` (62).

## Running the device suite

Every test drives the app from a fresh start; running one straight after another
without `systemctl restart ac50` fails on the previous test's screen state (the
looper reports "the looper view did not open" if the bass page is still up).  A
full run, verified on the round-51 artifact:

    for t in looper bass_sample midi_chromatic spectral hpss; do
        ssh ... 'systemctl restart ac50'; sleep 30
        python3 mod/tests/emulator_$t.py --lab ~/projects/customs/virtual-mpc-sample
    done

All five pass (Reverb separately, `--effect reverb`).

## Dead sources removed

Three C files were still in the tree but no longer compiled: `looper.c` (684
lines), `bass_sample.c` (89) and `h3m_effect.c` (147).  Their Rust replacements
have been the ones the device runs since rounds 3 and 5, and the headers stay
because they declare the C ABI the Rust implements.  Deleting them removes 920
lines of superseded code from the repository - the binary is unchanged.

`hpss.c` (153) and `spectral.c` (339) are the opposite case: still compiled, and
their Rust ports exist and pass their golden fixtures but are **not wired**.

A differential run on the sample the Spectral Chop test chops settled it.  The C
detector returned

    264, 14187, 30059, 45419, 54635      (detected = 5)

and the Rust one

    264, 30059, 45419                     (detected = 3)

The cause was one line in the chroma mapping: the reference rounds a bin's MIDI
number to the nearest semitone (`lroundf`), the port truncated it.  At 43 Hz bin
spacing a semitone is less than half a bin, so **half the bins landed a semitone
off**, which changed every chroma distance the cut filter compares - and the
filter then rejected two real onsets while all synthetic fixtures, whose chroma
barely moves, still matched.

With `midi.round()` the Rust detector returns exactly the C list, and the Spectral
Chop device test passes on the real sample with the C file deleted.  This is the
one class of bug the golden fixtures could not catch, and the reason the swap was
reverted three times rather than shipped: the fixture compares positions on
synthetic material, which is blind to a feature-matrix error that only real
material exposes.

`hpss.c` is wired too, and its swap caught a convention the golden fixture could
not: the reference's `hpss_split` returns **0 on success and -1 on failure**, and
the port returned 1/0 like the other entry points.  The device reported
`HPSS: processing failed` on a perfectly good split until the return values were
mapped.  A fixture compares buffers, not conventions.

The spectral one: with the Rust onset detector behind
`spectral_onsets`, the Spectral Chop device test failed while iterating its cases
(`('first from Trim', (a, 0, [...]))`) - a triple of the selected sample, a slice
start and the boundary list, which is *not* the same thing as "the detector asked
for 264".  Reading the assertion source afterwards showed the comparison is made
across a full cycle (select, chop, re-read), so the failure could be the detector,
the marker writer, or the sample the test picked up after the previous run.

That reading matters: the swap is still unvalidated, but the diagnosis in the
revert commit is too specific and should not be trusted as the cause. The golden fixture compares positions on one synthetic
input and passes, so the mismatch is in something the fixture does not cover
(sub-frame rounding, or the leading-silence rule, both plausible). That needs a
differential run on a real sample before the swap is safe - the detector is not
wrong in general, it is wrong on this material and the fixture did not catch it.

The C stays in place until that is understood; a wrong boundary list would chop
the user's pad incorrectly, which is worse than a slower port.

## Inventory after round 31

`minimod.c` is 4 381 lines in 94 functions, of which the largest are:

| lines | function | kind |
| --- | --- | --- |
| 359 | `commit_trim` | trim computation + property writes (device-untested) |
| 179 | `buttons` | the whole modal button handler |
| 154 | `trim_probe` | trim-page object discovery |
| 143 | `screen_paint` | every overlay the mod draws |
| 125 | `hpss_finalize` | extract hand-off, write, status |
| 89 | `cc_capture` | knob/transport routing |
| 83 | `midi_note_event` | the note hook body |
| 82 | `spectral_tick` | the spectral state machine |
| 76 + 75 + 55 | `looper_draw`, `hpss_draw_menu`, `looper_cell` | drawing |
| 65 | `install_hook` | the patch itself |
| 63 | `audio_writer` | the preview/looper mix hook |
| 62 + 62 + 61 | `sample_transform_start`, `do_autotrim`, `fmbass_start` | action orchestration |

The rest are small helpers of the kind already ported.  Two observations that
shape the remaining rounds:

* the **drawing** code is about a fifth of what is left and has no logic to test
  beyond "the overlay appears", so it should move last and in one go;
* `commit_trim` and `trim_probe` are the largest untested block - the autotrim
  test does not run in this lab (it targets a different instance), so they need
  either a new test or a careful reading before they move.

## What is left, in the order it should be taken

The glue is 4 564 lines and every remaining part has a seam, but they are not
equally safe to cut.  In order:

1. **`hpss_job` lifetime.** The structure, its allocation and `hpss_free_job` own
   three buffers plus the source backup.  Nothing in it calls the firmware, so it
   can move to Rust with ownership replacing the manual `malloc`/`free` pairs
   (the preview engine already models a singleton this way).  The device tests
   for Reverb and Bass Synth exercise both the success and the failure paths.
2. **`hpss_worker`.** The render switch (`bass_sample_render`, `h3m_effect_render`,
   `hpss_split`) already calls Rust; the C only owns the thread and the done flag.
   Moving the thread to `std::thread` removes the last `pthread_create` in the
   feature path.
3. **`hpss_finalize` + `hpss_extract_ctx`.** The hard part: an arm structure read
   by a firmware callback, a pad-occupancy poll, and the free-pad wait loop.  It
   needs the callback trampoline to be built in Rust (the hook machinery already
   is), so do this after 1 and 2 have made the surrounding state Rust-owned.
4. **MIDI/16-levels and chop mode.** Device-tested by `emulator_midi_chromatic`
   and the looper/spectral tests; mostly pure mapping logic once the note hook is
   Rust-owned.
5. **The looper/sample-options UI glue** (paint, buttons, menu tree). Last,
   because it is mostly firmware draw calls with little logic to test.
6. **The constructor and hook installation**, which is only glue once everything
   it installs is Rust.

The pattern for each step is fixed: move the logic, keep a `*_ffi.h` with the old
signatures, delete the C, rebuild, run the device test that covers the feature,
and only then remove the header.

## The constructor: abandoned after seven attempts

Attempt seven had the install ordering fixed (each original recorded the moment its
site is patched, which was the round-33 diagnosis) and failed the same way, after two
more findings:

1. the load failed with `undefined symbol: midi_note_event` - the C handlers must be
   **global**, and they had drifted back to `static` when the table was reverted;
2. with that resolved the app starts and then crash-loops (13 restarts) inside the
   install.

Decision: **stop**. Seven rounds have gone into 200 lines that fail *silently* - the
.so loads, the app starts, and the install dies somewhere inside eighteen patches,
with no log unless `MINIMOD_LOG=1` and with `MINIMOD_LOG=1` the timing changes enough
that it does not die at all. Every other piece of this port failed loudly and was
fixed in one round; this one is a heisenbug in a debug build.

The one remedy not tried is the obvious one for this shape of problem: install the
hooks **one at a time**, testing after each, rather than all eighteen per build. That
is eleven device runs, and the remaining rounds are better spent deleting the helpers
the constructor protects.

## The output tap: measured, not attempted again

`snd_pcm_writei` is the largest single piece left (94 lines) and the next obvious
target.  An attempt this round got as far as moving its nine statics and the function
itself into `audio`, and stopped at three things worth recording before the next try:

* the nine statics are read by `readi`, the pump, the cfg save and the device tests,
  so they have to keep their names - the same trick as `g_screen` and `g_midi`;
* the latency path needs five glue accessors (`fixed_latency`, `extra_latency`,
  `buffer_out`, `buffer_in`, `input_delay`) that do not exist yet; they are four lines
  each, but they are what the port hangs on;
* `audio.rs` already has a `look_up` helper for ALSA, so the second copy has to reuse
  it rather than be added beside it - the edit that removed the duplicate cut the
  wrong span and duplicated four definitions instead.

Reverted; the certified build is green and the finding is the plan for the next
attempt: accessors first, then the statics, then the function.

## The output tap, second attempt: it runs, but the looper hears nothing

Attempt two followed the plan exactly - the five accessors first, then the nine
statics with their names in Rust, then the function - and it **built, loaded and
started**, with the Bass Synth suite green.  The Live Looper suite failed with
`(0, 1024)`, which is the shape of "no audio reached the looper's input".

One bug was found and fixed on the way: the latency source argument is a **letter**
(`F` for the override, `B` for the ring sizes, `E` for the fallback measurement), not a
boolean.  Fixing it did not change the failure.

So the port is structurally right and one detail is wrong, and the difference has to
be in what the tap *does* with the buffer: the nine statics moved with their types
(`float g_outtap[]` on the C side, `[f32; 88200]` on the Rust side, which are the same
layout), so the suspicious part is `looper_render_s32` being handed the buffer before
the app's write, or the channel stride in the peak and tap loops.

Reverted; the certified build is green.  The next attempt starts from the passing
build and changes **one** of those two things at a time.

## The constructor crash: found by bisection

The bisect worked.  The install table took a mask from `/run/minimod.hooks` (a file, so
each probe was a restart rather than a rebuild), and every bit was a group of sites:

| mask | result |
|---|---|
| `0` | runs - the install machinery itself is sound |
| `1000` data signal | runs |
| `10` buttons | runs |
| `ff0` input + controls | runs |
| `10000` bass writer | runs |
| `20000` repaint | runs |
| `80000` screen paint | runs |
| `40000` **label assign** | **crash loop** |
| `fffff` (all) | crash loop |

So the constructor was never the problem: **one hook does it**.  `A_STR_ASSIGN` (the
soft-key label assignment at `0x102d5e0`) crashes when the Rust install patches it -
and the same Rust function was fine when the C constructor patched it, which points at
what happens *around* the patch rather than the hook itself: the original not being
recorded yet, or the recorder being called for a site whose handler was installed from
a different module.

Two things made this findable at last: a mask that could be changed without a rebuild,
and probing one bit at a time.  Seven earlier attempts guessed at the shape of the
problem; this one measured it in nine restarts.

Next: reproduce with the mask on `40000` alone and a log, and compare
`minimod_assign_original` against the C constructor's `orig_str_assign = t_sa`.

## The bisect was measured on a sick lab

The mask sweep in the previous entry is **not trustworthy**.  Halfway through it the
emulator's MIDI port wedged (`Device not found on port 'Control Surface...'`), and the
app exits on that - so every later "NORUN" was the lab, not the mod.  The `40000`
result, and the "the label site is the culprit" conclusion drawn from it, have to be
re-measured.

The reboot that followed exposed two things the lab keeps in `/run` and therefore
loses: the preload drop-in (`/run/systemd/system/ac50.service.d/mpclab-preload.conf`)
and the preload directory itself.  Both are restored; the certified build is deployed
and the Live Looper suite passes again.

Lesson for the next sweep: check `pidof` *and* `/proc/<pid>/maps` for `minimod.so`
before believing a negative result, and restart the lab if the MIDI port message
appears.

## Re-measured on a clean lab, with a validity check per probe

Every probe now asserts both `pidof` and `minimod.so` in `/proc/<pid>/maps`, and each
crash probe starts from a rebooted lab - because the emulator's ALSA sequencer wedges
after the first failing run and makes every later probe look identical.

Fresh-lab results:

| probe | result |
|---|---|
| `0` (no hooks) | runs, mod mapped |
| `40000` (label assign alone) | **dies before the first paint** |
| `fffff` (all) | dies |
| hybrid: glue installs the label site, Rust installs the rest | dies |

Two things follow.  First, the `40000` result is real and not lab contamination: on a
clean lab the app dies without the MIDI-port message, i.e. it crashes rather than
exiting.  Second, the hybrid still dies, so **the label site is not the only
difference** - something about installing the rest from the table does it too, and the
label site merely reproduces it alone.

What is now known to differ between the working C constructor and the table:

* the C constructor calls `minimod_hook_originals(...)` for the four input hooks and
  `minimod_entries_partial(...)` for repaint and label; the table records each one
  individually - same values, different call;
* the C constructor installs eight sites before the first input hook; the table starts
  with them.

That is where the next probe goes: install **only** the eight sites the C constructor
installs first, from the table, and see whether that alone survives.

## A faithful transcription also dies

The obvious last hypothesis was that my table *redesigned* something.  So the C
constructor was transcribed into `glue::minimod_glue_install` call for call - same
order, same `minimod_hook_originals` / `minimod_midi_originals` / `minimod_entries_all`
batch calls, same unconditional sites, same paint install last.

It dies the same way.  So the difference is **not** the order, not the recorders, and
not the batching.

What is left, and it is a short list:

* the C constructor runs `looper_cfg_load()` and reads the latency environment
  variables **before** any install; the transcription reads them before the call, so
  that is equivalent - unless one of those reads matters to a hook;
* `base` is a C global that `rd`/`mapped`/`FN` use; if `minimod_set_base` were not in
  effect during the Rust install, every hook would read the wrong image;
* the C constructor installs `A_SCREEN_VT` through a `static` function in the same
  translation unit; the transcription calls the same function through `extern "C"`.

The second one is testable in one run: print `minimod_glue_base()` from inside the
install and compare it with `base`.  That is the next probe, not another rearrangement.

## The base probe: answered

```
glue=0xaaaaaaaa0000 crate=0xaaaaaaaa0000
```

Both sides agree, before and during the install.  So the third candidate is gone too:
the crate's base is in effect, and `rd`/`mapped`/`FN` inside the hooks are reading the
right image.

## The elimination table, after twelve attempts

| candidate | ruled out by |
|---|---|
| struct layout drift | round 4 (a shifted `#[repr(C)]`) |
| dropped statics | round 31 (`g_screen`) |
| static handlers not linkable | round 33 (`undefined symbol`) |
| install ordering / recorders / batching | round 51 (faithful transcription) |
| the label site alone | round 50 (it does crash alone - but so does everything) |
| lab artefacts (sequencer wedge, lost drop-in) | round 49 |
| the base not being in effect | round 53 (this probe) |

What is left is the one thing that has never been varied: **who calls the install**.
The C constructor succeeds; a Rust function called from the same C constructor, with
the same base, the same sites in the same order and the same originals, crashes before
the first paint.  That is a difference in the calling context, not in the table - and it
is the kind of difference that needs a debugger, not another build.

## Decision

Twelve attempts, no landing.  The constructor stays in C, and this document says so
plainly rather than leaving it as an unfinished intention.  The remaining rounds go to
the pieces that still *can* be moved, so the C file shrinks to the constructor and the
handful of handlers it names - which is the smallest it can be without the answer above.

## A serious finding: the table's offsets were invented

While moving the site table into Rust as data (so the glue keeps doing the patching),
the offsets were finally compared against the `#define`s in the glue - and **nine of the
sixteen were wrong**:

| site | glue | the table had |
|---|---|---|
| sixteen ctor | `0x1545a50` | `0x1ecb730` |
| sixteen proc | `0x21472f0` | `0x1ecc0a0` |
| buttons | `0x159f2f0` | `0x14a0b60` |
| note on | `0x1e27360` | `0x1b5a740` |
| note off | `0x1e270d0` | `0x1b5a7c0` |
| surface event | `0x23aff60` | `0x1b5a840` |
| bass writer | `0x03f398f0` | `0x1d8ab20` |
| data signal | `0x140dbc0` | `0x1962840` |
| pitch off | `0x27e4400` | `0x1e44d00` |

They were reconstructed from the Ghidra addresses by subtracting the image base instead
of being read from the glue.  Patching nine wrong addresses is why every attempt died
before the first paint - and why the failure was silent, immediate and identical
regardless of order, recorders, batching or base.

Corrected, the table still did not run - there is at least one more difference - but this
is the first *factual* error found in the twelve attempts, and it invalidates the earlier
conclusion that "the calling context" was the last variable.  The next attempt starts
from the corrected table.

## The constructor ran for the first time

Round 58's discovery (nine invented offsets) plus the two-word fix that kept getting
lost on revert (**the C handlers must be global, not `static`**) made the Rust site table
work:

```
built build/minimod.so ... 
RUN maps=7
emulator_looper        exit=0
emulator_spectral      exit=0
```

The table is data in `glue` (`Site { offset, handler }`, sixteen entries with the
offsets read from the glue's own defines); the glue walks it and calls `install_hook`
itself, which keeps the patching in the translation unit where it has always worked.

**One path regressed**: `emulator_bass_sample` fails with `Bass Synth: output failed`
while spectral and looper pass.  That is the last delta and it is now narrow: the bass
job renders through the audio writer hook and the MIDI pitch path, so the difference is
between how those two originals reach Rust (`minimod_site_record` index 9 and 7) and how
the C constructor handed them over.

The attempt is stashed as `constructor-via-table`; the certified build is restored and
green.

## Where the port stood before the last round (historical)

At that point `minimod.c` was 812 lines of adapters and the remaining work was one
coordinated change: move the helpers' C state into the modules that own it, port the
helpers, port the two handler tables, make the installer a Rust `.init_array` entry and
delete `minimod.c`.  That change was made in small, device-verified steps and the file is
gone; the sections that follow record the attempts that preceded it.

## The cluster attempt, measured

Attempting the whole adapter cluster in one round, in the order the plan set out:

* `hpss_open` and `hpss_close` are **pure Rust already** - every state they touch
  (`g_menu`, the preview, the status line, the repaint) moved in earlier rounds, and the
  page query did too;
* `bass_page_open` needs only `g_bass_knob`, which is a three-float array;
* `hpss_activate` needs the eight functions above it, three of which are
  `sample_transform_start` in disguise;
* `spectral_start` stops the cluster: it hands `minimod_spectral_start` the **C**
  `g_spectral` record, and that record is written by `screen_paint` on every frame.

So the chain is: the menu table needs the spectral start, the spectral start needs the
paint's state, and the paint's state is written by the paint entry point the table
installs. The record is the last thing holding the loop closed, and moving it means
moving `screen_paint` at the same time - which is the coordinated change the plan named,
not something a round can do in pieces.

Reverted; certified build restored and green.
