//! Smoke checks for the desktop window.
//!
//! These tests build the real window (hidden for layout checks, visible for the
//! process check) and inspect it through Win32, so the shipped GUI is exercised
//! rather than a mock. They need an interactive Windows desktop.

#![cfg(windows)]

mod common;

use common::gui::wait_for_window;

use std::ffi::c_void;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, EnumWindows, GW_CHILD, GW_HWNDNEXT, GetClassLongPtrW, GetClassNameW, GetDlgItem,
    GetNextDlgTabItem, GetWindow, GetWindowThreadProcessId, ICON_BIG, IsWindow, PostMessageW,
    SPI_GETWORKAREA, SendMessageW, SystemParametersInfoW, WM_CLOSE, WM_COMMAND, WM_GETICON,
    WM_GETTEXT, WS_TABSTOP,
};

use promiliaen::catalog::{self, Row, RowKind};
use promiliaen::gui;
use promiliaen::gui::settings::{self, Settings};

const IDCANCEL: usize = 2;
const GAME_ID: i32 = 101;
const CATALOG_ID: i32 = 111;

fn versioned_title() -> String {
    format!("PromiliaEN - {}", env!("CARGO_PKG_VERSION"))
}

#[test]
fn the_layout_fits_at_100_125_and_150_percent() {
    let mut checked = Vec::new();
    for scale in [1.0_f64, 1.25, 1.5] {
        let report = gui::self_check(Some(scale)).expect("build the hidden window");
        assert_eq!(report.title, versioned_title());
        assert_eq!(
            report.tab_order,
            vec![GAME_ID, 102, CATALOG_ID, 112, 151, 152, 153]
        );
        assert_eq!(report.icon, (32, 32), "the icon entry chosen by the app");
        assert!(
            report.controls.iter().all(|control| control.inside),
            "every control fits at {scale}: {:?}",
            report.controls
        );
        assert!(
            report.scale <= scale + 1e-9,
            "the window grew past the requested {scale}"
        );
        if (report.scale - scale).abs() > 1e-9 {
            eprintln!(
                "scale {scale} does not fit this desktop; the window used {}",
                report.scale
            );
        }
        let expected_width = (f64::from(gui::layout::CLIENT_WIDTH) * report.scale).round() as i32;
        let expected_height = (f64::from(gui::layout::CLIENT_HEIGHT) * report.scale).round() as i32;
        assert!(
            report.client_width >= expected_width,
            "client {} is narrower than {expected_width} at {}",
            report.client_width,
            report.scale
        );
        assert!(
            report.client_height >= expected_height,
            "client {} is shorter than {expected_height} at {}",
            report.client_height,
            report.scale
        );
        let buttons = report
            .controls
            .iter()
            .filter(|control| control.class == "Button" && control.tabstop)
            .count();
        assert_eq!(buttons, 9, "every action has a tab stop");
        assert_eq!(
            report.tab_order,
            vec![GAME_ID, 102, CATALOG_ID, 112, 151, 152, 153],
            "with no selections, the browse controls and log actions are the tab stops"
        );
        checked.push(scale);
    }
    assert_eq!(checked, vec![1.0, 1.25, 1.5]);
}

#[test]
fn a_scale_larger_than_the_desktop_shrinks_to_fit() {
    let mut work = RECT::default();
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
    }
    let work_width = work.right - work.left;
    let work_height = work.bottom - work.top;
    assert!(
        work_width > 0 && work_height > 0,
        "the desktop reports no work area"
    );

    // A window a quarter larger than the work area cannot fit. The window must
    // keep every control inside its client instead of letting Windows clamp the
    // window on a small desktop (the 1024x768 runner does).
    let requested = ((f64::from(work_width) / f64::from(gui::layout::CLIENT_WIDTH))
        .max(f64::from(work_height) / f64::from(gui::layout::CLIENT_HEIGHT)))
        * 1.25;
    let report = gui::self_check(Some(requested)).expect("build the hidden window");

    assert!(
        report.scale < requested,
        "the window kept {} although the desktop cannot hold {requested}",
        report.scale
    );
    assert!(
        report.client_width <= work_width && report.client_height <= work_height,
        "the {}x{} client does not fit the {work_width}x{work_height} work area",
        report.client_width,
        report.client_height
    );
    assert!(
        report.controls.iter().all(|control| control.inside),
        "every control fits after shrinking: {:?}",
        report.controls
    );
}

#[test]
fn the_binary_opens_a_versioned_window_and_restores_both_paths() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    std::fs::write(game.join("AzurPromiliaJP.exe"), b"stub").expect("write executable");
    let catalog_path = temp.path().join("catalog.csv");
    std::fs::write(&catalog_path, catalog::render(&catalog_rows())).expect("write catalog");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: Some(catalog_path.clone()),
        },
    )
    .expect("save settings");

    let mut session = launch(&settings_path);
    let window =
        wait_for_window(session.child.id(), Duration::from_secs(15)).unwrap_or_else(|| {
            let _ = session.child.kill();
            panic!("the GUI did not open a window");
        });

    assert_eq!(window_text(window), versioned_title());
    // Wait for the startup patch check, which controls whether Install is a
    // tab stop when the window opens.
    wait_for_enabled(window, 132, Duration::from_secs(30));
    unsafe {
        assert_ne!(
            SendMessageW(window, WM_GETICON, ICON_BIG as usize, 0),
            0,
            "the window has no big icon"
        );
        assert_ne!(
            GetClassLongPtrW(window, -14),
            0,
            "the window class has no icon"
        );
    }
    assert_eq!(
        find_window(window, GAME_ID).map(window_text),
        Some(game.display().to_string())
    );
    assert_eq!(
        find_window(window, CATALOG_ID).map(window_text),
        Some(catalog_path.display().to_string())
    );
    assert_eq!(
        tab_stop_children(window),
        12,
        "every control has a tab stop"
    );
    assert_eq!(
        tab_order(window),
        vec![
            GAME_ID, 102, CATALOG_ID, 112, 121, 122, 132, 151, 152, 153, 141
        ],
        "the enabled actions follow the browse controls"
    );

    close_and_wait(&mut session.child, window);
    let reloaded = settings::load(&settings_path);
    assert_eq!(reloaded.settings.game_dir, Some(game));
    assert_eq!(reloaded.settings.translation_csv, Some(catalog_path));
}

#[test]
fn missing_or_corrupt_settings_open_a_clean_window() {
    for contents in [None, Some("{not json")] {
        let temp = TempDir::new().expect("temp directory");
        let settings_path = temp.path().join("settings.json");
        if let Some(contents) = contents {
            std::fs::write(&settings_path, contents).expect("write corrupt settings");
        }

        let mut session = launch(&settings_path);
        let window =
            wait_for_window(session.child.id(), Duration::from_secs(15)).unwrap_or_else(|| {
                let _ = session.child.kill();
                panic!("the GUI did not open a window for {contents:?}");
            });

        assert_eq!(window_text(window), versioned_title());
        assert_eq!(
            find_window(window, GAME_ID).map(window_text),
            Some(String::new()),
            "no stale game path with {contents:?}"
        );
        assert_eq!(
            find_window(window, CATALOG_ID).map(window_text),
            Some(String::new()),
            "no stale catalog path with {contents:?}"
        );

        close_and_wait(&mut session.child, window);
    }
}

fn catalog_rows() -> Vec<Row> {
    let mut row = Row::new(
        RowKind::Table,
        "guide",
        "1001",
        "",
        "guide:1001",
        common::TABLE_SOURCES[0],
    );
    row.translation = "Quest start".to_owned();
    vec![row]
}

#[test]
fn cancelling_a_picker_keeps_the_previous_selection() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    std::fs::write(game.join("AzurPromiliaJP.exe"), b"stub").expect("write executable");
    let catalog_path = temp.path().join("catalog.csv");
    std::fs::write(&catalog_path, catalog::render(&catalog_rows())).expect("write catalog");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: Some(catalog_path.clone()),
        },
    )
    .expect("save settings");
    let before = std::fs::read(&settings_path).expect("read settings");

    let mut session = launch(&settings_path);
    let window =
        wait_for_window(session.child.id(), Duration::from_secs(15)).unwrap_or_else(|| {
            let _ = session.child.kill();
            panic!("the GUI did not open a window");
        });

    for (id, expected) in [(102, &game), (112, &catalog_path)] {
        let browse = control(window, id).expect("browse button");
        unsafe {
            PostMessageW(browse, BM_CLICK, 0, 0);
        }
        let dialog =
            wait_for_dialog(session.child.id(), Duration::from_secs(10)).unwrap_or_else(|| {
                let _ = session.child.kill();
                panic!("the picker did not open for control {id}");
            });
        unsafe {
            PostMessageW(dialog, WM_COMMAND, IDCANCEL as usize, 0);
        }
        wait_for_dialog_to_close(dialog, Duration::from_secs(10));

        let edit = if id == 102 { GAME_ID } else { CATALOG_ID };
        assert_eq!(
            control(window, edit).map(window_text),
            Some(expected.display().to_string()),
            "cancelling the picker must keep the previous selection"
        );
    }

    close_and_wait(&mut session.child, window);
    assert_eq!(
        std::fs::read(&settings_path).expect("read settings"),
        before,
        "cancelling a picker must not rewrite the settings"
    );
}

#[test]
fn a_moved_file_leaves_the_other_selection_usable() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    std::fs::write(game.join("AzurPromiliaJP.exe"), b"stub").expect("write executable");
    let missing_catalog = temp.path().join("moved-away.csv");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: Some(missing_catalog.clone()),
        },
    )
    .expect("save settings");

    let mut session = launch(&settings_path);
    let window =
        wait_for_window(session.child.id(), Duration::from_secs(15)).unwrap_or_else(|| {
            let _ = session.child.kill();
            panic!("the GUI did not open a window");
        });

    assert_eq!(
        control(window, GAME_ID).map(window_text),
        Some(game.display().to_string()),
        "the valid game folder stays selected"
    );
    assert_eq!(
        control(window, CATALOG_ID).map(window_text),
        Some(missing_catalog.display().to_string()),
        "the remembered CSV stays visible so it can be corrected"
    );
    let note = control(window, 113).map(window_text).unwrap_or_default();
    assert!(note.contains("does not exist"), "{note}");

    close_and_wait(&mut session.child, window);
}

fn wait_for_enabled(parent: HWND, id: i32, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(control) = control(parent, id) {
            if unsafe { IsWindowEnabled(control) } != 0 {
                return true;
            }
        }
        sleep(Duration::from_millis(100));
    }
    false
}

fn control(parent: HWND, id: i32) -> Option<HWND> {
    let handle = unsafe { GetDlgItem(parent, id) };
    (!handle.is_null()).then_some(handle)
}

fn wait_for_dialog(pid: u32, timeout: Duration) -> Option<HWND> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(dialog) = find_process_dialog(pid) {
            return Some(dialog);
        }
        sleep(Duration::from_millis(100));
    }
    None
}

fn wait_for_dialog_to_close(dialog: HWND, timeout: Duration) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if unsafe { IsWindow(dialog) } == 0 {
            return;
        }
        sleep(Duration::from_millis(100));
    }
}

struct DialogSearch {
    pid: u32,
    found: HWND,
}

fn find_process_dialog(pid: u32) -> Option<HWND> {
    unsafe extern "system" fn callback(window: HWND, lparam: LPARAM) -> i32 {
        unsafe {
            let search = &mut *(lparam as *mut DialogSearch);
            let mut owner = 0u32;
            GetWindowThreadProcessId(window, &mut owner);
            if owner != search.pid {
                return 1;
            }
            let mut class = [0u16; 64];
            let length = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
            let name = String::from_utf16_lossy(&class[..length.max(0) as usize]);
            if name == "#32770" {
                search.found = window;
                return 0;
            }
            1
        }
    }
    let mut search = DialogSearch {
        pid,
        found: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(callback), &mut search as *mut DialogSearch as LPARAM);
    }
    (!search.found.is_null()).then_some(search.found)
}

/// A GUI process that is killed if a test fails before closing it.
struct Session {
    child: Child,
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn launch(settings_path: &Path) -> Session {
    let child = Command::new(env!("CARGO_BIN_EXE_PromiliaEN-GUI"))
        .env("PROMILIAEN_SETTINGS_PATH", settings_path)
        .env(
            "PROMILIAEN_STATE_DIR",
            settings_path.with_extension("state"),
        )
        .env("PROMILIAEN_GUI_SCALE", "1.0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the GUI binary");
    Session { child }
}

fn window_text(window: HWND) -> String {
    // GetWindowText only reads captions across processes; WM_GETTEXT is
    // marshalled by the system and also returns child-control text.
    let mut buffer = vec![0u16; 1024];
    let length = unsafe {
        SendMessageW(
            window,
            WM_GETTEXT,
            buffer.len(),
            buffer.as_mut_ptr() as isize,
        )
    };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

/// Find a child control by identifier: `None` searches every child.
fn find_window(parent: HWND, id: i32) -> Option<HWND> {
    let mut child = unsafe { GetWindow(parent, GW_CHILD) };
    while !child.is_null() {
        if id == 0
            || unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(child) } == id
        {
            return Some(child);
        }
        child = unsafe { GetWindow(child, GW_HWNDNEXT) };
    }
    None
}

fn tab_order(parent: HWND) -> Vec<i32> {
    let mut order = Vec::new();
    let mut current = unsafe { GetNextDlgTabItem(parent, std::ptr::null_mut(), 0) };
    while !current.is_null() && order.len() < 32 {
        let id = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(current) };
        if order.contains(&id) {
            break;
        }
        order.push(id);
        current = unsafe { GetNextDlgTabItem(parent, current, 0) };
    }
    order
}
fn tab_stop_children(parent: HWND) -> usize {
    let mut count = 0;
    let mut child = unsafe { GetWindow(parent, GW_CHILD) };
    while !child.is_null() {
        let style =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(child, -16) }
                as u32;
        if style & WS_TABSTOP != 0 {
            count += 1;
        }
        child = unsafe { GetWindow(child, GW_HWNDNEXT) };
    }
    count
}

fn close_and_wait(child: &mut Child, window: HWND) {
    unsafe {
        PostMessageW(window, WM_CLOSE, 0, 0);
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        match child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "the GUI exited with {status}");
                return;
            }
            Ok(None) => sleep(Duration::from_millis(100)),
            Err(error) => panic!("could not wait for the GUI: {error}"),
        }
    }
    let _ = child.kill();
    panic!("the GUI did not exit after WM_CLOSE");
}
