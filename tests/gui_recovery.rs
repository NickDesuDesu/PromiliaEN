//! A no-op backup record from an older release no longer blocks the window.
//!
//! The previous release wrote a zero-file manifest when an apply had nothing to
//! translate. Opening the window with that record must offer Install instead of
//! reporting a foreign or invalid backup; installing and restoring then work
//! without the user deleting anything.

#![cfg(windows)]

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use common::gui as ui;
use promiliaen::catalog::{self, Row, RowKind};
use promiliaen::gui::settings::{self, Settings};
use promiliaen::ops::Store;

const ID_STATUS: i32 = 201;
const ID_INSTALL: i32 = 132;
const ID_RESTORE: i32 = 133;
const ID_TRANSLATION_STATUS: i32 = 134;

fn snapshot(root: &Path) -> HashMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, files: &mut HashMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("read directory") {
            let entry = entry.expect("directory entry");
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).expect("relative").to_path_buf(),
                    fs::read(&path).expect("read file"),
                );
            }
        }
    }
    let mut files = HashMap::new();
    walk(root, root, &mut files);
    files
}

fn control_text(window: windows_sys::Win32::Foundation::HWND, id: i32) -> String {
    ui::control(window, id).map(ui::text).unwrap_or_default()
}

fn enabled(window: windows_sys::Win32::Foundation::HWND, id: i32) -> bool {
    ui::control(window, id).is_some_and(ui::enabled)
}

fn backup_dir(state: &Path, game: &Path) -> PathBuf {
    Store::with_base(state)
        .installation(game)
        .backup_dir()
        .to_path_buf()
}

fn manifest_text(state: &Path, game: &Path) -> Option<String> {
    fs::read_to_string(backup_dir(state, game).join("manifest.json")).ok()
}

fn write_empty_manifest(state: &Path, game: &Path) {
    let directory = backup_dir(state, game);
    fs::create_dir_all(&directory).expect("create backup folder");
    fs::write(
        directory.join("manifest.json"),
        b"{\n  \"version\": 1,\n  \"files\": []\n}\n",
    )
    .expect("write empty manifest");
}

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

fn translated_row() -> Row {
    let mut row = Row::new(
        RowKind::Table,
        "guide",
        "1001",
        "",
        "guide:1001",
        common::TABLE_SOURCES[0],
    );
    row.translation = "Quest start".to_owned();
    row
}

#[test]
fn an_empty_record_is_cleared_by_install_and_the_originals_return() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = temp.path().join("translation.csv");
    fs::write(&catalog_path, catalog::render(&[translated_row()])).expect("write catalog");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: Some(catalog_path),
        },
    )
    .expect("save settings");
    write_empty_manifest(&state, &game);

    // The record is not a backup, but it is not a blocking error either.
    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until("the empty-record status", Duration::from_secs(30), || {
        control_text(window, ID_TRANSLATION_STATUS).contains("empty record")
    });
    assert!(
        enabled(window, ID_INSTALL),
        "Install is offered despite the old record"
    );
    assert!(
        !enabled(window, ID_RESTORE),
        "an empty record has nothing to restore"
    );
    assert!(
        control_text(window, ID_TRANSLATION_STATUS).contains("No PromiliaEN patch recorded"),
        "the window explains the record: {}",
        control_text(window, ID_TRANSLATION_STATUS)
    );
    ui::close_and_wait(&mut session, window);

    // Reopen and install: the record is retired first, without manual cleanup.
    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window =
        ui::wait_for_window(session.id(), Duration::from_secs(15)).expect("the GUI did not reopen");
    ui::click(ui::control(window, ID_INSTALL).expect("install button"));
    ui::wait_until(
        "the installation to clear the record and finish",
        Duration::from_secs(120),
        || {
            control_text(window, ID_STATUS).contains("cleared")
                && control_text(window, ID_TRANSLATION_STATUS).contains("Already patched")
                && enabled(window, ID_RESTORE)
                && manifest_text(&state, &game).is_some_and(|text| text.contains(".original"))
        },
    );
    assert_ne!(snapshot(&game), original, "the game was patched");
    assert!(
        enabled(window, ID_RESTORE),
        "the new backup can be restored"
    );

    ui::click(ui::control(window, ID_RESTORE).expect("restore button"));
    ui::wait_until("the restore to finish", Duration::from_secs(120), || {
        snapshot(&game) == original && !backup_dir(&state, &game).exists()
    });
    ui::wait_until(
        "the restored status to appear",
        Duration::from_secs(30),
        || control_text(window, ID_TRANSLATION_STATUS).contains("No PromiliaEN patch recorded"),
    );
    assert_eq!(snapshot(&game), original, "every original byte returned");
    ui::close_and_wait(&mut session, window);
    let log = newest_log(&state);
    assert!(log.contains("backup recover:"), "{log}");
    assert!(log.contains("the empty record was removed"), "{log}");
}
