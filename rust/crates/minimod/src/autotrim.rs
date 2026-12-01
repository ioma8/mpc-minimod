//! The `AutoTrim` soft key: trim the selected pad's recording to its audible
//! bounds, and clear the trim on the fourth press.
//!
//! The bounds come from [`crate::trim`], the file from the page's own path
//! helpers, and the result is applied through the app's control surface so the
//! page redraws its waveform exactly as if the user had moved the markers.

#[cfg(feature = "fw-1-3")]
use crate::pads;
use crate::paint;
use crate::paths;
use crate::sample;
use crate::selection;
use crate::trim;
use crate::wav;
use mpc_sample_sdk::platform::trim as sdk_trim;

/// Everything the trim reads from the caller.
#[derive(Clone, Copy)]
pub struct Context {
    /// The page's surface (1.3 only; 1.4 resolves it from the selection).
    #[cfg(feature = "fw-1-3")]
    pub surface: usize,
    /// The app's control context (1.3 only).
    #[cfg(feature = "fw-1-3")]
    pub control: usize,
    /// Which press of the cycle this is, 0..=3.
    pub step: i32,
    /// The pad the user pressed last, or -1; only a fallback when the page has
    /// no selected sample.
    pub last_pad: i32,
}

/// The thresholds the three first presses use.
const RATIOS: [f64; 3] = [0.03, 0.06, 0.09];

/// The labels the toast shows.
const LABELS: [&str; 4] = [
    "Trim 3% of peak",
    "Trim 6% of peak",
    "Trim 9% of peak",
    "Trim cleared",
];

/// Resolve the pad the page currently shows, not the last physical press.
///
/// The page binding holds the selected instrument state at `+0x60`. That is
/// the same object as one entry in the surface's pad table, so matching it
/// returns the selected pad even when the last pad press was another pad or
/// happened before a project/screen change. The selected sample is the fallback
/// when the page state is temporary.
#[cfg(feature = "fw-1-3")]
fn selected_sample(surface: usize, last_pad: i32) -> Option<(i32, usize)> {
    let screen = paint::screen();
    // SAFETY: `screen` is the component the paint hook recorded on this UI
    // thread; `current` validates its Sample-page vtable.
    if let Some(current) = unsafe { selection::current(screen) } {
        if let Some(pad) = pads::pad_for_state(surface, current.state()) {
            return Some((pad, current.sample()));
        }
        // The control hook may not have seen a knob event yet. The selected
        // page state also belongs to its program's pad table, so resolve it
        // there instead of making AutoTrim depend on a cached surface.
        if let Some(program) = selection::program(current.state()) {
            for pad in 0..crate::pad_layout::COUNT {
                if pads::pad_slot(program, pad) == Some(current.state()) {
                    return Some((pad, current.sample()));
                }
            }
        }
        if let Some(pad) = pads::pad_for_sample(surface, current.sample()) {
            return Some((pad, current.sample()));
        }
        // A selected sample that is not addressable as a pad has no safe trim
        // target; never fall back to a stale physical press.
        return None;
    }
    if (0..crate::pad_layout::COUNT).contains(&last_pad) {
        pads::sample_for_pad(surface, last_pad).map(|sample| (last_pad, sample))
    } else {
        None
    }
}

/// Run one press of the trim cycle.
///
/// The target is the page's selected pad. A physical pad press is only the
/// fallback when the page has no selected sample at all. Returns whether the
/// trim command was submitted.
#[must_use]
pub fn run(context: Context) -> bool {
    let screen = paint::screen();
    // SAFETY: the paint hook records the live Sample page on this UI thread.
    let current = unsafe { selection::current(screen) };
    #[cfg(feature = "fw-1-3")]
    let (pad, sample, surface, control) = {
        let Some((pad, sample)) = selected_sample(context.surface, context.last_pad) else {
            return failure("AutoTrim: select a pad");
        };
        (pad, sample, context.surface, context.control)
    };
    #[cfg(feature = "fw-1-4")]
    let sample = {
        let Some(current) = current else {
            return failure("AutoTrim: select a pad");
        };
        current.sample()
    };
    let frames = sample::frames(sample);
    if frames == 0 {
        return failure("AutoTrim: sample is empty");
    }
    let Some((_, channels, rate)) = sample::geometry(sample) else {
        return failure("AutoTrim: cannot read sample");
    };
    let ratio = RATIOS[usize::try_from(context.step).unwrap_or(0).min(2)];
    let (first, last) = if context.step >= 3 {
        (0, frames.saturating_sub(1))
    } else if let Some(found) = bounds(sample, frames, channels, rate, ratio) {
        found
    } else {
        return failure("AutoTrim: no readable audio");
    };
    // The toast has to be armed first: the trim's own repaint is what paints the
    // page, so a toast set afterwards waits for an unrelated frame.
    paint::show_toast(LABELS[usize::try_from(context.step).unwrap_or(3).min(3)]);
    if let Some(current) = current
        && current.sample() != sample
    {
        return failure("AutoTrim: select a pad");
    }
    // The 1.3 page model needs no control surface, but the surface path also
    // redraws the waveform the way the user's marker move does. Keep that path
    // when the surface is known; otherwise the SDK's trim owner handles both.
    #[cfg(feature = "fw-1-3")]
    if surface != 0 {
        // SAFETY: the objects came from the app's control hook or the validated
        // current page; these are the selected pad's trim values.
        unsafe {
            crate::control::set_trim(control, surface, pad, first, last.saturating_add(1));
        }
        crate::ui::minimod_repaint_screen();
        return true;
    }
    let Some(current) = current else {
        return failure("AutoTrim: select a pad");
    };
    // SAFETY: this is the current selection on its UI thread; the SDK resolves
    // the native surface or the page model for this profile.
    if unsafe { sdk_trim::apply(&current, first, last) } {
        crate::ui::minimod_repaint_screen();
        true
    } else {
        failure("AutoTrim: control unavailable")
    }
}

fn failure(message: &str) -> bool {
    paint::show_toast(message);
    crate::ui::minimod_repaint_screen();
    false
}

/// The first and last audible frames at `ratio` of the peak.
///
/// The loaded audio comes first, so a recording that was never saved still
/// trims; a streamed sample falls back to the WAV, which must match the sample's
/// frames, channels and rate.
fn bounds(sample: usize, frames: u32, channels: u16, rate: u32, ratio: f64) -> Option<(u32, u32)> {
    if let Some(memory) = sample::memory(sample)
        && memory.frames == frames
        && let Some(samples) = memory.read()
    {
        let edges = trim::memory_edges(&samples, usize::from(memory.channels), ratio)?;
        return Some((edges.first, edges.last));
    }
    let path = paths::for_sample(sample, frames, channels, rate)?;
    let info = wav::Info::read(&path).filter(|info| info.matches(frames, channels, rate))?;
    let layout = trim::Layout {
        data_offset: info.data_offset,
        channels: info.channels,
        width: info.width,
        encoding: info.encoding,
    };
    let edges = trim::edges(&path, layout, frames, ratio)?;
    Some((edges.first, edges.last))
}

#[cfg(test)]
mod tests {
    use super::{LABELS, RATIOS};

    #[test]
    fn the_cycle_has_a_label_for_every_press() {
        assert_eq!(LABELS.len(), RATIOS.len() + 1);
        assert!(LABELS.iter().all(|label| label.starts_with("Trim")));
    }
}
