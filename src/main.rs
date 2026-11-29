use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use promiliaen::config::{self, GameDir, GameDirSource, ProcessEnvironment, resolve_game_dir};

const USAGE: &str = "\
PromiliaEN - offline translation patcher for Azur Promilia JP

Usage:
  promiliaen <command>

Commands:
  doctor      Show the resolved game folder and check the installation layout
  help        Show this message
  --version   Show the version

Set PROMILIAEN_GAME_DIR, or save config/game.local.json with a \"game_dir\"
member, to choose the folder that contains AzurPromiliaJP_Data.
";

fn main() -> ExitCode {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    match run(&args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("Error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[OsString]) -> Result<ExitCode, String> {
    match args {
        [] => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        [command] if is_help(command) => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        [command] if command == "--version" || command == "-V" => {
            println!("promiliaen {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        [command] if command == "doctor" => doctor().map(|()| ExitCode::SUCCESS),
        _ => Err(format!("unknown command or argument count\n\n{USAGE}")),
    }
}

fn is_help(command: &OsString) -> bool {
    command
        .to_str()
        .is_some_and(|text| matches!(text, "help" | "--help" | "-h"))
}

fn doctor() -> Result<(), String> {
    let config_path = Path::new(config::CONFIG_PATH);
    let game =
        resolve_game_dir(config_path, &ProcessEnvironment).map_err(|error| error.to_string())?;

    println!("Game folder: {}", game.root().display());
    match game.source() {
        GameDirSource::Environment => {
            println!("Source: {} environment variable", config::GAME_DIR_ENV);
        }
        GameDirSource::ConfigFile(path) => println!("Source: config file {}", path.display()),
    }
    check_install(&game)?;
    println!("Data folder: {}", game.data_dir().display());
    println!("Ready.");
    Ok(())
}

/// Explain what is wrong with a resolved folder before any task tries to read
/// it. The two common mistakes are a stale path and a folder that is not the
/// game root.
fn check_install(game: &GameDir) -> Result<(), String> {
    if !game.root().is_dir() {
        return Err(format!(
            "the game folder {} does not exist. Set {} or {} to the folder that contains {}.",
            game.root().display(),
            config::GAME_DIR_ENV,
            config::CONFIG_PATH,
            config::GAME_DATA_DIR
        ));
    }
    let data = game.data_dir();
    if !data.is_dir() {
        return Err(format!(
            "{} is not an Azur Promilia JP installation: {} was not found.",
            game.root().display(),
            data.display()
        ));
    }
    Ok(())
}
