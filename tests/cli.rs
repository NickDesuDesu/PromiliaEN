//! End-to-end checks for the `promiliaen` command line.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

fn run(cwd: &Path, game_dir: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_promiliaen"));
    command
        .current_dir(cwd)
        .args(args)
        .env_remove("PROMILIAEN_GAME_DIR");
    if let Some(game_dir) = game_dir {
        command.env("PROMILIAEN_GAME_DIR", game_dir);
    }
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
