//! Direct-ALSA voice dictation for the native Save Project name field.

use std::ffi::CString;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use mpc_sample_sdk::{ButtonEvent, event::button};

mod backend;
mod capture;
mod editor;

const SAVE_CANCEL: u32 = 0x0c;
const SAVE_DO_IT: u32 = 0x0e;

static SESSION: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicUsize = AtomicUsize::new(0);
// Serialize session transitions and copying the finished recording, so an old
// worker cannot reset or read a new session's shared capture buffer.
static SESSION_LOCK: Mutex<()> = Mutex::new(());
static ERROR: AtomicBool = AtomicBool::new(false);
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static SAMPLE_RECORD_KEY_OWNED: AtomicBool = AtomicBool::new(false);
pub(crate) use editor::{
    is_project_save_screen, observe_assignment, observe_paint, observe_repaint, on_repaint,
};

/// Whether dictation owns this SAMPLE RECORD press.
///
/// `save_screen` must describe the dialog *now*, not once, because the app only
/// reports the dialog closing through its own buttons; a latched `SAVE_SCREEN`
/// swallowed the plain key and left the app's recording dead for the session.
fn intercepts(event: &ButtonEvent, save_screen: bool, session: bool) -> bool {
    event.pressed && event.code == button::SAMPLE_RECORD && (save_screen || session)
}

/// Handle dictation controls while the native Save Project dialog is open.
pub(crate) fn on_button(event: &ButtonEvent) -> bool {
    // The app reports the dialog closing through its buttons, but if the
    // editor object went away while the latch is set (a path the mod does not
    // see), clear it so the next SAMPLE RECORD belongs to the app again.
    if editor::save_screen() && editor::stale() {
        close_screen();
    }

    if !event.pressed {
        return event.code == button::SAMPLE_RECORD
            && SAMPLE_RECORD_KEY_OWNED.swap(false, Ordering::AcqRel);
    }

    if intercepts(
        event,
        editor::save_screen(),
        SESSION.load(Ordering::Acquire),
    ) {
        SAMPLE_RECORD_KEY_OWNED.store(true, Ordering::Release);
        if SESSION.load(Ordering::Acquire) {
            STOP_REQUESTED.store(true, Ordering::Release);
            crate::status::set_status("Voice: transcribing...");
            crate::ui::request_repaint();
        } else {
            start();
        }
        return true;
    }

    if !editor::save_screen() {
        return false;
    }

    if event.code == SAVE_CANCEL || event.code == SAVE_DO_IT {
        close_screen();
    }
    false
}

pub(crate) fn overlay_state() -> Option<(String, bool)> {
    if !SESSION.load(Ordering::Acquire) {
        return ERROR
            .load(Ordering::Acquire)
            .then(|| (crate::status::text(), false));
    }
    let recording = capture::enabled() && !STOP_REQUESTED.load(Ordering::Acquire);
    if recording {
        Some(("Recording...".to_owned(), true))
    } else {
        Some(("Transcribing...".to_owned(), false))
    }
}

fn start() {
    let _session = SESSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if SESSION
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        crate::status::set_status("Voice: already recording");
        return;
    }
    ERROR.store(false, Ordering::Release);
    let generation = GENERATION.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    STOP_REQUESTED.store(false, Ordering::Release);
    capture::begin();
    crate::status::set_status("Voice: recording; SAMPLE RECORD stops");
    crate::ui::request_repaint();
    if std::thread::Builder::new()
        .name("minimod-voice-input".to_owned())
        .spawn(move || run(generation))
        .is_err()
    {
        capture::freeze();
        SESSION.store(false, Ordering::Release);
        crate::status::set_status("Voice: could not start");
    }
}

fn run(generation: usize) {
    // Button callbacks run on a real-time firmware thread. New pthreads inherit
    // that scheduling policy, so explicitly leave it before inference creates
    // its own workers; otherwise they compete with the audio/UI threads.
    #[cfg(target_os = "linux")]
    {
        let param = libc::sched_param { sched_priority: 0 };
        // SAFETY: the parameter points to a valid SCHED_OTHER configuration for this thread.
        let result =
            unsafe { libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_OTHER, &param) };
        if result != 0 {
            let _session = SESSION_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if GENERATION.load(Ordering::Acquire) == generation {
                crate::status::set_status("Voice: worker scheduling failed");
                ERROR.store(true, Ordering::Release);
                capture::freeze();
                SESSION.store(false, Ordering::Release);
                crate::ui::request_repaint();
            }
            return;
        }
    }
    if let Err(error) = backend::warm() {
        crate::status::set_status(&format!("Voice: {error}"));
    }
    let result = capture_audio(generation).and_then(|audio| backend::transcribe(&audio));
    let _session = SESSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if GENERATION.load(Ordering::Acquire) != generation || !editor::save_screen() {
        // The dialog went away mid-session. Drop this session instead of returning
        // with `SESSION` still set, which would keep the dictation gesture armed
        // for the rest of the run.
        if GENERATION.load(Ordering::Acquire) == generation {
            capture::freeze();
            SESSION.store(false, Ordering::Release);
            crate::ui::request_repaint();
        }
        return;
    }
    match result {
        Ok(name) => match CString::new(name) {
            Ok(text) => {
                editor::set_pending(text);
                crate::status::set_status("Voice: name ready");
            }
            Err(_) => crate::status::set_status("Voice: invalid name"),
        },
        Err(error) => {
            let mut message = format!("Voice: {error}");
            if let Some(tail) = backend::error_tail() {
                message.push(' ');
                message.push('(');
                message.push_str(&tail);
                message.push(')');
            }
            crate::status::set_status(&message);
            ERROR.store(true, Ordering::Release);
        }
    }
    SESSION.store(false, Ordering::Release);
    crate::ui::request_repaint();
}

fn capture_audio(generation: usize) -> Result<Vec<f32>, String> {
    while !STOP_REQUESTED.load(Ordering::Acquire)
        && capture::frames() < capture::MAX_SOURCE_FRAMES
        && GENERATION.load(Ordering::Acquire) == generation
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let session = SESSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if GENERATION.load(Ordering::Acquire) != generation {
        return Err("cancelled".to_owned());
    }
    capture::freeze();
    crate::ui::request_repaint();
    STOP_REQUESTED.store(false, Ordering::Release);
    // The capture is frozen (no writer, session still active); the copy does
    // not need the session lock and must not block the UI thread's next start.
    drop(session);
    capture::snapshot()
}

/// Called by the SDK after the firmware's ALSA read succeeds.
pub(crate) fn input_interleaved(samples: &[i32], channels: usize, rate: u32) {
    capture::input_interleaved(samples, channels, rate);
}

fn close_screen() {
    let _session = SESSION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    ERROR.store(false, Ordering::Release);
    STOP_REQUESTED.store(true, Ordering::Release);
    capture::cancel();
    SESSION.store(false, Ordering::Release);
    editor::close();
}

#[cfg(test)]
mod tests {
    use super::{button, intercepts};
    use crate::buttons::PRESSED;
    use mpc_sample_sdk::ButtonEvent;

    fn sample_record(pressed: bool) -> ButtonEvent {
        ButtonEvent {
            event: 0,
            bytes: [0; 16],
            code: button::SAMPLE_RECORD,
            value: if pressed { PRESSED } else { 0 },
            pressed,
            shift: false,
            erase: false,
            surface: 1,
        }
    }

    #[test]
    fn dictation_takes_the_plain_key_only_while_the_dialog_is_open() {
        assert!(intercepts(&sample_record(true), true, false));
    }

    #[test]
    fn a_button_press_outside_the_dialog_belongs_to_the_app() {
        // The regression: a stale latch swallowed the plain key everywhere.
        assert!(!intercepts(&sample_record(true), false, false));
    }

    #[test]
    fn an_open_session_takes_the_key_to_stop() {
        assert!(intercepts(&sample_record(true), false, true));
    }

    #[test]
    fn releases_are_never_intercepted_here() {
        assert!(!intercepts(&sample_record(false), true, true));
    }
}
