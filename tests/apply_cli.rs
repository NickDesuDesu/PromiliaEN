//! End-to-end checks for building, installing, and restoring a patch.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use promiliaen::apply;
use promiliaen::catalog::{self, Row, RowKind};
use tempfile::TempDir;

fn run(cwd: &Path, game_root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(cwd)
        .args(args)
        .env("PROMILIAEN_STATE_DIR", cwd.join("state"))
        .env_remove("PROMILIAEN_GAME_DIR")
        .env_remove("PROMILIAEN_UNITY_KEY")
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

/// Every backup manifest under a state root, whichever installation owns it.
fn backup_manifests(state: &Path) -> Vec<PathBuf> {
    let mut manifests = Vec::new();
    let Ok(entries) = fs::read_dir(state.join("installations")) else {
        return manifests;
    };
    for entry in entries {
        let manifest = entry
            .expect("installation state entry")
            .path()
            .join("backup/manifest.json");
        if manifest.is_file() {
            manifests.push(manifest);
        }
    }
    manifests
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

fn assert_restored(root: &Path, original: &HashMap<PathBuf, Vec<u8>>) {
    let current = snapshot(root);
    assert_eq!(current.len(), original.len(), "file list changed");
    for (path, bytes) in original {
        assert_eq!(
            current.get(path),
            Some(bytes),
            "{} was not restored",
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

/// The same rows a fresh extraction produces: every translation blank.
fn untranslated_rows() -> Vec<Row> {
    vec![
        Row::new(
            RowKind::Table,
            "guide",
            "1001",
            "",
            "guide:1001",
            common::TABLE_SOURCES[0],
        ),
        Row::new(
            RowKind::Table,
            "guide",
            "1002",
            "",
            "guide:1002",
            common::TABLE_SOURCES[1],
        ),
        Row::new(
            RowKind::Startup,
            "builtInLangString",
            common::STARTUP_ROWS[0].0,
            "jp",
            format!("startup:{}", common::STARTUP_ROWS[0].0),
            common::STARTUP_ROWS[0].1,
        ),
    ]
}

#[test]
fn applies_and_restores_a_synthetic_patch() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game_root);
    let catalog_path = temp.path().join("catalog.csv");
    fs::write(&catalog_path, catalog::render(&catalog_rows())).expect("write catalog");

    let stdout = success(&run(
        temp.path(),
        &game_root,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));
    assert!(stdout.contains("2 table cells"), "{stdout}");
    assert!(stdout.contains("1 startup strings"), "{stdout}");
    assert!(stdout.contains("Installed"), "{stdout}");

    // Extract the installed game and confirm the translations are its text.
    let extracted = temp.path().join("installed.csv");
    success(&run(
        temp.path(),
        &game_root,
        &["extract", extracted.to_str().expect("output path")],
    ));
    let installed = catalog::read_combined(&fs::read(&extracted).expect("read extraction"))
        .expect("read installed catalog");
    let sources = installed
        .rows
        .iter()
        .map(|row| (row.key.as_str(), row.source.as_str()))
        .collect::<HashMap<_, _>>();
    assert_eq!(sources.get("guide:1001"), Some(&"Quest start"));
    assert_eq!(sources.get("guide:1002"), Some(&"Settings"));
    let startup_key = format!("startup:{}", common::STARTUP_ROWS[0].0);
    assert_eq!(sources.get(startup_key.as_str()), Some(&"Start game"));

    success(&run(temp.path(), &game_root, &["restore"]));
    assert_restored(&game_root, &original);
}

#[test]
fn a_build_stages_the_packs_it_discovered_not_fixed_names() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    let build_dir = temp.path().join("build");

    let build = apply::build(&game_root, &catalog_rows(), None, &build_dir).expect("build patch");
    let packs = build
        .files
        .iter()
        .map(|file| file.relative.to_string_lossy().into_owned())
        .filter(|relative| relative.ends_with(".r"))
        .collect::<Vec<_>>();

    assert!(
        packs
            .iter()
            .any(|relative| relative.ends_with(common::POOL_PACK)),
        "the discovered pool pack was staged: {packs:?}"
    );
    assert!(
        packs
            .iter()
            .any(|relative| relative.ends_with(common::TABLE_PACK)),
        "the discovered table pack was staged: {packs:?}"
    );
}

#[test]
fn a_missing_pool_reports_discovery_instead_of_a_fixed_name() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    fs::remove_file(
        game_root
            .join("AzurPromiliaJP_Data")
            .join(".res/raw_base_package/BundleFiles")
            .join(common::POOL_PACK),
    )
    .expect("remove the pool pack");

    let error = apply::build(
        &game_root,
        &catalog_rows(),
        None,
        &temp.path().join("build"),
    )
    .expect_err("no pool archive");

    let message = error.to_string();
    assert!(
        message.contains("no verified VString pool and Japanese table pair"),
        "{message}"
    );
    assert!(
        !message.contains("heqmts9lcjdvbupu0x2wpg.r"),
        "the old fixed name is not part of the failure: {message}"
    );
}

#[test]
fn recovers_from_an_interrupted_install() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game_root);
    let rows = catalog_rows();
    let build_dir = temp.path().join("build");
    let backup_dir = temp.path().join("backup");

    let build = apply::build(&game_root, &rows, None, &build_dir).expect("build patch");
    let report = apply::install(&game_root, &build, &backup_dir, Some(1)).expect("partial install");
    assert!(report.partial);
    assert_eq!(report.files, 1);
    let interrupted = snapshot(&game_root);
    assert_ne!(interrupted, original, "one file was written");

    apply::restore(&backup_dir).expect("restore after interruption");
    assert_restored(&game_root, &original);
}

#[test]
fn a_stale_catalog_row_stops_the_build() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    let mut row = translated(
        RowKind::Table,
        "guide",
        "1001",
        "",
        "guide:1001",
        "different text",
        "Quest start",
    );
    row.source_sha256 = catalog::source_hash(&row.source);
    let build_dir = temp.path().join("build");
    let error = apply::build(&game_root, &[row], None, &build_dir).expect_err("stale row");
    assert!(error.to_string().contains("no longer matches"), "{error}");
}

#[test]
fn an_untranslated_catalog_is_refused_before_staging() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game_root);
    let state = temp.path().join("state");
    let catalog_path = temp.path().join("catalog.csv");
    fs::write(&catalog_path, catalog::render(&untranslated_rows())).expect("write catalog");

    let stderr = failure(&run(
        temp.path(),
        &game_root,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));

    assert!(stderr.contains("0 translated rows"), "{stderr}");
    assert_eq!(snapshot(&game_root), original, "the game was not changed");
    assert!(
        backup_manifests(&state).is_empty(),
        "no backup manifest was left behind"
    );
}

#[test]
fn a_catalog_edited_back_to_zero_is_refused() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game_root);
    let state = temp.path().join("state");
    let catalog_path = temp.path().join("catalog.csv");
    let mut rows = catalog_rows();
    fs::write(&catalog_path, catalog::render(&rows)).expect("write translated catalog");
    assert_eq!(
        catalog::read_combined(&fs::read(&catalog_path).expect("read catalog"))
            .expect("valid catalog")
            .translated,
        3
    );
    // An external editor blanks the translations after the file was loaded.
    for row in &mut rows {
        row.translation.clear();
    }
    fs::write(&catalog_path, catalog::render(&rows)).expect("write zero catalog");

    let stderr = failure(&run(
        temp.path(),
        &game_root,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));

    assert!(stderr.contains("0 translated rows"), "{stderr}");
    assert_eq!(snapshot(&game_root), original, "the game was not changed");
    assert!(
        backup_manifests(&state).is_empty(),
        "no backup manifest was left behind"
    );
}

#[test]
fn translated_rows_with_no_applicable_change_are_refused() {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    let original = snapshot(&game_root);
    let state = temp.path().join("state");
    let catalog_path = temp.path().join("catalog.csv");
    // Shared-table rows are translated but this build has no writer for them,
    // so there is nothing it can apply.
    let mut row = Row::new(
        RowKind::Shared,
        "item",
        "7",
        "name",
        "shared:item:7:name:1",
        "回復薬",
    );
    row.translation = "Medicine".to_owned();
    fs::write(&catalog_path, catalog::render(&[row])).expect("write catalog");

    let stderr = failure(&run(
        temp.path(),
        &game_root,
        &["apply", catalog_path.to_str().expect("catalog path")],
    ));

    assert!(stderr.contains("shared-row translations"), "{stderr}");
    assert_eq!(snapshot(&game_root), original, "the game was not changed");
    assert!(
        backup_manifests(&state).is_empty(),
        "no backup manifest was left behind"
    );
}
