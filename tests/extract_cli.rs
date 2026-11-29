//! End-to-end checks for `promiliaen extract` on a synthetic installation.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};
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

fn row_line(kind: &str, table: &str, id: &str, field: &str, key: &str, source: &str) -> String {
    format!(
        "\"{kind}\",\"{table}\",\"{id}\",\"{field}\",\"{key}\",\"{source}\",\"{}\",\"\"\r\n",
        format!("{:x}", Sha256::digest(source.as_bytes()))
    )
}

fn expected_catalog() -> Vec<u8> {
    let mut expected = Vec::new();
    expected.extend_from_slice(b"\xef\xbb\xbf");
    expected.extend_from_slice(b"kind,table,id,field,key,source,source_sha256,translation\r\n");
    expected.extend_from_slice(
        row_line(
            "table",
            "guide",
            "1001",
            "",
            "guide:1001",
            common::TABLE_SOURCES[0],
        )
        .as_bytes(),
    );
    expected.extend_from_slice(
        row_line(
            "table",
            "guide",
            "1002",
            "",
            "guide:1002",
            common::TABLE_SOURCES[1],
        )
        .as_bytes(),
    );
    expected.extend_from_slice(
        row_line(
            "startup",
            "builtInLangString",
            common::STARTUP_ROWS[0].0,
            "jp",
            &format!("startup:{}", common::STARTUP_ROWS[0].0),
            common::STARTUP_ROWS[0].1,
        )
        .as_bytes(),
    );
    expected
}

fn fixture() -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("temp directory");
    let game_root = common::build_synthetic_game(&temp.path().join("Game"));
    (temp, game_root)
}

#[test]
fn extract_writes_the_combined_catalog() {
    let (temp, game_root) = fixture();
    let output = temp.path().join("catalog.csv");

    let stdout = success(&run(
        temp.path(),
        &game_root,
        &["extract", output.to_str().expect("output path")],
    ));

    assert!(stdout.contains("2 table rows"), "{stdout}");
    assert!(stdout.contains("1 startup strings"), "{stdout}");
    assert!(stdout.contains("0 static UI rows"), "{stdout}");
    let produced = fs::read(&output).expect("read output");
    assert_eq!(produced, expected_catalog());
}

#[test]
fn extract_refuses_to_overwrite_an_existing_catalog() {
    let (temp, game_root) = fixture();
    let output = temp.path().join("catalog.csv");
    fs::write(&output, b"keep me").expect("write existing output");

    let stderr = failure(&run(
        temp.path(),
        &game_root,
        &["extract", output.to_str().expect("output path")],
    ));

    assert!(stderr.contains("already exists"), "{stderr}");
    assert_eq!(fs::read(&output).expect("read output"), b"keep me");
}

#[test]
fn extract_refuses_to_write_inside_the_game_folder() {
    let (temp, game_root) = fixture();
    let output = game_root.join("AzurPromiliaJP_Data/inside.csv");

    let stderr = failure(&run(
        temp.path(),
        &game_root,
        &["extract", output.to_str().expect("output path")],
    ));

    assert!(stderr.contains("outside the game installation"), "{stderr}");
    assert!(!output.exists(), "no file was written inside the game");
}
