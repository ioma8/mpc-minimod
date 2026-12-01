//! The feature action dispatcher and the small state it keeps.

use crate::backend::looper;
use crate::buttons::Action;
use crate::paint::show_toast;
use mpc_sample_sdk::ButtonEvent;
use mpc_sample_sdk::state::Global;

/// The state the button entry point keeps.
#[derive(Clone, Copy, Debug)]
pub struct State {
    /// Which press of the trim cycle this is.
    pub trim_step: i32,
    /// The synth preview shift, in eight-semitone steps.
    pub synth_octave: i32,
}

impl State {
    /// A fresh state: nothing held, no button event captured.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            trim_step: 0,
            synth_octave: 0,
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

static STATE: Global<State> = Global::new(State::new());

/// Apply the feature action selected by the input policy.
///
/// Returns true when closing the Live Looper also requires releasing app-owned
/// pads. The caller performs those releases after this state borrow ends.
pub(crate) fn apply_action(action: Action, event: ButtonEvent, last_pad: i32) -> bool {
    let mut release_pads = false;
    // SAFETY: `STATE` is owned by the app's UI thread; the closure does not take
    // another borrow of it.
    unsafe {
        STATE.with_mut(|state| {
            if looper::looper_is_open() != 0 {
                if let Action::Looper = action {
                    let was = looper::looper_is_open() != 0;
                    let _ = looper::looper_button(
                        event.code,
                        i32::try_from(event.value).unwrap_or(0),
                        i32::from(event.shift),
                        i32::from(event.erase),
                    );
                    if was && looper::looper_is_open() == 0 {
                        crate::looper_lights::hide();
                        crate::settings::save(looper::looper_master());
                        crate::repaint::minimod_repaint_screen();
                        release_pads = true;
                    }
                }
                return;
            }
            match action {
                Action::MenuOpen => crate::menu::open_menu(),
                Action::MenuClose => crate::menu::close_menu(),
                Action::MenuActivate => {
                    crate::jobflow::menu_activate(&event.bytes, last_pad, event.surface);
                }
                Action::Shift(on) => {
                    // A new SHIFT press starts the cycle at 3%, even if the previous
                    // release was missed; a held SHIFT still cycles on each STOP.
                    if on {
                        state.trim_step = 0;
                    }
                    crate::menu::filter_text();
                }
                Action::Autotrim => {
                    if crate::autotrim::run(crate::autotrim::Context {
                        #[cfg(feature = "fw-1-3")]
                        surface: crate::control::surface(),
                        #[cfg(feature = "fw-1-3")]
                        control: crate::control::control(),
                        step: state.trim_step,
                        last_pad,
                    }) {
                        state.trim_step = (state.trim_step + 1) % 4;
                    }
                }
                Action::BumpOctave(steps) => {
                    if let Some((next, text)) =
                        crate::levels::bump_tune(crate::levels::octave(), steps)
                    {
                        crate::levels::set_octave(next);
                        show_toast(&text);
                    }
                }
                Action::ResetPitch => {
                    crate::levels::set_octave(0);
                    show_toast("Pitch reset");
                }
                Action::BumpSynthOctave(steps) => {
                    if let Some((next, text)) = crate::levels::bump(state.synth_octave, steps) {
                        state.synth_octave = next;
                        crate::backend::bass::preview_set_transpose(
                            next * crate::levels::SEMITONES_PER_STEP,
                        );
                        show_toast(&text);
                        crate::repaint::minimod_repaint_screen();
                    }
                }
                Action::ResetSynthPitch => {
                    state.synth_octave = 0;
                    crate::backend::bass::preview_set_transpose(0);
                    show_toast("Pitch reset");
                    crate::repaint::minimod_repaint_screen();
                }
                Action::ToggleLevels => crate::midi::toggle_levels(last_pad),
                Action::Forward
                | Action::Consume
                | Action::MenuEncoder
                | Action::Erase(_)
                | Action::Looper => {}
            }
        });
    }
    release_pads
}

/// The 16 Levels octave shift.
#[must_use]
pub fn octave() -> i32 {
    crate::levels::octave()
}

/// Whether the 16 Levels grid plays half semitones.
#[must_use]
pub fn microtonal() -> bool {
    crate::levels::microtonal()
}

/// Turn the half-semitone grid on or off.
///
/// Returns the toast text when the mode actually changed, so a turn that holds
/// the current mode does not repeat the message.
#[must_use]
pub fn set_microtonal(on: bool) -> Option<&'static str> {
    let changed = crate::levels::set_microtonal(on);
    changed.then_some(if on {
        "Microtonal: half steps"
    } else {
        "Semitones"
    })
}

/// Reset the synth preview shift when its page opens.
pub fn reset_synth_octave() {
    // SAFETY: `STATE` is UI-thread state; the closure does not borrow it twice.
    unsafe { STATE.with_mut(|state| state.synth_octave = 0) };
    crate::backend::bass::preview_reset_note();
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fresh_state_holds_nothing() {
        let state = super::State::new();
        assert_eq!(state.trim_step, 0);
        assert_eq!(state.synth_octave, 0);
    }
}
