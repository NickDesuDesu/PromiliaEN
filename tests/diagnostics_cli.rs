//! Session logs from the command line.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;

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

fn logs(state: &Path) -> Vec<PathBuf> {
    let mut files = fs::read_dir(state.join("logs"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn newest_log(state: &Path) -> String {
    let path = logs(state)
        .into_iter()
        .max_by_key(|path| {
            fs::metadata(path)
                .and_then(|metadata| metadata.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH)
        })
        .expect("a session log");
    fs::read_to_string(&path).expect("read the session log")
}

fn write_catalog(path: &Path, translation: &str) {
    let row = promiliaen::catalog::Row {
        kind: promiliaen::catalog::RowKind::Table,
        table: "guide".to_owned(),
        id: "1001".to_owned(),
        field: String::new(),
        key: "guide:1001".to_owned(),
        source: common::TABLE_SOURCES[0].to_owned(),
        source_sha256: promiliaen::catalog::source_hash(common::TABLE_SOURCES[0]),
        translation: translation.to_owned(),
    };
    fs::write(path, promiliaen::catalog::render(&[row])).expect("write catalog");
}

#[test]
fn extract_and_update_leave_a_readable_session_log() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let extracted = temp.path().join("extract.csv");
    success(&run(
        temp.path(),
        &game,
        &state,
        &["extract", extracted.to_str().expect("output path")],
    ));
    let text = newest_log(&state);

    assert!(text.contains("session start:"), "{text}");
    assert!(text.contains("entry=cli"), "{text}");
    assert!(text.contains(&format!("version={}", env!("CARGO_PKG_VERSION"))));
    assert!(text.contains("extract start:"), "{text}");
    assert!(text.contains("extract package: raw_base_package"), "{text}");
    assert!(
        text.contains("extract package: raw_streaming_package"),
        "{text}"
    );
    assert!(text.contains("extract outcome: success"), "{text}");
    assert!(text.contains("session end:"), "{text}");
    assert!(
        !text.contains(common::TABLE_SOURCES[0]),
        "game text must stay out of the log: {text}"
    );
    assert!(
        text.lines().count() < 200,
        "normal extraction samples progress instead of logging every row"
    );

    let updated = temp.path().join("update.csv");
    success(&run(
        temp.path(),
        &game,
        &state,
        &[
            "update",
            extracted.to_str().expect("previous path"),
            updated.to_str().expect("output path"),
        ],
    ));
    let text = newest_log(&state);
    assert!(text.contains("update start:"), "{text}");
    assert!(text.contains("update carry:"), "{text}");
    assert!(text.contains("carried"), "{text}");
    assert!(text.contains("missing"), "{text}");
    assert!(text.contains("update outcome: success"), "{text}");
}

#[test]
fn a_damaged_archive_names_the_file_and_the_cause() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let pack = game
        .join("AzurPromiliaJP_Data")
        .join(".res/raw_streaming_package/BundleFiles")
        .join(common::TABLE_PACK);
    let mut bytes = fs::read(&pack).expect("read the pack");
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0xff;
    fs::write(&pack, bytes).expect("damage the pack");

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &[
            "extract",
            temp.path().join("out.csv").to_str().expect("path"),
        ],
    ));
    let text = newest_log(&state);

    assert!(stderr.contains("checksum"), "{stderr}");
    assert!(
        text.contains("raw_streaming_package"),
        "the last package is named: {text}"
    );
    assert!(
        text.contains(common::TABLE_PACK),
        "the failing file is named: {text}"
    );
    assert!(text.contains("checksum"), "the cause is named: {text}");
    assert!(text.contains("extract outcome:"), "{text}");
    assert!(text.contains("caused by:"), "{text}");
}

#[test]
fn csv_rejections_and_blocked_installs_are_recorded() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let locale = temp.path().join("locale.csv");
    fs::write(&locale, "key,source,translation\r\nstart,jp,Start\r\n").expect("write locale");

    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", locale.to_str().expect("path")],
    ));
    assert!(stderr.contains("combined catalog"), "{stderr}");
    let text = newest_log(&state);
    assert!(text.contains("apply start:"), "{text}");
    assert!(text.contains("apply catalog: reading"), "{text}");
    assert!(text.contains("apply outcome:"), "{text}");
    assert!(text.contains("combined catalog"), "{text}");

    let empty = temp.path().join("untranslated.csv");
    write_catalog(&empty, "");
    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", empty.to_str().expect("path")],
    ));
    assert!(stderr.contains("0 translated rows"), "{stderr}");
    let text = newest_log(&state);
    assert!(text.contains("0 translated rows"), "{text}");
    assert!(text.contains("apply blocked:"), "{text}");

    let translated = temp.path().join("translated.csv");
    write_catalog(&translated, "Quest start");
    success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", translated.to_str().expect("path")],
    ));
    let stderr = failure(&run(
        temp.path(),
        &game,
        &state,
        &["apply", translated.to_str().expect("path")],
    ));
    assert!(stderr.contains("already patched"), "{stderr}");
    let text = newest_log(&state);
    assert!(text.contains("apply blocked:"), "{text}");
    assert!(text.contains("already patched"), "{text}");
    assert!(
        !text.contains("Quest start"),
        "translations must stay out of the log: {text}"
    );
}

#[test]
fn a_restore_verification_failure_is_recorded() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let catalog = temp.path().join("catalog.csv");
    write_catalog(&catalog, "Quest start");
    success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog.to_str().expect("path")],
    ));
    let backup = fs::read_dir(state.join("installations"))
        .expect("installations")
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("backup/0000.original"))
        .find(|path| path.is_file())
        .expect("a backup copy");
    fs::write(&backup, b"damaged").expect("damage the backup");

    let stderr = failure(&run(temp.path(), &game, &state, &["restore"]));
    assert!(stderr.contains("restore stopped"), "{stderr}");
    let text = newest_log(&state);
    assert!(text.contains("restore start:"), "{text}");
    assert!(text.contains("restore discover:"), "{text}");
    assert!(text.contains("restore outcome:"), "{text}");
    assert!(text.contains("0000.original"), "{text}");
}

#[test]
fn an_unwritable_log_folder_does_not_hide_the_result() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    fs::create_dir_all(&state).expect("create state folder");
    fs::write(state.join("logs"), b"not a folder").expect("block the logs folder");

    let output = run(temp.path(), &game, &state, &["doctor"]);
    let stdout = success(&output);
    let stderr = String::from_utf8(output.stderr).expect("stderr");
    assert!(stdout.contains("Ready."), "{stdout}");
    assert!(stderr.contains("Warning:"), "{stderr}");
    assert!(stderr.contains("log folder"), "{stderr}");

    let catalog = temp.path().join("catalog.csv");
    fs::write(&catalog, b"not a catalog").expect("write bad catalog");
    let output = run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog.to_str().expect("path")],
    );
    let stderr = String::from_utf8(output.stderr).expect("stderr");
    assert!(!output.status.success());
    assert!(stderr.contains("Warning:"), "{stderr}");
    assert!(
        stderr.contains("Error:") && stderr.contains("combined catalog"),
        "the original error is preserved: {stderr}"
    );
}

#[test]
fn concurrent_sessions_write_their_own_logs() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let mut children = Vec::new();
    for _ in 0..2 {
        children.push(
            Command::new(env!("CARGO_BIN_EXE_promiliaen"))
                .current_dir(temp.path())
                .args(["doctor"])
                .env("PROMILIAEN_STATE_DIR", &state)
                .env("PROMILIAEN_GAME_DIR", &game)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("start a concurrent session"),
        );
    }
    for child in children {
        success(&child.wait_with_output().expect("wait for the session"));
    }

    let sessions = logs(&state)
        .into_iter()
        .filter(|path| {
            fs::read_to_string(path)
                .map(|text| text.contains("entry=cli"))
                .unwrap_or(false)
        })
        .count();
    assert!(sessions >= 2, "both sessions wrote a log");
}

#[test]
fn rotation_keeps_the_folder_bounded() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    fs::create_dir_all(state.join("logs")).expect("create logs folder");
    for index in 0..25 {
        fs::write(
            state
                .join("logs")
                .join(format!("promiliaen-20000101-000000-000-{index:04}.log")),
            b"old session",
        )
        .expect("write old log");
    }

    success(&run(temp.path(), &game, &state, &["doctor"]));

    let files = logs(&state);
    assert!(
        files.len() <= promiliaen::diag::MAX_SESSION_LOGS,
        "{files:?}"
    );
    let newest = files
        .into_iter()
        .max_by_key(|path| fs::metadata(path).and_then(|m| m.modified()).ok())
        .expect("a fresh log");
    let text = fs::read_to_string(&newest).expect("read the log");
    assert!(text.contains("session start:"), "{text}");
}

#[test]
fn a_configuration_failure_is_logged() {
    let temp = TempDir::new().expect("temp directory");
    let config = temp.path().join("config");
    fs::create_dir_all(&config).expect("create config folder");
    fs::write(config.join("game.local.json"), b"{not json").expect("write config");
    let state = temp.path().join("state");

    let output = Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(temp.path())
        .args(["doctor"])
        .env("PROMILIAEN_STATE_DIR", &state)
        .env_remove("PROMILIAEN_GAME_DIR")
        .env_remove("PROMILIAEN_UNITY_KEY")
        .output()
        .expect("run the promiliaen binary");
    let stderr = failure(&output);
    assert!(stderr.contains("game.local.json"), "{stderr}");

    let text = newest_log(&state);
    assert!(text.contains("WARN  game resolve:"), "{text}");
    assert!(text.contains("game.local.json"), "{text}");
    assert!(text.contains("command failed:"), "{text}");
}

#[test]
fn a_backup_recovery_is_logged() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let state = temp.path().join("state");
    let catalog = temp.path().join("catalog.csv");
    write_catalog(&catalog, "Quest start");
    let installation = promiliaen::ops::Store::with_base(&state).installation(&game);
    fs::create_dir_all(installation.backup_dir()).expect("create backup folder");
    fs::write(
        installation.backup_dir().join("manifest.json"),
        br#"{"version":1,"files":[]}"#,
    )
    .expect("write empty manifest");

    success(&run(
        temp.path(),
        &game,
        &state,
        &["apply", catalog.to_str().expect("path")],
    ));

    let text = newest_log(&state);
    assert!(text.contains("backup recover:"), "{text}");
    assert!(text.contains("retiring the empty record"), "{text}");
    assert!(text.contains("the empty record was removed"), "{text}");
}
