//! Direct-ALSA voice dictation for the native Save Project name field.

use std::ffi::{CStr, CString, c_char};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

use mpc_sample_sdk::{ButtonEvent, event::button};

mod backend;
mod capture;

const SAVE_CANCEL: u32 = 0x0c;
const SAVE_DO_IT: u32 = 0x0e;

static SAVE_SCREEN: AtomicBool = AtomicBool::new(false);
static EDITOR: AtomicUsize = AtomicUsize::new(0);
static SESSION: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicUsize = AtomicUsize::new(0);
// Serialize session transitions and copying the finished recording, so an old
// worker cannot reset or read a new session's shared capture buffer.
static SESSION_LOCK: Mutex<()> = Mutex::new(());
static ERROR: AtomicBool = AtomicBool::new(false);
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static SAMPLE_RECORD_KEY_OWNED: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicPtr<c_char> = AtomicPtr::new(std::ptr::null_mut());
/// Where the Save screen's editor pointer can sit, across firmware builds.
const PROJECT_SAVE_EDITOR_SCAN: core::ops::Range<usize> = 0x800..0x1400;
const PROJECT_SAVE_EDITOR_STEP: usize = 0x8;

/// Observe the text and destination pointers exposed by the SDK's native string hook.
pub(crate) fn observe_assignment(_dest: usize, text: &CStr) {
    if text.to_bytes() == b"Create name" {
        // Only forget the editor. `SAVE_SCREEN` is armed by the screen's own
        // paint: this label is also assigned while the dialog is merely being
        // built at startup, and arming there swallowed SAMPLE RECORD for the
        // whole session.
        EDITOR.store(0, Ordering::Release);
    }
}

/// Whether dictation owns this SAMPLE RECORD press.
///
/// `save_screen` must describe the dialog *now*, not once, because the app only
/// reports the dialog closing through its own buttons; a latched `SAVE_SCREEN`
/// swallowed the plain key and left the app's recording dead for the session.
fn intercepts(event: &ButtonEvent, save_screen: bool, session: bool) -> bool {
    event.pressed && event.code == button::SAMPLE_RECORD && (save_screen || session)
}

/// Arm dictation when the save screen is painted.
///
/// The app paints a screen when it is shown and does not paint the save screen at
/// startup, so this is the reliable "the dialog is open" signal; the repaint hook
/// misses it and the `Create name` label is assigned while the dialog is merely
/// built at boot. Disarming stays with the dialog's own buttons, because the
/// Sample page also paints behind the dialog.
pub(crate) fn observe_paint(component: usize) {
    if is_project_save_screen(component) {
        SAVE_SCREEN.store(true, Ordering::Release);
    }
}

/// Handle dictation controls while the native Save Project dialog is open.
pub(crate) fn on_button(event: &ButtonEvent) -> bool {
    // The app reports the dialog closing through its buttons, but if the
    // editor object went away while the latch is set (a path the mod does not
    // see), clear it so the next SAMPLE RECORD belongs to the app again.
    if SAVE_SCREEN.load(Ordering::Acquire) {
        let editor = EDITOR.load(Ordering::Acquire);
        if editor != 0
            && mpc_sample_sdk::image::read_pointer(editor)
                != Some(mpc_sample_sdk::text_editor_vtable())
        {
            close_screen();
        }
    }

    if !event.pressed {
        return event.code == button::SAMPLE_RECORD
            && SAMPLE_RECORD_KEY_OWNED.swap(false, Ordering::AcqRel);
    }

    if intercepts(
        event,
        SAVE_SCREEN.load(Ordering::Acquire),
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

    if !SAVE_SCREEN.load(Ordering::Acquire) {
        return false;
    }

    if event.code == SAVE_CANCEL || event.code == SAVE_DO_IT {
        close_screen();
    }
    false
}

/// Apply a completed transcript during the native text field's next repaint.
pub(crate) fn on_repaint() {
    if !SAVE_SCREEN.load(Ordering::Acquire) {
        return;
    }
    let editor = EDITOR.load(Ordering::Acquire);
    if editor == 0 {
        return;
    }
    let ptr = PENDING.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if ptr.is_null() {
        return;
    }
    // SAFETY: PENDING owns this CString until it is removed here.
    let text = unsafe { CString::from_raw(ptr) };
    // SAFETY: observe_repaint validates this as the current Save Project
    // TextEditor, and this callback runs on its owning UI thread.
    let assigned = unsafe { mpc_sample_sdk::replace_native_text_editor(editor, &text) };
    if assigned {
        crate::status::set_status("Voice: name inserted");
    } else {
        let replacement = text.into_raw();
        let _ = PENDING.compare_exchange(
            std::ptr::null_mut(),
            replacement,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
    crate::ui::request_repaint();
}

pub(crate) fn observe_repaint(component: usize) {
    if !is_project_save_screen(component) {
        return;
    }
    // The screen paints itself when it is shown and never at startup, so this is
    // the only place that arms dictation. The `Create name` label is not usable
    // here: it is assigned while the dialog is built at startup, which armed the
    // shortcut for the whole session and swallowed the app's SAMPLE RECORD.
    SAVE_SCREEN.store(true, Ordering::Release);
    // The editor sits at a fixed field of the dialog's object, but that field
    // moves between firmware builds. Find the live editor by its own vtable in
    // a bounded window of the screen object instead of guessing the offset.
    let vtable = mpc_sample_sdk::text_editor_vtable();
    let cached = EDITOR.load(Ordering::Acquire);
    if cached != 0 && mpc_sample_sdk::image::read_pointer(cached) == Some(vtable) {
        return;
    }
    let mut offset = PROJECT_SAVE_EDITOR_SCAN.start;
    while offset < PROJECT_SAVE_EDITOR_SCAN.end {
        let editor = component
            .checked_add(offset)
            .and_then(mpc_sample_sdk::image::read_pointer);
        if let Some(editor) = editor
            && mpc_sample_sdk::image::read_pointer(editor) == Some(vtable)
        {
            EDITOR.store(editor, Ordering::Release);
            return;
        }
        offset += PROJECT_SAVE_EDITOR_STEP;
    }
}

pub(crate) fn is_project_save_screen(component: usize) -> bool {
    component != 0
        && mpc_sample_sdk::image::read_pointer(component)
            == Some(mpc_sample_sdk::project_save_screen_vtable())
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
    if GENERATION.load(Ordering::Acquire) != generation || !SAVE_SCREEN.load(Ordering::Acquire) {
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
                let replacement = text.into_raw();
                let old = PENDING.swap(replacement, Ordering::AcqRel);
                if !old.is_null() {
                    // SAFETY: PENDING returned the prior owned CString pointer.
                    unsafe { drop(CString::from_raw(old)) };
                }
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
    SAVE_SCREEN.store(false, Ordering::Release);
    ERROR.store(false, Ordering::Release);
    EDITOR.store(0, Ordering::Release);
    STOP_REQUESTED.store(true, Ordering::Release);
    capture::cancel();
    SESSION.store(false, Ordering::Release);
    let old = PENDING.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !old.is_null() {
        // SAFETY: PENDING owned this CString and no native assignment received it.
        unsafe { drop(CString::from_raw(old)) };
    }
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
