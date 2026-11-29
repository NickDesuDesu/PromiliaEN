use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use promiliaen::catalog;
use promiliaen::config::{self, GameDir, GameDirSource, ProcessEnvironment, resolve_game_dir};
use promiliaen::unitycn::{self, KeyError, UnityKey};
use promiliaen::{apply, carry, game};

const USAGE: &str = "\
PromiliaEN - offline translation patcher for Azur Promilia JP

Usage:
  promiliaen <command>

Commands:
  doctor                              Show the resolved game folder and check its layout
  extract <output.csv>                Export the combined Japanese catalog
  update <previous.csv> <output.csv>  Carry translations into a fresh catalog
  apply <catalog.csv>                 Build and install a patched game
  restore                             Restore the files saved by the last apply
  help                                Show this message
  --version                           Show the version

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
        [command, output] if command == "extract" => {
            extract(Path::new(output)).map(|()| ExitCode::SUCCESS)
        }
        [command, previous, output] if command == "update" => {
            update(Path::new(previous), Path::new(output)).map(|()| ExitCode::SUCCESS)
        }
        [command, catalog] if command == "apply" => {
            apply_catalog(Path::new(catalog)).map(|()| ExitCode::SUCCESS)
        }
        [command] if command == "restore" => restore().map(|()| ExitCode::SUCCESS),
        _ => Err(format!("unknown command or argument count\n\n{USAGE}")),
    }
}

fn is_help(command: &OsString) -> bool {
    command
        .to_str()
        .is_some_and(|text| matches!(text, "help" | "--help" | "-h"))
}

fn resolve_game() -> Result<GameDir, String> {
    let config_path = Path::new(config::CONFIG_PATH);
    resolve_game_dir(config_path, &ProcessEnvironment).map_err(|error| error.to_string())
}

fn optional_key(game: &GameDir) -> Result<Option<UnityKey>, String> {
    match unitycn::resolve_key(game.root(), &ProcessEnvironment) {
        Ok(key) => Ok(Some(key)),
        Err(KeyError::MissingFile { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn apply_catalog(catalog_path: &Path) -> Result<(), String> {
    let game = resolve_game()?;
    check_install(&game)?;
    let bytes = fs::read(catalog_path)
        .map_err(|error| format!("could not read {}: {error}", catalog_path.display()))?;
    let catalog = catalog::read_combined(&bytes)
        .map_err(|error| format!("{}: {error}", catalog_path.display()))?;
    let backup_dir = Path::new(promiliaen::backup::DEFAULT_BACKUP_DIR);
    if backup_dir.join("manifest.json").exists() {
        return Err(
            "a backup already exists; run restore before applying another patch".to_owned(),
        );
    }
    let build_dir = Path::new("build");
    if build_dir.exists() {
        fs::remove_dir_all(build_dir)
            .map_err(|error| format!("could not clear {}: {error}", build_dir.display()))?;
    }
    let key = optional_key(&game)?;
    let build = apply::build(game.root(), &catalog.rows, key.as_ref(), build_dir)
        .map_err(|error| error.to_string())?;
    let installed =
        apply::install(game.root(), &build, backup_dir, None).map_err(|error| error.to_string())?;
    println!("{}", build.stats);
    println!(
        "Installed {} file(s){}",
        installed.files,
        if installed.partial { " (partial)" } else { "" }
    );
    println!("Originals are backed up in {}", backup_dir.display());
    Ok(())
}

fn restore() -> Result<(), String> {
    let backup_dir = Path::new(promiliaen::backup::DEFAULT_BACKUP_DIR);
    if !backup_dir.join("manifest.json").is_file() {
        return Err(format!("no backup was found in {}", backup_dir.display()));
    }
    apply::restore(backup_dir).map_err(|error| error.to_string())?;
    fs::remove_dir_all(backup_dir).map_err(|error| {
        format!(
            "originals were restored but {} could not be removed: {error}",
            backup_dir.display()
        )
    })?;
    println!("Original files restored.");
    Ok(())
}

fn doctor() -> Result<(), String> {
    let game = resolve_game()?;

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
fn check_install(game: &promiliaen::config::GameDir) -> Result<(), String> {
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

fn extract(output: &Path) -> Result<(), String> {
    let game = resolve_game()?;
    check_install(&game)?;
    check_output(&game, output)?;

    let extraction = game::extract_installation(game.root()).map_err(|error| error.to_string())?;
    let bytes = catalog::render(&extraction.rows);
    write_file(output, &bytes)?;
    println!("{}", extraction.stats);
    println!("Wrote {}", output.display());
    Ok(())
}

fn update(previous: &Path, output: &Path) -> Result<(), String> {
    let game = resolve_game()?;
    check_install(&game)?;
    check_output(&game, output)?;

    let previous_bytes = fs::read(previous)
        .map_err(|error| format!("could not read {}: {error}", previous.display()))?;
    let previous = catalog::read_combined(&previous_bytes)
        .map_err(|error| format!("{}: {error}", previous.display()))?;
    let extraction = game::extract_installation(game.root()).map_err(|error| error.to_string())?;
    let (rows, stats) = carry::carry(&extraction.rows, &previous.rows);
    let bytes = catalog::render(&rows);
    write_file(output, &bytes)?;
    println!("{stats}");
    println!("Wrote {}", output.display());
    Ok(())
}

/// Refuse outputs that already exist or sit inside the game installation.
fn check_output(game: &promiliaen::config::GameDir, output: &Path) -> Result<(), String> {
    let parent = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent).map_err(|error| {
        format!(
            "the output folder {} is not available: {error}",
            parent.display()
        )
    })?;
    let root = fs::canonicalize(game.root()).map_err(|error| {
        format!(
            "the game folder {} is not available: {error}",
            game.root().display()
        )
    })?;
    if parent.starts_with(&root) {
        return Err("choose an output file outside the game installation".to_owned());
    }
    if output.exists() {
        return Err(format!(
            "{} already exists. Choose a new output file.",
            output.display()
        ));
    }
    Ok(())
}

fn write_file(output: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|error| format!("could not create {}: {error}", output.display()))?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(output);
        return Err(format!("could not write {}: {error}", output.display()));
    }
    Ok(())
}
