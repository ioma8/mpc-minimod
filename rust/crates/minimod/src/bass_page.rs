//! The bass synth's selected character and three knobs.
//!
//! The menu shows the page, but the values belong to the synth: the render reads
//! them even when the menu is closed.

use core::sync::atomic::{AtomicBool, Ordering};
use mpc_sample_sdk::export_static;
use mpc_sample_sdk::state::Global;

use crate::backend::bass::Kind;

export_static!(#[doc = "The bass page's three knobs, read by the device tests."]
g_bass_knob: Global<[f32; 3]> = Global::new(Kind::Bass.defaults()));

export_static!(#[doc = "The selected synth character, read by the device tests."]
g_bass_kind: Global<i32> = Global::new(0));

/// The synth page owns the live surface pads while it is open.
static LIVE: AtomicBool = AtomicBool::new(false);

/// Whether the synth page currently owns surface pad events.
#[must_use]
pub(crate) fn live_open() -> bool {
    LIVE.load(Ordering::Acquire)
}

/// Publish whether the synth page is showing.
pub(crate) fn set_live(open: bool) {
    LIVE.store(open, Ordering::Release);
}

/// The selected synth character.
#[must_use]
pub(crate) fn kind() -> Kind {
    // SAFETY: `g_bass_kind` is owned by the app's UI thread.
    unsafe { g_bass_kind.with(|kind| Kind::from_index(*kind)) }
}

/// Select a synth character and reset its three knobs to that character's
/// defaults.
pub(crate) fn set_kind(kind: Kind) {
    // SAFETY: both values are owned by the app's UI thread; the borrows are
    // sequential, not nested.
    unsafe {
        g_bass_kind.with_mut(|slot| *slot = i32::try_from(kind.index()).unwrap_or(0));
        g_bass_knob.with_mut(|knobs| *knobs = kind.defaults());
    }
}

/// Move the synth selection by `delta` encoder steps.
#[must_use]
pub(crate) fn step_kind(delta: i32) -> Kind {
    let kind = kind().step(delta);
    set_kind(kind);
    kind
}

/// The bass control page's three knobs.
#[must_use]
pub(crate) fn knobs() -> [f32; 3] {
    // SAFETY: `g_bass_knob` is owned by the app's UI thread.
    unsafe { g_bass_knob.with(|knobs| *knobs) }
}

/// Store the bass control page's three knobs.
pub(crate) fn set_knobs(knobs: [f32; 3]) {
    // SAFETY: `g_bass_knob` is owned by the app's UI thread.
    unsafe { g_bass_knob.with_mut(|slot| *slot = knobs) };
}
