//! End-to-end checks for `promiliaen update` against a synthetic installation.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use promiliaen::catalog::{self, Row, RowKind};
use tempfile::TempDir;

fn run(cwd: &Path, game_root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(cwd)
        .args(args)
        .env("PROMILIAEN_STATE_DIR", cwd.join("state"))
        .env_remove("PROMILIAEN_GAME_DIR")
        .env("PROMILIAEN_GAME_DIR", game_root)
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

fn translated(
    kind: RowKind,
    table: &str,
    id: &str,
    field: &str,
    source: &str,
    translation: &str,
) -> Row {
    let key = match kind {
        RowKind::Table => format!("{table}:{id}"),
        RowKind::Startup => format!("startup:{id}"),
        RowKind::Shared => format!("shared:{table}:{id}:{field}:1"),
        RowKind::StaticUi => format!("static_ui:{id}"),
    };
    let mut row = Row::new(kind, table, id, field, key, source);
    row.translation = translation.to_owned();
    row
}

fn previous_rows() -> Vec<Row> {
    vec![
        translated(
            RowKind::Table,
            "guide",
            "1001",
            "",
            common::TABLE_SOURCES[0],
            "Quest start",
        ),
        translated(
            RowKind::Table,
            "guide",
            "2002",
            "",
            common::TABLE_SOURCES[1],
            "Settings",
        ),
        translated(
            RowKind::Startup,
            "builtInLangString",
            "start",
            "jp",
            common::STARTUP_ROWS[0].1,
            "Start game",
        ),
        translated(RowKind::Table, "guide", "3003", "", "古い", "Old"),
    ]
}

fn expected_updated_rows() -> Vec<Row> {
    vec![
        translated(
            RowKind::Table,
            "guide",
            "1001",
            "",
            common::TABLE_SOURCES[0],
            "Quest start",
        ),
        translated(
            RowKind::Table,
            "guide",
            "1002",
            "",
            common::TABLE_SOURCES[1],
            "Settings",
        ),
        translated(
            RowKind::Startup,
            "builtInLangString",
            "start",
            "jp",
            common::STARTUP_ROWS[0].1,
            "Start game",
        ),
    ]
}

fn fixture() -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    (temp, game_root)
}

#[test]
fn update_carries_translations_and_reports_counts() {
    let (temp, game_root) = fixture();
    let previous = temp.path().join("previous.csv");
    fs::write(&previous, catalog::render(&previous_rows())).expect("write previous catalog");
    let output = temp.path().join("updated.csv");

    let stdout = success(&run(
        temp.path(),
        &game_root,
        &[
            "update",
            previous.to_str().expect("previous path"),
            output.to_str().expect("output path"),
        ],
    ));

    assert!(
        stdout.contains("3 rows, 3 carried (1 remapped), 0 changed, 1 missing"),
        "{stdout}"
    );
    let produced = fs::read(&output).expect("read updated catalog");
    assert_eq!(produced, catalog::render(&expected_updated_rows()));

    let parsed = catalog::read_combined(&produced).expect("read updated catalog");
    assert_eq!(parsed.rows.len(), 3);
    assert_eq!(parsed.translated, 3);
    let keys = parsed
        .rows
        .iter()
        .map(|row| row.key.as_str())
        .collect::<Vec<_>>();
    assert_eq!(keys, ["guide:1001", "guide:1002", "startup:start"]);
}

#[test]
fn repeating_an_update_preserves_translations_and_keys() {
    let (temp, game_root) = fixture();
    let previous = temp.path().join("previous.csv");
    fs::write(&previous, catalog::render(&previous_rows())).expect("write previous catalog");
    let first = temp.path().join("first.csv");
    success(&run(
        temp.path(),
        &game_root,
        &[
            "update",
            previous.to_str().expect("previous path"),
            first.to_str().expect("first path"),
        ],
    ));

    let second = temp.path().join("second.csv");
    let stdout = success(&run(
        temp.path(),
        &game_root,
        &[
            "update",
            first.to_str().expect("first path"),
            second.to_str().expect("second path"),
        ],
    ));

    assert!(
        stdout.contains("3 rows, 3 carried (0 remapped), 0 changed, 0 missing"),
        "{stdout}"
    );
    assert_eq!(
        fs::read(&first).expect("first catalog"),
        fs::read(&second).expect("second catalog"),
        "a repeated update must not change the catalog"
    );
    let parsed = catalog::read_combined(&fs::read(&second).expect("second catalog"))
        .expect("read second catalog");
    assert_eq!(parsed.rows.len(), 3);
    let mut keys = parsed
        .rows
        .iter()
        .map(|row| row.key.clone())
        .collect::<Vec<_>>();
    let total = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), total, "no duplicate keys");
}

#[test]
fn update_refuses_to_overwrite_an_existing_catalog() {
    let (temp, game_root) = fixture();
    let previous = temp.path().join("previous.csv");
    fs::write(&previous, catalog::render(&previous_rows())).expect("write previous catalog");
    let output = temp.path().join("updated.csv");
    fs::write(&output, b"keep me").expect("write existing output");

    let stderr = failure(&run(
        temp.path(),
        &game_root,
        &[
            "update",
            previous.to_str().expect("previous path"),
            output.to_str().expect("output path"),
        ],
    ));

    assert!(stderr.contains("already exists"), "{stderr}");
    assert_eq!(fs::read(&output).expect("read output"), b"keep me");
}

#[test]
fn update_rejects_a_malformed_previous_catalog() {
    let (temp, game_root) = fixture();
    let previous = temp.path().join("previous.csv");
    fs::write(&previous, b"key,source,translation\r\n").expect("write malformed previous");
    let output = temp.path().join("updated.csv");

    let stderr = failure(&run(
        temp.path(),
        &game_root,
        &[
            "update",
            previous.to_str().expect("previous path"),
            output.to_str().expect("output path"),
        ],
    ));

    assert!(
        stderr.contains("combined catalog must start with"),
        "{stderr}"
    );
    assert!(!output.exists(), "no catalog is written after a bad input");
}
