//! Serial and automatic worker modes must produce identical catalogs.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

fn run(cwd: &Path, game: &Path, state: &Path, extra: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_promiliaen"));
    command
        .current_dir(cwd)
        .args(args)
        .env("PROMILIAEN_STATE_DIR", state)
        .env("PROMILIAEN_GAME_DIR", game)
        .env_remove("PROMILIAEN_UNITY_KEY")
        .env_remove("PROMILIAEN_JOBS")
        .env_remove("PROMILIAEN_MEMORY_MB");
    for (name, value) in extra {
        command.env(name, value);
    }
    command.output().expect("run the promiliaen binary")
}

fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn newest_log(state: &Path) -> String {
    let mut files = fs::read_dir(state.join("logs"))
        .expect("read logs")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
        .collect::<Vec<PathBuf>>();
    files.sort_by_key(|path| fs::metadata(path).and_then(|m| m.modified()).ok());
    fs::read_to_string(files.last().expect("a session log")).expect("read the session log")
}

#[test]
fn serial_automatic_and_low_memory_extract_update_agree() {
    let temp = TempDir::new().expect("temp directory");
    let game = common::build_synthetic_game(&temp.path().join("Game"));
    let serial_state = temp.path().join("state-serial");
    let parallel_state = temp.path().join("state-parallel");
    let low_state = temp.path().join("state-low");
    let serial = temp.path().join("serial.csv");
    let parallel = temp.path().join("parallel.csv");
    let low = temp.path().join("low.csv");

    success(&run(
        temp.path(),
        &game,
        &serial_state,
        &[("PROMILIAEN_JOBS", "1")],
        &["extract", serial.to_str().expect("path")],
    ));
    success(&run(
        temp.path(),
        &game,
        &parallel_state,
        &[("PROMILIAEN_JOBS", "4")],
        &["extract", parallel.to_str().expect("path")],
    ));
    success(&run(
        temp.path(),
        &game,
        &low_state,
        &[("PROMILIAEN_MEMORY_MB", "1")],
        &["extract", low.to_str().expect("path")],
    ));

    let serial_bytes = fs::read(&serial).expect("read serial");
    assert_eq!(fs::read(&parallel).expect("read parallel"), serial_bytes);
    assert_eq!(fs::read(&low).expect("read low memory"), serial_bytes);

    let serial_log = newest_log(&serial_state);
    let parallel_log = newest_log(&parallel_state);
    let low_log = newest_log(&low_state);
    assert!(
        serial_log.contains("extract workers: 1 workers: PROMILIAEN_JOBS=1"),
        "{serial_log}"
    );
    assert!(
        parallel_log.contains("extract workers: 4 workers: PROMILIAEN_JOBS=4"),
        "{parallel_log}"
    );
    assert!(
        low_log.contains("cannot hold two"),
        "the low budget falls back to one worker: {low_log}"
    );

    let serial_update = temp.path().join("serial-update.csv");
    let parallel_update = temp.path().join("parallel-update.csv");
    let serial_stdout = success(&run(
        temp.path(),
        &game,
        &serial_state,
        &[("PROMILIAEN_JOBS", "1")],
        &[
            "update",
            serial.to_str().expect("previous"),
            serial_update.to_str().expect("output"),
        ],
    ));
    let parallel_stdout = success(&run(
        temp.path(),
        &game,
        &parallel_state,
        &[("PROMILIAEN_JOBS", "4")],
        &[
            "update",
            serial.to_str().expect("previous"),
            parallel_update.to_str().expect("output"),
        ],
    ));

    assert_eq!(
        fs::read(&parallel_update).expect("read parallel update"),
        fs::read(&serial_update).expect("read serial update")
    );
    let counts = |text: &str| {
        text.lines()
            .find(|line| line.contains("rows,"))
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(counts(&parallel_stdout), counts(&serial_stdout));
}
