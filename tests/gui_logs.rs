//! The read-only log view, its clipboard action, and the logs folder button.

#![cfg(windows)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use tempfile::TempDir;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Controls::{EM_GETLINECOUNT, EM_LINEINDEX, EM_LINESCROLL};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetScrollInfo, SB_VERT, SCROLLINFO, SIF_PAGE, SIF_POS, SIF_RANGE, SendMessageW,
};

use common::gui as ui;
use promiliaen::gui::settings::{self, Settings};

const ID_LOG_VIEW: i32 = 151;
const ID_COPY_LOGS: i32 = 152;
const ID_OPEN_LOGS: i32 = 153;
const ID_LAUNCH: i32 = 141;
const ID_STATUS: i32 = 201;
const EM_GETFIRSTVISIBLELINE: u32 = 206;
const CF_UNICODETEXT: u32 = 13;

/// Clipboard tests in one binary share the system clipboard.
static CLIPBOARD: Mutex<()> = Mutex::new(());

fn control_text(window: HWND, id: i32) -> String {
    ui::control(window, id).map(ui::text).unwrap_or_default()
}

fn log_text(window: HWND) -> String {
    ui::control(window, ID_LOG_VIEW)
        .map(ui::long_text)
        .unwrap_or_default()
}

fn read_clipboard() -> Option<String> {
    for _ in 0..20 {
        if let Some(text) = read_clipboard_once() {
            return Some(text);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn read_clipboard_once() -> Option<String> {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let mut text = None;
        if !handle.is_null() {
            let pointer = GlobalLock(handle);
            if !pointer.is_null() {
                let units = pointer as *const u16;
                let mut length = 0;
                while *units.add(length) != 0 {
                    length += 1;
                }
                text = Some(String::from_utf16_lossy(std::slice::from_raw_parts(
                    units, length,
                )));
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
        text
    }
}

fn at_bottom(window: HWND) -> bool {
    let (position, page, maximum) = scroll_state(window);
    position + page as i32 >= maximum
}

fn scroll_state(window: HWND) -> (i32, u32, i32) {
    let mut info = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
        nMin: 0,
        nMax: 0,
        nPage: 0,
        nPos: 0,
        nTrackPos: 0,
    };
    if unsafe { GetScrollInfo(window, SB_VERT, &mut info) } == 0 {
        return (0, 0, 0);
    }
    (info.nPos, info.nPage, info.nMax)
}

fn first_visible(window: HWND) -> i32 {
    unsafe { SendMessageW(window, EM_GETFIRSTVISIBLELINE, 0, 0) as i32 }
}

fn scroll_to_bottom(window: HWND) {
    let lines = unsafe { SendMessageW(window, EM_GETLINECOUNT, 0, 0) } as isize;
    unsafe {
        SendMessageW(window, EM_LINESCROLL, 0, lines + 1);
    }
}

fn scroll_to_top(window: HWND) {
    unsafe {
        SendMessageW(window, EM_LINESCROLL, 0, -100_000);
    }
}

fn settings_with_game(game: &Path) -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("temp directory");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.to_path_buf()),
            translation_csv: None,
        },
    )
    .expect("save settings");
    (temp, settings_path)
}

#[test]
fn readiness_is_visible_and_saved_in_the_log() {
    let temp = TempDir::new().expect("temp directory");
    let settings_path = temp.path().join("settings.json");
    let state = temp.path().join("state");
    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until(
        "the readiness message in the log",
        Duration::from_secs(15),
        || log_text(window).contains("Choose a valid game folder first."),
    );
    let files = fs::read_dir(state.join("logs")).expect("logs folder");
    let contents = files
        .filter_map(Result::ok)
        .find_map(|entry| fs::read_to_string(entry.path()).ok())
        .expect("session log");
    assert!(contents.contains("Choose a valid game folder first."));
    ui::close_and_wait(&mut session, window);
}

#[test]
fn a_large_burst_keeps_the_view_bounded_and_copy_gets_the_saved_log() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let (settings_temp, settings_path) = settings_with_game(&game);
    let state = settings_temp.path().join("state");

    let mut session = ui::launch_with_vars(
        &settings_path,
        Some(&state),
        None,
        &[],
        &[("PROMILIAEN_GUI_LOG_BURST", "100000")],
    );
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_for_control(window, ID_OPEN_LOGS, Duration::from_secs(15))
        .expect("the log view was created");
    for id in [ID_LOG_VIEW, ID_COPY_LOGS, ID_OPEN_LOGS] {
        let control = ui::control(window, id);
        assert!(
            control.is_some_and(ui::enabled),
            "control {id}: present={} text={:?} enabled={:?}",
            control.is_some(),
            control.map(ui::text),
            control.map(ui::enabled)
        );
    }
    assert!(
        ui::control(window, ID_LAUNCH).is_some(),
        "Launch Game is visible"
    );

    ui::wait_until(
        "the burst to reach the view",
        Duration::from_secs(90),
        || log_text(window).contains("final synthetic error"),
    );
    let view = log_text(window);
    let lines = view.lines().count();
    assert!(
        lines <= promiliaen::diag::MAX_TAIL_LINES + 1,
        "the view retained {lines} lines"
    );
    assert!(
        !view.lines().any(|line| line.ends_with("test burst: e0")),
        "the first event was rotated out of the view"
    );
    let log = ui::control(window, ID_LOG_VIEW).expect("log view");
    assert!(
        at_bottom(log) && first_visible(log) > 0,
        "the view follows the newest events (first={}, scroll={:?})",
        first_visible(log),
        scroll_state(log)
    );

    // Copy while the window is still working with the burst.
    let _clipboard = CLIPBOARD
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    ui::click(ui::control(window, ID_COPY_LOGS).expect("copy button"));
    ui::wait_until("the copy to report", Duration::from_secs(30), || {
        control_text(window, ID_STATUS).contains("Copied")
    });
    ui::wait_until(
        "the copy result in the log",
        Duration::from_secs(15),
        || log_text(window).contains("Copied"),
    );
    let copied = read_clipboard().expect("the clipboard contains the log");
    assert!(
        copied.lines().any(|line| line.ends_with("test burst: e0")),
        "the copied text includes an event trimmed from the view"
    );
    assert!(
        copied.contains("final synthetic error"),
        "the copied text includes the final error"
    );
    assert!(
        copied.len() > view.len(),
        "the saved log is longer than the retained view"
    );
    ui::close_and_wait(&mut session, window);
}

#[test]
fn a_clipboard_failure_is_reported_and_retry_succeeds() {
    let _clipboard = CLIPBOARD
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let (settings_temp, settings_path) = settings_with_game(&game);
    let state = settings_temp.path().join("state");

    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_for_control(window, ID_OPEN_LOGS, Duration::from_secs(15))
        .expect("the log view was created");
    ui::wait_until("the first log lines", Duration::from_secs(15), || {
        !log_text(window).is_empty()
    });

    unsafe {
        assert_ne!(
            OpenClipboard(std::ptr::null_mut()),
            0,
            "the test takes the clipboard"
        );
    }
    ui::click(ui::control(window, ID_COPY_LOGS).expect("copy button"));
    ui::wait_until("the clipboard failure", Duration::from_secs(15), || {
        control_text(window, ID_STATUS).contains("could not be copied")
    });
    unsafe {
        CloseClipboard();
    }

    ui::click(ui::control(window, ID_COPY_LOGS).expect("copy button"));
    ui::wait_until("the retry to succeed", Duration::from_secs(15), || {
        control_text(window, ID_STATUS).contains("Copied")
    });
    let copied = read_clipboard();
    assert!(
        copied
            .as_deref()
            .is_some_and(|text| text.contains("session start")),
        "clipboard={copied:?} status={}",
        control_text(window, ID_STATUS)
    );
    ui::close_and_wait(&mut session, window);
}

#[test]
fn open_logs_folder_reports_the_session_folder() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let (settings_temp, settings_path) = settings_with_game(&game);
    let state = settings_temp.path().join("state");

    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_for_control(window, ID_OPEN_LOGS, Duration::from_secs(15))
        .expect("the log view was created");
    ui::click(ui::control(window, ID_OPEN_LOGS).expect("open logs button"));
    ui::wait_until("the folder message", Duration::from_secs(15), || {
        control_text(window, ID_STATUS).contains("Opened")
    });
    ui::wait_until(
        "the folder message in the log",
        Duration::from_secs(15),
        || log_text(window).contains("Opened"),
    );
    let logs = state.join("logs");
    assert!(
        control_text(window, ID_STATUS).contains(&logs.display().to_string()),
        "the message names the log folder: {}",
        control_text(window, ID_STATUS)
    );
    assert!(logs.is_dir(), "the log folder exists");
    ui::close_and_wait(&mut session, window);
}

#[test]
fn scrolling_up_preserves_the_visible_event_and_the_bottom_follows() {
    check_log_anchor("600", false);
}

#[test]
fn trimming_preserves_the_visible_event_and_the_bottom_follows() {
    check_log_anchor("1800", true);
}

fn check_log_anchor(burst: &str, trims: bool) {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let (settings_temp, settings_path) = settings_with_game(&game);
    let state = settings_temp.path().join("state");

    // A burst makes the view tall enough to scroll, and the broken executable
    // gives every later click a new pair of launch events.
    fs::write(game.join("AzurPromiliaJP.exe"), b"broken executable").expect("write executable");
    let mut session = ui::launch_with_vars(
        &settings_path,
        Some(&state),
        None,
        &[],
        &[("PROMILIAEN_GUI_LOG_BURST", burst)],
    );
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_for_control(window, ID_OPEN_LOGS, Duration::from_secs(15))
        .expect("the log view was created");
    ui::wait_until("the burst lines", Duration::from_secs(30), || {
        log_text(window).contains("final synthetic error")
    });
    let log = ui::control(window, ID_LOG_VIEW).expect("log view");

    scroll_to_bottom(log);
    assert!(
        at_bottom(log),
        "the view is scrolled to the end: {:?} first={}",
        scroll_state(log),
        first_visible(log)
    );
    scroll_to_top(log);
    assert_eq!(first_visible(log), 0, "the view is scrolled to the top");

    // The cached executable disappears after validation. Each subsequent
    // click adds events without asking Windows to run a synthetic binary.
    fs::remove_file(game.join("AzurPromiliaJP.exe")).expect("remove synthetic executable");
    unsafe {
        SendMessageW(log, EM_LINESCROLL, 0, 100);
    }
    let visible_event = || {
        let index = unsafe { SendMessageW(log, EM_LINEINDEX, first_visible(log) as usize, 0) };
        let units: Vec<_> = log_text(window)
            .encode_utf16()
            .skip(index as usize)
            .collect();
        String::from_utf16_lossy(&units)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let anchor = visible_event();
    assert!(anchor.contains("test burst: e"), "{anchor}");
    ui::click(ui::control(window, ID_LAUNCH).expect("launch button"));
    ui::wait_until(
        "the launch failure to reach the view",
        Duration::from_secs(15),
        || log_text(window).contains("launch failed"),
    );
    assert_eq!(
        visible_event(),
        anchor,
        "trimming retains the numbered entry in view"
    );
    if trims {
        assert!(
            first_visible(log) < 100,
            "the retained entry moved toward the start"
        );
    } else {
        assert_eq!(first_visible(log), 100);
    }

    scroll_to_bottom(log);
    assert!(at_bottom(log), "the view is scrolled to the end again");
    ui::click(ui::control(window, ID_LAUNCH).expect("launch button"));
    ui::wait_until(
        "the second failure to reach the view",
        Duration::from_secs(15),
        || log_text(window).matches("launch failed").count() == 2,
    );
    assert!(at_bottom(log), "following resumes on return to the bottom");
    ui::close_and_wait(&mut session, window);
}
