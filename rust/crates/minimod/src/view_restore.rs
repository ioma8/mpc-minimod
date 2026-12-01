//! Restoring the page's chop mode after a job.

use crate::buttons;
use crate::page;
use crate::paint;
use mpc_sample_sdk::ButtonEvent;
use mpc_sample_sdk::state::Global;

/// The app's CHOP key.
pub use mpc_sample_sdk::event::button::CHOP as CHOP_KEY;

/// A changed chop view is restored on the completion, or by a fresh unshifted
/// button event when the switch had not happened yet.
pub(crate) static CHOP_RESTORE: Global<Option<(usize, bool)>> = Global::new(None);
/// The most recent button event, kept for restoring a page mode after a job.
///
/// The app's button context is a long-lived object; [`restore_chop_now`]
/// re-checks it is still live before replaying, and only on the page the event
/// came from.
static LAST_BUTTON: Global<([u8; 16], usize)> = Global::new(([0; 16], 0));

/// Arm a chop restore for an extraction that started in full mode.
pub fn queue_chop_restore(screen: usize, before: bool) {
    // SAFETY: the pending restoration belongs to the UI thread.
    unsafe {
        CHOP_RESTORE.with_mut(|pending| *pending = (!before).then_some((screen, before)));
    };
}

/// Discard a pending restoration when the user takes control of the page.
pub fn cancel_chop_restore() {
    // SAFETY: input callbacks and the restoration run on the UI thread.
    unsafe { CHOP_RESTORE.with_mut(|pending| *pending = None) };
}

/// Remember this button event for a later page-mode restore.
pub fn note_button(event: &ButtonEvent) {
    // SAFETY: the event and the page recorded by the paint hook are UI-thread
    // state, and this callback owns them.
    unsafe {
        LAST_BUTTON.with_mut(|last| *last = (event.bytes, paint::screen()));
    }
}

/// Restore the previous chop mode with this live, unshifted button event.
pub fn restore_pending_chop(event: &ButtonEvent) {
    // SAFETY: the pending restoration belongs to the UI thread.
    let pending = unsafe { CHOP_RESTORE.with_mut(Option::take) };
    let Some((screen, before)) = pending else {
        return;
    };
    if !may_restore_chop(event.shift, event.code, screen, paint::screen()) {
        return;
    }
    // SAFETY: the current callback and page supply live native objects.
    if unsafe { page::visible(screen) && page::chop_mode(screen) != before } {
        // SAFETY: these bytes belong to the current button callback.
        let _ = unsafe { mpc_sample_sdk::replay_button(&event.bytes, CHOP_KEY) };
    }
}

/// Put the chop mode back right after a finished job, without waiting for the
/// next button.
pub fn restore_chop_now() {
    // SAFETY: the pending restoration is UI-thread state, written only here and
    // in the arming call on the same thread.
    let pending = unsafe { CHOP_RESTORE.with(|pending| *pending) };
    let Some((screen, before)) = pending else {
        return;
    };
    // SAFETY: `screen` is the page the job ran on and this is its UI thread.
    if paint::screen() != screen || !unsafe { page::visible(screen) } {
        return;
    }
    // SAFETY: the page is live on this thread.
    if unsafe { page::chop_mode(screen) } == before {
        // The app has not switched (yet); keep the restore for the next input.
        return;
    }
    // SAFETY: the recorded event is UI-thread state.
    let (bytes, event_screen) = unsafe { LAST_BUTTON.with(|last| *last) };
    if event_screen != screen {
        return;
    }
    // SAFETY: the same UI-thread state, and this is the only consumer.
    let taken = unsafe { CHOP_RESTORE.with_mut(Option::take) };
    debug_assert!(taken.is_some());
    // SAFETY: the bytes came from this page and the SDK proves the event's
    // context is still a live app object before calling the dispatcher.
    let _ = unsafe { mpc_sample_sdk::replay_button_live(&bytes, CHOP_KEY) };
}

fn may_restore_chop(shift: bool, code: u32, original_screen: usize, screen: usize) -> bool {
    !shift && code != buttons::KEY_SHIFT && code != u32::from(CHOP_KEY) && screen == original_screen
}

#[cfg(test)]
mod tests {
    use super::{CHOP_RESTORE, cancel_chop_restore, may_restore_chop, queue_chop_restore};

    #[test]
    fn a_job_that_started_in_full_mode_is_restored_without_sampling_the_switch() {
        queue_chop_restore(123, false);
        // SAFETY: this test exclusively accesses the pending restoration.
        let armed = unsafe { CHOP_RESTORE.with(|pending| *pending) };
        assert_eq!(armed, Some((123, false)));
        queue_chop_restore(123, true);
        // SAFETY: this test exclusively accesses the pending restoration.
        let inside_chop = unsafe { CHOP_RESTORE.with(|pending| *pending) };
        assert_eq!(
            inside_chop, None,
            "a job started inside chop mode must not toggle it off"
        );
        queue_chop_restore(123, false);
        // SAFETY: this test exclusively accesses the pending restoration.
        let pending = unsafe { CHOP_RESTORE.with(|pending| *pending) };
        assert_eq!(pending, Some((123, false)));
        assert!(!may_restore_chop(true, 42, 123, 123));
        assert!(!may_restore_chop(
            false,
            crate::buttons::KEY_SHIFT,
            123,
            123
        ));
        assert!(!may_restore_chop(
            false,
            u32::from(super::CHOP_KEY),
            123,
            123
        ));
        assert!(!may_restore_chop(false, 42, 123, 456));
        assert!(may_restore_chop(false, 42, 123, 123));
        cancel_chop_restore();
        // SAFETY: this test exclusively accesses the pending restoration.
        let cleared = unsafe { CHOP_RESTORE.with(|pending| *pending) };
        assert_eq!(cleared, None);
    }
}
