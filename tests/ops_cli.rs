//! Shared operation entry points, per-installation state, and locking.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use promiliaen::apply;
use promiliaen::backup::Backup;
use promiliaen::catalog::{self, Row, RowKind};
use promiliaen::ops::{Installation, Store};
use tempfile::TempDir;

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
            "{} does not match",
            path.display()
        );
    }
}

fn translated(
    kind: RowKind,
    table: &str,
    id: &str,
    field: &str,
    key: &str,
    source: &str,
    translation: &str,
) -> Row {
    let mut row = Row::new(kind, table, id, field, key, source);
    row.translation = translation.to_owned();
    row
}

fn catalog_rows() -> Vec<Row> {
    vec![
        translated(
            RowKind::Table,
            "guide",
            "1001",
            "",
            "guide:1001",
            common::TABLE_SOURCES[0],
            "Quest start",
        ),
        translated(
            RowKind::Table,
            "guide",
            "1002",
            "",
            "guide:1002",
            common::TABLE_SOURCES[1],
            "Settings",
        ),
        translated(
            RowKind::Startup,
            "builtInLangString",
            common::STARTUP_ROWS[0].0,
            "jp",
            &format!("startup:{}", common::STARTUP_ROWS[0].0),
            common::STARTUP_ROWS[0].1,
            "Start game",
        ),
    ]
}

fn write_catalog(path: &Path) -> PathBuf {
    fs::write(path, catalog::render(&catalog_rows())).expect("write catalog");
    path.to_path_buf()
}

fn run(cwd: &Path, game_root: &Path, state_root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(cwd)
        .args(args)
        .env("PROMILIAEN_STATE_DIR", state_root)
        .env("PROMILIAEN_GAME_DIR", game_root)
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

fn failure(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

fn installation(state_root: &Path, game_root: &Path) -> Installation {
    Store::with_base(state_root).installation(game_root)
}

fn manifest_path(installation: &Installation) -> PathBuf {
    installation.backup_dir().join("manifest.json")
}

/// Reproduce what the previous release wrote after an apply with nothing to
/// translate: a valid manifest that lists no files.
fn write_empty_manifest(installation: &Installation) {
    fs::create_dir_all(installation.backup_dir()).expect("create backup folder");
    fs::write(
        manifest_path(installation),
        b"{\n  \"version\": 1,\n  \"files\": []\n}\n",
    )
    .expect("write empty manifest");
}

#[test]
fn apply_from_the_library_and_restore_from_another_directory() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));

    let report = installation(&state, &game)
        .apply_catalog(&catalog_path, None)
        .expect("apply through the shared entry point");
    assert!(report.installed.files >= 3, "several files were installed");
    assert!(!report.installed.partial);
    assert!(report.backup.is_dir());
    assert_ne!(snapshot(&game), original, "the game was patched");

    let elsewhere = temp.path().join("Another Working Directory");
    fs::create_dir_all(&elsewhere).expect("create working directory");
    let stdout = success(&run(&elsewhere, &game, &state, &["restore"]));

    assert!(stdout.contains("Original files restored."), "{stdout}");
    assert_same(&game, &original);
    assert_eq!(
        installation(&state, &game)
            .backup_location()
            .expect("look for a backup"),
        None,
        "the backup was consumed by the restore"
    );
}

#[test]
fn two_installations_keep_separate_backups() {
    let temp = TempDir::new().expect("temp directory");
    let first = common::build_synthetic_game(&temp.path().join("First Game"));
    let second = common::build_synthetic_game(&temp.path().join("Second Game"));
    let first_original = snapshot(&first);
    let second_original = snapshot(&second);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));

    installation(&state, &first)
        .apply_catalog(&catalog_path, None)
        .expect("apply to the first installation");
    let second_report = installation(&state, &second)
        .apply_catalog(&catalog_path, None)
        .expect("apply to the second installation");
    assert!(second_report.backup.is_dir());

    // Restore the first install from an unrelated directory; the second
    // installation and its backup must not move.
    let elsewhere = temp.path().join("Elsewhere");
    fs::create_dir_all(&elsewhere).expect("create working directory");
    success(&run(&elsewhere, &first, &state, &["restore"]));
    assert_same(&first, &first_original);
    assert_ne!(
        snapshot(&second),
        second_original,
        "the second game is patched"
    );
    assert!(
        installation(&state, &second)
            .backup_location()
            .expect("look for a backup")
            .is_some(),
        "the second installation still has its backup"
    );

    success(&run(&elsewhere, &second, &state, &["restore"]));
    assert_same(&second, &second_original);
}

#[test]
fn a_legacy_tmp_backup_can_still_be_restored() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let working = temp.path().join("Old Working Directory");
    fs::create_dir_all(&working).expect("create working directory");
    let legacy = working.join("tmp/backup");
    let build = apply::build(&game, &catalog_rows(), None, &temp.path().join("build"))
        .expect("build patch");
    apply::install(&game, &build, &legacy, None).expect("install with a legacy backup");
    assert_ne!(snapshot(&game), original);
    assert!(legacy.join("manifest.json").is_file());

    let stdout = success(&run(
        &working,
        &game,
        &temp.path().join("state"),
        &["restore"],
    ));

    assert!(stdout.contains("Original files restored."), "{stdout}");
    assert_same(&game, &original);
    assert!(
        !legacy.exists(),
        "the legacy backup was removed after restore"
    );
}

#[test]
fn a_legacy_backup_for_another_installation_is_not_touched() {
    let temp = TempDir::new().expect("temp directory");
    let first = common::build_synthetic_game(&temp.path().join("First Game"));
    let second = common::build_synthetic_game(&temp.path().join("Second Game"));
    let first_original = snapshot(&first);
    let second_original = snapshot(&second);
    let working = temp.path().join("Old Working Directory");
    fs::create_dir_all(&working).expect("create working directory");
    let legacy = working.join("tmp/backup");
    let build = apply::build(&first, &catalog_rows(), None, &temp.path().join("build"))
        .expect("build patch");
    apply::install(&first, &build, &legacy, None).expect("install with a legacy backup");
    assert!(legacy.join("manifest.json").is_file());

    let stderr = failure(&run(
        &working,
        &second,
        &temp.path().join("state"),
        &["restore"],
    ));

    assert!(stderr.contains("no backup was found"), "{stderr}");
    assert!(
        legacy.join("manifest.json").is_file(),
        "the other backup stays"
    );
    assert_ne!(
        snapshot(&first),
        first_original,
        "the first game stays patched"
    );
    assert_same(&second, &second_original);
}

#[test]
fn overlapping_operations_are_refused_until_the_lock_is_released() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));
    let elsewhere = temp.path().join("Elsewhere");
    fs::create_dir_all(&elsewhere).expect("create working directory");

    let lock = installation(&state, &game)
        .lock_exclusive()
        .expect("hold the installation lock");
    let apply = failure(&run(
        &elsewhere,
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    assert!(apply.contains("another PromiliaEN operation"), "{apply}");
    assert_same(&game, &original);

    let restore = failure(&run(&elsewhere, &game, &state, &["restore"]));
    assert!(
        restore.contains("another PromiliaEN operation"),
        "{restore}"
    );
    drop(lock);

    success(&run(
        &elsewhere,
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    assert_ne!(snapshot(&game), original);
    success(&run(&elsewhere, &game, &state, &["restore"]));
    assert_same(&game, &original);
}

#[test]
fn an_empty_record_from_a_previous_release_is_cleared_on_apply() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));
    let install = installation(&state, &game);
    write_empty_manifest(&install);

    let stdout = success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));

    assert!(
        stdout.contains("Cleared an empty backup record"),
        "the recovery is reported: {stdout}"
    );
    assert_ne!(snapshot(&game), original, "the game was patched");
    let backup = install
        .backup_location()
        .expect("read the new backup")
        .expect("a real backup replaced the empty record");
    let files = Backup::open(backup.directory())
        .expect("open the new backup")
        .files()
        .len();
    assert!(files >= 3, "the backup records the installed files");

    success(&run(temp.path(), &game, &state, &["restore"]));
    assert_same(&game, &original);
    assert_eq!(
        install.backup_location().expect("look for a backup"),
        None,
        "the restored backup and the empty record are both gone"
    );
}

#[test]
fn an_empty_record_with_payloads_is_preserved() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));
    let install = installation(&state, &game);
    write_empty_manifest(&install);
    let payload = install.backup_dir().join("0000.original");
    fs::write(&payload, b"leftover bytes").expect("write unexpected payload");
    let manifest_before = fs::read(manifest_path(&install)).expect("read manifest");

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));

    assert!(stderr.contains("empty record"), "{stderr}");
    assert!(stderr.contains("0000.original"), "{stderr}");
    assert_eq!(
        fs::read(manifest_path(&install)).expect("read manifest"),
        manifest_before,
        "the record was not retired"
    );
    assert_eq!(
        fs::read(&payload).expect("read payload"),
        b"leftover bytes",
        "the unexpected file was not removed"
    );
    assert_same(&game, &original);
}

#[test]
fn a_malformed_backup_manifest_is_preserved() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));
    let install = installation(&state, &game);
    fs::create_dir_all(install.backup_dir()).expect("create backup folder");
    fs::write(manifest_path(&install), b"{not json").expect("write malformed manifest");

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));

    assert!(stderr.contains("invalid backup manifest"), "{stderr}");
    assert_eq!(
        fs::read(manifest_path(&install)).expect("read manifest"),
        b"{not json",
        "the malformed record was preserved"
    );
    assert_same(&game, &original);
}

#[test]
fn another_installations_empty_record_is_left_alone() {
    let temp = TempDir::new().expect("temp directory");
    let first = common::build_synthetic_game(&temp.path().join("First Game"));
    let second = common::build_synthetic_game(&temp.path().join("Second Game"));
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));
    let first_install = installation(&state, &first);
    write_empty_manifest(&first_install);
    let first_manifest = fs::read(manifest_path(&first_install)).expect("read manifest");

    success(&run(
        temp.path(),
        &second,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));

    assert_eq!(
        fs::read(manifest_path(&first_install)).expect("read first manifest"),
        first_manifest,
        "the other installation's record was not retired"
    );
    assert_eq!(
        installation(&state, &first)
            .backup_state()
            .expect("read first state"),
        promiliaen::ops::BackupState::EmptyRecord {
            directory: first_install.backup_dir().to_path_buf()
        },
        "the other installation still owns its empty record"
    );
}

#[test]
fn a_partially_applied_backup_blocks_apply_and_restores() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"));
    let install = installation(&state, &game);
    let build = apply::build(
        &game,
        &catalog_rows(),
        None,
        &temp.path().join("partial-build"),
    )
    .expect("build patch");
    let report = apply::install(&game, &build, install.backup_dir(), Some(1))
        .expect("install one file and stop");
    assert!(report.partial);
    let interrupted = snapshot(&game);
    assert_ne!(interrupted, original);

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    assert!(stderr.contains("backup already exists"), "{stderr}");
    assert_same(&game, &interrupted);
    assert!(
        manifest_path(&install).is_file(),
        "the interrupted backup is still recorded"
    );

    success(&run(temp.path(), &game, &state, &["restore"]));
    assert_same(&game, &original);
}
