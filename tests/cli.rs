//! End-to-end checks for the `promiliaen` command line.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

fn run(cwd: &Path, game_dir: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_promiliaen"));
    command
        .current_dir(cwd)
        .args(args)
        .env("PROMILIAEN_STATE_DIR", cwd.join("state"))
        .env_remove("PROMILIAEN_GAME_DIR");
    if let Some(game_dir) = game_dir {
        command.env("PROMILIAEN_GAME_DIR", game_dir);
    }
    command.output().expect("run the promiliaen binary")
}

fn run_with_flag(cwd: &Path, game_dir: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_promiliaen"));
    command
        .current_dir(cwd)
        .env_remove("PROMILIAEN_GAME_DIR")
        .env("PROMILIAEN_STATE_DIR", cwd.join("state"))
        .args(["--game-dir", game_dir.to_str().expect("game path")])
        .args(args);
    command.output().expect("run the promiliaen binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

fn success(output: &Output) -> String {
    assert!(
        output.status.success(),
        "command failed: {}",
        stderr(output)
    );
    stdout(output)
}

fn failure(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded: {}",
        stdout(output)
    );
    stderr(output)
}

fn install(root: &Path) {
    fs::create_dir_all(root.join("AzurPromiliaJP_Data")).expect("create game data folder");
}

fn write_config(root: &Path, game_dir: &Path) {
    let directory = root.join("config");
    fs::create_dir_all(&directory).expect("create config directory");
    let value = serde_json::to_string(&game_dir.display().to_string()).expect("encode path");
    fs::write(
        directory.join("game.local.json"),
        format!("{{\"game_dir\": {value}}}\n"),
    )
    .expect("write config");
}

#[test]
fn environment_variable_selects_the_game_folder() {
    let temp = TempDir::new().expect("temp directory");
    let game = temp.path().join("Game Folder");
    install(&game);

    let output = run(temp.path(), Some(&game), &["doctor"]);

    let text = success(&output);
    assert!(text.contains("Game folder:"), "{text}");
    assert!(text.contains(&game.display().to_string()), "{text}");
    assert!(text.contains("PROMILIAEN_GAME_DIR"), "{text}");
    assert!(text.contains("Data folder:"), "{text}");
    assert!(text.contains("Ready."), "{text}");
}

#[test]
fn config_file_selects_the_game_folder() {
    let temp = TempDir::new().expect("temp directory");
    let game = temp.path().join("ConfiguredGame");
    install(&game);
    write_config(temp.path(), &game);

    let output = run(temp.path(), None, &["doctor"]);

    let text = success(&output);
    assert!(text.contains(&game.display().to_string()), "{text}");
    assert!(text.contains("config file"), "{text}");
    assert!(text.contains("game.local.json"), "{text}");
}

#[test]
fn environment_variable_wins_over_the_config_file() {
    let temp = TempDir::new().expect("temp directory");
    let configured = temp.path().join("ConfiguredGame");
    let overridden = temp.path().join("OverriddenGame");
    install(&configured);
    install(&overridden);
    write_config(temp.path(), &configured);

    let output = run(temp.path(), Some(&overridden), &["doctor"]);

    let text = success(&output);
    assert!(text.contains(&overridden.display().to_string()), "{text}");
    assert!(
        !text.contains(&configured.display().to_string()),
        "the config file value must lose: {text}"
    );
    assert!(text.contains("PROMILIAEN_GAME_DIR"), "{text}");
}

#[test]
fn missing_configuration_names_both_ways_to_set_it() {
    let temp = TempDir::new().expect("temp directory");

    let output = run(temp.path(), None, &["doctor"]);

    let text = failure(&output);
    assert!(text.contains("no game folder is configured"), "{text}");
    assert!(text.contains("PROMILIAEN_GAME_DIR"), "{text}");
    assert!(text.contains("config/game.local.json"), "{text}");
}

#[test]
fn missing_installation_reports_the_bad_folder() {
    let temp = TempDir::new().expect("temp directory");
    let game = temp.path().join("Nowhere");

    let output = run(temp.path(), Some(&game), &["doctor"]);

    let text = failure(&output);
    assert!(text.contains("does not exist"), "{text}");
    assert!(text.contains(&game.display().to_string()), "{text}");
}

#[test]
fn folder_without_game_data_is_not_an_installation() {
    let temp = TempDir::new().expect("temp directory");
    let game = temp.path().join("NotTheGame");
    fs::create_dir_all(&game).expect("create folder");

    let output = run(temp.path(), Some(&game), &["doctor"]);

    let text = failure(&output);
    assert!(text.contains("AzurPromiliaJP_Data"), "{text}");
    assert!(text.contains(&game.display().to_string()), "{text}");
}

#[test]
fn malformed_config_is_reported() {
    let temp = TempDir::new().expect("temp directory");
    let directory = temp.path().join("config");
    fs::create_dir_all(&directory).expect("create config directory");
    fs::write(directory.join("game.local.json"), "{").expect("write config");

    let output = run(temp.path(), None, &["doctor"]);

    let text = failure(&output);
    assert!(text.contains("not valid JSON"), "{text}");
    assert!(text.contains("game.local.json"), "{text}");
}

#[test]
fn help_and_version_describe_the_command_line() {
    let temp = TempDir::new().expect("temp directory");

    let help = success(&run(temp.path(), None, &["--help"]));
    assert!(help.contains("doctor"), "{help}");
    assert!(help.contains("extract"), "{help}");
    assert!(help.contains("Usage:"), "{help}");

    let version = success(&run(temp.path(), None, &["--version"]));
    assert!(version.contains(env!("CARGO_PKG_VERSION")), "{version}");

    let bare = success(&run(temp.path(), None, &[]));
    assert!(bare.contains("Usage:"), "{bare}");
}

#[test]
fn unknown_commands_fail_with_the_usage_text() {
    let temp = TempDir::new().expect("temp directory");

    let text = failure(&run(temp.path(), None, &["install"]));

    assert!(text.contains("unknown command"), "{text}");
    assert!(text.contains("Usage:"), "{text}");
}

#[test]
fn command_line_folder_wins_from_another_directory() {
    let temp = TempDir::new().expect("temp directory");
    let elsewhere = temp.path().join("Another Working Directory");
    fs::create_dir_all(&elsewhere).expect("create working directory");
    let flagged = temp.path().join("Game Folder With Spaces");
    let configured = temp.path().join("ConfiguredGame");
    let environment = temp.path().join("EnvironmentGame");
    install(&flagged);
    install(&configured);
    install(&environment);
    write_config(temp.path(), &configured);

    let output = Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(&elsewhere)
        .args([
            "--game-dir",
            flagged.to_str().expect("flagged path"),
            "doctor",
        ])
        .env("PROMILIAEN_GAME_DIR", &environment)
        .output()
        .expect("run the promiliaen binary");

    let text = success(&output);
    assert!(text.contains(&flagged.display().to_string()), "{text}");
    assert!(text.contains("--game-dir"), "{text}");
    assert!(
        !text.contains(&configured.display().to_string()),
        "the config file must lose: {text}"
    );
    assert!(
        !text.contains(&environment.display().to_string()),
        "the environment must lose: {text}"
    );
    assert!(text.contains("Ready."), "{text}");
}

#[test]
fn command_line_folder_may_follow_the_command() {
    let temp = TempDir::new().expect("temp directory");
    let game = temp.path().join("Game");
    install(&game);

    let output = Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(temp.path())
        .args(["doctor", "--game-dir", game.to_str().expect("game path")])
        .env_remove("PROMILIAEN_GAME_DIR")
        .output()
        .expect("run the promiliaen binary");

    let text = success(&output);
    assert!(text.contains(&game.display().to_string()), "{text}");
}

#[test]
fn command_line_folder_drives_an_extraction() {
    let temp = TempDir::new().expect("temp directory");
    let elsewhere = temp.path().join("Elsewhere");
    fs::create_dir_all(&elsewhere).expect("create working directory");
    let game = temp.path().join("Game Folder");
    common::build_synthetic_game(&game);
    let output_path = temp.path().join("catalog.csv");

    let output = run_with_flag(
        &elsewhere,
        &game,
        &["extract", output_path.to_str().expect("output path")],
    );

    let text = success(&output);
    assert!(text.contains("2 table rows"), "{text}");
    let written = fs::read(&output_path).expect("read extraction");
    assert!(written.starts_with(b"\xef\xbb\xbfkind,table,id,field,key,source"));
}

#[test]
fn invalid_command_line_folder_is_reported_even_when_a_fallback_is_valid() {
    let temp = TempDir::new().expect("temp directory");
    let configured = temp.path().join("ConfiguredGame");
    let environment = temp.path().join("EnvironmentGame");
    install(&configured);
    install(&environment);
    write_config(temp.path(), &configured);
    let missing = temp.path().join("Moved Game Folder");
    let mut command = Command::new(env!("CARGO_BIN_EXE_promiliaen"));
    let output = command
        .current_dir(temp.path())
        .args([
            "--game-dir",
            missing.to_str().expect("missing path"),
            "doctor",
        ])
        .env("PROMILIAEN_GAME_DIR", &environment)
        .output()
        .expect("run the promiliaen binary");

    let text = failure(&output);
    assert!(text.contains("--game-dir"), "{text}");
    assert!(text.contains(&missing.display().to_string()), "{text}");
    assert!(text.contains("does not exist"), "{text}");
    assert!(
        !text.contains("Game folder:"),
        "the bad flag must fail before reporting a folder: {text}"
    );
    assert!(
        !text.contains(&environment.display().to_string()),
        "the fallback must not be used: {text}"
    );
}

#[test]
fn command_line_folder_without_game_data_explains_the_layout() {
    let temp = TempDir::new().expect("temp directory");
    let game = temp.path().join("NotTheGame");
    fs::create_dir_all(&game).expect("create folder");

    let output = run_with_flag(temp.path(), &game, &["doctor"]);

    let text = failure(&output);
    assert!(text.contains(&game.display().to_string()), "{text}");
    assert!(text.contains("AzurPromiliaJP_Data"), "{text}");
    assert!(text.contains("--game-dir"), "{text}");
    assert!(text.contains("AzurPromiliaJP.exe"), "{text}");
}

#[test]
fn command_line_folder_without_a_value_is_explained() {
    let temp = TempDir::new().expect("temp directory");

    let text = failure(&run(temp.path(), None, &["--game-dir"]));

    assert!(text.contains("--game-dir"), "{text}");
    assert!(text.contains("folder path"), "{text}");
}

#[test]
fn blank_command_line_folder_does_not_fall_back() {
    let temp = TempDir::new().expect("temp directory");
    let configured = temp.path().join("ConfiguredGame");
    install(&configured);
    write_config(temp.path(), &configured);

    let text = failure(&run(temp.path(), None, &["--game-dir", "", "doctor"]));

    assert!(text.contains("--game-dir"), "{text}");
    assert!(
        !text.contains("Ready."),
        "a blank flag must not patch the configured install: {text}"
    );
}

#[test]
fn help_documents_the_game_folder_option() {
    let temp = TempDir::new().expect("temp directory");

    let help = success(&run(temp.path(), None, &["--help"]));

    assert!(help.contains("--game-dir"), "{help}");
    assert!(help.contains("PROMILIAEN_GAME_DIR"), "{help}");
    assert!(help.contains("config/game.local.json"), "{help}");
}
