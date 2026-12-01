//! The native Save Project name field: finding it and writing into it.
//!
//! The dialog arms dictation by painting; the editor is found by its vtable in a
//! bounded window because the screen field that holds it moves between builds.

use std::ffi::{CStr, CString, c_char};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

use mpc_sample_sdk::text_editor_vtable;

/// Where the screen's editor pointer can sit, across firmware builds.
const EDITOR_SCAN: core::ops::Range<usize> = 0x800..0x1400;
const EDITOR_STEP: usize = 0x8;

static SAVE_SCREEN: AtomicBool = AtomicBool::new(false);
static EDITOR: AtomicUsize = AtomicUsize::new(0);
/// A finished transcript waiting for the field's next repaint.
static PENDING: AtomicPtr<c_char> = AtomicPtr::new(std::ptr::null_mut());

/// Whether the Save Project dialog is on top.
pub(crate) fn save_screen() -> bool {
    SAVE_SCREEN.load(Ordering::Acquire)
}

/// Whether the cached editor pointer no longer names a live text editor.
pub(crate) fn stale() -> bool {
    let editor = EDITOR.load(Ordering::Acquire);
    editor != 0 && mpc_sample_sdk::image::read_pointer(editor) != Some(text_editor_vtable())
}

/// Forget the editor and the dialog; drop any uncollected transcript.
pub(crate) fn close() {
    SAVE_SCREEN.store(false, Ordering::Release);
    EDITOR.store(0, Ordering::Release);
    clear_pending();
}

/// Drop a transcript that was never inserted.
pub(crate) fn clear_pending() {
    let old = PENDING.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !old.is_null() {
        // SAFETY: PENDING owned this CString and no native assignment received it.
        unsafe { drop(CString::from_raw(old)) };
    }
}

/// Hand a transcript to the field's next repaint.
pub(crate) fn set_pending(text: CString) {
    let replacement = text.into_raw();
    let old = PENDING.swap(replacement, Ordering::AcqRel);
    if !old.is_null() {
        // SAFETY: PENDING returned the prior owned CString pointer.
        unsafe { drop(CString::from_raw(old)) };
    }
}

/// Observe the text and destination pointers exposed by the native string hook.
pub(crate) fn observe_assignment(_dest: usize, text: &CStr) {
    if text.to_bytes() == b"Create name" {
        // Only forget the editor. `SAVE_SCREEN` is armed by the screen's own
        // paint: this label is also assigned while the dialog is merely being
        // built at startup, and arming there swallowed SAMPLE RECORD for the
        // whole session.
        EDITOR.store(0, Ordering::Release);
    }
}

/// Arm dictation when the save screen is painted.
pub(crate) fn observe_paint(component: usize) {
    if is_project_save_screen(component) {
        SAVE_SCREEN.store(true, Ordering::Release);
    }
}

/// Find the dialog's editor and arm dictation on its repaint.
pub(crate) fn observe_repaint(component: usize) {
    if !is_project_save_screen(component) {
        return;
    }
    SAVE_SCREEN.store(true, Ordering::Release);
    let vtable = text_editor_vtable();
    let cached = EDITOR.load(Ordering::Acquire);
    if cached != 0 && mpc_sample_sdk::image::read_pointer(cached) == Some(vtable) {
        return;
    }
    let mut offset = EDITOR_SCAN.start;
    while offset < EDITOR_SCAN.end {
        let editor = component
            .checked_add(offset)
            .and_then(mpc_sample_sdk::image::read_pointer);
        if let Some(editor) = editor
            && mpc_sample_sdk::image::read_pointer(editor) == Some(vtable)
        {
            EDITOR.store(editor, Ordering::Release);
            return;
        }
        offset += EDITOR_STEP;
    }
}

/// Apply a completed transcript during the native text field's next repaint.
pub(crate) fn on_repaint() {
    if !save_screen() {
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

/// Whether `component` is the Save Project name screen.
pub(crate) fn is_project_save_screen(component: usize) -> bool {
    component != 0
        && mpc_sample_sdk::image::read_pointer(component)
            == Some(mpc_sample_sdk::project_save_screen_vtable())
}
