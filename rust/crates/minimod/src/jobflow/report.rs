//! What the job flow tells the user: status lines, toasts and names.

use std::ffi::CString;
use std::sync::{Mutex, PoisonError};

use crate::actions::{Action, Job};
use crate::backend::bass::Kind;
use crate::paint::show_toast;
use crate::status;
use mpc_sample_sdk::platform::selection::AudioReadError;

/// One failure: what to put in the status line and what to toast.
#[derive(Clone, Copy)]
pub(super) struct Report {
    /// The complete status line.
    pub(super) status: &'static str,
    /// Whether `status` is the whole line, rather than `"<action>: <status>"`.
    pub(super) raw: bool,
    pub(super) toast: &'static str,
}

/// Cancel text for an action.
pub(super) fn cancelled(action: Action) -> Report {
    if action == Action::Bass {
        Report {
            raw: false,
            status: "cancelled",
            toast: "Synth cancelled",
        }
    } else if action.is_effect() {
        Report {
            raw: false,
            status: "cancelled",
            toast: "Effect cancelled",
        }
    } else {
        Report {
            raw: false,
            status: "cancelled",
            toast: "HPSS cancelled",
        }
    }
}

/// The name an action shows in the status line.
#[must_use]
pub fn action_name(action: Action) -> &'static str {
    match action {
        Action::Reverb => "Reverb",
        Action::Vinyl => "Vinyl",
        Action::LoFi => "Lo-Fi",
        Action::Bass => "Synth",
        Action::Split => "HPSS",
    }
}

/// The names the split gives its two pads.
pub(super) fn split_names() -> [&'static core::ffi::CStr; 2] {
    [c"HPSS Harmonic", c"HPSS Percussive"]
}

/// The name the Extract command gives one effect's pad.
pub(super) fn effect_name(action: Action) -> Option<&'static core::ffi::CStr> {
    match action {
        Action::Reverb => Some(c"Reverb"),
        Action::Vinyl => Some(c"Vinyl"),
        Action::LoFi => Some(c"Lo-Fi"),
        Action::Split | Action::Bass => None,
    }
}

/// The names of the synth characters' rendered C2 notes.
pub(super) fn synth_names() -> [&'static core::ffi::CStr; 8] {
    [
        c"Bass C2",
        c"Piano C2",
        c"Pads C2",
        c"Lead C2",
        c"Bells C2",
        c"Strings C2",
        c"Voice C2",
        c"Organ C2",
    ]
}

/// The display names used when a non-C2 note is rendered.
const SYNTH_LABELS: [&str; 8] = [
    "Bass", "Piano", "Pads", "Lead", "Bells", "Strings", "Voice", "Organ",
];

/// The sample name for a character and semitone offset.
pub(super) fn synth_name(kind: Kind, note: i32) -> &'static core::ffi::CStr {
    // The SDK retains names for the life of the process; reuse each name.
    static NAMES: Mutex<Vec<&'static core::ffi::CStr>> = Mutex::new(Vec::new());
    if note == 0 {
        return synth_names()[kind.index()];
    }
    let text = format!(
        "{} {}",
        SYNTH_LABELS[kind.index()],
        crate::backend::bass::note_name(note)
    );
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = names.iter().find(|name| name.to_bytes() == text.as_bytes()) {
        return name;
    }
    let name = Box::leak(CString::new(text).unwrap_or_default().into_boxed_c_str());
    names.push(name);
    name
}

pub(super) fn success(job: &Job) -> Report {
    let action = Action::from_code(job.kind).unwrap_or(Action::Split);
    if action == Action::Split {
        Report {
            raw: true,
            status: "HPSS: harmonic + percussive created",
            toast: "HPSS done",
        }
    } else {
        Report {
            raw: false,
            status: "copy created",
            toast: match action {
                Action::Reverb => "Reverb done",
                Action::Vinyl => "Vinyl done",
                Action::LoFi => "Lo-Fi done",
                _ => "Synth saved",
            },
        }
    }
}

pub(super) fn write_failed(action: Action) -> Report {
    Report {
        raw: false,
        status: "output failed",
        toast: if action == Action::Bass {
            "Synth: write failed"
        } else {
            "Effect: write failed"
        },
    }
}

pub(super) fn read_error(action: Action, error: AudioReadError) -> Report {
    let effect = action.is_effect();
    match error {
        AudioReadError::NoPath => Report {
            raw: false,
            status: "no exact WAV file",
            toast: if effect {
                "Effect: no WAV"
            } else {
                "HPSS: no WAV"
            },
        },
        AudioReadError::DecodeFailed => Report {
            raw: false,
            status: "cannot decode WAV",
            toast: if effect {
                "Effect: bad WAV"
            } else {
                "HPSS: bad WAV"
            },
        },
        AudioReadError::LengthMismatch => Report {
            raw: false,
            status: "sample length changed",
            toast: if effect {
                "Effect: bad sample"
            } else {
                "HPSS: bad sample"
            },
        },
        AudioReadError::Stale => Report {
            raw: false,
            status: "sample changed; cancelled",
            toast: if effect {
                "Effect cancelled"
            } else {
                "HPSS cancelled"
            },
        },
    }
}

/// Tell the user why a start failed.
pub(super) fn fail(action: Action, report: Report) {
    if report.raw {
        status::set_status(report.status);
    } else {
        status::set_prefixed(action_name(action), report.status);
    }
    show_toast(report.toast);
    crate::ui::minimod_repaint_screen();
}
