//! The speech worker processes and their line protocol.
//!
//! One backend is selected by the feature; both speak the same protocol
//! (`READY`, `OK|text`, `ERR|reason`), so the transport lives here once.

use std::io::Write;
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::{Mutex, OnceLock};

#[cfg(feature = "dictation")]
const MOONSHINE_DIR_ENV: &str = "MINIMOD_MOONSHINE_DIR";
#[cfg(feature = "dictation")]
const MOONSHINE_WORKER_ENV: &str = "MINIMOD_MOONSHINE_WORKER";
#[cfg(feature = "dictation")]
const MOONSHINE_LIB_DIR_ENV: &str = "MINIMOD_MOONSHINE_LIB_DIR";
#[cfg(feature = "dictation-rknn")]
const RKNN_DIR_ENV: &str = "MINIMOD_RKNN_DIR";
#[cfg(feature = "dictation-rknn")]
const RKNN_WORKER_ENV: &str = "MINIMOD_RKNN_WORKER";
#[cfg(feature = "dictation-rknn")]
const RKNN_LIB_DIR_ENV: &str = "MINIMOD_RKNN_LIB_DIR";
/// Where a worker's stderr is kept for the status line and the journal.
const WORKER_ERROR_LOG: &str = "/run/minimod-worker.stderr";
/// The longest line a worker may send.
const MAX_WORKER_LINE: usize = 1 << 20;

#[cfg(feature = "dictation")]
struct MoonshineWorker {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

#[cfg(feature = "dictation")]
impl Drop for MoonshineWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(feature = "dictation-rknn")]
struct RknnWorker {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

#[cfg(feature = "dictation-rknn")]
impl Drop for RknnWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(feature = "dictation")]
static MOONSHINE_WORKER: OnceLock<Mutex<Option<MoonshineWorker>>> = OnceLock::new();
#[cfg(feature = "dictation-rknn")]
static RKNN_WORKER: OnceLock<Mutex<Option<RknnWorker>>> = OnceLock::new();

/// Spawn the configured backend once, so a later inference does not pay for it.
pub(crate) fn warm() -> Result<(), String> {
    #[cfg(feature = "dictation-rknn")]
    {
        rknn_worker().map(|_| ())
    }
    #[cfg(feature = "dictation")]
    {
        moonshine_worker().map(|_| ())
    }
}

/// Transcribe one 16 kHz take and return a cleaned file name.
pub(crate) fn transcribe(audio: &[f32]) -> Result<String, String> {
    #[cfg(feature = "dictation-rknn")]
    {
        let mut workers = rknn_worker()?;
        let worker = workers.as_mut().ok_or("RKNN worker unavailable")?;
        let result = send_audio(&mut worker.input, &mut worker.output, audio, "RKNN");
        if result.is_err() {
            workers.take();
        }
        parse_response(&result?, "RKNN")
    }
    #[cfg(feature = "dictation")]
    {
        let mut workers = moonshine_worker()?;
        let worker = workers.as_mut().ok_or("Moonshine worker unavailable")?;
        let result = send_audio(&mut worker.input, &mut worker.output, audio, "Moonshine");
        if result.is_err() {
            workers.take();
        }
        parse_response(&result?, "Moonshine")
    }
}

/// The tail of the worker's stderr, for a status line.
pub(crate) fn error_tail() -> Option<String> {
    let text = std::fs::read_to_string(WORKER_ERROR_LOG).ok()?;
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    Some(line.trim().chars().take(120).collect())
}

/// The tail of a worker's stderr, from its log file.
fn worker_error_log() -> Stdio {
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(WORKER_ERROR_LOG)
        .map_or_else(|_| Stdio::null(), Stdio::from)
}

#[cfg(feature = "dictation")]
fn moonshine_worker() -> Result<std::sync::MutexGuard<'static, Option<MoonshineWorker>>, String> {
    let workers = MOONSHINE_WORKER.get_or_init(|| Mutex::new(None));
    let mut worker = workers.lock().map_err(|_| "Moonshine worker lock failed")?;
    if worker.is_none() {
        let model_directory = std::env::var_os(MOONSHINE_DIR_ENV)
            .map(std::path::PathBuf::from)
            .ok_or_else(|| format!("missing {MOONSHINE_DIR_ENV}"))?;
        let executable = std::env::var_os(MOONSHINE_WORKER_ENV).map_or_else(
            || std::path::PathBuf::from("/run/minimod-moonshine/minimod-moonshine"),
            std::path::PathBuf::from,
        );
        let library_directory = std::env::var_os(MOONSHINE_LIB_DIR_ENV).map_or_else(
            || std::path::PathBuf::from("/run/minimod-moonshine/lib"),
            std::path::PathBuf::from,
        );
        let library_path = std::env::var_os("LD_LIBRARY_PATH").map_or_else(
            || library_directory.display().to_string(),
            |path| format!("{}:{}", library_directory.display(), path.to_string_lossy()),
        );
        let mut child = std::process::Command::new(executable)
            .current_dir(&model_directory)
            .arg(&model_directory)
            .env("LD_LIBRARY_PATH", library_path)
            .env_remove("LD_PRELOAD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(worker_error_log())
            .spawn()
            .map_err(|error| format!("could not start Moonshine worker: {error}"))?;
        let (input, mut output) = take_pipes(&mut child, "Moonshine")?;
        if let Err(error) = wait_ready(&mut output, "Moonshine") {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        *worker = Some(MoonshineWorker {
            child,
            input,
            output,
        });
    }
    Ok(worker)
}

#[cfg(feature = "dictation-rknn")]
fn rknn_worker() -> Result<std::sync::MutexGuard<'static, Option<RknnWorker>>, String> {
    let workers = RKNN_WORKER.get_or_init(|| Mutex::new(None));
    let mut worker = workers.lock().map_err(|_| "NPU worker lock failed")?;
    if worker.is_none() {
        let directory = std::env::var_os(RKNN_DIR_ENV)
            .map(std::path::PathBuf::from)
            .ok_or_else(|| format!("missing {RKNN_DIR_ENV}"))?;
        let executable = std::env::var_os(RKNN_WORKER_ENV)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| directory.join("minimod-whisper-rknn"));
        let library_directory = std::env::var_os(RKNN_LIB_DIR_ENV)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| directory.join("lib"));
        let model_directory = directory.join("model");
        let library_path = std::env::var_os("LD_LIBRARY_PATH")
            .map(|path| format!("{}:{}", library_directory.display(), path.to_string_lossy()))
            .unwrap_or_else(|| library_directory.display().to_string());
        let mut child = std::process::Command::new(executable)
            .current_dir(&directory)
            .arg(model_directory.join("whisper_encoder_tiny.en_20s.rknn"))
            .arg(model_directory.join("whisper_decoder_tiny.en_20s.rknn"))
            .arg(model_directory.join("vocab_en.txt"))
            .arg(model_directory.join("mel_80_filters.txt"))
            .env("LD_LIBRARY_PATH", library_path)
            .env_remove("LD_PRELOAD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(worker_error_log())
            .spawn()
            .map_err(|error| format!("could not start RKNN worker: {error}"))?;
        let (input, mut output) = take_pipes(&mut child, "RKNN")?;
        if let Err(error) = wait_ready(&mut output, "RKNN") {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        *worker = Some(RknnWorker {
            child,
            input,
            output,
        });
    }
    Ok(worker)
}

fn take_pipes(child: &mut Child, backend: &str) -> Result<(ChildStdin, ChildStdout), String> {
    let input = child
        .stdin
        .take()
        .ok_or_else(|| format!("{backend} worker input unavailable"))?;
    let output = child
        .stdout
        .take()
        .ok_or_else(|| format!("{backend} worker output unavailable"))?;
    Ok((input, output))
}

/// Wait for the worker's `READY` line, mapping `ERR|` to a message.
fn wait_ready(output: &mut ChildStdout, backend: &str) -> Result<(), String> {
    let ready = worker_read_line(output, 30_000)?;
    if ready.trim_end() == "READY" {
        return Ok(());
    }
    let message = ready.strip_prefix("ERR|").map_or_else(
        || format!("{backend} worker initialization failed"),
        ToOwned::to_owned,
    );
    Err(message.trim().to_owned())
}

/// Send one take and read the response line.
fn send_audio(
    input: &mut ChildStdin,
    output: &mut ChildStdout,
    audio: &[f32],
    backend: &str,
) -> Result<String, String> {
    let stopped = || format!("{backend} worker stopped");
    writeln!(input, "{}", audio.len()).map_err(|_| stopped())?;
    for block in audio.chunks(4096) {
        let mut bytes = Vec::with_capacity(size_of_val(block));
        for sample in block {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        input.write_all(&bytes).map_err(|_| stopped())?;
    }
    input.flush().map_err(|_| stopped())?;
    worker_read_line(output, 30_000)
}

/// Turn `OK|text` / `ERR|reason` into a cleaned name or an error.
fn parse_response(response: &str, backend: &str) -> Result<String, String> {
    let response = response.trim_end();
    if let Some(text) = response.strip_prefix("OK|") {
        let name = clean_name(text);
        if name.is_empty() {
            Err("no speech recognized".to_owned())
        } else {
            Ok(name)
        }
    } else if let Some(error) = response.strip_prefix("ERR|") {
        Err(error.to_owned())
    } else {
        Err(format!("invalid {backend} worker response"))
    }
}

/// Read one line without blocking past `timeout_ms`.
fn worker_read_line(output: &mut ChildStdout, timeout_ms: i32) -> Result<String, String> {
    read_line_fd(output.as_raw_fd(), timeout_ms)
}

fn read_line_fd(fd: std::os::fd::RawFd, timeout_ms: i32) -> Result<String, String> {
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_millis(u64::try_from(timeout_ms.max(1)).unwrap_or(30_000));
    let mut line = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err("worker response timed out".to_owned());
        }
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
            revents: 0,
        };
        let wait = i32::try_from(remaining.as_millis()).unwrap_or(i32::MAX);
        // SAFETY: `descriptor` is one initialized pollfd for the call.
        let ready = unsafe { libc::poll(&raw mut descriptor, 1, wait) };
        if ready == 0 {
            return Err("worker response timed out".to_owned());
        }
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err("worker poll failed".to_owned());
        }
        let mut chunk = [0_u8; 2048];
        // SAFETY: `chunk` is a valid writable buffer of that length.
        let got = unsafe { libc::read(fd, chunk.as_mut_ptr().cast(), chunk.len()) };
        if got < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err("worker read failed".to_owned());
        }
        if got == 0 {
            return Err("worker stopped".to_owned());
        }
        line.extend_from_slice(&chunk[..usize::try_from(got).unwrap_or(0)]);
        if line.len() > MAX_WORKER_LINE {
            return Err("worker response too long".to_owned());
        }
        if let Some(end) = line.iter().position(|byte| *byte == b'\n') {
            return Ok(String::from_utf8_lossy(&line[..end]).into_owned());
        }
    }
}

/// Keep only the ASCII alphanumerics, joined by single spaces.
fn clean_name(text: &str) -> String {
    let mut name = String::new();
    for word in text.split_whitespace() {
        let mut chars = word.chars().filter(char::is_ascii_alphanumeric);
        let Some(first) = chars.next() else {
            continue;
        };
        if !name.is_empty() {
            name.push(' ');
        }
        name.push(first);
        name.extend(chars);
    }
    name
}

#[cfg(test)]
mod worker_read_tests {
    use super::read_line_fd;

    /// A worker that writes a partial line and stalls must not block past the
    /// deadline (poll alone only proves that some byte is available).
    #[test]
    fn a_partial_line_times_out() {
        use std::io::Write;
        use std::os::fd::{AsRawFd, FromRawFd};

        let mut fds = [0; 2];
        // SAFETY: `fds` is a valid two-element array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: the descriptors come from the pipe above and are owned here.
        let read = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        // SAFETY: as above; keeping `write` open prevents an early EOF.
        let mut write = unsafe { std::fs::File::from_raw_fd(fds[1]) };
        write.write_all(b"hel").expect("write");
        let started = std::time::Instant::now();
        let error = read_line_fd(read.as_raw_fd(), 150).expect_err("must time out");
        assert!(error.contains("timed out"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn a_complete_line_is_returned() {
        use std::io::Write;
        use std::os::fd::{AsRawFd, FromRawFd};

        let mut fds = [0; 2];
        // SAFETY: `fds` is a valid two-element array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: the descriptors come from the pipe above and are owned here.
        let read = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        // SAFETY: as above.
        let mut write = unsafe { std::fs::File::from_raw_fd(fds[1]) };
        write.write_all(b"OK|Hello\n").expect("write");
        assert_eq!(
            read_line_fd(read.as_raw_fd(), 1000).expect("line"),
            "OK|Hello"
        );
    }
}
