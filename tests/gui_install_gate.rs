//! Install follows the selected catalog's translated row count.
//!
//! The window must not offer Install for an extraction, an empty catalog, or a
//! CSV whose translations were removed after it was selected. It must pick the
//! edit up before writing, refuse to touch the game, and leave no backup
//! manifest behind. Selecting a translated CSV makes Install available at
//! once, and Restore stays available for a genuine backup whatever the CSV
//! says.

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
use promiliaen::gui::validate::NO_TRANSLATIONS;

const ID_CATALOG_PATH: i32 = 111;
const ID_CATALOG_BROWSE: i32 = 112;
const ID_INSTALL_NOTE: i32 = 131;
const ID_STATUS: i32 = 201;
const ID_EXTRACT: i32 = 121;
const ID_UPDATE: i32 = 122;
const ID_INSTALL: i32 = 132;
const ID_RESTORE: i32 = 133;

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

fn backup_manifest(state: &Path) -> Option<PathBuf> {
    let installations = state.join("installations");
    for entry in fs::read_dir(installations).ok()? {
        let entry = entry.ok()?;
        let manifest = entry.path().join("backup/manifest.json");
        if manifest.is_file() {
            return Some(manifest);
        }
    }
    None
}

fn row(kind: RowKind, table: &str, id: &str, field: &str, key: &str, source: &str) -> Row {
    Row::new(kind, table, id, field, key, source)
}

/// A fresh extraction: valid rows with every translation blank.
fn untranslated_rows() -> Vec<Row> {
    vec![
        row(
            RowKind::Table,
            "guide",
            "1001",
            "",
            "guide:1001",
            common::TABLE_SOURCES[0],
        ),
        row(
            RowKind::Table,
            "guide",
            "1002",
            "",
            "guide:1002",
            common::TABLE_SOURCES[1],
        ),
        row(
            RowKind::Startup,
            "builtInLangString",
            common::STARTUP_ROWS[0].0,
            "jp",
            &format!("startup:{}", common::STARTUP_ROWS[0].0),
            common::STARTUP_ROWS[0].1,
        ),
    ]
}

/// One translated table row and one translated startup row.
fn translated_rows() -> Vec<Row> {
    let mut rows = untranslated_rows();
    rows[0].translation = "Quest start".to_owned();
    rows[2].translation = "Start game".to_owned();
    rows
}

fn write_rows(path: &Path, rows: &[Row]) {
    fs::write(path, catalog::render(rows)).expect("write catalog");
}

/// Select the fixed test CSV through the catalog Browse button.
fn select_catalog(window: windows_sys::Win32::Foundation::HWND) {
    ui::click(ui::control(window, ID_CATALOG_BROWSE).expect("catalog browse button"));
}

#[test]
fn install_follows_the_translated_row_count() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = temp.path().join("translation.csv");
    let settings_path = temp.path().join("settings.json");
    write_rows(&catalog_path, &untranslated_rows());
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: None,
        },
    )
    .expect("save settings");

    let mut session = ui::launch_env(
        &settings_path,
        Some(&state),
        None,
        &[("PROMILIAEN_GUI_OPEN_PATH", &catalog_path)],
    );
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    assert!(enabled(window, ID_EXTRACT), "extract needs only a game");
    assert!(!enabled(window, ID_UPDATE), "update needs a catalog");
    assert!(!enabled(window, ID_INSTALL), "install needs a catalog");

    // Selecting a fresh extraction disables Install but not Extract or Update.
    select_catalog(window);
    ui::wait_until(
        "the untranslated selection",
        Duration::from_secs(15),
        || control_text(window, ID_CATALOG_PATH) == catalog_path.display().to_string(),
    );
    ui::wait_until("install to stay off", Duration::from_secs(15), || {
        !enabled(window, ID_INSTALL) && control_text(window, ID_INSTALL_NOTE) == NO_TRANSLATIONS
    });
    assert!(
        !control_text(window, ID_STATUS).contains(NO_TRANSLATIONS),
        "the status must not repeat the install note: {}",
        control_text(window, ID_STATUS)
    );
    assert!(enabled(window, ID_EXTRACT), "extract keeps working");
    assert!(enabled(window, ID_UPDATE), "update keeps working");
    assert!(!enabled(window, ID_RESTORE), "there is nothing to restore");

    // A translated CSV makes Install available as soon as it is selected.
    write_rows(&catalog_path, &translated_rows());
    select_catalog(window);
    ui::wait_until("the translated selection", Duration::from_secs(15), || {
        enabled(window, ID_INSTALL)
    });

    // Editing the CSV back to zero while the window is open must be caught
    // before any write, even though the button was enabled a moment ago.
    write_rows(&catalog_path, &untranslated_rows());
    ui::click(ui::control(window, ID_INSTALL).expect("install button"));
    ui::wait_until("the edit to be detected", Duration::from_secs(15), || {
        control_text(window, ID_INSTALL_NOTE) == NO_TRANSLATIONS && !enabled(window, ID_INSTALL)
    });
    assert_eq!(snapshot(&game), original, "the game was not changed");
    assert!(
        backup_manifest(&state).is_none(),
        "no backup manifest was left behind"
    );

    // Selecting the CSV again after it is translated enables Install at once.
    write_rows(&catalog_path, &translated_rows());
    select_catalog(window);
    ui::wait_until(
        "install to be available again",
        Duration::from_secs(15),
        || enabled(window, ID_INSTALL),
    );
    ui::click(ui::control(window, ID_INSTALL).expect("install button"));
    ui::wait_until(
        "the installation to finish",
        Duration::from_secs(120),
        || {
            control_text(window, ID_STATUS).contains("Installed")
                && backup_manifest(&state).is_some()
        },
    );
    assert!(
        backup_manifest(&state).is_some(),
        "the originals are backed up"
    );
    assert_ne!(snapshot(&game), original, "the game was patched");

    // Restore stays available for the genuine backup even when the selected
    // CSV has no translations.
    write_rows(&catalog_path, &untranslated_rows());
    select_catalog(window);
    ui::wait_until(
        "the restore-ready selection",
        Duration::from_secs(15),
        || {
            !enabled(window, ID_INSTALL)
                && enabled(window, ID_RESTORE)
                && control_text(window, ID_INSTALL_NOTE) == NO_TRANSLATIONS
        },
    );
    assert_eq!(control_text(window, ID_INSTALL_NOTE), NO_TRANSLATIONS);
    ui::click(ui::control(window, ID_RESTORE).expect("restore button"));
    ui::wait_until("the restore to finish", Duration::from_secs(120), || {
        snapshot(&game) == original && backup_manifest(&state).is_none()
    });
    assert_eq!(snapshot(&game), original, "every original byte returned");
    ui::close_and_wait(&mut session, window);
}
