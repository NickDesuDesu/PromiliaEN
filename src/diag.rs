//! One timestamped session log shared by the command line and the window.
//!
//! A session writes one line per meaningful event to
//! `%LOCALAPPDATA%\PromiliaEN\logs\promiliaen-<timestamp>-<pid>.log` (or under
//! [`crate::ops::STATE_DIR_ENV`] / `HOME`). Old sessions are pruned so the
//! folder stays bounded, and each session stops writing after a size cap with
//! an explicit truncation line.
//!
//! Events carry an operation, a phase, and a short detail. Game text,
//! translations, and key material are never passed here: callers report paths,
//! counts, package and table names, and error messages only. Repetitive work is
//! sampled by the callers (for example every few hundred bundles), so a normal
//! operation does not produce a line per catalog row.
//!
//! Logging is best effort. If the folder cannot be created or a write fails,
//! the patcher still runs; [`write_error`] lets the interfaces surface the
//! problem without replacing the operation's own result.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::config::{Environment, ProcessEnvironment};
use crate::ops::Store;

/// Prefix shared by every session log file.
pub const LOG_PREFIX: &str = "promiliaen-";
/// Session logs kept on disk; older ones are removed when a new one starts.
pub const MAX_SESSION_LOGS: usize = 20;
/// Bytes one session may write before it stops with a truncation note.
pub const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;
/// Lines kept in memory for the window's log view.
pub const MAX_TAIL_LINES: usize = 1_000;

/// Which program opened the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryPoint {
    /// `promiliaen.exe`.
    Cli,
    /// `PromiliaEN-GUI.exe`.
    Gui,
}

impl EntryPoint {
    fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Gui => "gui",
        }
    }
}

#[derive(Clone, Copy)]
enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO ",
            Self::Warn => "WARN ",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Debug)]
struct Inner {
    file: Option<File>,
    bytes: u64,
    error: Option<String>,
    truncated: bool,
    tail: VecDeque<(u64, String)>,
    next_seq: u64,
}

/// Lines the window has not rendered yet.
#[derive(Debug, Default)]
pub struct Tail {
    /// Complete log lines after the requested sequence number.
    pub lines: Vec<String>,
    /// Sequence number of the last retained line.
    pub next: u64,
    /// Whether events the caller has not seen were already rotated out.
    pub dropped: bool,
}

/// One open log file.
#[derive(Debug)]
pub struct Session {
    path: PathBuf,
    started: Instant,
    inner: Mutex<Inner>,
}

impl Session {
    /// Create a session log inside `directory`.
    pub fn create(directory: &Path, entry: EntryPoint) -> Result<Self, String> {
        fs::create_dir_all(directory).map_err(|error| {
            format!(
                "the log folder {} could not be created: {error}",
                directory.display()
            )
        })?;
        prune(directory);
        let path = unique_path(directory);
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)
            .map_err(|error| {
                format!(
                    "the session log {} could not be created: {error}",
                    path.display()
                )
            })?;
        let session = Self {
            path,
            started: Instant::now(),
            inner: Mutex::new(Inner {
                file: Some(file),
                bytes: 0,
                error: None,
                truncated: false,
                tail: VecDeque::new(),
                next_seq: 0,
            }),
        };
        session.log(
            Level::Info,
            "session",
            "start",
            &format!(
                "version={} entry={} pid={} log={}",
                env!("CARGO_PKG_VERSION"),
                entry.as_str(),
                std::process::id(),
                session.path.display()
            ),
        );
        Ok(session)
    }

    /// The file this session writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The first write failure, if logging has failed.
    pub fn write_error(&self) -> Option<String> {
        self.inner.lock().ok().and_then(|inner| inner.error.clone())
    }

    /// Lines logged after `after`, up to the bounded in-memory tail.
    pub fn tail_after(&self, after: u64) -> Tail {
        let Ok(inner) = self.inner.lock() else {
            return Tail::default();
        };
        let oldest = inner
            .tail
            .front()
            .map(|(sequence, _)| *sequence)
            .unwrap_or(inner.next_seq);
        let dropped = after < inner.next_seq && after + 1 < oldest;
        Tail {
            lines: inner
                .tail
                .iter()
                .filter(|(sequence, _)| *sequence > after)
                .map(|(_, line)| line.clone())
                .collect(),
            next: inner.next_seq,
            dropped,
        }
    }

    /// Append one event.
    fn log(&self, level: Level, operation: &str, phase: &str, detail: &str) {
        let line = format!(
            "{} +{:.3}s {} {} {}: {}\n",
            utc_timestamp(),
            self.started.elapsed().as_secs_f64(),
            level.as_str(),
            operation,
            phase,
            single_line(detail)
        );
        let mut inner = match self.inner.lock() {
            Ok(inner) => inner,
            Err(_) => return,
        };
        let sequence = inner.next_seq + 1;
        inner.next_seq = sequence;
        inner
            .tail
            .push_back((sequence, line.trim_end_matches('\n').to_owned()));
        while inner.tail.len() > MAX_TAIL_LINES {
            inner.tail.pop_front();
        }
        if inner.file.is_none() {
            return;
        }
        if inner.bytes + line.len() as u64 > MAX_LOG_BYTES {
            let note = format!(
                "{} +{:.3}s WARN  session limit: the log reached {} bytes and stops here\n",
                utc_timestamp(),
                self.started.elapsed().as_secs_f64(),
                MAX_LOG_BYTES
            );
            if let Some(file) = inner.file.as_mut() {
                let _ = file.write_all(note.as_bytes());
                let _ = file.flush();
            }
            inner.file = None;
            inner.truncated = true;
            return;
        }
        let written = match inner.file.as_mut() {
            Some(file) => file.write_all(line.as_bytes()),
            None => return,
        };
        match written {
            Ok(()) => {
                inner.bytes += line.len() as u64;
                if matches!(level, Level::Warn | Level::Error) {
                    if let Some(file) = inner.file.as_mut() {
                        let _ = file.flush();
                    }
                }
            }
            Err(error) => {
                inner.error = Some(format!(
                    "the session log {} could not be written: {error}",
                    self.path.display()
                ));
                inner.file = None;
            }
        }
    }

    /// Write the closing summary and flush the file.
    pub fn finish(&self, summary: &str) {
        self.log(Level::Info, "session", "end", summary);
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(file) = inner.file.as_mut() {
                let _ = file.flush();
            }
            inner.file = None;
        }
    }
}

/// Resolve the per-user log folder without using the working directory.
pub fn logs_dir(environment: &impl Environment) -> Result<PathBuf, String> {
    Store::from_environment(environment)
        .map(|store| store.base().join("logs"))
        .map_err(|error| format!("the log folder could not be resolved: {error}"))
}

static SESSION: OnceLock<Session> = OnceLock::new();

/// Open this process's session log. Returns the path on success.
pub fn start(entry: EntryPoint) -> Result<PathBuf, String> {
    if SESSION.get().is_some() {
        return Err("a session log is already open".to_owned());
    }
    let directory = logs_dir(&ProcessEnvironment)?;
    let session = Session::create(&directory, entry)?;
    let path = session.path().to_path_buf();
    let _ = SESSION.set(session);
    Ok(path)
}

/// Record an informational event.
pub fn info(operation: &str, phase: &str, detail: &str) {
    if let Some(session) = SESSION.get() {
        session.log(Level::Info, operation, phase, detail);
    }
}

/// Record a recoverable problem.
pub fn warn(operation: &str, phase: &str, detail: &str) {
    if let Some(session) = SESSION.get() {
        session.log(Level::Warn, operation, phase, detail);
    }
}

/// Record a failed operation with its underlying cause chain.
pub fn failure_from(operation: &str, phase: &str, error: &(dyn std::error::Error + 'static)) {
    if let Some(session) = SESSION.get() {
        session.log(Level::Error, operation, phase, &error_chain(error));
    }
}

/// Record a failure that is only available as text.
pub fn failure(operation: &str, phase: &str, detail: &str) {
    if let Some(session) = SESSION.get() {
        session.log(Level::Error, operation, phase, detail);
    }
}

/// Write the closing summary and close the file.
pub fn finish(summary: &str) {
    if let Some(session) = SESSION.get() {
        session.finish(summary);
    }
}

/// The first log-write failure, for the interfaces to surface.
pub fn write_error() -> Option<String> {
    SESSION.get().and_then(|session| session.write_error())
}

/// Lines logged after `after` for the window's log view.
pub fn tail_after(after: u64) -> Option<Tail> {
    SESSION.get().map(|session| session.tail_after(after))
}

/// This session's log file.
pub fn session_path() -> Option<PathBuf> {
    SESSION.get().map(|session| session.path().to_path_buf())
}

/// Flatten an error and every cause into one line.
pub fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(" | caused by: ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` in UTC.
fn utc_timestamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_timestamp(now.as_secs(), now.subsec_millis())
}

fn format_timestamp(seconds: u64, millis: u32) -> String {
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        day_seconds / 3600,
        (day_seconds % 3600) / 60,
        day_seconds % 60
    )
}

/// Convert days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// Remove the oldest session logs, keeping room for the new one.
fn prune(directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut logs = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(LOG_PREFIX) && name.ends_with(".log")
        })
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    logs.sort();
    let excess = logs
        .len()
        .saturating_sub(MAX_SESSION_LOGS.saturating_sub(1));
    for path in logs.into_iter().take(excess) {
        let _ = fs::remove_file(path);
    }
}

/// A timestamped, process-unique file name.
fn unique_path(directory: &Path) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let stamp = format_timestamp(now.as_secs(), now.subsec_millis());
    let stamp = stamp
        .replace(['-', ':', '.'], "")
        .replace('T', "-")
        .replace('Z', "");
    let stem = format!("{LOG_PREFIX}{stamp}-{}", std::process::id());
    for index in 0..1000 {
        let name = if index == 0 {
            format!("{stem}.log")
        } else {
            format!("{stem}-{index}.log")
        };
        let path = directory.join(name);
        if !path.exists() {
            return path;
        }
    }
    directory.join(format!("{stem}-overflow.log"))
}

/// Keep each event on one physical line.
fn single_line(detail: &str) -> String {
    detail
        .chars()
        .map(|character| match character {
            '\r' | '\n' => ' ',
            '\0' => ' ',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn the_tail_is_bounded_and_reports_dropped_events() {
        let temp = TempDir::new().expect("temp directory");
        let session = Session::create(temp.path(), EntryPoint::Gui).expect("create session");
        let extra = 50;
        for index in 0..(MAX_TAIL_LINES + extra) {
            session.log(Level::Info, "test", "burst", &format!("e{index}"));
        }

        let tail = session.tail_after(0);

        assert_eq!(tail.lines.len(), MAX_TAIL_LINES);
        assert!(tail.dropped, "the early events were rotated out");
        assert_eq!(tail.next, (MAX_TAIL_LINES + extra + 1) as u64);
        assert!(
            tail.lines
                .last()
                .is_some_and(|line| line.ends_with(&format!("e{}", MAX_TAIL_LINES + extra - 1))),
            "{:?}",
            tail.lines.last()
        );
        let after = session.tail_after(tail.next);
        assert!(after.lines.is_empty());
        assert!(!after.dropped);
    }

    #[test]
    fn a_short_tail_keeps_everything_after_the_requested_point() {
        let temp = TempDir::new().expect("temp directory");
        let session = Session::create(temp.path(), EntryPoint::Gui).expect("create session");
        session.log(Level::Info, "extract", "package", "one");
        let first = session.tail_after(0);
        session.log(Level::Info, "extract", "package", "two");

        let rest = session.tail_after(first.next);

        assert!(!rest.dropped);
        assert_eq!(rest.lines.len(), 1);
        assert!(rest.lines[0].contains("extract package: two"));
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(format_timestamp(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_timestamp(1_700_000_000, 123),
            "2023-11-14T22:13:20.123Z"
        );
        assert_eq!(
            format_timestamp(1_709_164_800, 0),
            "2024-02-29T00:00:00.000Z"
        );
    }

    #[test]
    fn a_session_writes_start_events_and_end() {
        let temp = TempDir::new().expect("temp directory");
        let session = Session::create(temp.path(), EntryPoint::Cli).expect("create session");
        session.log(Level::Info, "extract", "package", "raw_base_package");
        session.log(
            Level::Error,
            "extract",
            "failed",
            "could not read one\nline",
        );
        session.finish("done");
        let text = fs::read_to_string(session.path()).expect("read log");

        assert!(text.contains("entry=cli"), "{text}");
        assert!(text.contains(&format!("version={}", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains("INFO  session start:"), "{text}");
        assert!(
            text.contains("INFO  extract package: raw_base_package"),
            "{text}"
        );
        assert!(
            text.contains("ERROR extract failed: could not read one line"),
            "{text}"
        );
        assert!(text.contains("INFO  session end: done"), "{text}");
        assert!(text.lines().count() == 4, "one line per event: {text}");
    }

    #[test]
    fn old_sessions_are_pruned() {
        let temp = TempDir::new().expect("temp directory");
        for index in 0..(MAX_SESSION_LOGS + 4) {
            fs::write(
                temp.path().join(format!("{LOG_PREFIX}{index:04}.log")),
                b"old",
            )
            .expect("write old log");
        }

        let session = Session::create(temp.path(), EntryPoint::Cli).expect("create session");

        let logs = fs::read_dir(temp.path())
            .expect("read folder")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".log"))
            .count();
        assert!(logs <= MAX_SESSION_LOGS, "{logs} logs remain");
        assert!(session.path().is_file());
    }

    #[test]
    fn concurrent_names_do_not_collide() {
        let temp = TempDir::new().expect("temp directory");
        let first = Session::create(temp.path(), EntryPoint::Cli).expect("first");
        let second = Session::create(temp.path(), EntryPoint::Gui).expect("second");

        assert_ne!(first.path(), second.path());
        assert!(first.path().is_file() && second.path().is_file());
    }

    #[test]
    fn the_size_cap_stops_writing_with_a_note() {
        let temp = TempDir::new().expect("temp directory");
        let session = Session::create(temp.path(), EntryPoint::Cli).expect("create session");
        let detail = "x".repeat(MAX_LOG_BYTES as usize / 4);
        for _ in 0..8 {
            session.log(Level::Info, "extract", "progress", &detail);
        }
        let text = fs::read_to_string(session.path()).expect("read log");
        assert!(text.contains("reached"), "{text}");
        assert!(
            text.len() as u64 <= MAX_LOG_BYTES + 256,
            "the log stayed near its cap"
        );
    }

    #[test]
    fn an_unwritable_folder_is_reported() {
        let temp = TempDir::new().expect("temp directory");
        let file = temp.path().join("blocked");
        fs::write(&file, b"not a folder").expect("write file");

        let error = Session::create(&file, EntryPoint::Cli).expect_err("cannot create");

        assert!(error.contains("log folder"), "{error}");
    }
}
