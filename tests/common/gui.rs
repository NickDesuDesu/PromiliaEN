//! Drive the desktop binary through Win32 for the GUI tests.
//!
//! The tests open the real `PromiliaEN-GUI.exe`, click its controls with
//! window messages, and read the controls back, so the workflow exercises the
//! shipped window rather than a mock.

#![allow(dead_code)]

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, EnumWindows, GetDlgItem, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    PostMessageW, SendMessageW, WM_CLOSE, WM_COMMAND, WM_GETTEXT, WM_GETTEXTLENGTH,
};

pub const IDOK: usize = 1;
pub const IDCANCEL: usize = 2;

/// A GUI process that is killed if a test fails before closing it.
pub struct Session {
    pub child: Child,
}

impl Session {
    /// Process identifier used to find the window.
    pub fn id(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Start the GUI with the given settings and, optionally, state and save
/// folders for its operations.
pub fn launch(settings_path: &Path, state_dir: Option<&Path>, save_dir: Option<&Path>) -> Session {
    launch_env(settings_path, state_dir, save_dir, &[])
}

/// Start the GUI with extra environment variables, for example the stand-in
/// output path used by the launch test.
pub fn launch_env(
    settings_path: &Path,
    state_dir: Option<&Path>,
    save_dir: Option<&Path>,
    extra: &[(&str, &Path)],
) -> Session {
    launch_with_vars(settings_path, state_dir, save_dir, extra, &[])
}

/// Start the GUI with path and plain-text environment overrides.
pub fn launch_with_vars(
    settings_path: &Path,
    state_dir: Option<&Path>,
    save_dir: Option<&Path>,
    paths: &[(&str, &Path)],
    vars: &[(&str, &str)],
) -> Session {
    let mut command = Command::new(env!("CARGO_BIN_EXE_PromiliaEN-GUI"));
    command
        .env("PROMILIAEN_SETTINGS_PATH", settings_path)
        .env("PROMILIAEN_GUI_SCALE", "1.0")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(state) = state_dir {
        command.env("PROMILIAEN_STATE_DIR", state);
    }
    if let Some(save) = save_dir {
        command.env("PROMILIAEN_GUI_SAVE_DIR", save);
    }
    for (name, value) in paths {
        command.env(name, value);
    }
    for (name, value) in vars {
        command.env(name, value);
    }
    Session {
        child: command.spawn().expect("start the GUI binary"),
    }
}

/// Wait until `condition` holds, polling the window.
pub fn wait_until(what: &str, timeout: Duration, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if condition() {
            return;
        }
        sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

/// Wait for the main window of `pid`.
pub fn wait_for_window(pid: u32, timeout: Duration) -> Option<HWND> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(window) = find_process_window(pid, true) {
            sleep(Duration::from_millis(150));
            return Some(window);
        }
        sleep(Duration::from_millis(100));
    }
    None
}

/// Find a dialog (window class `#32770`) owned by `pid`.
pub fn wait_for_dialog(pid: u32, timeout: Duration) -> Option<HWND> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(window) = find_process_window(pid, false) {
            return Some(window);
        }
        sleep(Duration::from_millis(100));
    }
    None
}

struct Search {
    pid: u32,
    dialog: bool,
    found: HWND,
}

fn find_process_window(pid: u32, main: bool) -> Option<HWND> {
    unsafe extern "system" fn callback(window: HWND, lparam: LPARAM) -> i32 {
        unsafe {
            let search = &mut *(lparam as *mut Search);
            let mut owner = 0u32;
            GetWindowThreadProcessId(window, &mut owner);
            if owner != search.pid {
                return 1;
            }
            let mut class = [0u16; 64];
            let length = windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW(
                window,
                class.as_mut_ptr(),
                class.len() as i32,
            );
            let name = String::from_utf16_lossy(&class[..length.max(0) as usize]);
            let matches = if search.dialog {
                name == "#32770"
            } else {
                name == "PromiliaEN.MainWindow" && IsWindowVisible(window) != 0
            };
            if matches {
                search.found = window;
                return 0;
            }
            1
        }
    }
    let mut search = Search {
        pid,
        dialog: !main,
        found: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(Some(callback), &mut search as *mut Search as LPARAM);
    }
    (!search.found.is_null()).then_some(search.found)
}

/// Child control by identifier.
pub fn control(parent: HWND, id: i32) -> Option<HWND> {
    let handle = unsafe { GetDlgItem(parent, id) };
    (!handle.is_null()).then_some(handle)
}

/// Wait until a control exists; the window is enumerable slightly before its
/// `WM_CREATE` handler has created every child.
pub fn wait_for_control(parent: HWND, id: i32, timeout: Duration) -> Option<HWND> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(handle) = control(parent, id) {
            return Some(handle);
        }
        sleep(Duration::from_millis(50));
    }
    None
}

/// Text of a window or control, read across processes.
pub fn text(window: HWND) -> String {
    let mut buffer = vec![0u16; 2048];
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

/// Text of a large control, such as the log view.
pub fn long_text(window: HWND) -> String {
    let length = unsafe { SendMessageW(window, WM_GETTEXTLENGTH, 0, 0) };
    let mut buffer = vec![0u16; length.max(0) as usize + 1];
    let copied = unsafe {
        SendMessageW(
            window,
            WM_GETTEXT,
            buffer.len(),
            buffer.as_mut_ptr() as isize,
        )
    };
    String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
}

/// Whether a control accepts input.
pub fn enabled(control: HWND) -> bool {
    unsafe { IsWindowEnabled(control) != 0 }
}

/// Activate a button without blocking on its handler.
pub fn click(button: HWND) {
    unsafe {
        PostMessageW(button, BM_CLICK, 0, 0);
    }
}

/// Send a dialog command (for example Save or Cancel).
pub fn command(dialog: HWND, id: usize) {
    unsafe {
        PostMessageW(dialog, WM_COMMAND, id, 0);
    }
}

/// Whether a dialog still exists.
pub fn is_window(window: HWND) -> bool {
    unsafe { IsWindow(window) != 0 }
}

/// Close the main window and wait for a clean exit.
pub fn close_and_wait(session: &mut Session, window: HWND) {
    unsafe {
        PostMessageW(window, WM_CLOSE, 0, 0);
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        match session.child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "the GUI exited with {status}");
                return;
            }
            Ok(None) => sleep(Duration::from_millis(100)),
            Err(error) => panic!("could not wait for the GUI: {error}"),
        }
    }
    panic!("the GUI did not exit after WM_CLOSE");
}
