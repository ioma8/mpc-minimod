//! Device-control policy: own event history, decide who receives each event,
//! and return feature actions for [`crate::module::Minimod`] to dispatch.
//!
//! The SDK still decodes and forwards native events. Feature screens keep their
//! own state; this module reads their current modes to make one consistent
//! ownership decision across buttons, pads, surface events, encoder turns and CC.

use crate::buttons::{
    self, Action as ButtonAction, Context as ButtonContext, Held, Modals, OctaveKeys,
    Screens as ButtonScreens,
};
use crate::pad_ledger::{ForcedRelease, PadLedger, SURFACE_PADS};
use crate::routing::{self, Context as CcContext, Jobs, Route, Screens as CcScreens};
use core::sync::atomic::{AtomicI32, Ordering};
use mpc_sample_sdk::{ButtonEvent, CcEvent, EncoderEvent, Flow, PadAction, PadEvent, SurfaceEvent};

/// Pad history is independent of the UI module lock.
static PADS_HELD: PadHistory = PadHistory::new();

struct PadHistory {
    ledger: PadLedger,
    last_pad: AtomicI32,
    last_key: AtomicI32,
}

impl PadHistory {
    const fn new() -> Self {
        Self {
            ledger: PadLedger::new(),
            last_pad: AtomicI32::new(-1),
            last_key: AtomicI32::new(-1),
        }
    }
}

/// The UI-owned button and encoder history.
#[derive(Clone, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Independent physical key holds; a state machine would invent states the input does not have"
)]
pub(crate) struct State {
    data_target: usize,
    plus_held: bool,
    minus_held: bool,
    stop_down: bool,
    #[cfg(feature = "fw-1-4")]
    levels_held: bool,
    button_owners: [u8; 256],
}

impl State {
    #[must_use]
    pub(crate) const fn new() -> Self {
        Self {
            data_target: 0,
            plus_held: false,
            minus_held: false,
            stop_down: false,
            #[cfg(feature = "fw-1-4")]
            levels_held: false,
            button_owners: [0; 256],
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// Last physical pad whose press was forwarded to the app.
#[must_use]
pub(crate) fn last_pad() -> i32 {
    PADS_HELD.last_pad.load(Ordering::Acquire)
}

/// Cancel in-flight forwards before closing the looper.
pub(crate) fn cancel_forwarding() {
    PADS_HELD.ledger.cancel_forwarding();
}

/// Claim an app-owned pad for a synthetic note-off.
pub(crate) fn take_forwarded_release() -> Option<ForcedRelease> {
    PADS_HELD.ledger.take_forwarded()
}

/// Complete a synthetic note-off claim.
pub(crate) fn finish_forced_release(claim: &ForcedRelease) {
    PADS_HELD.ledger.finish_forced(claim);
}

/// Complete a pad press after the native handler has returned.
pub(crate) fn finish_pad_press(event: PadEvent, token: u64, sent: bool) -> bool {
    pad_key(event, mpc_sample_sdk::event::current_surface_event())
        .is_some_and(|key| PADS_HELD.ledger.finish_press(key, token, sent))
}

/// The feature modes the input policy observes for one event.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools)] // Snapshot of independent feature modes for one event.
struct Modes {
    looper: bool,
    spectral: bool,
    menu: bool,
    bass_edit: bool,
    busy: bool,
    page_visible: bool,
    chop_mode: bool,
    shift: bool,
    erase: bool,
    levels: bool,
}

/// A button decision and the feature action, if the event triggers one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ButtonDecision {
    pub(crate) flow: Flow,
    pub(crate) action: Option<ButtonAction>,
    /// The current firmware 16 Levels state, to synchronize MINIMOD's MIDI mode.
    pub(crate) levels: bool,
}

/// A pad decision; `looper_pad` is an action for the live looper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PadDecision {
    pub(crate) flow: Flow,
    pub(crate) looper_pad: Option<i32>,
    pub(crate) shift: bool,
    pub(crate) erase: bool,
    /// SDK completion token for a forwarded press.
    pub(crate) token: u64,
}

/// A bass preview note triggered by the surface pad stream.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PreviewNote {
    pub(crate) pad: u32,
    pub(crate) velocity: f32,
}

/// A surface event decision; surface pad notes have their own policy from pads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SurfaceDecision {
    pub(crate) flow: Flow,
    pub(crate) preview: Option<PreviewNote>,
}

/// A menu action produced by an encoder turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EncoderAction {
    MenuStep(i32),
    SynthKindStep(i32),
}

/// An encoder flow decision and optional action for the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EncoderDecision {
    pub(crate) flow: Flow,
    pub(crate) action: Option<EncoderAction>,
}

/// An effect of a CC event after the ownership decision.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CcAction {
    Master(u32),
    BassKnob(usize, f32),
}

/// A CC flow decision and optional feature action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CcDecision {
    pub(crate) flow: Flow,
    pub(crate) action: Option<CcAction>,
}

/// Which pads the app can address.
const PADS: usize = crate::pad_layout::PADS;
const LOOPER_PADS: usize = crate::backend::looper::PADS;
const PREVIEW_PADS: usize = crate::backend::bass::PADS;

fn pad_index(pad: i32) -> Option<usize> {
    usize::try_from(pad).ok().filter(|index| *index < PADS)
}

/// Decide a button event and update only input-owned history.
#[must_use]
pub(crate) fn button(state: &mut State, event: ButtonEvent) -> ButtonDecision {
    if event.surface != 0 {
        state.data_target = mpc_sample_sdk::event::data_target(event.surface);
    }
    let modes = modes();
    #[cfg(feature = "fw-1-4")]
    if event.code == buttons::KEY_LEVELS {
        state.levels_held = event.pressed;
    }
    #[cfg(feature = "fw-1-4")]
    let pitch_keys_active = matches!(event.code, buttons::KEY_PLUS | buttons::KEY_MINUS)
        && !state.levels_held
        && crate::native_scale::tune_active();
    #[cfg(feature = "fw-1-3")]
    let pitch_keys_active = modes.levels;
    button_with_modes(state, event, modes, pitch_keys_active)
}

fn button_with_modes(
    state: &mut State,
    event: ButtonEvent,
    modes: Modes,
    pitch_keys_active: bool,
) -> ButtonDecision {
    let action = decide_button(state, event, modes, pitch_keys_active);
    let should_run = if action == ButtonAction::Autotrim {
        let first_press = event.pressed && !state.stop_down;
        if event.code == buttons::KEY_STOP {
            state.stop_down = event.pressed;
        }
        first_press
    } else {
        if event.code == buttons::KEY_STOP {
            state.stop_down = event.pressed;
        }
        true
    };
    track_owned_octave_key(state, event, action);
    let mut flow = if modes.looper {
        Flow::Consume
    } else {
        button_flow(action)
    };
    if let Some(owner) = usize::try_from(event.code)
        .ok()
        .and_then(|code| state.button_owners.get_mut(code))
    {
        if event.pressed {
            *owner = if flow == Flow::Forward { 1 } else { 2 };
        } else {
            match core::mem::take(owner) {
                1 => flow = Flow::Forward,
                2 => flow = Flow::Consume,
                _ => {}
            }
        }
    }
    ButtonDecision {
        flow,
        action: should_run.then_some(action),
        levels: modes.levels,
    }
}

fn decide_button(state: &State, event: ButtonEvent, modes: Modes, levels: bool) -> ButtonAction {
    let context = ButtonContext {
        code: event.code,
        down: event.value,
        held: Held { shift: event.shift },
        octave: OctaveKeys {
            plus: state.plus_held,
            minus: state.minus_held,
        },
        screens: ButtonScreens {
            modals: Modals {
                menu: modes.menu,
                spectral: modes.spectral,
            },
            looper: modes.looper,
            levels,
            bass_edit: modes.bass_edit,
        },
        page_visible: modes.page_visible,
        chop_mode: modes.chop_mode
            && matches!(
                event.code,
                buttons::KEY_B3 | buttons::KEY_STOP | buttons::KEY_LEVELS
            ),
    };
    buttons::dispatch(context)
}

fn track_owned_octave_key(state: &mut State, event: ButtonEvent, action: ButtonAction) {
    let owns_press = matches!(
        action,
        ButtonAction::BumpOctave(_)
            | ButtonAction::ResetPitch
            | ButtonAction::BumpSynthOctave(_)
            | ButtonAction::ResetSynthPitch
    );
    if event.code == buttons::KEY_PLUS {
        if owns_press || !event.pressed {
            state.plus_held = event.pressed && owns_press;
        }
    } else if event.code == buttons::KEY_MINUS && (owns_press || !event.pressed) {
        state.minus_held = event.pressed && owns_press;
    }
}

const fn button_flow(action: ButtonAction) -> Flow {
    match action {
        ButtonAction::Forward | ButtonAction::Shift(_) | ButtonAction::ToggleLevels => {
            Flow::Forward
        }
        _ => Flow::Consume,
    }
}

/// Decide a pad edge on the independent live input path.
#[must_use]
pub(crate) fn pad(event: PadEvent) -> PadDecision {
    let bass_page = crate::bass_page::live_open();
    let live = Modes {
        looper: crate::backend::looper::looper_is_open() != 0,
        spectral: crate::spectral::live_active(),
        menu: bass_page,
        bass_edit: bass_page,
        shift: mpc_sample_sdk::shift(),
        erase: mpc_sample_sdk::erase(),
        ..Modes::default()
    };
    route_pad(
        &PADS_HELD,
        event,
        mpc_sample_sdk::event::current_surface_event(),
        live,
    )
}

// Use the same physical identity for both edges. In Chop mode the native
// press can name a chop and the release can name the underlying sample.
fn pad_key(event: PadEvent, surface: Option<SurfaceEvent>) -> Option<usize> {
    if let Some(surface) = surface
        && let Ok(code) = usize::try_from(surface.code)
        && code < SURFACE_PADS
        && match event.action {
            PadAction::Press => surface.is_pad_press(),
            PadAction::Release => {
                surface.kind == 0x80 || (surface.kind == 0x90 && surface.velocity == 0)
            }
        }
    {
        return Some(PADS + code);
    }
    pad_index(event.pad)
}

fn route_pad(
    history: &PadHistory,
    event: PadEvent,
    surface: Option<SurfaceEvent>,
    modes: Modes,
) -> PadDecision {
    let key = pad_key(event, surface).or_else(|| {
        if event.action == PadAction::Release {
            usize::try_from(history.last_key.load(Ordering::Acquire)).ok()
        } else {
            None
        }
    });
    let policy_pad = key.map_or(event.pad, |key| i32::try_from(key % PADS).unwrap_or(-1));
    let modal = (modes.looper && policy_pad >= 0)
        || modes.spectral
        || (modes.menu
            && modes.bass_edit
            && usize::try_from(policy_pad).is_ok_and(|pad| pad < PREVIEW_PADS));
    let mut flow = if modal { Flow::Consume } else { Flow::Forward };
    let mut token = 0;
    let mut looper_pad = looper_pad(modes, event);
    match event.action {
        PadAction::Press => {
            if let Some(key) = key {
                if let Some(reserved) = history.ledger.press(key, event, !modal) {
                    token = reserved;
                } else {
                    flow = Flow::Consume;
                    looper_pad = None;
                }
            }
            if flow == Flow::Forward {
                history.last_pad.store(event.pad, Ordering::Release);
                history.last_key.store(
                    key.and_then(|key| i32::try_from(key).ok()).unwrap_or(-1),
                    Ordering::Release,
                );
            }
        }
        PadAction::Release => {
            if let Some(key) = key
                && let Some(owner) = history.ledger.release(key, event.input, event.source)
            {
                flow = owner;
            }
        }
    }
    PadDecision {
        flow,
        looper_pad,
        shift: modes.shift,
        erase: modes.erase,
        token,
    }
}

fn looper_pad(modes: Modes, event: PadEvent) -> Option<i32> {
    (modes.looper
        && event.action == PadAction::Press
        && usize::try_from(event.pad).is_ok_and(|pad| pad < LOOPER_PADS))
    .then_some(event.pad)
}

/// Decide a surface event independently from the app's pad press/release path.
#[must_use]
pub(crate) fn surface(event: SurfaceEvent) -> SurfaceDecision {
    let bass_page = crate::bass_page::live_open();
    surface_with_modes(
        event,
        Modes {
            menu: bass_page,
            bass_edit: bass_page,
            ..Modes::default()
        },
    )
}

fn surface_with_modes(event: SurfaceEvent, modes: Modes) -> SurfaceDecision {
    if !modes.menu
        || !modes.bass_edit
        || !usize::try_from(event.code).is_ok_and(|pad| pad < PREVIEW_PADS)
        || !event.is_pad_event()
    {
        return SurfaceDecision {
            flow: Flow::Forward,
            preview: None,
        };
    }
    SurfaceDecision {
        flow: Flow::Consume,
        preview: event.is_pad_press().then_some(PreviewNote {
            pad: u32::try_from(event.code).unwrap_or(0),
            velocity: f32::from(event.velocity) / 127.0,
        }),
    }
}

/// Decide whether a DATA turn belongs to the menu.
#[must_use]
pub(crate) fn encoder(state: &mut State, event: EncoderEvent) -> EncoderDecision {
    encoder_with_modes(state, event, modes())
}

fn encoder_with_modes(state: &mut State, event: EncoderEvent, modes: Modes) -> EncoderDecision {
    if event.surface != state.data_target || (!modes.menu && !modes.spectral) {
        return EncoderDecision {
            flow: Flow::Forward,
            action: None,
        };
    }
    let action = if modes.menu && !modes.busy && event.delta != 0 {
        let direction = if event.delta > 0 { 1 } else { -1 };
        Some(if modes.bass_edit {
            EncoderAction::SynthKindStep(direction)
        } else {
            EncoderAction::MenuStep(direction)
        })
    } else {
        None
    };
    EncoderDecision {
        flow: Flow::Consume,
        action,
    }
}

/// Decide what a CC should do while the menu or Live Looper owns input.
#[must_use]
pub(crate) fn cc(event: CcEvent) -> CcDecision {
    decide_cc(event, modes())
}

fn decide_cc(event: CcEvent, modes: Modes) -> CcDecision {
    let route = routing::route(CcContext {
        control: u16::try_from(event.control).unwrap_or(0xffff),
        value: event.value,
        range: event.range,
        screens: CcScreens {
            looper: modes.looper,
            menu: modes.menu,
            bass_edit: modes.bass_edit,
        },
        jobs: Jobs {
            busy: modes.busy,
            spectral: modes.spectral,
        },
    });
    let (flow, action) = match route {
        Route::Master => (
            if modes.menu || modes.spectral {
                Flow::Consume
            } else {
                Flow::Forward
            },
            Some(CcAction::Master(event.value)),
        ),
        Route::Bass(index, amount) => (
            Flow::Consume,
            Some(CcAction::BassKnob(index.min(2), amount)),
        ),
        Route::Consume => (Flow::Consume, None),
        Route::Pass => (Flow::Forward, None),
    };
    CcDecision { flow, action }
}

fn modes() -> Modes {
    let menu = crate::menu::state();
    let screen = crate::paint::screen();
    // SAFETY: `screen` is the component last recorded by the paint hook on
    // this UI callback thread.
    let page_visible = unsafe { crate::page::visible(screen) };
    // SAFETY: the visible Sample screen is the same live component.
    let chop_mode = page_visible && unsafe { crate::page::chop_mode(screen) };
    Modes {
        looper: crate::backend::looper::looper_is_open() != 0,
        spectral: crate::spectral::is_active(),
        menu: menu.open != 0,
        bass_edit: menu.bass_edit != 0,
        busy: menu.busy != 0,
        page_visible,
        chop_mode,
        shift: mpc_sample_sdk::shift(),
        erase: mpc_sample_sdk::erase(),
        levels: crate::midi::levels_active() != 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ButtonAction, CcAction, EncoderAction, Modes, State, button_flow, button_with_modes,
        decide_button, decide_cc, encoder_with_modes, route_pad, surface_with_modes,
    };
    use crate::buttons::{self, PRESSED};
    use mpc_sample_sdk::{
        ButtonEvent, CcEvent, EncoderEvent, Flow, PadAction, PadEvent, SurfaceEvent,
    };

    fn event_button(code: u32, value: u32, shift: bool) -> ButtonEvent {
        ButtonEvent {
            event: 0,
            bytes: [0; 16],
            code,
            value,
            pressed: value == PRESSED,
            shift,
            erase: false,
            surface: 1,
        }
    }

    fn modes() -> Modes {
        Modes {
            page_visible: true,
            ..Modes::default()
        }
    }

    fn pad(action: PadAction, source: i32) -> PadEvent {
        PadEvent {
            action,
            input: 1,
            source,
            pad: 0,
            properties: 0,
            velocity: if action == PadAction::Press { 0.8 } else { 0.0 },
        }
    }

    #[test]
    fn consumed_button_releases_stay_consumed_after_context_changes() {
        let mut state = State::new();
        let menu = Modes {
            menu: true,
            ..modes()
        };
        let data_down = event_button(buttons::KEY_DATA, PRESSED, false);
        assert_eq!(
            button_with_modes(&mut state, data_down, menu, false).flow,
            Flow::Consume
        );
        let data_up = event_button(buttons::KEY_DATA, 0, false);
        assert_eq!(
            button_with_modes(&mut state, data_up, modes(), false).flow,
            Flow::Consume
        );

        let mut state = State::new();
        let stop_down = event_button(buttons::KEY_STOP, PRESSED, true);
        let trim = modes();
        assert_eq!(
            button_with_modes(&mut state, stop_down, trim, false).flow,
            Flow::Consume
        );
        let stop_up = event_button(buttons::KEY_STOP, 0, false);
        assert_eq!(
            button_with_modes(&mut state, stop_up, modes(), false).flow,
            Flow::Consume
        );

        let mut state = State::new();
        let native_down = event_button(buttons::KEY_DATA, PRESSED, false);
        assert_eq!(
            button_with_modes(&mut state, native_down, modes(), false).flow,
            Flow::Forward
        );
        let native_up = event_button(buttons::KEY_DATA, 0, false);
        assert_eq!(
            button_with_modes(&mut state, native_up, menu, false).flow,
            Flow::Forward
        );
    }

    #[test]
    fn a_forwarded_pad_keeps_its_release_across_modal_changes_and_sources() {
        let history = super::PadHistory::new();
        let press = route_pad(&history, pad(PadAction::Press, 1), None, modes());
        assert_eq!(press.flow, Flow::Forward);
        assert!(!history.ledger.finish_press(0, press.token, true));
        let modal = Modes {
            looper: true,
            ..modes()
        };
        assert_eq!(
            route_pad(&history, pad(PadAction::Press, 2), None, modal).flow,
            Flow::Consume
        );
        assert_eq!(
            route_pad(&history, pad(PadAction::Release, 2), None, modes()).flow,
            Flow::Consume
        );
        assert_eq!(
            route_pad(&history, pad(PadAction::Release, 1), None, modal).flow,
            Flow::Forward
        );
    }

    #[test]
    fn a_full_ledger_does_not_silence_a_pad() {
        let history = super::PadHistory::new();
        for _ in 0..crate::pad_ledger::PAD_LEDGER_CAPACITY {
            let decision = route_pad(&history, pad(PadAction::Press, 5), None, modes());
            assert_eq!(decision.flow, Flow::Forward);
            assert!(!history.ledger.finish_press(0, decision.token, true));
        }
        for _ in 0..crate::pad_ledger::PAD_LEDGER_CAPACITY {
            let press = route_pad(&history, pad(PadAction::Press, 5), None, modes());
            assert_eq!(press.flow, Flow::Forward, "a full ledger must still play");
            assert_eq!(press.token, 0);
        }
        for _ in 0..(2 * crate::pad_ledger::PAD_LEDGER_CAPACITY) {
            assert_eq!(
                route_pad(&history, pad(PadAction::Release, 5), None, modes()).flow,
                Flow::Forward,
                "every native release must reach the app, even without a ledger slot"
            );
        }
        let modal = Modes {
            looper: true,
            ..modes()
        };
        assert_eq!(
            route_pad(&history, pad(PadAction::Release, 5), None, modal).flow,
            Flow::Consume,
            "an unowned release still obeys the active modal"
        );
        let next = route_pad(&history, pad(PadAction::Press, 5), None, modes());
        assert_ne!(next.token, 0, "the ledger must recover after releases");
    }

    #[test]
    fn releases_with_an_unset_pad_use_the_last_forwarded_pad() {
        let history = super::PadHistory::new();
        for _ in 0..crate::pad_ledger::PAD_LEDGER_CAPACITY {
            let mut press = pad(PadAction::Press, 5);
            press.pad = 2;
            let decision = route_pad(&history, press, None, modes());
            assert_eq!(decision.flow, Flow::Forward);
            assert!(!history.ledger.finish_press(2, decision.token, true));
            let mut release = pad(PadAction::Release, 5);
            release.pad = -1;
            assert_eq!(
                route_pad(
                    &history,
                    release,
                    None,
                    Modes {
                        looper: true,
                        ..modes()
                    }
                )
                .flow,
                Flow::Forward,
                "an unset release pad must still free its press"
            );
        }
    }

    #[test]
    fn repeated_taps_with_a_changed_release_input_do_not_fill_the_ledger() {
        let history = super::PadHistory::new();
        for _ in 0..crate::pad_ledger::PAD_LEDGER_CAPACITY {
            let mut press = pad(PadAction::Press, 5);
            press.input = 10;
            let decision = route_pad(&history, press, None, modes());
            assert_eq!(decision.flow, Flow::Forward);
            assert!(!history.ledger.finish_press(0, decision.token, true));

            let mut release = pad(PadAction::Release, 5);
            release.input = 11;
            assert_eq!(
                route_pad(&history, release, None, modes()).flow,
                Flow::Forward,
                "a release whose input id changed must still free its press"
            );
        }
        let mut press = pad(PadAction::Press, 5);
        press.input = 10;
        let next = route_pad(&history, press, None, modes());
        assert_ne!(next.token, 0, "the ninth tap must still reserve a slot");
    }

    #[test]
    fn chop_edges_keep_their_owner_when_native_pad_ids_disagree() {
        let history = super::PadHistory::new();
        let mut press = pad(PadAction::Press, 0);
        press.pad = 18;
        let release = pad(PadAction::Release, 1);
        let surface = SurfaceEvent {
            surface: 1,
            code: 2,
            payload: 0,
            kind: 0x80,
            note: 42,
            velocity: 0,
        };
        let modal = Modes {
            looper: true,
            ..modes()
        };
        let down = SurfaceEvent {
            kind: 0x90,
            velocity: 100,
            ..surface
        };
        let key = super::pad_key(press, Some(down)).unwrap();
        for kind in [0x80, 0x90] {
            for _ in 0..32 {
                let decision = route_pad(&history, press, Some(down), modes());
                assert_eq!(decision.flow, Flow::Forward);
                assert_ne!(decision.token, 0, "each tap must reserve a slot");
                assert!(!history.ledger.finish_press(key, decision.token, true));
                let up = SurfaceEvent { kind, ..surface };
                assert_eq!(
                    route_pad(&history, release, Some(up), modal).flow,
                    Flow::Forward,
                    "an owned release must reach the app even if a modal opened"
                );
            }
        }
        for _ in 0..32 {
            assert_eq!(
                route_pad(&history, press, Some(down), modal).flow,
                Flow::Consume
            );
        }
        let decision = route_pad(&history, press, Some(down), modes());
        assert_ne!(decision.token, 0);
        assert!(!history.ledger.finish_press(key, decision.token, true));
        assert_eq!(
            route_pad(&history, release, Some(surface), modes()).flow,
            Flow::Forward,
            "lost modal releases must not shadow a later native release"
        );

        let decision = route_pad(&history, press, Some(down), modes());
        assert!(!history.ledger.finish_press(key, decision.token, true));
        assert_eq!(
            history.ledger.take_forwarded().unwrap().pad,
            press.pad,
            "a synthetic release needs the firmware pad, not the physical key"
        );
    }

    #[test]
    fn a_consumed_octave_press_owns_its_release_after_leaving_16_levels() {
        let mut state = State::new();
        let levels = modes();
        let press = event_button(buttons::KEY_PLUS, PRESSED, false);
        let decision = button_with_modes(&mut state, press, levels, true);
        assert_eq!(decision.action, Some(ButtonAction::BumpOctave(1)));
        assert_eq!(decision.flow, Flow::Consume);
        let release = event_button(buttons::KEY_PLUS, 0, false);
        let decision = button_with_modes(&mut state, release, modes(), false);
        assert_eq!(decision.action, Some(ButtonAction::BumpOctave(0)));
        assert_eq!(decision.flow, Flow::Consume);
        assert!(!state.plus_held);
    }

    #[test]
    fn an_octave_release_stays_owned_if_the_looper_opens_while_held() {
        let mut state = State::new();
        let press = event_button(buttons::KEY_PLUS, PRESSED, false);
        button_with_modes(&mut state, press, modes(), true);
        let looper = Modes {
            looper: true,
            ..modes()
        };
        let release = event_button(buttons::KEY_PLUS, 0, false);
        let decision = button_with_modes(&mut state, release, looper, false);
        assert_eq!(decision.flow, Flow::Consume);
        assert_eq!(decision.action, Some(ButtonAction::BumpOctave(0)));
        assert!(!state.plus_held);
    }

    #[test]
    fn looper_consumes_shift_on_both_edges() {
        let mut state = State::new();
        let looper = Modes {
            looper: true,
            ..modes()
        };
        for value in [PRESSED, 0] {
            let event = event_button(buttons::KEY_SHIFT, value, value == PRESSED);
            assert_eq!(
                button_with_modes(&mut state, event, looper, false).flow,
                Flow::Consume
            );
        }
    }

    #[test]
    fn a_shifted_trim_button_triggers_once_per_press_edge() {
        let mut state = State::new();
        let trim = modes();
        let press = event_button(buttons::KEY_STOP, PRESSED, true);
        assert_eq!(
            button_with_modes(&mut state, press, trim, false).action,
            Some(ButtonAction::Autotrim)
        );
        assert_eq!(
            button_with_modes(&mut state, press, trim, false).action,
            None
        );
        let release = event_button(buttons::KEY_STOP, 0, true);
        assert_eq!(
            button_with_modes(&mut state, release, trim, false).action,
            None
        );
        assert_eq!(
            button_with_modes(&mut state, press, trim, false).action,
            Some(ButtonAction::Autotrim)
        );
    }

    #[test]
    fn shift_shortcuts_and_sample_page_levels_have_stock_forwarding() {
        let shift = event_button(buttons::KEY_LEVELS, PRESSED, true);
        assert_eq!(
            decide_button(&State::new(), shift, modes(), false),
            ButtonAction::Forward
        );
        let hidden = Modes {
            page_visible: false,
            ..modes()
        };
        let levels = event_button(buttons::KEY_LEVELS, PRESSED, false);
        assert_eq!(
            decide_button(&State::new(), levels, hidden, false),
            ButtonAction::Forward
        );
        assert_eq!(button_flow(ButtonAction::Forward), Flow::Forward);
    }

    #[test]
    fn menu_encoder_decisions_match_surface_and_modal_ownership() {
        let mut state = State::new();
        state.data_target = 10;
        let event = EncoderEvent {
            surface: 10,
            delta: -8,
        };
        let menu = Modes {
            menu: true,
            ..modes()
        };
        assert_eq!(
            encoder_with_modes(&mut state, event, menu),
            super::EncoderDecision {
                flow: Flow::Consume,
                action: Some(EncoderAction::MenuStep(-1)),
            }
        );
        let synth = Modes {
            menu: true,
            bass_edit: true,
            ..modes()
        };
        assert_eq!(
            encoder_with_modes(&mut state, event, synth).action,
            Some(EncoderAction::SynthKindStep(-1))
        );
        assert_eq!(
            encoder_with_modes(
                &mut state,
                EncoderEvent {
                    surface: 11,
                    delta: 1
                },
                menu
            )
            .flow,
            Flow::Forward
        );
    }

    #[test]
    fn surface_pad_preview_is_separate_from_the_sample_pad_path() {
        let modes = Modes {
            menu: true,
            bass_edit: true,
            ..modes()
        };
        let event = SurfaceEvent {
            surface: 1,
            code: 2,
            payload: 0,
            kind: 0x90,
            note: 2,
            velocity: 64,
        };
        let decision = surface_with_modes(event, modes);
        assert_eq!(decision.flow, Flow::Consume);
        assert_eq!(decision.preview.unwrap().pad, 2);
        let pass = surface_with_modes(event, Modes::default());
        assert_eq!(
            pass,
            super::SurfaceDecision {
                flow: Flow::Forward,
                preview: None
            }
        );
    }

    #[test]
    fn cc_decision_preserves_route_ownership_and_master_passthrough() {
        let knob = CcEvent {
            event: 0,
            control: u32::from(crate::routing::CC_KNOB1),
            value: 64,
            low: 0.0,
            range: 127.0,
        };
        let bass = decide_cc(
            knob,
            Modes {
                menu: true,
                bass_edit: true,
                ..modes()
            },
        );
        assert_eq!(bass.flow, Flow::Consume);
        assert_eq!(bass.action, Some(CcAction::BassKnob(0, 64.0 / 127.0)));
        let master = CcEvent {
            control: u32::from(crate::routing::CC_MASTER),
            value: 100,
            ..knob
        };
        let pass = decide_cc(master, modes());
        assert_eq!(pass.flow, Flow::Forward);
        assert_eq!(pass.action, Some(CcAction::Master(100)));
        let modal = decide_cc(
            master,
            Modes {
                menu: true,
                ..modes()
            },
        );
        assert_eq!(modal.flow, Flow::Consume);
    }
}
