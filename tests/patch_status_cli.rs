//! The shared patch-status check through `doctor` and the apply path.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use promiliaen::apply;
use promiliaen::catalog::{self, Row, RowKind};
use promiliaen::ops::{Installation, Store};
use tempfile::TempDir;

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

fn failure(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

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

fn translated(table: &str, id: &str, source: &str, translation: &str) -> Row {
    let mut row = Row::new(
        RowKind::Table,
        table,
        id,
        "",
        format!("{table}:{id}"),
        source,
    );
    row.translation = translation.to_owned();
    row
}

fn catalog_rows(translation: &str) -> Vec<Row> {
    vec![
        translated("guide", "1001", common::TABLE_SOURCES[0], translation),
        {
            let mut row = Row::new(
                RowKind::Startup,
                "builtInLangString",
                common::STARTUP_ROWS[0].0,
                "jp",
                format!("startup:{}", common::STARTUP_ROWS[0].0),
                common::STARTUP_ROWS[0].1,
            );
            row.translation = "Start game".to_owned();
            row
        },
    ]
}

fn write_catalog(path: &Path, translation: &str) -> PathBuf {
    fs::write(path, catalog::render(&catalog_rows(translation))).expect("write catalog");
    path.to_path_buf()
}

fn installation(state: &Path, game: &Path) -> Installation {
    Store::with_base(state).installation(game)
}

fn manifest_bytes(state: &Path, game: &Path) -> Vec<u8> {
    fs::read(installation(state, game).backup_dir().join("manifest.json"))
        .expect("read backup manifest")
}

#[test]
fn doctor_reports_no_record_patched_and_restored() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"), "Quest start");

    let text = success(&run(temp.path(), &game, &state, &["doctor"]));
    assert!(
        text.contains("Translation status: No PromiliaEN patch recorded"),
        "{text}"
    );

    success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    let text = success(&run(temp.path(), &game, &state, &["doctor"]));
    assert!(
        text.contains("Translation status: Already patched"),
        "{text}"
    );

    success(&run(temp.path(), &game, &state, &["restore"]));
    let text = success(&run(temp.path(), &game, &state, &["doctor"]));
    assert!(
        text.contains("Translation status: No PromiliaEN patch recorded"),
        "{text}"
    );
}

#[test]
fn a_second_catalog_cannot_install_over_a_patch() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let first = write_catalog(&temp.path().join("first.csv"), "Quest start");
    success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", first.to_str().expect("catalog path")],
    ));
    let patched = snapshot(&game);
    let manifest = manifest_bytes(&state, &game);
    let second = write_catalog(&temp.path().join("second.csv"), "Begin the quest");

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", second.to_str().expect("catalog path")],
    ));

    assert!(stderr.contains("already patched"), "{stderr}");
    assert!(stderr.contains("backup already exists"), "{stderr}");
    assert_eq!(snapshot(&game), patched, "the game was not changed");
    assert_eq!(
        manifest_bytes(&state, &game),
        manifest,
        "the backup was not changed"
    );
}

#[test]
fn doctor_reports_an_interrupted_install() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game);
    let state = temp.path().join("state");
    let catalog_path = write_catalog(&temp.path().join("catalog.csv"), "Quest start");
    let install = installation(&state, &game);
    let build = apply::build(
        &game,
        &catalog_rows("Quest start"),
        None,
        &temp.path().join("partial-build"),
    )
    .expect("build patch");
    apply::install(&game, &build, install.backup_dir(), Some(1)).expect("install one file");

    let text = success(&run(temp.path(), &game, &state, &["doctor"]));
    assert!(text.contains("Install interrupted"), "{text}");

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    assert!(stderr.contains("an earlier install stopped"), "{stderr}");

    success(&run(temp.path(), &game, &state, &["restore"]));
    assert_eq!(snapshot(&game), original, "every original byte returned");
}

#[test]
fn doctor_reports_files_changed_by_another_tool() {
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

    let text = success(&run(temp.path(), &game, &state, &["doctor"]));
    assert!(
        text.contains("Translation status: A recorded file changed outside PromiliaEN"),
        "{text}"
    );
    assert!(
        text.contains(
            &changed
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned()
        ),
        "the report names the file: {text}"
    );

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    assert!(
        stderr.contains("does not match its original or installed hash"),
        "{stderr}"
    );
}
