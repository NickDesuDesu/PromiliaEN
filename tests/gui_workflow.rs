//! Drive the numbered steps of the desktop app from start to finish.
//!
//! The test uses a synthetic game and catalog, so it exercises the same
//! operations a user does: extract a CSV, update it, install it, reopen the
//! window, and restore every original byte. The command line performs the same
//! extract and update on the same fixture, and its output must match.

#![cfg(windows)]

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use tempfile::TempDir;

use common::gui as ui;
use promiliaen::catalog::{self, Row};
use promiliaen::gui::settings::{self, Settings};
use promiliaen::{carry, game};

const ID_GAME_PATH: i32 = 101;
const ID_CATALOG_PATH: i32 = 111;
const ID_INSTALL_NOTE: i32 = 131;
const ID_STATUS: i32 = 201;
const ID_EXTRACT: i32 = 121;
const ID_UPDATE: i32 = 122;
const ID_INSTALL: i32 = 132;
const ID_RESTORE: i32 = 133;
const ID_LAUNCH: i32 = 141;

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

fn assert_same(root: &Path, expected: &HashMap<PathBuf, Vec<u8>>) {
    let current = snapshot(root);
    assert_eq!(current.len(), expected.len(), "file list changed");
    for (path, bytes) in expected {
        assert_eq!(
            current.get(path),
            Some(bytes),
            "{} does not match its original bytes",
            path.display()
        );
    }
}

fn run_cli(state: &Path, game: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .args(["--game-dir", game.to_str().expect("game path")])
        .args(args)
        .env("PROMILIAEN_STATE_DIR", state)
        .env_remove("PROMILIAEN_UNITY_KEY")
        .output()
        .expect("run the promiliaen binary")
}

fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn control_text(window: windows_sys::Win32::Foundation::HWND, id: i32) -> String {
    ui::control(window, id).map(ui::text).unwrap_or_default()
}

fn status(window: windows_sys::Win32::Foundation::HWND) -> String {
    control_text(window, ID_STATUS)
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

/// Every session log, because the workflow opens several windows.
fn all_logs(state: &Path) -> String {
    let mut text = String::new();
    for entry in fs::read_dir(state.join("logs")).expect("read the logs folder") {
        let path = entry.expect("log entry").path();
        if path.extension().is_some_and(|extension| extension == "log") {
            text.push_str(&fs::read_to_string(&path).unwrap_or_default());
        }
    }
    text
}

#[test]
fn launch_game_records_the_argument_and_working_directory() {
    const STANDIN: &str = r#"
use std::io::Write;
fn main() {
    let out = std::env::var("PROMILIAEN_STANDIN_OUT").expect("output path");
    let mut file = std::fs::File::create(out).expect("create record");
    writeln!(file, "cwd={}", std::env::current_dir().expect("cwd").display())
        .expect("write cwd");
    for argument in std::env::args().skip(1) {
        writeln!(file, "arg={argument}").expect("write argument");
    }
}
"#;
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game Folder With Spaces"));
    let source = temp.path().join("standin.rs");
    fs::write(&source, STANDIN).expect("write stand-in source");
    let executable = game.join("AzurPromiliaJP.exe");
    let status = Command::new("rustc")
        .arg("--edition=2021")
        .arg("-o")
        .arg(&executable)
        .arg(&source)
        .status()
        .expect("run rustc to build the stand-in");
    assert!(status.success(), "the launch stand-in did not compile");
    let record = temp.path().join("record.txt");
    let settings_path = temp.path().join("settings.json");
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
        Some(&temp.path().join("state")),
        None,
        &[("PROMILIAEN_STANDIN_OUT", &record)],
    );
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    let button = ui::control(window, ID_LAUNCH).expect("launch button");
    assert!(
        ui::enabled(button),
        "launch is enabled for a folder with the executable"
    );

    ui::click(button);
    ui::wait_until("the stand-in to run", Duration::from_secs(30), || {
        record.is_file()
    });
    let text = fs::read_to_string(&record).expect("read stand-in record");
    let expected = std::path::absolute(&game).expect("absolute game path");
    assert!(
        text.lines()
            .any(|line| line == format!("cwd={}", expected.display())),
        "the game runs in its own folder:\n{text}"
    );
    let arguments = text
        .lines()
        .filter_map(|line| line.strip_prefix("arg="))
        .collect::<Vec<_>>();
    assert_eq!(
        arguments,
        vec!["-start=azurpromilia_launcher"],
        "exactly one launcher argument:\n{text}"
    );
    ui::close_and_wait(&mut session, window);
    let log = newest_log(&temp.path().join("state"));
    assert!(log.contains("launch start:"), "{log}");
    assert!(log.contains("launch spawned:"), "{log}");
}

#[test]
fn a_broken_executable_reports_a_launch_error() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    fs::write(game.join("AzurPromiliaJP.exe"), b"not a real executable")
        .expect("write broken executable");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game),
            translation_csv: None,
        },
    )
    .expect("save settings");

    let mut session = ui::launch(&settings_path, Some(&temp.path().join("state")), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    let button = ui::control(window, ID_LAUNCH).expect("launch button");
    assert!(ui::enabled(button), "a file is offered for launching");

    ui::click(button);
    ui::wait_until("the launch error", Duration::from_secs(10), || {
        status(window).contains("could not be started")
    });
    assert!(
        status(window).contains("AzurPromiliaJP.exe"),
        "the error names the executable: {}",
        status(window)
    );
    ui::close_and_wait(&mut session, window);
    let log = newest_log(&temp.path().join("state"));
    assert!(log.contains("launch failed:"), "{log}");
    assert!(log.contains("AzurPromiliaJP.exe"), "{log}");
}

#[test]
fn the_numbered_steps_extract_update_install_and_restore() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    fs::write(game_root.join("AzurPromiliaJP.exe"), b"stub").expect("write executable");
    let original = snapshot(&game_root);
    let save_dir = temp.path().join("saved");
    fs::create_dir_all(&save_dir).expect("create save folder");
    let state = temp.path().join("state");
    let cli_state = temp.path().join("cli-state");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game_root.clone()),
            translation_csv: None,
        },
    )
    .expect("save settings");

    let mut session = ui::launch(&settings_path, Some(&state), Some(&save_dir));
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15)).unwrap_or_else(|| {
        panic!("the GUI did not open a window");
    });

    // Step 2 starts with extraction available and the CSV actions off.
    assert!(enabled(window, ID_EXTRACT), "extract needs only the game");
    assert!(!enabled(window, ID_UPDATE), "update needs a catalog");
    assert!(!enabled(window, ID_INSTALL), "install needs a catalog");
    assert!(!enabled(window, ID_RESTORE), "nothing to restore yet");

    // Extract CSV selects the new file only after it exists.
    ui::click(ui::control(window, ID_EXTRACT).expect("extract button"));
    let extracted = save_dir.join("promiliaen-extract.csv");
    ui::wait_until("the extraction to finish", Duration::from_secs(60), || {
        extracted.is_file()
            && control_text(window, ID_CATALOG_PATH) == extracted.display().to_string()
    });
    let expected_extract = catalog::render(
        &game::extract_installation(&game_root)
            .expect("extract")
            .rows,
    );
    assert_eq!(
        fs::read(&extracted).expect("read extraction"),
        expected_extract,
        "the window writes the same catalog as the library"
    );
    assert_eq!(
        settings::load(&settings_path).settings.translation_csv,
        Some(extracted.clone()),
        "the extracted catalog is remembered"
    );
    assert!(enabled(window, ID_UPDATE), "update is now available");
    assert!(
        !enabled(window, ID_INSTALL),
        "an untranslated extraction does not enable install"
    );
    assert!(
        control_text(window, ID_INSTALL_NOTE) == promiliaen::gui::validate::NO_TRANSLATIONS,
        "the zero-row reason is shown: {}",
        control_text(window, ID_INSTALL_NOTE)
    );

    // The same fixture produces identical bytes through the command line.
    let cli_extract = temp.path().join("cli-extract.csv");
    success(&run_cli(
        &cli_state,
        &game_root,
        &["extract", cli_extract.to_str().expect("cli path")],
    ));
    assert_eq!(
        fs::read(&cli_extract).expect("read cli extraction"),
        expected_extract,
        "CLI and window agree on the extracted catalog"
    );

    // Update CSV carries the selected catalog into a new file.
    ui::click(ui::control(window, ID_UPDATE).expect("update button"));
    let updated = save_dir.join("promiliaen-updated.csv");
    ui::wait_until("the update to finish", Duration::from_secs(60), || {
        updated.is_file() && control_text(window, ID_CATALOG_PATH) == updated.display().to_string()
    });
    let previous = catalog::read_combined(&fs::read(&extracted).expect("read extracted"))
        .expect("read extracted catalog");
    let (rows, _) = carry::carry(
        &game::extract_installation(&game_root)
            .expect("extract")
            .rows,
        &previous.rows,
    );
    assert_eq!(
        fs::read(&updated).expect("read update"),
        catalog::render(&rows),
        "the window carries the same rows as the library"
    );
    let cli_update = temp.path().join("cli-updated.csv");
    success(&run_cli(
        &cli_state,
        &game_root,
        &[
            "update",
            extracted.to_str().expect("extracted path"),
            cli_update.to_str().expect("cli update path"),
        ],
    ));
    assert_eq!(
        fs::read(&cli_update).expect("read cli update"),
        fs::read(&updated).expect("read update"),
        "CLI and window agree on the updated catalog"
    );

    // Translate one row in the selected catalog. The window does not poll the
    // file, so reopen it to validate the edited CSV before installing.
    let mut catalog = catalog::read_combined(&fs::read(&updated).expect("read update"))
        .expect("read update catalog");
    let row: &mut Row = catalog
        .rows
        .iter_mut()
        .find(|row| row.key == "guide:1001")
        .expect("translated row");
    row.translation = "Quest start".to_owned();
    fs::write(&updated, catalog::render(&catalog.rows)).expect("write translation");

    ui::close_and_wait(&mut session, window);
    let mut session = ui::launch(&settings_path, Some(&state), Some(&save_dir));
    let window =
        ui::wait_for_window(session.id(), Duration::from_secs(15)).expect("the GUI did not reopen");
    assert!(
        enabled(window, ID_INSTALL),
        "a translated catalog enables install"
    );

    ui::click(ui::control(window, ID_INSTALL).expect("install button"));
    ui::wait_until(
        "the installation and its status check to finish",
        Duration::from_secs(120),
        || {
            status(window).contains("Installed")
                && backup_manifest(&state).is_some()
                && enabled(window, ID_RESTORE)
        },
    );
    assert!(status(window).contains("Installed"), "{}", status(window));
    assert_ne!(snapshot(&game_root), original, "the game was patched");
    assert!(!enabled(window, ID_INSTALL), "install waits for a restore");
    assert!(enabled(window, ID_RESTORE), "the backup can be restored");
    let installed = game::extract_installation(&game_root)
        .expect("extract installed game")
        .rows;
    assert_eq!(
        installed
            .iter()
            .find(|row| row.key == "guide:1001")
            .map(|row| row.source.as_str()),
        Some("Quest start"),
        "the installed text comes from the selected catalog"
    );

    // Reopen with the automated save folder: both paths return, install waits,
    // and a suggested output that already exists is refused without touching
    // the previous catalog.
    ui::close_and_wait(&mut session, window);
    let mut session = ui::launch(&settings_path, Some(&state), Some(&save_dir));
    let window =
        ui::wait_for_window(session.id(), Duration::from_secs(15)).expect("the GUI did not reopen");
    assert_eq!(
        control_text(window, ID_GAME_PATH),
        game_root.display().to_string()
    );
    assert_eq!(
        control_text(window, ID_CATALOG_PATH),
        updated.display().to_string()
    );
    ui::wait_until("the reopened status check", Duration::from_secs(30), || {
        enabled(window, ID_RESTORE)
    });
    assert!(
        !enabled(window, ID_INSTALL),
        "install still waits for a restore"
    );
    assert!(enabled(window, ID_RESTORE), "restore is offered on reopen");

    let updated_bytes = fs::read(&updated).expect("read update");
    ui::click(ui::control(window, ID_UPDATE).expect("update button"));
    ui::wait_until(
        "the existing output to be refused",
        Duration::from_secs(10),
        || status(window).contains("already exists"),
    );
    assert_eq!(
        control_text(window, ID_CATALOG_PATH),
        updated.display().to_string(),
        "a refused export keeps the previous selection"
    );
    assert_eq!(
        fs::read(&updated).expect("read update"),
        updated_bytes,
        "the existing catalog was not changed"
    );

    // A cancelled save dialog keeps the selection and the settings; this
    // window has no automated save folder, so the real dialog opens.
    ui::close_and_wait(&mut session, window);
    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window =
        ui::wait_for_window(session.id(), Duration::from_secs(15)).expect("the GUI did not reopen");
    let settings_before = fs::read(&settings_path).expect("read settings");
    ui::click(ui::control(window, ID_UPDATE).expect("update button"));
    let dialog = ui::wait_for_dialog(session.id(), Duration::from_secs(10))
        .expect("the update opens a save dialog");
    ui::command(dialog, ui::IDCANCEL);
    ui::wait_until("the save dialog to close", Duration::from_secs(10), || {
        !ui::is_window(dialog)
    });
    assert_eq!(
        control_text(window, ID_CATALOG_PATH),
        updated.display().to_string(),
        "cancelling must keep the previous selection"
    );
    assert_eq!(
        fs::read(&settings_path).expect("read settings"),
        settings_before,
        "cancelling must not rewrite the settings"
    );

    // Restore is still offered when the translation CSV is gone.
    ui::close_and_wait(&mut session, window);
    fs::remove_file(&updated).expect("remove the catalog");
    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window =
        ui::wait_for_window(session.id(), Duration::from_secs(15)).expect("the GUI did not reopen");
    ui::wait_until("the reopened status check", Duration::from_secs(30), || {
        enabled(window, ID_RESTORE)
    });
    assert!(
        status(window).contains("does not exist") || !enabled(window, ID_INSTALL),
        "the missing CSV is reported: {}",
        status(window)
    );
    assert!(
        !enabled(window, ID_INSTALL),
        "install needs a valid CSV even when a backup exists"
    );
    assert!(
        enabled(window, ID_RESTORE),
        "restore is offered without the CSV"
    );

    ui::click(ui::control(window, ID_RESTORE).expect("restore button"));
    ui::wait_until("the restore to finish", Duration::from_secs(120), || {
        snapshot(&game_root) == original && backup_manifest(&state).is_none()
    });
    assert_same(&game_root, &original);
    assert!(status(window).contains("Restored"), "{}", status(window));
    assert!(
        enabled(window, ID_INSTALL) == false,
        "install stays unavailable without a CSV"
    );
    assert!(!enabled(window, ID_RESTORE), "the backup was consumed");
    ui::close_and_wait(&mut session, window);
    let log = all_logs(&state);
    assert!(log.contains("extract outcome: success"), "{log}");
    assert!(log.contains("update outcome: success"), "{log}");
    assert!(log.contains("apply outcome: success"), "{log}");
    assert!(log.contains("restore outcome: success"), "{log}");
}
