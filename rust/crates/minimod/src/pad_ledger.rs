//! Bounded pad press ownership shared by the UI and live input paths.
//!
//! A press publishes its owner before the app receives it.  A release claims
//! the oldest matching press.  Fixed per-pad slots avoid allocation or waiting
//! in a live callback. At capacity, the input policy still routes the event
//! without tracking a new owner.

use core::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering};
use mpc_sample_sdk::{Flow, PadEvent};

pub(crate) const SURFACE_PADS: usize = 16;
const PAD_KEYS: usize = crate::pad_layout::PADS + SURFACE_PADS;
const PER_PAD: usize = 8;
#[cfg(test)]
pub(crate) const PAD_LEDGER_CAPACITY: usize = PER_PAD;
const FREE: u64 = 0;
const WRITING: u64 = 1;
const EARLY_RELEASE: u64 = 2;
const FORWARDED: u64 = 3;
const CONSUMED: u64 = 4;
const FORCING: u64 = 5;
const FORCING_RELEASED: u64 = 6;
/// A forwarded press whose native handler has not returned yet.
const ARMING: u64 = 7;
/// A forwarded press is reserving its slot.
const WRITING_FORWARDED: u64 = 8;
const STAGE_MASK: u64 = 0xff;

/// The sequence is included in every transition so a stale CAS cannot claim a
/// slot that has since been reused.
fn tagged(sequence: u64, stage: u64) -> u64 {
    (sequence << 8) | stage
}

fn restage(state: u64, phase: u64) -> u64 {
    (state & !STAGE_MASK) | phase
}

struct Slot {
    state: AtomicU64,
    input: AtomicUsize,
    source: AtomicI32,
    native_pad: AtomicI32,
}

impl Slot {
    const fn new() -> Self {
        Self {
            state: AtomicU64::new(FREE),
            input: AtomicUsize::new(0),
            source: AtomicI32::new(0),
            native_pad: AtomicI32::new(0),
        }
    }
}

/// Fixed-capacity ownership of pad press/release pairs.
pub(crate) struct PadLedger {
    slots: [[Slot; PER_PAD]; PAD_KEYS],
    /// Active releases take priority over newly arriving presses.
    releases: [AtomicUsize; PAD_KEYS],
    /// Invalidate a press whose publication overlaps a release or mode close.
    epochs: [AtomicU64; PAD_KEYS],
    next: AtomicU64,
}

/// Drop the priority gate when the release decision is complete.
struct ReleaseGuard<'a>(&'a AtomicUsize);

impl Drop for ReleaseGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A claimed native release. Complete the claim after sending the note-off.
pub(crate) struct ForcedRelease {
    pub pad: i32,
    pub input: usize,
    pub source: i32,
    key: usize,
    index: usize,
    state: u64,
}

impl PadLedger {
    #[allow(
        clippy::large_stack_arrays,
        reason = "The production ledger is static and never allocated in a callback"
    )]
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { [const { Slot::new() }; PER_PAD] }; PAD_KEYS],
            releases: [const { AtomicUsize::new(0) }; PAD_KEYS],
            epochs: [const { AtomicU64::new(0) }; PAD_KEYS],
            next: AtomicU64::new(0),
        }
    }

    /// Reserve a press. `None` cancels a press racing with a release.
    /// A zero token needs no completion (consumed or untracked).
    pub(crate) fn press(&self, key: usize, event: PadEvent, forwarded: bool) -> Option<u64> {
        let slots = self.slots.get(key)?;
        let releases = &self.releases[key];
        let epoch = &self.epochs[key];
        if releases.load(Ordering::SeqCst) != 0 {
            return None;
        }
        let before = epoch.load(Ordering::SeqCst);
        if releases.load(Ordering::SeqCst) != 0 {
            return None;
        }
        let Ok(sequence) = self
            .next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                (next < (u64::MAX >> 8)).then_some(next + 1)
            })
        else {
            return Some(0);
        };
        let writing = tagged(
            sequence,
            if forwarded {
                WRITING_FORWARDED
            } else {
                WRITING
            },
        );
        for (index, slot) in slots.iter().enumerate() {
            let state = slot.state.load(Ordering::Acquire);
            // A new physical down supersedes a completed owner on that key.
            // If its up was lost, it must not shadow the new press's release.
            let physical = key >= crate::pad_layout::PADS;
            if state != FREE && !(physical && matches!(state & STAGE_MASK, FORWARDED | CONSUMED)) {
                continue;
            }
            if slot
                .state
                .compare_exchange(state, writing, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                continue;
            }
            slot.input.store(event.input, Ordering::Relaxed);
            slot.source.store(event.source, Ordering::Relaxed);
            slot.native_pad.store(event.pad, Ordering::Relaxed);
            let ready = restage(writing, if forwarded { ARMING } else { CONSUMED });
            if slot
                .state
                .compare_exchange(writing, ready, Ordering::Release, Ordering::Acquire)
                .is_ok()
            {
                if releases.load(Ordering::SeqCst) != 0 || epoch.load(Ordering::SeqCst) != before {
                    // A release may have already changed ARMING to EARLY_RELEASE.
                    // Never clear a slot reused by another press.
                    let _ = slot.state.compare_exchange(
                        ready,
                        FREE,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    let _ = slot.state.compare_exchange(
                        restage(ready, EARLY_RELEASE),
                        FREE,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    return None;
                }
                return Some(if forwarded {
                    u64::try_from(index).ok()? + 1
                } else {
                    0
                });
            }
            // A release arrived while this press was being published: neither
            // edge can be forwarded without creating an unmatched note.
            slot.state.store(FREE, Ordering::Release);
            return None;
        }
        Some(0)
    }

    /// Finish a forwarded press. True requests an immediate synthetic release.
    pub(crate) fn finish_press(&self, pad: usize, token: u64, sent: bool) -> bool {
        let Some(index) = token
            .checked_sub(1)
            .and_then(|value| usize::try_from(value).ok())
        else {
            return false;
        };
        let Some(slot) = self.slots.get(pad).and_then(|slots| slots.get(index)) else {
            return false;
        };
        for _ in 0..2 {
            let state = slot.state.load(Ordering::Acquire);
            let phase = state & STAGE_MASK;
            if !matches!(phase, ARMING | EARLY_RELEASE) {
                return false;
            }
            let next = if phase == ARMING && sent {
                restage(state, FORWARDED)
            } else {
                FREE
            };
            if slot
                .state
                .compare_exchange(state, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return phase == EARLY_RELEASE && sent;
            }
        }
        false
    }

    /// Closing a mode must also release presses still entering the firmware.
    pub(crate) fn cancel_forwarding(&self) {
        for (pad, slots) in self.slots.iter().enumerate() {
            self.epochs[pad].fetch_add(1, Ordering::SeqCst);
            for slot in slots {
                let state = slot.state.load(Ordering::Acquire);
                if matches!(state & STAGE_MASK, ARMING | WRITING_FORWARDED) {
                    let _ = slot.state.compare_exchange(
                        state,
                        restage(state, EARLY_RELEASE),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
            }
        }
    }

    /// Claim the oldest matching press. With no owner, use the current input policy.
    pub(crate) fn release(&self, pad: usize, input: usize, source: i32) -> Option<Flow> {
        let slots = self.slots.get(pad)?;
        // Keep new presses out while releases claim existing owners. An epoch
        // catches a press that began before this gate and publishes later.
        self.releases[pad].fetch_add(1, Ordering::SeqCst);
        self.epochs[pad].fetch_add(1, Ordering::SeqCst);
        let _release = ReleaseGuard(&self.releases[pad]);
        // The firmware reports a physical pad's release with a different source
        // id than its press (measured: 0 then 1), so a release first pairs with
        // the same source and then, when none exists, with the same input on
        // this pad. Pairing by source alone left the app's note on forever,
        // which silences the pad after the stale voice is reused.
        for (match_input, match_source) in [(true, true), (true, false), (false, false)] {
            for _ in 0..(PER_PAD * 4) {
                let mut oldest: Option<(usize, u64, u64)> = None;
                for (index, slot) in slots.iter().enumerate() {
                    let state = slot.state.load(Ordering::Acquire);
                    let phase = state & STAGE_MASK;
                    if !matches!(phase, ARMING | FORWARDED | CONSUMED | FORCING)
                        || (match_input && slot.input.load(Ordering::Relaxed) != input)
                        || (match_source && slot.source.load(Ordering::Relaxed) != source)
                    {
                        continue;
                    }
                    let sequence = state >> 8;
                    if oldest.is_none_or(|(_, _, previous)| sequence < previous) {
                        oldest = Some((index, state, sequence));
                    }
                }
                let Some((index, state, _)) = oldest else {
                    break;
                };
                let phase = state & STAGE_MASK;
                let next = match phase {
                    ARMING => restage(state, EARLY_RELEASE),
                    FORCING => restage(state, FORCING_RELEASED),
                    _ => FREE,
                };
                if slots[index]
                    .state
                    .compare_exchange(state, next, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return Some(if phase == FORWARDED {
                        Flow::Forward
                    } else {
                        Flow::Consume
                    });
                }
            }
        }
        // A release can arrive while a press is publishing its metadata.
        // Consume that release along with the press it cancels.
        let mut cancelled = false;
        for slot in slots {
            let state = slot.state.load(Ordering::Acquire);
            if matches!(state & STAGE_MASK, WRITING | WRITING_FORWARDED) {
                cancelled |= slot
                    .state
                    .compare_exchange(
                        state,
                        restage(state, EARLY_RELEASE),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok();
            }
        }
        cancelled.then_some(Flow::Consume)
    }

    /// Claim one forwarded press for a synthetic release when closing a mode.
    pub(crate) fn take_forwarded(&self) -> Option<ForcedRelease> {
        for (key, slots) in self.slots.iter().enumerate() {
            for (index, slot) in slots.iter().enumerate() {
                let state = slot.state.load(Ordering::Acquire);
                if state & STAGE_MASK != FORWARDED {
                    continue;
                }
                let source = slot.source.load(Ordering::Relaxed);
                if slot
                    .state
                    .compare_exchange(
                        state,
                        restage(state, FORCING),
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    return Some(ForcedRelease {
                        pad: slot.native_pad.load(Ordering::Relaxed),
                        input: slot.input.load(Ordering::Relaxed),
                        source,
                        key,
                        index,
                        state: restage(state, FORCING),
                    });
                }
            }
        }
        None
    }

    /// Complete a synthetic note-off, retaining ownership of the physical up.
    pub(crate) fn finish_forced(&self, claim: &ForcedRelease) {
        let slot = &self.slots[claim.key][claim.index];
        if slot
            .state
            .compare_exchange(
                claim.state,
                restage(claim.state, CONSUMED),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            let _ = slot.state.compare_exchange(
                restage(claim.state, FORCING_RELEASED),
                FREE,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mpc_sample_sdk::PadAction;

    fn reserve(
        ledger: &PadLedger,
        pad: usize,
        input: usize,
        source: i32,
        forwarded: bool,
    ) -> Option<u64> {
        ledger.press(
            pad,
            PadEvent {
                action: PadAction::Press,
                input,
                source,
                pad: i32::try_from(pad).unwrap(),
                properties: 0,
                velocity: 1.0,
            },
            forwarded,
        )
    }

    fn press(ledger: &PadLedger, pad: usize, input: usize, source: i32, forwarded: bool) -> bool {
        let Some(token) = reserve(ledger, pad, input, source, forwarded) else {
            return false;
        };
        if token != 0 {
            assert!(!ledger.finish_press(pad, token, true));
        }
        !forwarded || token != 0
    }

    #[test]
    fn release_keeps_the_owner_across_mode_changes() {
        let ledger = PadLedger::new();
        assert!(press(&ledger, 3, 10, 1, true));
        assert!(press(&ledger, 3, 20, 1, false));
        assert_eq!(ledger.release(3, 20, 1), Some(Flow::Consume));
        assert_eq!(ledger.release(3, 10, 1), Some(Flow::Forward));
        assert_eq!(ledger.release(3, 10, 1), None);
    }

    #[test]
    fn a_release_with_a_changed_input_still_frees_the_pad_slot() {
        let ledger = PadLedger::new();
        for _ in 0..PER_PAD {
            assert!(press(&ledger, 2, 10, 5, true), "press slot available");
            assert_eq!(
                ledger.release(2, 11, 5),
                Some(Flow::Forward),
                "the release must pair even when its input id changed"
            );
        }
        assert!(
            press(&ledger, 2, 10, 5, true),
            "the ninth press must still fit into the freed slot"
        );
    }

    #[test]
    fn a_release_with_another_source_still_releases_the_press() {
        let ledger = PadLedger::new();
        assert!(press(&ledger, 4, 9, 0, true));
        // The firmware reports the note-off with source 1 after a source 0 press.
        assert_eq!(ledger.release(4, 9, 1), Some(Flow::Forward));
        assert_eq!(ledger.release(4, 9, 1), None);
    }

    #[test]
    fn an_exact_source_match_wins_over_the_input_fallback() {
        let ledger = PadLedger::new();
        assert!(press(&ledger, 4, 9, 0, true));
        assert!(press(&ledger, 4, 9, 5, true));
        assert_eq!(ledger.release(4, 9, 5), Some(Flow::Forward));
        assert_eq!(ledger.release(4, 9, 1), Some(Flow::Forward));
    }

    #[test]
    fn repeated_presses_release_in_arrival_order_after_slot_reuse() {
        let ledger = PadLedger::new();
        assert!(press(&ledger, 0, 1, 7, true));
        assert!(press(&ledger, 0, 1, 7, false));
        assert_eq!(ledger.release(0, 1, 7), Some(Flow::Forward));
        assert!(press(&ledger, 0, 1, 7, true));
        assert_eq!(ledger.release(0, 1, 7), Some(Flow::Consume));
        assert_eq!(ledger.release(0, 1, 7), Some(Flow::Forward));
    }

    #[test]
    fn a_stale_claim_cannot_take_a_reused_slot() {
        let ledger = PadLedger::new();
        assert!(press(&ledger, 2, 4, 5, true));
        let slot = &ledger.slots[2][0];
        let stale = slot.state.load(Ordering::Acquire);
        assert_eq!(ledger.release(2, 4, 5), Some(Flow::Forward));
        assert!(press(&ledger, 2, 4, 5, true));
        assert!(
            slot.state
                .compare_exchange(stale, FREE, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        );
        assert_eq!(ledger.release(2, 4, 5), Some(Flow::Forward));
    }

    #[test]
    fn exhausted_sequence_leaves_new_presses_untracked() {
        let ledger = PadLedger::new();
        ledger.next.store(u64::MAX >> 8, Ordering::Relaxed);
        assert_eq!(reserve(&ledger, 2, 4, 5, true), Some(0));
    }

    #[test]
    fn capacity_leaves_new_presses_untracked_without_losing_existing_releases() {
        let ledger = PadLedger::new();
        for input in 0..PER_PAD {
            assert!(press(&ledger, 2, input, 5, true));
        }
        assert_eq!(reserve(&ledger, 2, 99, 5, true), Some(0));
        for input in 0..PER_PAD {
            assert_eq!(ledger.release(2, input, 5), Some(Flow::Forward));
        }
        assert_eq!(ledger.release(2, 99, 5), None);
    }

    #[test]
    fn release_overlapping_synthetic_note_off_is_consumed() {
        let ledger = PadLedger::new();
        assert!(press(&ledger, 5, 77, -4, true));
        let claim = ledger.take_forwarded().expect("forwarded press");
        assert_eq!(claim.input, 77);
        assert_eq!(claim.source, -4);
        assert_eq!(ledger.release(5, 77, -4), Some(Flow::Consume));
        ledger.finish_forced(&claim);
        assert!(ledger.take_forwarded().is_none());
        assert!(press(&ledger, 5, 77, -4, true));
        assert_eq!(ledger.release(5, 77, -4), Some(Flow::Forward));
    }

    #[test]
    fn release_before_native_press_returns_gets_a_synthetic_release() {
        let ledger = PadLedger::new();
        let token = reserve(&ledger, 1, 2, 3, true).expect("press accepted");
        assert_eq!(ledger.release(1, 2, 3), Some(Flow::Consume));
        assert!(ledger.finish_press(1, token, true));
        assert_eq!(ledger.release(1, 2, 3), None);
    }

    #[test]
    fn closing_during_native_press_releases_after_forwarding() {
        let ledger = PadLedger::new();
        let token = reserve(&ledger, 1, 2, 3, true).expect("press accepted");
        ledger.cancel_forwarding();
        assert!(ledger.finish_press(1, token, true));
    }

    #[test]
    fn closing_cancels_a_forwarded_press_during_publication() {
        let ledger = PadLedger::new();
        let slot = &ledger.slots[1][0];
        slot.state
            .store(tagged(42, WRITING_FORWARDED), Ordering::Release);
        ledger.cancel_forwarding();
        assert_eq!(
            slot.state.load(Ordering::Acquire),
            tagged(42, EARLY_RELEASE)
        );
    }

    #[test]
    fn release_overlapping_publication_cancels_the_press() {
        let ledger = PadLedger::new();
        let slot = &ledger.slots[1][0];
        slot.state.store(tagged(42, WRITING), Ordering::Release);
        assert_eq!(ledger.release(1, 123, 42), Some(Flow::Consume));
        assert_eq!(
            slot.state.load(Ordering::Acquire),
            tagged(42, EARLY_RELEASE)
        );
    }
}
