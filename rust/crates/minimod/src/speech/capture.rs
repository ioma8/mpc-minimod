//! The dictation capture ring and its resampling.
//!
//! The SDK hands the device's S32 input blocks to [`input_interleaved`] on the
//! audio thread.  A UI-thread session freezes the ring, then copies it with a
//! seqlock retry and resamples to the speech model's 16 kHz.

use std::sync::atomic::{AtomicBool, AtomicI16, AtomicUsize, Ordering};

/// The speech model's input rate.
pub(crate) const RATE: u32 = 16_000;
/// The device rate assumed before the first block reports its own.
pub(crate) const DEFAULT_SOURCE_RATE: usize = 44_100;
/// The longest recording the ring keeps (30 s at 48 kHz).
pub(crate) const MAX_SOURCE_FRAMES: usize = 48_000 * 30;

static PCM_FRAMES: AtomicUsize = AtomicUsize::new(0);
static PCM_RATE: AtomicUsize = AtomicUsize::new(DEFAULT_SOURCE_RATE);
static PCM_WRITERS: AtomicUsize = AtomicUsize::new(0);
/// Even while the capture is stable, odd while a writer is filling a block.
static PCM_SEQ: AtomicUsize = AtomicUsize::new(0);
static PCM_AUDIO: [AtomicI16; MAX_SOURCE_FRAMES] = [const { AtomicI16::new(0) }; MAX_SOURCE_FRAMES];
static CAPTURE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Start a new capture, discarding the previous one.
pub(crate) fn begin() {
    PCM_FRAMES.store(0, Ordering::Release);
    PCM_RATE.store(DEFAULT_SOURCE_RATE, Ordering::Release);
    CAPTURE_ENABLED.store(true, Ordering::Release);
}

/// Whether the audio thread should still append blocks.
pub(crate) fn enabled() -> bool {
    CAPTURE_ENABLED.load(Ordering::Acquire)
}

/// Stop accepting blocks without waiting for the writer.
pub(crate) fn cancel() {
    CAPTURE_ENABLED.store(false, Ordering::Release);
}

/// Stop accepting blocks and wait for the writer in flight.
pub(crate) fn freeze() {
    CAPTURE_ENABLED.store(false, Ordering::Release);
    while PCM_WRITERS.load(Ordering::Acquire) != 0 {
        std::thread::yield_now();
    }
}

/// Frames captured so far.
pub(crate) fn frames() -> usize {
    PCM_FRAMES.load(Ordering::Acquire)
}

/// Called by the SDK after the firmware's ALSA read succeeds.
pub(crate) fn input_interleaved(samples: &[i32], channels: usize, rate: u32) {
    if !enabled() || channels == 0 || rate == 0 {
        return;
    }
    PCM_WRITERS.fetch_add(1, Ordering::AcqRel);
    if !enabled() {
        PCM_WRITERS.fetch_sub(1, Ordering::Release);
        return;
    }
    // Odd while this block is written; the snapshot retries a copy that overlaps.
    PCM_SEQ.fetch_add(1, Ordering::AcqRel);
    PCM_RATE.store(rate as usize, Ordering::Release);
    let count = samples.len() / channels;
    let start = PCM_FRAMES.fetch_add(count, Ordering::AcqRel);
    let writable = count.min(MAX_SOURCE_FRAMES.saturating_sub(start));
    for frame in 0..writable {
        let left = samples[frame * channels] >> 16;
        let right = samples[frame * channels + usize::from(channels > 1)] >> 16;
        PCM_AUDIO[start + frame].store(i32::midpoint(left, right) as i16, Ordering::Release);
    }
    PCM_SEQ.fetch_add(1, Ordering::Release);
    PCM_WRITERS.fetch_sub(1, Ordering::Release);
}

/// Copy the frozen ring, resample it and trim the silence.
///
/// The caller must have called [`freeze`] and must not start a new capture
/// until this returns.
pub(crate) fn snapshot() -> Result<Vec<f32>, String> {
    let source_rate = PCM_RATE.load(Ordering::Acquire).max(1);
    let mut snapshot = None;
    for _ in 0..8 {
        let before = PCM_SEQ.load(Ordering::Acquire);
        if before & 1 != 0 {
            std::thread::yield_now();
            continue;
        }
        let count = PCM_FRAMES.load(Ordering::Acquire).min(MAX_SOURCE_FRAMES);
        if count < source_rate / 2 {
            return Err("recording was too short".to_owned());
        }
        let source: Vec<f32> = PCM_AUDIO[..count]
            .iter()
            .map(|sample| f32::from(sample.load(Ordering::Acquire)) / 32768.0)
            .collect();
        let stable = PCM_SEQ.load(Ordering::Acquire) == before;
        snapshot = Some((count, source));
        if stable {
            break;
        }
    }
    let Some((count, source)) = snapshot else {
        return Err("recording was busy".to_owned());
    };
    let output_len = count * RATE as usize / source_rate;
    let audio: Vec<f32> = (0..output_len)
        .map(|index| {
            let position = index as f32 * source_rate as f32 / RATE as f32;
            // `position` is a non-negative frame index into `source`.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let left = position as usize;
            let fraction = position - left as f32;
            let a = source[left.min(count - 1)];
            let b = source[(left + 1).min(count - 1)];
            a + (b - a) * fraction
        })
        .collect();
    trim_silence(&audio).ok_or_else(|| "no speech detected".to_owned())
}

fn trim_silence(audio: &[f32]) -> Option<Vec<f32>> {
    const WINDOW: usize = 320; // 20 ms at the speech model's 16 kHz input rate
    const RMS_FLOOR: f32 = 0.008;
    const PADDING: usize = RATE as usize / 5; // Keep 200 ms around the speech.

    let mut first = None;
    let mut last = 0;
    for (window, samples) in audio.chunks(WINDOW).enumerate() {
        let rms = (samples.iter().map(|sample| sample * sample).sum::<f32>()
            / samples.len() as f32)
            .sqrt();
        if rms >= RMS_FLOOR {
            first.get_or_insert(window * WINDOW);
            last = (window + 1) * WINDOW;
        }
    }
    let first = first?;
    let start = first.saturating_sub(PADDING);
    let end = last.saturating_add(PADDING).min(audio.len());
    Some(audio[start..end].to_vec())
}
