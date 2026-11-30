//! The Step 3 translation status follows the selected installation.
//!
//! The window checks the remembered game folder on startup and again after a
//! folder switch, install, restore, or failure. A result for an older folder
//! must never replace the status of the folder now selected.

#![cfg(windows)]

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use tempfile::TempDir;

use common::gui as ui;
use promiliaen::apply;
use promiliaen::catalog::{self, Row, RowKind};
use promiliaen::gui::settings::{self, Settings};
use promiliaen::ops::Store;

const ID_GAME_PATH: i32 = 101;
const ID_GAME_BROWSE: i32 = 102;
const ID_CATALOG_PATH: i32 = 111;
const ID_CATALOG_BROWSE: i32 = 112;
const ID_TRANSLATION_STATUS: i32 = 134;
const ID_INSTALL: i32 = 132;
const ID_RESTORE: i32 = 133;
const ID_STATUS: i32 = 201;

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

fn status(window: windows_sys::Win32::Foundation::HWND) -> String {
    control_text(window, ID_TRANSLATION_STATUS)
}

fn run(cwd: &Path, game: &Path, state: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(cwd)
        .args(args)
        .env("PROMILIAEN_STATE_DIR", state)
        .env("PROMILIAEN_GAME_DIR", game)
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

fn catalog_rows(translation: &str) -> Vec<Row> {
    let mut table = Row::new(
        RowKind::Table,
        "guide",
        "1001",
        "",
        "guide:1001",
        common::TABLE_SOURCES[0],
    );
    table.translation = translation.to_owned();
    let mut startup = Row::new(
        RowKind::Startup,
        "builtInLangString",
        common::STARTUP_ROWS[0].0,
        "jp",
        format!("startup:{}", common::STARTUP_ROWS[0].0),
        common::STARTUP_ROWS[0].1,
    );
    startup.translation = "Start game".to_owned();
    vec![table, startup]
}

fn write_catalog(path: &Path, translation: &str) -> PathBuf {
    fs::write(path, catalog::render(&catalog_rows(translation))).expect("write catalog");
    path.to_path_buf()
}

fn manifest_bytes(state: &Path, game: &Path) -> Vec<u8> {
    let backup = Store::with_base(state)
        .installation(game)
        .backup_dir()
        .join("manifest.json");
    fs::read(backup).expect("read backup manifest")
}

#[test]
fn a_reopened_window_shows_the_patch_without_a_csv() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let first = write_catalog(&temp.path().join("first.csv"), "Quest start");
    success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", first.to_str().expect("catalog path")],
    ));
    let patched = snapshot(&game);
    let backup_before = manifest_bytes(&state, &game);
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: None,
        },
    )
    .expect("save settings");
    let second = write_catalog(&temp.path().join("second.csv"), "Begin the quest");

    // Reopen without a CSV: the status appears on its own.
    let mut session = ui::launch_with_vars(
        &settings_path,
        Some(&state),
        None,
        &[("PROMILIAEN_GUI_OPEN_PATH", &second)],
        &[],
    );
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until("the installed status", Duration::from_secs(30), || {
        status(window).contains("Already patched")
    });
    assert!(
        !enabled(window, ID_INSTALL),
        "install is disabled for a patched game"
    );
    assert_eq!(control_text(window, 142), "Patch installed");
    let launch = ui::control(window, 141).expect("launch button");
    let style =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(launch, -16) };
    assert_eq!(style & 15, 0, "the launch button uses the standard style");

    assert!(
        enabled(window, ID_RESTORE),
        "restore is available for the patch"
    );
    assert_eq!(
        control_text(window, ID_CATALOG_PATH),
        "",
        "the status does not wait for a CSV"
    );

    // Selecting another CSV must not clear or change the game's status.
    ui::click(ui::control(window, ID_CATALOG_BROWSE).expect("catalog browse"));
    ui::wait_until("the second catalog", Duration::from_secs(15), || {
        control_text(window, ID_CATALOG_PATH) == second.display().to_string()
    });
    assert!(
        status(window).contains("Already patched"),
        "selecting a CSV keeps the game status: {}",
        status(window)
    );
    assert!(!enabled(window, ID_INSTALL));

    // A CLI apply with the second catalog cannot replace the patch.
    let output = run(
        temp.path(),
        &game,
        &state,
        &["apply", second.to_str().expect("catalog path")],
    );
    assert!(
        !output.status.success(),
        "a second install must be refused: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(snapshot(&game), patched, "the game was not changed");
    assert_eq!(
        manifest_bytes(&state, &game),
        backup_before,
        "the original backup was not changed"
    );
    ui::close_and_wait(&mut session, window);

    // After a restore the status clears and the translated CSV enables Install.
    success(&run(temp.path(), &game, &state, &["restore"]));
    assert_eq!(snapshot(&game), original, "every original byte returned");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: Some(first.clone()),
        },
    )
    .expect("save settings");
    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window =
        ui::wait_for_window(session.id(), Duration::from_secs(15)).expect("the GUI did not reopen");
    ui::wait_until("the restored status", Duration::from_secs(30), || {
        status(window).contains("No PromiliaEN patch recorded") && enabled(window, ID_INSTALL)
    });
    assert_eq!(control_text(window, 142), "Patch not installed");
    assert!(!enabled(window, ID_RESTORE), "nothing is left to restore");
    ui::close_and_wait(&mut session, window);
}

#[test]
fn switching_folders_discards_a_stale_status() {
    let temp = TempDir::new().expect("temp directory");
    let patched_game = common::build_synthetic_game(&temp.path().join("Patched Game"));
    let fresh_game = common::build_synthetic_game(&temp.path().join("Fresh Game"));
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"), "Quest start");
    success(&run(
        temp.path(),
        &patched_game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(patched_game.clone()),
            translation_csv: Some(catalog_path),
        },
    )
    .expect("save settings");

    // The first check is for the patched game and is deliberately slow; the
    // folder is switched before it can report.
    let mut session = ui::launch_with_vars(
        &settings_path,
        Some(&state),
        None,
        &[("PROMILIAEN_GUI_FOLDER_PATH", &fresh_game)],
        &[("PROMILIAEN_GUI_CHECK_DELAY_MS", "3000")],
    );
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    assert_eq!(control_text(window, 142), "Checking patch status...");
    assert!(
        status(window).contains("checking"),
        "the status check is visible: {}",
        status(window)
    );
    assert!(
        !enabled(window, ID_INSTALL),
        "install waits for the running check"
    );

    ui::click(ui::control(window, ID_GAME_BROWSE).expect("game browse"));
    ui::wait_until(
        "the fresh folder to be checked",
        Duration::from_secs(30),
        || {
            control_text(window, ID_GAME_PATH) == fresh_game.display().to_string()
                && status(window).contains("No PromiliaEN patch recorded")
                && enabled(window, ID_INSTALL)
        },
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        status(window).contains("No PromiliaEN patch recorded"),
        "the old folder's result was discarded: {}",
        status(window)
    );
    assert!(
        !status(window).contains("Already patched"),
        "the patched status from the old folder must not return: {}",
        status(window)
    );
    ui::close_and_wait(&mut session, window);
}

#[test]
fn an_interrupted_install_is_shown_and_restorable() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let install = Store::with_base(&state).installation(&game);
    let build = apply::build(
        &game,
        &catalog_rows("Quest start"),
        None,
        &temp.path().join("partial-build"),
    )
    .expect("build patch");
    apply::install(&game, &build, install.backup_dir(), Some(1)).expect("install one file");
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: None,
        },
    )
    .expect("save settings");

    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until("the interrupted status", Duration::from_secs(30), || {
        status(window).contains("Install interrupted")
    });
    assert_eq!(control_text(window, 142), "Patch status needs attention");
    assert!(!enabled(window, ID_INSTALL), "install is blocked");
    assert!(enabled(window, ID_RESTORE), "restore is offered");

    ui::click(ui::control(window, ID_RESTORE).expect("restore button"));
    ui::wait_until("the restore to finish", Duration::from_secs(120), || {
        snapshot(&game) == original && status(window).contains("No PromiliaEN patch recorded")
    });
    assert_eq!(snapshot(&game), original, "every original byte returned");
    ui::close_and_wait(&mut session, window);
}

#[test]
fn files_changed_by_another_tool_block_both_actions() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"), "Quest start");
    success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    let patched = snapshot(&game);
    let changed = patched
        .keys()
        .find(|path| original.get(*path) != patched.get(*path))
        .expect("a patched file")
        .clone();
    fs::write(game.join(&changed), b"changed by another tool").expect("change the file");
    let backup_before = manifest_bytes(&state, &game);
    let settings_path = temp.path().join("settings.json");
    settings::save(
        &settings_path,
        &Settings {
            game_dir: Some(game.clone()),
            translation_csv: Some(catalog_path),
        },
    )
    .expect("save settings");

    let mut session = ui::launch(&settings_path, Some(&state), None);
    let window = ui::wait_for_window(session.id(), Duration::from_secs(15))
        .expect("the GUI did not open a window");
    ui::wait_until("the changed status", Duration::from_secs(30), || {
        status(window).contains("changed outside PromiliaEN")
    });
    assert!(!enabled(window, ID_INSTALL), "install is blocked");
    assert!(!enabled(window, ID_RESTORE), "restore is blocked too");
    let detail = control_text(window, ID_STATUS);
    assert!(
        detail.contains(
            &changed
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned()
        ),
        "the status names the changed file: {detail}"
    );
    assert_eq!(
        manifest_bytes(&state, &game),
        backup_before,
        "the backup was preserved"
    );
    ui::close_and_wait(&mut session, window);
}
