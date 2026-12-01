//! The root note of a pad's sample.
//!
//! MIDI replay and the synth both need the note a pad plays at its original
//! speed, which is a property of the sample, not of the trim feature.

use crate::pads;
use crate::paint;
use crate::sample;
use crate::selection;

/// The pad the lookup falls back to when the caller has none.
const FALLBACK_PAD: i32 = 0;

/// The note the selected pad's sample plays at its original speed, C3 when the
/// surface has not been seen or the chain is unreadable.
#[must_use]
pub(crate) fn pad_root(pad: i32) -> i32 {
    let pad = if (0..i32::try_from(crate::pad_layout::PADS).unwrap_or(0)).contains(&pad) {
        pad
    } else {
        FALLBACK_PAD
    };
    // only the UI thread writes the surface.
    let surface = crate::control::surface();
    if surface == 0 {
        // SAFETY: the recorded Sample page is live on the UI callback thread.
        return unsafe { selection::current(paint::screen()) }
            .map_or(sample::DEFAULT_ROOT, |selected| {
                sample::root_note(selected.sample())
            });
    }
    pads::sample_for_pad(surface, pad).map_or(sample::DEFAULT_ROOT, sample::root_note)
}
