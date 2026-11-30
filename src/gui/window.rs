//! The PromiliaEN desktop window.
//!
//! A fixed-size window with native Win32 controls, so the shipped app needs
//! nothing beyond Windows itself. Step 1 selects the game folder and Step 2
//! the translation CSV; both selections are validated, remembered in
//! [`super::settings`], and restored on the next launch. Layout comes from
//! [`super::layout`] so every display scale places the same controls.
//!
//! `self_check` builds the same window without showing it and returns the
//! title, icon, tab order, and control rectangles. The smoke test uses it at
//! 100% and 150% scaling; the product binary exposes it as `--self-check`.

use std::ffi::{OsString, c_void};
use std::fmt;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    GetLastError, GlobalFree, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, CreateFontW, DC_BRUSH, DEFAULT_CHARSET,
    DEFAULT_PITCH, DeleteObject, FW_NORMAL, FW_SEMIBOLD, GetStockObject, GetSysColorBrush, HFONT,
    InvalidateRect, OPAQUE, OUT_DEFAULT_PRECIS, SetBkColor, SetBkMode, SetDCBrushColor,
    SetTextColor, UpdateWindow,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::SystemServices::{SS_CENTER, SS_CENTERIMAGE, SS_LEFT, SS_NOPREFIX};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::{
    EM_GETFIRSTVISIBLELINE, EM_GETSEL, EM_LINEFROMCHAR, EM_LINEINDEX, EM_LINESCROLL,
    EM_SCROLLCARET, EM_SETLIMITTEXT, EM_SETSEL,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem,
    GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, VK_RETURN};
use windows_sys::Win32::UI::Shell::{
    BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
    SHGetPathFromIDListW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, BN_CLICKED, CREATESTRUCTW, CreateIconFromResourceEx, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE,
    ES_READONLY, GW_CHILD, GW_HWNDNEXT, GWLP_USERDATA, GetClassLongPtrW, GetClientRect,
    GetDlgCtrlID, GetMessageW, GetNextDlgTabItem, GetScrollInfo, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, ICON_BIG, ICON_SMALL, IDC_ARROW, IsDialogMessageW, KillTimer,
    LoadCursorW, MB_ICONERROR, MB_OK, MSG, MessageBoxW, MoveWindow, PostMessageW, PostQuitMessage,
    RegisterClassW, SB_VERT, SCROLLINFO, SIF_PAGE, SIF_POS, SIF_RANGE, SPI_GETWORKAREA, SW_SHOW,
    SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW,
    SetClassLongPtrW, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, UnregisterClassW, WINDOW_STYLE, WM_CLOSE, WM_COMMAND,
    WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_GETICON, WM_GETTEXTLENGTH,
    WM_KEYDOWN, WM_NCCREATE, WM_SETFONT, WM_SETICON, WM_SETREDRAW, WM_TIMER, WNDCLASSW, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

use crate::config::ProcessEnvironment;
use crate::diag;
use crate::gui::icon;
use crate::gui::layout::{CLIENT_HEIGHT, CLIENT_WIDTH, Layout};
use crate::gui::settings::{self, Settings};
use crate::gui::status::PatchWatcher;
use crate::gui::validate::{self, CatalogFile, GameFolder, PatchReadiness, Problem};
use crate::ops::{PatchStatus, Store};
use crate::unitycn::{self, KeyError};

const WINDOW_CLASS: &str = "PromiliaEN.MainWindow";
const WINDOW_TITLE: &str = concat!("PromiliaEN - ", env!("CARGO_PKG_VERSION"));
const BODY_POINT_SIZE: f64 = 9.0;
/// Argument the launcher receives from the game shortcut.
const LAUNCH_ARGUMENT: &str = "-start=azurpromilia_launcher";

const ID_GAME_HEADING: i32 = 100;
const ID_GAME_PATH: i32 = 101;
const ID_GAME_BROWSE: i32 = 102;
const ID_GAME_NOTE: i32 = 103;
const ID_CATALOG_HEADING: i32 = 110;
const ID_CATALOG_PATH: i32 = 111;
const ID_CATALOG_BROWSE: i32 = 112;
const ID_CATALOG_NOTE: i32 = 113;
const ID_EXTRACT: i32 = 121;
const ID_UPDATE: i32 = 122;
const ID_INSTALL_HEADING: i32 = 130;
const ID_INSTALL_NOTE: i32 = 131;
const ID_INSTALL: i32 = 132;
const ID_RESTORE: i32 = 133;
const ID_TRANSLATION_STATUS: i32 = 134;
const ID_LAUNCH: i32 = 141;
const ID_LAUNCH_STATUS: i32 = 142;
const ID_LOG_VIEW: i32 = 151;
const ID_COPY_LOGS: i32 = 152;
const ID_OPEN_LOGS: i32 = 153;
const ID_STATUS: i32 = 201;
const WM_APP_TASK_DONE: u32 = 0x8000 + 1;
const WM_APP_CHECK_DONE: u32 = 0x8000 + 2;
const LOG_TIMER: usize = 1;
const LOG_TIMER_MS: u32 = 150;
const CF_UNICODETEXT: u32 = 13;

const SECTION_BLUE: u32 = 0x00ffedda; // RGB(218, 237, 255)
const BODY_INK: u32 = 0x00452e19; // RGB(25, 46, 69)
const NOTE_COLOR: u32 = 164; // RGB(164, 0, 0), dark red.

/// Start the desktop app and run its message loop.
pub fn run() -> Result<ExitCode, String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let log_start = diag::start(diag::EntryPoint::Gui);
    let loaded = settings::load_default(&ProcessEnvironment);
    match &loaded.path {
        Ok(path) => diag::info("settings", "load", &format!("{}", path.display())),
        Err(error) => diag::warn("settings", "load", error),
    }
    if let Some(warning) = &loaded.warning {
        diag::warn("settings", "load", warning);
    }
    let mut app = Box::new(App::new(loaded, true, None));
    if let Err(error) = log_start {
        app.log_problem = Some(error);
    }
    app.prepare();
    create_window(&mut app)?;
    app.show();
    let code = message_loop(&app)?;
    app.cleanup();
    unregister_window_class();
    diag::finish("the window closed");
    if let Some(error) = diag::write_error() {
        eprintln!("Warning: {error}");
    }
    Ok(code)
}

/// Build the window without showing it and report what the smoke test needs.
pub fn self_check(scale: Option<f64>) -> Result<SelfCheck, String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut app = Box::new(App::new(
        settings::Loaded {
            settings: Settings::default(),
            path: Err("self-check does not save settings".to_owned()),
            warning: None,
        },
        false,
        Some(scale.unwrap_or_else(app_scale)),
    ));
    app.prepare();
    create_window(&mut app)?;
    app.fit();
    let report = app.describe_window();
    unsafe {
        DestroyWindow(app.window);
        unregister_window_class();
    }
    app.cleanup();
    report
}

/// Remove the window class so a later self-check starts from a clean process
/// state, including a fresh icon.
fn unregister_window_class() {
    let class_name = wide(WINDOW_CLASS);
    unsafe {
        UnregisterClassW(class_name.as_ptr(), GetModuleHandleW(std::ptr::null()));
    }
}

fn app_scale() -> f64 {
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
}

struct App {
    window: HWND,
    controls: Controls,
    settings: Settings,
    settings_path: Option<PathBuf>,
    persist_settings: bool,
    forced_scale: Option<f64>,
    scale: f64,
    body_font: HFONT,
    heading_font: HFONT,
    log_font: HFONT,
    last_translation_status: String,
    icon: Option<HICON>,
    game: Option<GameFolder>,
    catalog: Option<CatalogFile>,
    game_problem: Option<Problem>,
    catalog_problem: Option<Problem>,
    settings_warning: Option<String>,
    save_problem: Option<String>,
    log_problem: Option<String>,
    patch: PatchWatcher,
    last_readiness: Option<validate::Readiness>,
    log_seq: u64,
    log_lines: Vec<String>,
    busy: Option<&'static str>,
    pending: Option<Arc<Mutex<Option<TaskOutcome>>>>,
    pending_check: Option<Arc<Mutex<Option<(u64, Result<PatchStatus, String>)>>>>,
    last_message: Option<String>,
    status: String,
}

type HICON = *mut c_void;

/// A background task started from the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskKind {
    Extract,
    Update,
    Apply,
    Restore,
}

impl TaskKind {
    fn label(self) -> &'static str {
        match self {
            Self::Extract => "Extract CSV",
            Self::Update => "Update CSV",
            Self::Apply => "Install Translation",
            Self::Restore => "Restore Original Files",
        }
    }

    fn progress(self) -> &'static str {
        match self {
            Self::Extract => "Extracting the Japanese catalog...",
            Self::Update => "Carrying translations into a new catalog...",
            Self::Apply => "Installing the translation...",
            Self::Restore => "Restoring the original files...",
        }
    }
}

/// What a background task produced, handed back through the window queue.
struct TaskOutcome {
    kind: TaskKind,
    result: Result<String, String>,
    selected_csv: Option<PathBuf>,
}

#[derive(Clone, Copy, Default)]
struct Controls {
    game_heading: HWND,
    game_path: HWND,
    game_browse: HWND,
    game_note: HWND,
    catalog_heading: HWND,
    catalog_path: HWND,
    catalog_browse: HWND,
    catalog_note: HWND,
    extract: HWND,
    update: HWND,
    install_heading: HWND,
    install_note: HWND,
    install: HWND,
    restore: HWND,
    translation_status: HWND,
    log_view: HWND,
    copy_logs: HWND,
    open_logs: HWND,
    launch: HWND,
    launch_status: HWND,
    status: HWND,
}

impl App {
    fn new(loaded: settings::Loaded, persist_settings: bool, forced_scale: Option<f64>) -> Self {
        let settings_path = match &loaded.path {
            Ok(path) => Some(path.clone()),
            Err(_) => None,
        };
        let mut app = Self {
            window: std::ptr::null_mut(),
            controls: Controls::default(),
            settings: loaded.settings,
            settings_path,
            persist_settings,
            forced_scale,
            scale: forced_scale.unwrap_or(1.0),
            body_font: std::ptr::null_mut(),
            heading_font: std::ptr::null_mut(),
            log_font: std::ptr::null_mut(),
            last_translation_status: String::new(),
            icon: None,
            game: None,
            catalog: None,
            game_problem: None,
            catalog_problem: None,
            settings_warning: loaded.warning,
            save_problem: None,
            log_problem: None,
            patch: PatchWatcher::default(),
            last_readiness: None,
            log_seq: 0,
            log_lines: Vec::new(),
            busy: None,
            pending: None,
            pending_check: None,
            last_message: None,
            status: String::new(),
        };
        app.refresh_validation();
        app
    }

    /// Create the icon and fonts that depend on the display scale.
    fn prepare(&mut self) {
        self.icon = create_icon();
        self.scale = self
            .forced_scale
            .unwrap_or_else(|| display_scale(self.window));
        self.create_fonts();
    }

    fn create_fonts(&mut self) {
        if !self.body_font.is_null() {
            unsafe {
                DeleteObject(self.body_font as *mut c_void);
            }
        }
        if !self.heading_font.is_null() {
            unsafe {
                DeleteObject(self.heading_font as *mut c_void);
            }
        }
        if !self.log_font.is_null() {
            unsafe {
                DeleteObject(self.log_font as *mut c_void);
            }
        }
        self.log_font = make_font(self.scale * (10.5 / BODY_POINT_SIZE), FW_NORMAL);
        self.body_font = make_font(self.scale, FW_NORMAL);
        self.heading_font = make_font(self.scale, FW_SEMIBOLD);
    }

    /// Release the GDI and icon handles owned by the window.
    fn cleanup(&mut self) {
        unsafe {
            if let Some(icon) = self.icon.take() {
                DestroyIcon(icon);
            }
            if !self.body_font.is_null() {
                DeleteObject(self.body_font as *mut c_void);
                self.body_font = std::ptr::null_mut();
            }
            if !self.heading_font.is_null() {
                DeleteObject(self.heading_font as *mut c_void);
                self.heading_font = std::ptr::null_mut();
            }
            if !self.log_font.is_null() {
                DeleteObject(self.log_font as *mut c_void);
                self.log_font = std::ptr::null_mut();
            }
        }
    }

    fn show(&mut self) {
        self.fit();
        unsafe {
            ShowWindow(self.window, SW_SHOW);
            UpdateWindow(self.window);
        }
    }

    /// Size the window so its client area matches the logical layout.
    ///
    /// A requested scale (`PROMILIAEN_GUI_SCALE` or `--scale`) is a cap, not a
    /// promise: when the fixed layout would be larger than the desktop, the
    /// window shrinks until it fits. Otherwise Windows clamps the window itself
    /// on small desktops and the controls sit outside the visible client.
    fn fit(&mut self) {
        unsafe {
            let mut work = RECT::default();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut c_void, 0);
            let work_width = work.right - work.left;
            let work_height = work.bottom - work.top;
            if work_width > 0 && work_height > 0 {
                let mut outer = RECT {
                    left: 0,
                    top: 0,
                    right: (CLIENT_WIDTH as f64 * self.scale).round() as i32,
                    bottom: (CLIENT_HEIGHT as f64 * self.scale).round() as i32,
                };
                AdjustWindowRectExForDpi(
                    &mut outer,
                    window_style(),
                    0,
                    0,
                    (self.scale * 96.0).round() as u32,
                );
                let ratio = (work_width as f64 / (outer.right - outer.left) as f64)
                    .min(work_height as f64 / (outer.bottom - outer.top) as f64)
                    .min(1.0);
                if ratio < 1.0 {
                    self.scale *= ratio * 0.99;
                    self.create_fonts();
                    self.apply_fonts();
                    self.relayout();
                }
            }
            let (width, height) = Layout::client_size(self.scale);
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let style = window_style();
            AdjustWindowRectExForDpi(&mut rect, style, 0, 0, (self.scale * 96.0).round() as u32);
            let outer_width = rect.right - rect.left;
            let outer_height = rect.bottom - rect.top;
            let x = work.left + ((work_width - outer_width) / 2).max(0);
            let y = work.top + ((work_height - outer_height) / 2).max(0);
            SetWindowPos(
                self.window,
                std::ptr::null_mut(),
                x,
                y,
                outer_width,
                outer_height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn startup(&mut self, window: HWND) {
        self.window = window;
        if let Some(icon) = self.icon {
            unsafe {
                SendMessageW(window, WM_SETICON, ICON_BIG as WPARAM, icon as LPARAM);
                SendMessageW(window, WM_SETICON, ICON_SMALL as WPARAM, icon as LPARAM);
                SetClassLongPtrW(window, -14, icon as isize); // GCLP_HICON
            }
        }
        let layout = Layout::for_scale(self.scale);
        let parent = window;
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            self.controls.game_heading = create_control(
                parent,
                instance,
                ID_GAME_HEADING,
                "STATIC",
                "Step 1 — Select Game Path",
                static_style(),
                layout.game_heading,
            );
            self.controls.game_path = create_control(
                parent,
                instance,
                ID_GAME_PATH,
                "EDIT",
                "",
                edit_style(),
                layout.game_path,
            );
            self.controls.game_browse = create_control(
                parent,
                instance,
                ID_GAME_BROWSE,
                "BUTTON",
                "Browse…",
                button_style(),
                layout.game_browse,
            );
            self.controls.game_note = create_control(
                parent,
                instance,
                ID_GAME_NOTE,
                "STATIC",
                "",
                static_style(),
                layout.game_note,
            );
            self.controls.catalog_heading = create_control(
                parent,
                instance,
                ID_CATALOG_HEADING,
                "STATIC",
                "Step 2 — Select Translation CSV",
                static_style(),
                layout.catalog_heading,
            );
            self.controls.catalog_path = create_control(
                parent,
                instance,
                ID_CATALOG_PATH,
                "EDIT",
                "",
                edit_style(),
                layout.catalog_path,
            );
            self.controls.catalog_browse = create_control(
                parent,
                instance,
                ID_CATALOG_BROWSE,
                "BUTTON",
                "Browse…",
                button_style(),
                layout.catalog_browse,
            );
            self.controls.catalog_note = create_control(
                parent,
                instance,
                ID_CATALOG_NOTE,
                "STATIC",
                "",
                static_style(),
                layout.catalog_note,
            );
            self.controls.extract = create_control(
                parent,
                instance,
                ID_EXTRACT,
                "BUTTON",
                "Extract CSV",
                button_style(),
                layout.extract,
            );
            self.controls.update = create_control(
                parent,
                instance,
                ID_UPDATE,
                "BUTTON",
                "Update CSV",
                button_style(),
                layout.update,
            );
            self.controls.install_heading = create_control(
                parent,
                instance,
                ID_INSTALL_HEADING,
                "STATIC",
                "Step 3 — Install Translation",
                static_style(),
                layout.install_heading,
            );
            self.controls.install_note = create_control(
                parent,
                instance,
                ID_INSTALL_NOTE,
                "STATIC",
                "Close the game and launcher before installing.",
                static_style() & !WS_VISIBLE,
                layout.install_note,
            );
            self.controls.translation_status = create_control(
                parent,
                instance,
                ID_TRANSLATION_STATUS,
                "STATIC",
                "",
                static_style() & !WS_VISIBLE,
                layout.translation_status,
            );
            self.controls.install = create_control(
                parent,
                instance,
                ID_INSTALL,
                "BUTTON",
                "Install Translation",
                button_style(),
                layout.install,
            );
            self.controls.restore = create_control(
                parent,
                instance,
                ID_RESTORE,
                "BUTTON",
                "Restore Original Files",
                button_style(),
                layout.restore,
            );
            self.controls.launch_status = create_control(
                parent,
                instance,
                ID_LAUNCH_STATUS,
                "STATIC",
                "",
                WS_CHILD | WS_VISIBLE | SS_CENTER | SS_CENTERIMAGE | SS_NOPREFIX,
                layout.launch_status,
            );
            self.controls.launch = create_control(
                parent,
                instance,
                ID_LAUNCH,
                "BUTTON",
                "Launch Game",
                button_style(),
                layout.launch,
            );
            self.controls.status = create_control(
                parent,
                instance,
                ID_STATUS,
                "EDIT",
                "",
                log_style() & !(WS_BORDER | WS_VISIBLE | WS_TABSTOP),
                layout.status,
            );
            self.controls.log_view = create_control(
                parent,
                instance,
                ID_LOG_VIEW,
                "EDIT",
                "",
                log_style(),
                layout.log_view,
            );
            SendMessageW(self.controls.log_view, EM_SETLIMITTEXT, 0, 0);
            self.controls.copy_logs = create_control(
                parent,
                instance,
                ID_COPY_LOGS,
                "BUTTON",
                "Copy Logs",
                button_style(),
                layout.copy_logs,
            );
            self.controls.open_logs = create_control(
                parent,
                instance,
                ID_OPEN_LOGS,
                "BUTTON",
                "Open Logs Folder",
                button_style(),
                layout.open_logs,
            );
            self.order_controls();
            self.apply_fonts();
            self.refresh_controls();
            SetTimer(window, LOG_TIMER, LOG_TIMER_MS, None);
        }
        self.start_patch_check();
        self.start_log_burst();
    }

    /// Emit a synthetic burst for the window's log test, when requested.
    fn start_log_burst(&self) {
        let Ok(count) = std::env::var("PROMILIAEN_GUI_LOG_BURST") else {
            return;
        };
        let Ok(count) = count.trim().parse::<usize>() else {
            return;
        };
        if count == 0 {
            return;
        }
        // Optional pacing leaves time to exercise scrolling during a live burst.
        let delay_ms = std::env::var("PROMILIAEN_GUI_LOG_BATCH_DELAY_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        std::thread::spawn(move || {
            for index in 0..count {
                if delay_ms > 0 && index > 0 && index % 64 == 0 {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                diag::info("test", "burst", &format!("e{index}"));
            }
            diag::failure("test", "burst", "final synthetic error");
        });
    }

    /// Put the controls in reading order from top to bottom in the Z order.
    ///
    /// Tab traversal follows the Z order, so this fixes the keyboard sequence
    /// independently of the order the controls were created in.
    fn order_controls(&self) {
        let reading_order = [
            self.controls.launch,
            self.controls.launch_status,
            self.controls.open_logs,
            self.controls.copy_logs,
            self.controls.log_view,
            self.controls.status,
            self.controls.restore,
            self.controls.install,
            self.controls.install_note,
            self.controls.translation_status,
            self.controls.install_heading,
            self.controls.update,
            self.controls.extract,
            self.controls.catalog_note,
            self.controls.catalog_browse,
            self.controls.catalog_path,
            self.controls.catalog_heading,
            self.controls.game_note,
            self.controls.game_browse,
            self.controls.game_path,
            self.controls.game_heading,
        ];
        for control in reading_order {
            if control.is_null() {
                continue;
            }
            unsafe {
                SetWindowPos(
                    control,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn apply_fonts(&self) {
        let fonts = [
            (self.controls.game_heading, self.heading_font),
            (self.controls.catalog_heading, self.heading_font),
            (self.controls.game_path, self.body_font),
            (self.controls.game_browse, self.body_font),
            (self.controls.game_note, self.body_font),
            (self.controls.catalog_path, self.body_font),
            (self.controls.catalog_browse, self.body_font),
            (self.controls.catalog_note, self.body_font),
            (self.controls.extract, self.body_font),
            (self.controls.update, self.body_font),
            (self.controls.install_heading, self.heading_font),
            (self.controls.translation_status, self.body_font),
            (self.controls.install_note, self.body_font),
            (self.controls.install, self.body_font),
            (self.controls.restore, self.body_font),
            (self.controls.log_view, self.log_font),
            (self.controls.copy_logs, self.body_font),
            (self.controls.open_logs, self.body_font),
            (self.controls.launch, self.body_font),
            (self.controls.launch_status, self.heading_font),
            (self.controls.status, self.body_font),
        ];
        for (control, font) in fonts {
            if control.is_null() || font.is_null() {
                continue;
            }
            unsafe {
                SendMessageW(control, WM_SETFONT, font as WPARAM, 1);
            }
        }
    }

    fn refresh_validation(&mut self) {
        self.game = None;
        self.game_problem = None;
        self.catalog = None;
        self.catalog_problem = None;
        if let Some(path) = &self.settings.game_dir {
            match validate::check_game_folder(path) {
                Ok(folder) => {
                    diag::info(
                        "game",
                        "validate",
                        &format!(
                            "{} (data {}, executable {})",
                            folder.root.display(),
                            folder.data_dir.display(),
                            if folder.executable_found {
                                "found"
                            } else {
                                "missing"
                            }
                        ),
                    );
                    self.game = Some(folder);
                }
                Err(problem) => {
                    diag::warn("game", "validate", &problem.detail);
                    self.game_problem = Some(problem);
                }
            }
        }
        if let Some(path) = &self.settings.translation_csv {
            match validate::check_catalog(path) {
                Ok(catalog) => {
                    diag::info(
                        "csv",
                        "validate",
                        &format!(
                            "{}: {} rows, {} translated",
                            catalog.path.display(),
                            catalog.rows,
                            catalog.translated
                        ),
                    );
                    self.catalog = Some(catalog);
                }
                Err(problem) => {
                    diag::warn("csv", "validate", &problem.detail);
                    self.catalog_problem = Some(problem);
                }
            }
        }
    }

    /// Text of the persistent Step 3 translation status.
    fn translation_status_text(&self) -> String {
        if self.game.is_none() {
            return String::new();
        }
        if self.patch.problem().is_some() {
            return "Translation status: the patch check failed.".to_owned();
        }
        match self.patch.readiness() {
            PatchReadiness::Checking => {
                "Translation status: checking the game folder...".to_owned()
            }
            PatchReadiness::NoRecord => {
                "Translation status: No PromiliaEN patch recorded".to_owned()
            }
            PatchReadiness::EmptyRecord => {
                "Translation status: No PromiliaEN patch recorded. Install will clear the empty record."
                    .to_owned()
            }
            PatchReadiness::Installed => match self.patch.status() {
                Some(status) => format!(
                    "Translation status: Already patched ({} file{} verified)",
                    status.files,
                    if status.files == 1 { "" } else { "s" }
                ),
                None => "Translation status: Already patched".to_owned(),
            },
            PatchReadiness::Interrupted => match self.patch.status() {
                Some(status) => format!(
                    "Translation status: Install interrupted ({} of {} files installed).",
                    status.installed, status.files
                ),
                None => "Translation status: Install interrupted".to_owned(),
            },
            PatchReadiness::Changed => {
                "Translation status: A recorded file changed outside PromiliaEN".to_owned()
            }
            PatchReadiness::Unresolved => {
                "Translation status: The patch record needs attention".to_owned()
            }
        }
    }

    fn describe_status(&self) -> String {
        let mut lines = Vec::new();
        if let Some(message) = &self.last_message {
            lines.push(message.clone());
        }
        if let Some(problem) = &self.game_problem {
            lines.push(problem.detail.clone());
        }
        if let Some(problem) = &self.catalog_problem {
            lines.push(problem.detail.clone());
        }
        if let Some(problem) = self.patch.problem() {
            lines.push(format!("The patch status could not be checked: {problem}"));
        }
        if let Some(problem) = self
            .patch
            .status()
            .and_then(|status| status.problem.as_ref())
        {
            lines.push(problem.clone());
        }
        if let Some(warning) = &self.settings_warning {
            lines.push(warning.clone());
        }
        if let Some(problem) = &self.save_problem {
            lines.push(problem.clone());
        }
        if let Some(problem) = &self.log_problem {
            lines.push(problem.clone());
        }
        if let Some(game) = &self.game {
            if !game.executable_found {
                lines.push(format!(
                    "{} was not found. Launch Game is unavailable.",
                    validate::GAME_EXECUTABLE
                ));
            }
        }
        lines.join("\r\n")
    }

    fn refresh_controls(&mut self) {
        if self.log_problem.is_none() {
            if let Some(error) = diag::write_error() {
                self.log_problem = Some(error);
            }
        }
        let game_path = self
            .settings
            .game_dir
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let catalog_path = self
            .settings
            .translation_csv
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        let game_note = self
            .game_problem
            .as_ref()
            .map(|problem| problem.short.clone())
            .or_else(|| self.game.as_ref().map(|_| "Game folder ready.".to_owned()))
            .unwrap_or_default();
        let readiness = self.readiness();
        let catalog_note = self
            .catalog_problem
            .as_ref()
            .map(|problem| problem.short.clone())
            .or_else(|| {
                self.catalog.as_ref().map(|catalog| {
                    if readiness.install_note == validate::NO_TRANSLATIONS {
                        format!(
                            "{} {} loaded.",
                            catalog.rows,
                            if catalog.rows == 1 { "row" } else { "rows" }
                        )
                    } else {
                        catalog.summary()
                    }
                })
            })
            .unwrap_or_default();
        let install_note = if self.game.is_some()
            && self.catalog.is_some()
            && self.patch.readiness() == PatchReadiness::Checking
        {
            ""
        } else {
            readiness.install_note
        };
        let translation_status = self.translation_status_text();
        let status = self.describe_status();
        unsafe {
            set_text(self.controls.game_path, &game_path);
            set_text(self.controls.game_note, &game_note);
            set_text(self.controls.catalog_path, &catalog_path);
            set_text(self.controls.catalog_note, &catalog_note);
            set_text(self.controls.install_note, install_note);
            set_text(self.controls.translation_status, &translation_status);
            let patch_label = if self.game.is_none() {
                "Select a game folder"
            } else {
                match self.patch.readiness() {
                    PatchReadiness::Installed => "Patch installed",
                    PatchReadiness::NoRecord | PatchReadiness::EmptyRecord => "Patch not installed",
                    PatchReadiness::Checking => "Checking patch status...",
                    _ => "Patch status needs attention",
                }
            };
            set_text(self.controls.launch_status, patch_label);
            InvalidateRect(self.controls.launch_status, std::ptr::null(), 1);
            if status != self.status {
                set_text(self.controls.status, &status);
            }
            if status != self.status && !status.is_empty() {
                diag::info("window", "message", &status);
            }
            if translation_status != self.last_translation_status && !translation_status.is_empty()
            {
                diag::info("window", "patch", &translation_status);
            }
            if self.last_readiness != Some(readiness) && !install_note.is_empty() {
                diag::info("window", "readiness", install_note);
            }
            self.last_translation_status = translation_status;
            if self.log_problem.is_some() && !status.is_empty() {
                let rect = Layout::for_scale(self.scale).log_view;
                MoveWindow(
                    self.controls.status,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    1,
                );
                ShowWindow(
                    self.controls.log_view,
                    windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
                ShowWindow(self.controls.status, SW_SHOW);
            } else {
                ShowWindow(
                    self.controls.status,
                    windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
            self.status = status;
        }
        self.refresh_enabled();
    }

    /// Action state for the current selections, including why Install is off.
    fn readiness(&self) -> validate::Readiness {
        validate::Readiness::compute(
            self.game.as_ref(),
            self.catalog.as_ref(),
            self.patch.readiness(),
            self.busy.is_some(),
        )
    }

    /// Enable only the actions that make sense for the current selections.
    fn refresh_enabled(&mut self) {
        let readiness = self.readiness();
        if self.last_readiness != Some(readiness) {
            diag::info(
                "readiness",
                "state",
                &format!(
                    "extract={} update={} install={} restore={} launch={} install_note={:?}",
                    readiness.extract,
                    readiness.update,
                    readiness.install,
                    readiness.restore,
                    readiness.launch,
                    readiness.install_note
                ),
            );
            self.last_readiness = Some(readiness);
        }
        unsafe {
            EnableWindow(self.controls.extract, readiness.extract as i32);
            EnableWindow(self.controls.update, readiness.update as i32);
            EnableWindow(self.controls.install, readiness.install as i32);
            EnableWindow(self.controls.restore, readiness.restore as i32);
            EnableWindow(self.controls.game_browse, (!self.busy.is_some()) as i32);
            EnableWindow(self.controls.catalog_browse, (!self.busy.is_some()) as i32);
            EnableWindow(self.controls.launch, readiness.launch as i32);
        }
    }

    /// Start a background patch check for the selected installation.
    fn start_patch_check(&mut self) {
        let Some(game) = self.game.clone() else {
            diag::info("status", "check", "skipped: no game folder is selected");
            self.patch.clear();
            self.pending_check = None;
            self.refresh_controls();
            return;
        };
        let store = match Store::from_environment(&ProcessEnvironment) {
            Ok(store) => store,
            Err(error) => {
                diag::warn("status", "check", &error.to_string());
                self.patch.fail(error.to_string());
                self.pending_check = None;
                self.refresh_controls();
                return;
            }
        };
        let check = self.patch.begin(store.installation(&game.root));
        diag::info(
            "status",
            "check",
            &format!("started for {}", game.root.display()),
        );
        let slot = Arc::new(Mutex::new(None));
        self.pending_check = Some(Arc::clone(&slot));
        let window_address = self.window as isize;
        std::thread::spawn(move || {
            let delay = std::env::var("PROMILIAEN_GUI_CHECK_DELAY_MS")
                .ok()
                .and_then(|value| value.trim().parse::<u64>().ok())
                .unwrap_or(0);
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            let result = check
                .installation
                .patch_status()
                .map_err(|error| error.to_string());
            if let Ok(mut slot) = slot.lock() {
                *slot = Some((check.generation, result));
            }
            unsafe {
                PostMessageW(window_address as HWND, WM_APP_CHECK_DONE, 0, 0);
            }
        });
        self.refresh_controls();
    }

    /// Apply a completed patch check, ignoring a result for an older folder.
    fn finish_patch_check(&mut self) {
        let Some(slot) = self.pending_check.as_ref().cloned() else {
            return;
        };
        let outcome = slot.lock().ok().and_then(|mut slot| slot.take());
        let Some((generation, result)) = outcome else {
            return;
        };
        if self.patch.finish(generation, result) {
            self.pending_check = None;
            self.refresh_controls();
        }
    }

    fn choose_game_folder(&mut self) {
        let Some(folder) = pick_folder(self.window) else {
            diag::info("game", "select", "cancelled by the user");
            return;
        };
        diag::info("game", "select", &format!("{}", folder.display()));
        self.settings.game_dir = Some(folder);
        self.last_message = None;
        self.save_problem = self.persist();
        self.refresh_validation();
        self.start_patch_check();
    }

    fn choose_catalog(&mut self) {
        let Some(csv) = pick_catalog(self.window, self.settings.translation_csv.as_deref()) else {
            diag::info("csv", "select", "cancelled by the user");
            return;
        };
        diag::info("csv", "select", &format!("{}", csv.display()));
        self.settings.translation_csv = Some(csv);
        self.last_message = None;
        self.save_problem = self.persist();
        self.refresh_validation();
        self.refresh_controls();
    }

    /// Ask for an output file, refusing one that already exists so the
    /// previous catalog is never replaced.
    fn ask_save_path(&mut self, title: &str, default_name: &str) -> Option<PathBuf> {
        let initial = self
            .settings
            .translation_csv
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok());
        let Some(picked) = pick_save_path(self.window, title, default_name, initial.as_deref())
        else {
            diag::info("export", "cancel", title);
            return None;
        };
        if picked.exists() {
            diag::warn(
                "export",
                "refused",
                &format!("{} already exists", picked.display()),
            );
            self.last_message = Some(format!(
                "{} already exists. Choose a new output file; the existing file was not changed.",
                picked.display()
            ));
            self.refresh_controls();
            return None;
        }
        self.last_message = None;
        Some(picked)
    }

    fn start_task(&mut self, kind: TaskKind, output: Option<PathBuf>) {
        if self.busy.is_some() {
            return;
        }
        let Some(game) = self.game.clone() else {
            diag::warn("task", "skip", "no valid game folder is selected");
            self.last_message = Some("Choose a valid game folder first.".to_owned());
            self.refresh_controls();
            return;
        };
        let catalog_path = self.settings.translation_csv.clone();
        if matches!(kind, TaskKind::Update | TaskKind::Apply) && catalog_path.is_none() {
            diag::warn("task", "skip", "no translation CSV is selected");
            self.last_message = Some("Choose a translation CSV first.".to_owned());
            self.refresh_controls();
            return;
        }
        if kind == TaskKind::Apply
            && self
                .catalog
                .as_ref()
                .is_none_or(|catalog| catalog.translated == 0)
        {
            diag::warn("task", "skip", "the catalog has 0 translated rows");
            self.last_message = None;
            self.refresh_controls();
            return;
        }
        let window_address = self.window as isize;
        diag::info(
            "task",
            "start",
            &format!(
                "{} install={} catalog={} output={}",
                kind.label(),
                game.root.display(),
                catalog_path
                    .as_deref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "(none)".to_owned()),
                output
                    .as_deref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "(none)".to_owned())
            ),
        );
        let pending = Arc::new(Mutex::new(None));
        self.pending = Some(Arc::clone(&pending));
        self.busy = Some(kind.progress());
        self.last_message = Some(kind.progress().to_owned());
        self.refresh_controls();
        std::thread::spawn(move || {
            let result = run_task(kind, &game, catalog_path.as_deref(), output.as_deref());
            let selected_csv = if result.is_ok() { output } else { None };
            if let Ok(mut slot) = pending.lock() {
                *slot = Some(TaskOutcome {
                    kind,
                    result,
                    selected_csv,
                });
            }
            unsafe {
                PostMessageW(window_address as HWND, WM_APP_TASK_DONE, 0, 0);
            }
        });
    }

    fn finish_task(&mut self) {
        let outcome = self
            .pending
            .take()
            .and_then(|pending| pending.lock().ok().and_then(|mut slot| slot.take()));
        self.busy = None;
        let mut kind = None;
        if let Some(outcome) = outcome {
            match &outcome.result {
                Ok(message) => diag::info("task", "done", message),
                Err(error) => diag::failure("task", "failed", error),
            }
            kind = Some(outcome.kind);
            match outcome.result {
                Ok(message) => {
                    if let Some(path) = outcome.selected_csv {
                        self.settings.translation_csv = Some(path);
                        self.save_problem = self.persist();
                    }
                    self.last_message = Some(message);
                }
                Err(error) => {
                    self.last_message = Some(format!("{} failed: {error}", outcome.kind.label()));
                }
            }
            self.refresh_validation();
        }
        // Install and restore change the game; recheck its patch state so the
        // Step 3 status follows the result even when the operation failed.
        if kind.is_some_and(|kind| matches!(kind, TaskKind::Apply | TaskKind::Restore)) {
            self.start_patch_check();
        } else {
            self.refresh_controls();
        }
    }

    /// Append new session events to the bounded log view.
    fn pump_log(&mut self) {
        let Some(batch) = diag::tail_after(self.log_seq) else {
            return;
        };
        if batch.lines.is_empty() && !batch.dropped {
            return;
        }
        self.log_seq = batch.next;
        let remove = if batch.dropped {
            self.log_lines.len()
        } else {
            (self.log_lines.len() + batch.lines.len()).saturating_sub(diag::MAX_TAIL_LINES)
        };
        // EDIT positions count UTF-16 units, including each CRLF. A saved
        // character position also identifies a wrapped line within an event.
        let removed_units: usize = self
            .log_lines
            .drain(..remove)
            .map(|line| line.encode_utf16().count() + 2)
            .sum();
        self.log_lines.extend(batch.lines);
        self.render_log(removed_units);
    }

    fn render_log(&self, removed_units: usize) {
        let control = self.controls.log_view;
        let at_bottom = unsafe { SendMessageW(control, WM_GETTEXTLENGTH, 0, 0) == 0 }
            || scroll_at_bottom(control);
        unsafe {
            let first = SendMessageW(control, EM_GETFIRSTVISIBLELINE, 0, 0);
            let anchor = SendMessageW(control, EM_LINEINDEX, first as usize, 0) as usize;
            let mut start = 0u32;
            let mut end = 0u32;
            SendMessageW(
                control,
                EM_GETSEL,
                (&mut start) as *mut _ as usize,
                (&mut end) as *mut _ as isize,
            );
            SendMessageW(control, WM_SETREDRAW, 0, 0);
            set_text(control, &self.log_lines.join("\r\n"));
            SendMessageW(control, WM_SETREDRAW, 1, 0);
            if at_bottom {
                let length = SendMessageW(control, WM_GETTEXTLENGTH, 0, 0) as usize;
                SendMessageW(control, EM_SETSEL, length, length as isize);
                SendMessageW(control, EM_SCROLLCARET, 0, 0);
            } else {
                SendMessageW(
                    control,
                    EM_SETSEL,
                    (start as usize).saturating_sub(removed_units),
                    (end as usize).saturating_sub(removed_units) as isize,
                );
                let line = SendMessageW(
                    control,
                    EM_LINEFROMCHAR,
                    anchor.saturating_sub(removed_units),
                    0,
                );
                let current = SendMessageW(control, EM_GETFIRSTVISIBLELINE, 0, 0);
                SendMessageW(control, EM_LINESCROLL, 0, line - current);
            }

            InvalidateRect(control, std::ptr::null(), 1);
        }
    }

    /// Copy the whole saved session log, not just the retained view.
    fn copy_logs(&mut self) {
        let Some(path) = diag::session_path() else {
            self.last_message =
                Some("No session log is open, so there is nothing to copy.".to_owned());
            self.refresh_controls();
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => match copy_text(self.window, &text) {
                Ok(()) => {
                    self.last_message = Some(format!(
                        "Copied {} bytes from {}.",
                        text.len(),
                        path.display()
                    ));
                }
                Err(error) => {
                    self.last_message = Some(format!("The log could not be copied: {error}"));
                }
            },
            Err(error) => {
                self.last_message = Some(format!("{} could not be read: {error}", path.display()));
            }
        }
        self.refresh_controls();
    }

    /// Open the folder that holds this session's log.
    fn open_logs_folder(&mut self) {
        let directory = diag::session_path()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .or_else(|| diag::logs_dir(&ProcessEnvironment).ok());
        let Some(directory) = directory else {
            self.last_message = Some("The log folder could not be resolved.".to_owned());
            self.refresh_controls();
            return;
        };
        let _ = std::fs::create_dir_all(&directory);
        let operation = wide("open");
        let path = wide_path(&directory);
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result as isize;
        if code > 32 {
            self.last_message = Some(format!("Opened {} in File Explorer.", directory.display()));
        } else {
            self.last_message = Some(format!(
                "File Explorer could not open {} (error {code}).",
                directory.display()
            ));
        }
        self.refresh_controls();
    }

    /// Re-read the selected catalog immediately before writing, so a CSV that
    /// was edited to blank translations after selection cannot be installed.
    fn begin_install(&mut self) {
        if self.busy.is_some() {
            return;
        }
        self.refresh_validation();
        self.refresh_controls();
        let readiness = self.readiness();
        if !readiness.install {
            self.last_message = None;
            self.refresh_controls();
            return;
        }
        self.start_task(TaskKind::Apply, None);
    }

    /// Start the game's own launcher from the selected installation.
    fn launch_game(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let Some(game) = self.game.clone() else {
            self.last_message = Some("Choose a valid game folder first.".to_owned());
            self.refresh_controls();
            return;
        };
        let executable =
            std::path::absolute(&game.executable).unwrap_or_else(|_| game.executable.clone());
        let directory = std::path::absolute(&game.root).unwrap_or_else(|_| game.root.clone());
        diag::info(
            "launch",
            "start",
            &format!("{} in {}", executable.display(), directory.display()),
        );
        match std::process::Command::new(&executable)
            .arg(LAUNCH_ARGUMENT)
            .current_dir(&directory)
            .spawn()
        {
            Ok(child) => {
                diag::info("launch", "spawned", &format!("pid={}", child.id()));
                self.last_message = Some(format!("Started {}.", executable.display()));
            }
            Err(error) => {
                diag::failure(
                    "launch",
                    "failed",
                    &format!("{}: {error}", executable.display()),
                );
                self.last_message = Some(format!(
                    "The game could not be started: {error}. Check that {} can run, then try \
                     again.",
                    executable.display()
                ));
            }
        }
        self.refresh_controls();
    }

    fn on_command(&mut self, id: i32) {
        match id {
            ID_GAME_BROWSE => self.choose_game_folder(),
            ID_CATALOG_BROWSE => self.choose_catalog(),
            ID_EXTRACT => {
                if let Some(path) =
                    self.ask_save_path("Save the extracted catalog", "promiliaen-extract.csv")
                {
                    self.start_task(TaskKind::Extract, Some(path));
                }
            }
            ID_UPDATE => {
                if let Some(path) =
                    self.ask_save_path("Save the updated catalog", "promiliaen-updated.csv")
                {
                    self.start_task(TaskKind::Update, Some(path));
                }
            }
            ID_INSTALL => self.begin_install(),
            ID_RESTORE => self.start_task(TaskKind::Restore, None),
            ID_COPY_LOGS => self.copy_logs(),
            ID_OPEN_LOGS => self.open_logs_folder(),
            ID_LAUNCH => self.launch_game(),
            _ => {}
        }
    }
    fn persist(&mut self) -> Option<String> {
        if !self.persist_settings {
            return None;
        }
        let path = self.settings_path.as_ref()?;
        match settings::save(path, &self.settings) {
            Ok(()) => {
                diag::info("settings", "save", &format!("{}", path.display()));
                None
            }
            Err(error) => {
                let message =
                    format!("Your selection works, but it could not be remembered: {error}");
                diag::warn("settings", "save", &message);
                Some(message)
            }
        }
    }

    fn on_dpi_changed(&mut self, wparam: WPARAM) {
        if self.forced_scale.is_some() {
            return;
        }
        let dpi = (wparam & 0xffff) as u32;
        if dpi == 0 {
            return;
        }
        self.scale = f64::from(dpi) / 96.0;
        self.create_fonts();
        self.apply_fonts();
        self.relayout();
    }

    fn relayout(&self) {
        let layout = Layout::for_scale(self.scale);
        let pairs = [
            (self.controls.game_heading, layout.game_heading),
            (self.controls.game_path, layout.game_path),
            (self.controls.game_browse, layout.game_browse),
            (self.controls.game_note, layout.game_note),
            (self.controls.catalog_heading, layout.catalog_heading),
            (self.controls.catalog_path, layout.catalog_path),
            (self.controls.catalog_browse, layout.catalog_browse),
            (self.controls.catalog_note, layout.catalog_note),
            (self.controls.extract, layout.extract),
            (self.controls.update, layout.update),
            (self.controls.install_heading, layout.install_heading),
            (self.controls.translation_status, layout.translation_status),
            (self.controls.install_note, layout.install_note),
            (self.controls.install, layout.install),
            (self.controls.restore, layout.restore),
            (self.controls.log_view, layout.log_view),
            (self.controls.copy_logs, layout.copy_logs),
            (self.controls.open_logs, layout.open_logs),
            (self.controls.launch, layout.launch),
            (self.controls.launch_status, layout.launch_status),
            (self.controls.status, layout.status),
        ];
        for (control, rect) in pairs {
            if control.is_null() {
                continue;
            }
            unsafe {
                MoveWindow(control, rect.x, rect.y, rect.width, rect.height, 1);
            }
        }
    }

    fn describe_window(&self) -> Result<SelfCheck, String> {
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.window, &mut client);
        }
        let client_width = client.right - client.left;
        let client_height = client.bottom - client.top;
        let title = window_text(self.window);
        if title != WINDOW_TITLE {
            return Err(format!(
                "window title is {title:?}, expected {WINDOW_TITLE:?}"
            ));
        }
        self.icon.filter(|icon| !icon.is_null()).ok_or_else(|| {
            "the window icon could not be created from the bundled .ico".to_owned()
        })?;
        let icon_sizes = icon::choose_image(icon::APP_ICON, 32)
            .map(|image| (image.width, image.height))
            .ok_or_else(|| "the bundled .ico has no usable image".to_owned())?;
        let class_icon = unsafe { GetClassLongPtrW(self.window, -14) }; // GCLP_HICON
        if class_icon == 0 {
            return Err("the window class has no icon".to_owned());
        }
        if unsafe { SendMessageW(self.window, WM_GETICON, ICON_BIG as WPARAM, 0) } == 0 {
            return Err("the window has no big icon".to_owned());
        }
        let mut controls = Vec::new();
        let mut child = unsafe { GetWindow(self.window, GW_CHILD) };
        while !child.is_null() {
            let id = unsafe { GetDlgCtrlID(child) };
            let style = unsafe { GetWindowLongPtrW(child, -16) } as u32; // GWL_STYLE
            let tabstop = style & WS_TABSTOP != 0;
            let mut rect = RECT::default();
            unsafe {
                GetWindowRect(child, &mut rect);
            }
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let inside = rect.left >= 0
                && rect.top >= 0
                && width > 0
                && height > 0
                && width <= client_width
                && height <= client_height;
            controls.push(CheckedControl {
                id,
                class: class_name(child),
                tabstop,
                text: window_text(child),
                width,
                height,
                inside,
            });
            child = unsafe { GetWindow(child, GW_HWNDNEXT) };
        }
        let mut tab_order = Vec::new();
        let mut current = unsafe { GetNextDlgTabItem(self.window, std::ptr::null_mut(), 0) };
        // Tab navigation wraps around the controls, so stop when an identifier
        // repeats rather than waiting for a null.
        while !current.is_null() && tab_order.len() < 32 {
            let id = unsafe { GetDlgCtrlID(current) };
            if tab_order.contains(&id) {
                break;
            }
            tab_order.push(id);
            current = unsafe { GetNextDlgTabItem(self.window, current, 0) };
        }
        for control in &controls {
            if !control.inside {
                return Err(format!(
                    "control {} {} ({}x{}) is outside the {}x{} client area",
                    control.id,
                    control.class,
                    control.width,
                    control.height,
                    client_width,
                    client_height
                ));
            }
        }
        let icon_for_small =
            unsafe { SendMessageW(self.window, WM_GETICON, ICON_SMALL as WPARAM, 0) };
        if icon_for_small == 0 {
            return Err("the window has no small icon".to_owned());
        }
        Ok(SelfCheck {
            title,
            scale: self.scale,
            client_width,
            client_height,
            icon: icon_sizes,
            tab_order,
            controls,
        })
    }
}

/// What the smoke test checks about a built window.
#[derive(Clone, Debug)]
pub struct SelfCheck {
    /// Window title including the package version.
    pub title: String,
    /// Scale the layout used (1.0 is 100%).
    pub scale: f64,
    /// Client width in physical pixels.
    pub client_width: i32,
    /// Client height in physical pixels.
    pub client_height: i32,
    /// Size of the embedded icon image in pixels.
    pub icon: (u32, u32),
    /// Control identifiers in tab order.
    pub tab_order: Vec<i32>,
    /// Every child control that was created.
    pub controls: Vec<CheckedControl>,
}

/// One child control observed in the built window.
#[derive(Clone, Debug)]
pub struct CheckedControl {
    /// Dialog control identifier.
    pub id: i32,
    /// Window class name.
    pub class: String,
    /// Whether the control accepts Tab focus.
    pub tabstop: bool,
    /// Current text.
    pub text: String,
    /// Width in physical pixels.
    pub width: i32,
    /// Height in physical pixels.
    pub height: i32,
    /// Whether the control lies inside the client area.
    pub inside: bool,
}

impl fmt::Display for SelfCheck {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "title={}", self.title)?;
        writeln!(formatter, "scale={}", self.scale)?;
        writeln!(
            formatter,
            "client={}x{}",
            self.client_width, self.client_height
        )?;
        writeln!(formatter, "icon={}x{}", self.icon.0, self.icon.1)?;
        writeln!(formatter, "tab_order={:?}", self.tab_order)?;
        for control in &self.controls {
            writeln!(
                formatter,
                "control id={} class={} tabstop={} size={}x{} inside={} text={:?}",
                control.id,
                control.class,
                control.tabstop,
                control.width,
                control.height,
                control.inside,
                control.text
            )?;
        }
        Ok(())
    }
}

fn create_window(app: &mut App) -> Result<(), String> {
    let class_name = wide(WINDOW_CLASS);
    let title = wide(WINDOW_TITLE);
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return Err("could not get the executable module handle".to_owned());
        }
        let cursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW as usize as *const u16);
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: app.icon.unwrap_or(std::ptr::null_mut()),
            hCursor: cursor,
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            // The class stays registered for the process; a second window in
            // the same process (self-check after a launch) reuses it.
            let error = windows_sys::Win32::Foundation::GetLastError();
            if error != 1410 {
                return Err(format!(
                    "could not register the window class (error {error})"
                ));
            }
        }
        let app_pointer = app as *mut App as *const c_void;
        let window = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            window_style(),
            64,
            64,
            CLIENT_WIDTH,
            CLIENT_HEIGHT,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            app_pointer,
        );
        if window.is_null() {
            return Err("could not create the PromiliaEN window".to_owned());
        }
    }
    Ok(())
}

fn window_style() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
}

fn message_loop(app: &App) -> Result<ExitCode, String> {
    let mut message = MSG::default();
    loop {
        let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
        if result == -1 {
            return Err("the window message loop failed".to_owned());
        }
        if result == 0 {
            break;
        }
        if message.message == WM_KEYDOWN && message.wParam as u32 == u32::from(VK_RETURN) {
            if activate_focused_button() {
                continue;
            }
        }
        let handled = unsafe { IsDialogMessageW(app.window, &message) };
        if handled == 0 {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Press the focused button when Enter is pressed, so every action has a
/// keyboard path in addition to Space.
fn activate_focused_button() -> bool {
    let focused = unsafe { GetFocus() };
    if focused.is_null() {
        return false;
    }
    if class_name(focused) != "Button" {
        return false;
    }
    unsafe {
        SendMessageW(focused, BM_CLICK, 0, 0);
    }
    true
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_NCCREATE => {
                let create = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
                DefWindowProcW(window, message, wparam, lparam)
            }
            WM_CREATE => {
                let app = app_pointer(window);
                if !app.is_null() {
                    (*app).startup(window);
                }
                0
            }
            WM_COMMAND => {
                let id = (wparam & 0xffff) as i32;
                let notification = ((wparam >> 16) & 0xffff) as u32;
                let app = app_pointer(window);
                if !app.is_null() && notification == BN_CLICKED && lparam != 0 {
                    (*app).on_command(id);
                }
                0
            }
            WM_CTLCOLORSTATIC => {
                let control = lparam as HWND;
                let app = app_pointer(window);
                let id = GetDlgCtrlID(control);
                let problem = !app.is_null()
                    && ((id == ID_GAME_NOTE && (*app).game_problem.is_some())
                        || (id == ID_CATALOG_NOTE && (*app).catalog_problem.is_some())
                        || (id == ID_TRANSLATION_STATUS
                            && ((*app).patch.readiness().needs_attention()
                                || (*app).patch.problem().is_some())));
                let heading = matches!(
                    id,
                    ID_GAME_HEADING | ID_CATALOG_HEADING | ID_INSTALL_HEADING
                );
                let dc = wparam as *mut c_void;
                let background = if heading { SECTION_BLUE } else { 0x00ffffff };
                let color = if !app.is_null() && id == ID_LAUNCH_STATUS && (*app).game.is_some() {
                    match (*app).patch.readiness() {
                        PatchReadiness::Installed => 0x003b791b,
                        PatchReadiness::NoRecord | PatchReadiness::EmptyRecord => NOTE_COLOR,
                        _ => BODY_INK,
                    }
                } else if problem {
                    NOTE_COLOR
                } else {
                    BODY_INK
                };
                SetTextColor(dc, color);
                SetBkColor(dc, background);
                SetBkMode(dc, OPAQUE as i32);
                SetDCBrushColor(dc, background);
                GetStockObject(DC_BRUSH) as LRESULT
            }
            WM_DPICHANGED => {
                let app = app_pointer(window);
                if !app.is_null() {
                    (*app).on_dpi_changed(wparam);
                    // Use the rectangle Windows suggests for the new scale.
                    let suggested = &*(lparam as *const RECT);
                    SetWindowPos(
                        window,
                        std::ptr::null_mut(),
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                0
            }
            WM_APP_TASK_DONE => {
                let app = app_pointer(window);
                if !app.is_null() {
                    (*app).finish_task();
                }
                0
            }
            WM_APP_CHECK_DONE => {
                let app = app_pointer(window);
                if !app.is_null() {
                    (*app).finish_patch_check();
                }
                0
            }
            WM_TIMER => {
                let app = app_pointer(window);
                if !app.is_null() && wparam == LOG_TIMER {
                    (*app).pump_log();
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(window);
                0
            }
            WM_DESTROY => {
                KillTimer(window, LOG_TIMER);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

fn app_pointer(window: HWND) -> *mut App {
    unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) as *mut App }
}

fn display_scale(window: HWND) -> f64 {
    if let Ok(forced) = std::env::var("PROMILIAEN_GUI_SCALE") {
        if let Ok(value) = forced.trim().parse::<f64>() {
            if value.is_finite() && (0.5..=4.0).contains(&value) {
                return value;
            }
        }
    }
    let dpi = if window.is_null() {
        0
    } else {
        unsafe { GetDpiForWindow(window) }
    };
    let dpi = if dpi == 0 {
        unsafe { GetDpiForSystem() }
    } else {
        dpi
    };
    if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 }
}

fn make_font(scale: f64, weight: u32) -> HFONT {
    // 9 points at the current scale, expressed the way CreateFont expects.
    let height = -((BODY_POINT_SIZE * scale * 96.0 / 72.0).round() as i32);
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            face.as_ptr(),
        )
    }
}

fn create_icon() -> Option<HICON> {
    let image = icon::choose_image(icon::APP_ICON, 32)?;
    let bytes = &icon::APP_ICON[image.offset..image.offset + image.length];
    let handle = unsafe {
        CreateIconFromResourceEx(
            bytes.as_ptr(),
            bytes.len() as u32,
            1,
            0x0003_0000,
            image.width as i32,
            image.height as i32,
            0,
        )
    };
    (!handle.is_null()).then_some(handle)
}

fn static_style() -> WINDOW_STYLE {
    WS_CHILD | WS_VISIBLE | SS_LEFT | SS_NOPREFIX | SS_CENTERIMAGE
}

fn edit_style() -> WINDOW_STYLE {
    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | (ES_READONLY as u32) | (ES_AUTOHSCROLL as u32)
}

fn button_style() -> WINDOW_STYLE {
    WS_CHILD | WS_VISIBLE | WS_TABSTOP
}

fn log_style() -> WINDOW_STYLE {
    WS_CHILD
        | WS_VISIBLE
        | WS_TABSTOP
        | WS_BORDER
        | WS_VSCROLL
        | (ES_MULTILINE as u32)
        | (ES_READONLY as u32)
        | (ES_AUTOVSCROLL as u32)
}

/// Whether the log view is scrolled to its end.
fn scroll_at_bottom(control: HWND) -> bool {
    let mut info = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
        nMin: 0,
        nMax: 0,
        nPage: 0,
        nPos: 0,
        nTrackPos: 0,
    };
    if unsafe { GetScrollInfo(control, SB_VERT, &mut info) } == 0 {
        return true;
    }
    info.nPos >= info.nMax - info.nPage.saturating_sub(1) as i32
}

/// Put `text` on the clipboard as a Unicode string.
fn copy_text(owner: HWND, text: &str) -> Result<(), String> {
    let units = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    unsafe {
        if OpenClipboard(owner) == 0 {
            return Err(format!(
                "the clipboard could not be opened (error {})",
                GetLastError()
            ));
        }
        let result = copy_text_locked(&units);
        CloseClipboard();
        result
    }
}

unsafe fn copy_text_locked(units: &[u16]) -> Result<(), String> {
    unsafe {
        if EmptyClipboard() == 0 {
            return Err(format!(
                "the clipboard could not be emptied (error {})",
                GetLastError()
            ));
        }
        let handle = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
        if handle.is_null() {
            return Err(format!(
                "clipboard memory could not be allocated (error {})",
                GetLastError()
            ));
        }
        let pointer = GlobalLock(handle);
        if pointer.is_null() {
            GlobalFree(handle);
            return Err(format!(
                "clipboard memory could not be locked (error {})",
                GetLastError()
            ));
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), pointer as *mut u16, units.len());
        GlobalUnlock(handle);
        if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
            GlobalFree(handle);
            return Err(format!(
                "the clipboard rejected the text (error {})",
                GetLastError()
            ));
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_control(
    parent: HWND,
    instance: HINSTANCE,
    id: i32,
    class: &str,
    text: &str,
    style: WINDOW_STYLE,
    rect: crate::gui::layout::Rect,
) -> HWND {
    let class = wide(class);
    let text = wide(text);
    unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            style,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            parent,
            id as usize as *mut c_void,
            instance,
            std::ptr::null(),
        )
    }
}

unsafe fn set_text(control: HWND, text: &str) {
    if control.is_null() {
        return;
    }
    let text = wide(text);
    unsafe {
        SetWindowTextW(control, text.as_ptr());
    }
}

fn window_text(window: HWND) -> String {
    let mut buffer = vec![0u16; 1024];
    let length = unsafe { GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn class_name(window: HWND) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut buffer = vec![0u16; 128];
    let length = unsafe { GetClassNameW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn trim_nul(buffer: &[u16]) -> Vec<u16> {
    let end = buffer
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(buffer.len());
    buffer[..end].to_vec()
}

fn pick_folder(owner: HWND) -> Option<PathBuf> {
    // Automated tests switch game folders without driving the shell folder
    // dialog, which has no scriptable path field on current Windows.
    if let Ok(path) = std::env::var("PROMILIAEN_GUI_FOLDER_PATH") {
        let path = path.trim();
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    let title = wide("Select the folder that contains AzurPromiliaJP.exe");
    let mut display = vec![0u16; 260];
    let browse = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: std::ptr::null_mut(),
        pszDisplayName: display.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    unsafe {
        let id = SHBrowseForFolderW(&browse);
        if id.is_null() {
            return None;
        }
        let mut path = vec![0u16; 32768];
        let ok = SHGetPathFromIDListW(id, path.as_mut_ptr());
        CoTaskMemFree(id as *const c_void);
        if ok == 0 {
            return None;
        }
        Some(PathBuf::from(OsString::from_wide(&trim_nul(&path))))
    }
}

fn pick_catalog(owner: HWND, initial: Option<&Path>) -> Option<PathBuf> {
    // Automated tests choose their file without driving the shell open dialog,
    // which has no scriptable file-name field on current Windows.
    if let Ok(path) = std::env::var("PROMILIAEN_GUI_OPEN_PATH") {
        let path = path.trim();
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    let filter = wide_filter([
        ("Translation catalog (*.csv)", "*.csv"),
        ("All files (*.*)", "*.*"),
    ]);
    let title = wide("Select the translation CSV");
    let mut buffer = vec![0u16; 32768];
    if let Some(path) = initial {
        let text = wide_path(path);
        let length = (text.len() - 1).min(buffer.len() - 1);
        buffer[..length].copy_from_slice(&text[..length]);
    }
    let initial_dir = initial
        .and_then(|path| path.parent())
        .map(wide_path)
        .unwrap_or_default();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        hInstance: std::ptr::null_mut(),
        lpstrFilter: filter.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: if initial_dir.is_empty() {
            std::ptr::null()
        } else {
            initial_dir.as_ptr()
        },
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: std::ptr::null(),
        lCustData: 0,
        lpfnHook: None,
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };
    unsafe {
        if GetOpenFileNameW(&mut dialog) == 0 {
            return None;
        }
    }
    Some(PathBuf::from(OsString::from_wide(&trim_nul(&buffer))))
}

fn run_task(
    kind: TaskKind,
    game: &GameFolder,
    catalog: Option<&Path>,
    output: Option<&Path>,
) -> Result<String, String> {
    let store = Store::from_environment(&ProcessEnvironment).map_err(|error| error.to_string())?;
    let installation = store.installation(&game.root);
    match kind {
        TaskKind::Extract => {
            let output = output.ok_or_else(|| "no output file was chosen".to_owned())?;
            let report = installation
                .extract_catalog(output)
                .map_err(|error| error.to_string())?;
            Ok(format!(
                "Wrote {} - {}.",
                report.path.display(),
                report.stats
            ))
        }
        TaskKind::Update => {
            let previous = catalog.ok_or_else(|| "no previous catalog was chosen".to_owned())?;
            let output = output.ok_or_else(|| "no output file was chosen".to_owned())?;
            let report = installation
                .update_catalog(previous, output)
                .map_err(|error| error.to_string())?;
            Ok(format!(
                "Wrote {} - {}.",
                report.path.display(),
                report.stats
            ))
        }
        TaskKind::Apply => {
            let catalog = catalog.ok_or_else(|| "no translation CSV was chosen".to_owned())?;
            let key = optional_key(&game.root)?;
            let report = installation
                .apply_catalog(catalog, key.as_ref())
                .map_err(|error| error.to_string())?;
            Ok(format!(
                "Installed {} file(s). {}. Originals are backed up in {}.{}",
                report.installed.files,
                report.stats,
                report.backup.display(),
                if report.recovered_empty {
                    " An empty backup record from an earlier version was cleared."
                } else {
                    ""
                }
            ))
        }
        TaskKind::Restore => {
            let report = installation.restore().map_err(|error| error.to_string())?;
            Ok(format!("Restored {} original file(s).", report.files))
        }
    }
}

fn optional_key(game_root: &Path) -> Result<Option<unitycn::UnityKey>, String> {
    match unitycn::resolve_key(game_root, &ProcessEnvironment) {
        Ok(key) => Ok(Some(key)),
        Err(KeyError::MissingFile { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn pick_save_path(
    owner: HWND,
    title: &str,
    default_name: &str,
    initial: Option<&Path>,
) -> Option<PathBuf> {
    // Automated tests choose their output folder without driving the shell
    // dialog, which has no scriptable file-name field on current Windows.
    if let Ok(directory) = std::env::var("PROMILIAEN_GUI_SAVE_DIR") {
        let directory = directory.trim();
        if !directory.is_empty() {
            return Some(PathBuf::from(directory).join(default_name));
        }
    }
    let filter = wide_filter([
        ("Translation catalog (*.csv)", "*.csv"),
        ("All files (*.*)", "*.*"),
    ]);
    let title = wide(title);
    let extension = wide("csv");
    let mut buffer = vec![0u16; 32768];
    let name = wide(default_name);
    let name_length = (name.len() - 1).min(buffer.len() - 1);
    buffer[..name_length].copy_from_slice(&name[..name_length]);
    let initial_dir = initial.map(wide_path).unwrap_or_default();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        hInstance: std::ptr::null_mut(),
        lpstrFilter: filter.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: if initial_dir.is_empty() {
            std::ptr::null()
        } else {
            initial_dir.as_ptr()
        },
        lpstrTitle: title.as_ptr(),
        // The classic dialog keeps its file-name field scriptable, which the
        // smoke workflow uses to write a catalog without touching a live game.
        Flags: OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: extension.as_ptr(),
        lCustData: 0,
        lpfnHook: None,
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };
    unsafe {
        if GetSaveFileNameW(&mut dialog) == 0 {
            return None;
        }
    }
    Some(PathBuf::from(OsString::from_wide(&trim_nul(&buffer))))
}
fn wide_filter(entries: [(&str, &str); 2]) -> Vec<u16> {
    let mut output = Vec::new();
    for (name, pattern) in entries {
        output.extend(name.encode_utf16());
        output.push(0);
        output.extend(pattern.encode_utf16());
        output.push(0);
    }
    output.push(0);
    output
}

/// Show a fatal startup error in a message box, for a double-clicked app that
/// has no console to print to.
pub fn show_error(message: &str) {
    let text = wide(message);
    let title = wide("PromiliaEN");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
