//! The dictation capture ring and its resampling.
//!
//! The SDK hands the device's S32 input blocks to [`input_interleaved`] on the
//! audio thread. The dictation worker freezes and copies the take, then
//! resamples to the speech model's 16 kHz.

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
    CAPTURE_ENABLED.store(false, Ordering::SeqCst);
}

/// Stop accepting blocks and wait for the writer in flight.
pub(crate) fn freeze() {
    cancel();
    while PCM_WRITERS.load(Ordering::SeqCst) != 0 {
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
    // Pair with freeze: it either waits for this writer or the writer sees
    // the closed gate before touching the recording.
    PCM_WRITERS.fetch_add(1, Ordering::SeqCst);
    if !CAPTURE_ENABLED.load(Ordering::SeqCst) {
        PCM_WRITERS.fetch_sub(1, Ordering::Release);
        return;
    }
    PCM_RATE.store(rate as usize, Ordering::Release);
    let count = samples.len() / channels;
    let start = PCM_FRAMES.fetch_add(count, Ordering::AcqRel);
    let writable = count.min(MAX_SOURCE_FRAMES.saturating_sub(start));
    for frame in 0..writable {
        let left = samples[frame * channels] >> 16;
        let right = samples[frame * channels + usize::from(channels > 1)] >> 16;
        PCM_AUDIO[start + frame].store(i32::midpoint(left, right) as i16, Ordering::Release);
    }
    PCM_WRITERS.fetch_sub(1, Ordering::Release);
}

/// Copy the frozen recording while the session lock keeps a new take out.
pub(crate) fn snapshot() -> Result<(Vec<f32>, usize), &'static str> {
    let source_rate = PCM_RATE.load(Ordering::Acquire).max(1);
    let count = frames().min(MAX_SOURCE_FRAMES);
    if count < source_rate / 2 {
        return Err("recording was too short");
    }
    let source = PCM_AUDIO[..count]
        .iter()
        .map(|sample| f32::from(sample.load(Ordering::Acquire)) / 32768.0)
        .collect();
    Ok((source, source_rate))
}

pub(crate) fn prepare_audio(source: &[f32], source_rate: usize) -> Result<Vec<f32>, &'static str> {
    let count = source.len();
    let output_len = (count * RATE as usize / source_rate).min(RATE as usize * 30);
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
    trim_and_level(&audio).ok_or("no speech detected")
}

fn trim_and_level(audio: &[f32]) -> Option<Vec<f32>> {
    const WINDOW: usize = 320; // 20 ms at 16 kHz.
    const MIN_RMS: f32 = 0.00025;
    const TARGET_RMS: f32 = 0.08;
    const PADDING: usize = RATE as usize / 5;

    if audio.is_empty() {
        return None;
    }
    let dc = audio.iter().sum::<f32>() / audio.len() as f32;
    let levels: Vec<f32> = audio
        .chunks(WINDOW)
        .map(|samples| {
            (samples
                .iter()
                .map(|sample| (sample - dc).powi(2))
                .sum::<f32>()
                / samples.len() as f32)
                .sqrt()
        })
        .collect();
    // Require three active windows and use the third loudest as the gain
    // reference, so a short click cannot drown out the rest of the take.
    let mut loudest = [0.0_f32; 3];
    for &level in &levels {
        if level > loudest[0] {
            loudest[0] = level;
            loudest.sort_by(f32::total_cmp);
        }
    }
    let reference = loudest[0];
    if reference < MIN_RMS {
        return None;
    }
    let threshold = (reference * 0.10).max(MIN_RMS);
    let first = levels.iter().position(|&level| level >= threshold)?;
    let last = levels.iter().rposition(|&level| level >= threshold)?;
    let start = (first * WINDOW).saturating_sub(PADDING);
    let end = ((last + 1) * WINDOW + PADDING).min(audio.len());
    let gain = (TARGET_RMS / reference).clamp(1.0, 128.0);
    Some(
        audio[start..end]
            .iter()
            .map(|sample| ((sample - dc) * gain).clamp(-1.0, 1.0))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::{RATE, prepare_audio};

    #[test]
    fn quiet_audio_is_trimmed_and_raised_to_a_usable_level() {
        let mut audio = vec![0.0; RATE as usize];
        for (index, sample) in audio[5600..8000].iter_mut().enumerate() {
            *sample = if index % 20 < 10 { 0.001 } else { -0.001 };
        }
        let output = prepare_audio(&audio, RATE as usize).expect("quiet speech reaches the worker");
        assert!(output.len() < audio.len());
        assert!(output.iter().any(|sample| sample.abs() > 0.07));
    }

    #[test]
    fn silence_dc_and_an_isolated_click_do_not_reach_the_worker() {
        let mut audio = vec![0.0; RATE as usize];
        assert_eq!(
            prepare_audio(&audio, RATE as usize),
            Err("no speech detected")
        );
        audio[8000] = 1.0;
        assert_eq!(
            prepare_audio(&audio, RATE as usize),
            Err("no speech detected")
        );
        audio.fill(0.0625);
        assert_eq!(
            prepare_audio(&audio, RATE as usize),
            Err("no speech detected")
        );
    }
}
