//! Session logs from the desktop window.

#![cfg(windows)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use common::gui as ui;
use promiliaen::gui::settings::{self, Settings};

const ID_STATUS: i32 = 201;
const ID_LAUNCH: i32 = 141;

fn newest_log(state: &Path) -> String {
    let mut files = fs::read_dir(state.join("logs"))
        .expect("read the logs folder")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
        .collect::<Vec<PathBuf>>();
    files.sort_by_key(|path| fs::metadata(path).and_then(|m| m.modified()).ok());
    let path = files.last().expect("a session log");
    fs::read_to_string(path).expect("read the session log")
}

fn control_text(window: windows_sys::Win32::Foundation::HWND, id: i32) -> String {
    ui::control(window, id).map(ui::text).unwrap_or_default()
}

#[test]
fn invalid_settings_csv_and_a_failed_launch_are_logged() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    fs::write(game.join("AzurPromiliaJP.exe"), b"broken executable").expect("write executable");
    let locale = temp.path().join("locale.csv");
    fs::write(&locale, "key,source,translation\r\nstart,jp,Start\r\n").expect("write locale");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game),
            translation_csv: Some(locale),
        },
    )
    .expect("save settings");
    let state = temp.path().join("state");

    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until("the invalid CSV status", Duration::from_secs(15), || {
        control_text(window, ID_STATUS).contains("combined catalog")
    });
    ui::click(ui::control(window, ID_LAUNCH).expect("launch button"));
    ui::wait_until("the launch error", Duration::from_secs(15), || {
        control_text(window, ID_STATUS).contains("could not be started")
    });
    ui::close_and_wait(&mut session, window);

    let text = newest_log(&state);
    assert!(text.contains("session start:"), "{text}");
    assert!(text.contains("entry=gui"), "{text}");
    assert!(text.contains("settings load:"), "{text}");
    assert!(text.contains("game validate:"), "{text}");
    assert!(text.contains("csv validate:"), "{text}");
    assert!(text.contains("combined catalog"), "{text}");
    assert!(text.contains("readiness state:"), "{text}");
    assert!(text.contains("install=false"), "{text}");
    assert!(text.contains("launch start:"), "{text}");
    assert!(text.contains("launch failed:"), "{text}");
    assert!(text.contains("AzurPromiliaJP.exe"), "{text}");
    assert!(text.contains("session end:"), "{text}");
}

#[test]
fn corrupt_settings_are_logged_with_a_warning() {
    let temp = TempDir::new().expect("temp directory");
    let settings_path = temp.path().join("settings.json");
    fs::write(&settings_path, b"{not json").expect("write corrupt settings");
    let state = temp.path().join("state");

    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until("the settings warning", Duration::from_secs(15), || {
        control_text(window, ID_STATUS).contains("not readable settings")
    });
    ui::close_and_wait(&mut session, window);

    let text = newest_log(&state);
    assert!(text.contains("WARN  settings load:"), "{text}");
    assert!(text.contains("not readable settings"), "{text}");
}

#[test]
fn an_unwritable_log_folder_is_reported_in_the_window() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    fs::create_dir_all(&state).expect("create state folder");
    fs::write(state.join("logs"), b"not a folder").expect("block the logs folder");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game),
            translation_csv: None,
        },
    )
    .expect("save settings");

    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until("the log warning", Duration::from_secs(15), || {
        control_text(window, ID_STATUS).contains("log folder")
    });
    assert!(
        control_text(window, ID_STATUS).contains("could not be created")
            || control_text(window, ID_STATUS).contains("log folder"),
        "{}",
        control_text(window, ID_STATUS)
    );
    ui::close_and_wait(&mut session, window);
}
