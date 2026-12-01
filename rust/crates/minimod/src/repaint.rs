//! The repaint pump: one frame per requested or active source.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::backend::looper;
use crate::page;

/// Set from any thread to ask the repaint pump for one frame.
static REPAINT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// A feature that needs frames while it is active.
pub(crate) type Source = fn() -> bool;

/// Repaint from a native UI callback while the last-painted component is live.
pub(crate) fn minimod_repaint_screen() {
    // SAFETY: every caller runs in the app's UI event or paint callback; the
    // currently painted Sample component stays live for the callback.
    unsafe { mpc_sample_sdk::draw::repaint_painted() };
}

/// Ask for one frame without calling into the app: safe from a worker thread.
pub(crate) fn request() {
    REPAINT_REQUESTED.store(true, Ordering::Release);
}

/// The component the pump should ask for, or zero when the view is idle.
///
/// The looper needs a steady 60 ms cadence for its pulse bar; a toast keeps the
/// pump active until its clearing frame; the caller's sources retry while a job
/// or Spectral step runs. Everything else is one requested frame.
#[must_use]
pub(crate) fn pump(sources: &[Source]) -> usize {
    if looper::looper_is_open() != 0 {
        return current_component();
    }
    if mpc_sample_sdk::draw::toast_repaint_due(crate::clock::now_ms()) {
        return current_component();
    }
    if sources.iter().any(|active| active()) {
        return current_component();
    }
    if REPAINT_REQUESTED.swap(false, Ordering::AcqRel) {
        current_component()
    } else {
        0
    }
}

/// The component the page last painted, or the Sample page before the first
/// paint.
fn current_component() -> usize {
    match mpc_sample_sdk::draw::painted() {
        0 => page::screen(),
        painted => painted,
    }
}
