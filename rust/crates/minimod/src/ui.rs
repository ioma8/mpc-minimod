//! The UI facade over dispatch, page restore and the repaint pump.

pub(crate) use crate::dispatch::apply_action;
pub use crate::dispatch::{State, microtonal, octave, reset_synth_octave, set_microtonal};
pub(crate) use crate::repaint::{minimod_repaint_screen, request as request_repaint};
pub use crate::view_restore::{
    CHOP_KEY, cancel_chop_restore, note_button, queue_chop_restore, restore_chop_now,
    restore_pending_chop,
};

use crate::{page, paint};

/// One repaint-pump tick: the sources that need frames while they run.
#[must_use]
pub fn pump_component() -> usize {
    let sources: &[crate::repaint::Source] =
        &[crate::jobflow::running, crate::spectral::live_active];
    crate::repaint::pump(sources)
}

/// Whether the Sample page is showing.
#[must_use]
pub fn screen_visible() -> bool {
    // SAFETY: the paint hook recorded this component on this UI thread.
    unsafe { page::visible(paint::screen()) }
}

/// Whether the page is in chop mode.
#[must_use]
pub fn screen_chop_mode() -> bool {
    // SAFETY: the paint hook recorded this component on this UI thread.
    unsafe { page::chop_mode(paint::screen()) }
}
