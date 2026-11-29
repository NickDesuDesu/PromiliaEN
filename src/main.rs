use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use promiliaen::catalog;
use promiliaen::config::{
    self, GAME_DIR_FLAG, GameDir, GameDirSource, ProcessEnvironment, resolve_game_dir_with,
};
use promiliaen::unitycn::{self, KeyError, UnityKey};
use promiliaen::{apply, carry, game};

const USAGE: &str = "\
PromiliaEN - offline translation patcher for Azur Promilia JP

Usage:
  promiliaen [--game-dir <folder>] <command>

Commands:
  doctor                              Show the resolved game folder and check its layout
  extract <output.csv>                Export the combined Japanese catalog
  update <previous.csv> <output.csv>  Carry translations into a fresh catalog
  apply <catalog.csv>                 Build and install a patched game
  restore                             Restore the files saved by the last apply
  help                                Show this message
  --version                           Show the version

Options:
  --game-dir <folder>  Use this game folder for this run. Overrides
                       PROMILIAEN_GAME_DIR and config/game.local.json.

Without --game-dir the folder comes from PROMILIAEN_GAME_DIR, or from the
\"game_dir\" member of config/game.local.json. Either must name the folder that
contains AzurPromiliaJP_Data.
";

/// Options that apply to one invocation, followed by the command.
struct Invocation {
    game_dir: Option<OsString>,
    command: Vec<OsString>,
}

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

/// Split the global options from the command words.
///
/// `--game-dir` is accepted before or after the command so both
/// `promiliaen --game-dir <folder> doctor` and `promiliaen doctor
/// --game-dir <folder>` work; no command takes an option of its own.
fn parse(args: &[OsString]) -> Result<Invocation, String> {
    let mut invocation = Invocation {
        game_dir: None,
        command: Vec::new(),
    };
    let mut remaining = args.iter();
    while let Some(argument) = remaining.next() {
        if argument == GAME_DIR_FLAG {
            let Some(value) = remaining.next() else {
                return Err(missing_game_dir_value());
            };
            invocation.game_dir = Some(value.clone());
        } else if let Some(text) = argument.to_str() {
            if let Some(value) = text.strip_prefix("--game-dir=") {
                invocation.game_dir = Some(OsString::from(value));
            } else {
                invocation.command.push(argument.clone());
            }
        } else {
            invocation.command.push(argument.clone());
        }
    }
    Ok(invocation)
}

fn missing_game_dir_value() -> String {
    format!(
        "{GAME_DIR_FLAG} needs a folder path, for example \
         {GAME_DIR_FLAG} \"D:\\Games\\Azur Promilia JP\" doctor"
    )
}

fn run(args: &[OsString]) -> Result<ExitCode, String> {
    let invocation = parse(args)?;
    let command = invocation.command.as_slice();
    match command {
        [] => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        [name] if is_help(name) => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        [name] if name == "--version" || name == "-V" => {
            println!("promiliaen {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        [name] if name == "doctor" => {
            doctor(invocation.game_dir.as_deref()).map(|()| ExitCode::SUCCESS)
        }
        [name, output] if name == "extract" => {
            extract(invocation.game_dir.as_deref(), Path::new(output)).map(|()| ExitCode::SUCCESS)
        }
        [name, previous, output] if name == "update" => update(
            invocation.game_dir.as_deref(),
            Path::new(previous),
            Path::new(output),
        )
        .map(|()| ExitCode::SUCCESS),
        [name, catalog] if name == "apply" => {
            apply_catalog(invocation.game_dir.as_deref(), Path::new(catalog))
                .map(|()| ExitCode::SUCCESS)
        }
        [name] if name == "restore" => restore().map(|()| ExitCode::SUCCESS),
        _ => Err(format!("unknown command or argument count\n\n{USAGE}")),
    }
}

fn is_help(command: &OsString) -> bool {
    command
        .to_str()
        .is_some_and(|text| matches!(text, "help" | "--help" | "-h"))
}

fn resolve_game(game_dir: Option<&std::ffi::OsStr>) -> Result<GameDir, String> {
    let config_path = Path::new(config::CONFIG_PATH);
    resolve_game_dir_with(game_dir, config_path, &ProcessEnvironment)
        .map_err(|error| error.to_string())
}

fn optional_key(game: &GameDir) -> Result<Option<UnityKey>, String> {
    match unitycn::resolve_key(game.root(), &ProcessEnvironment) {
        Ok(key) => Ok(Some(key)),
        Err(KeyError::MissingFile { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn apply_catalog(game_dir: Option<&std::ffi::OsStr>, catalog_path: &Path) -> Result<(), String> {
    let game = resolve_game(game_dir)?;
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

fn doctor(game_dir: Option<&std::ffi::OsStr>) -> Result<(), String> {
    let game = resolve_game(game_dir)?;

    println!("Game folder: {}", game.root().display());
    match game.source() {
        GameDirSource::CommandLine => println!("Source: {GAME_DIR_FLAG} option"),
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
/// game root. An explicit `--game-dir` is named in the error so the user can
/// see that the flag, not a fallback, supplied the bad path.
fn check_install(game: &config::GameDir) -> Result<(), String> {
    let from_flag = matches!(game.source(), GameDirSource::CommandLine);
    if !game.root().is_dir() {
        return if from_flag {
            Err(format!(
                "the folder given by {GAME_DIR_FLAG}, {}, does not exist. Correct the path, or \
                 leave {GAME_DIR_FLAG} out to use {} or {}.",
                game.root().display(),
                config::GAME_DIR_ENV,
                config::CONFIG_PATH
            ))
        } else {
            Err(format!(
                "the game folder {} does not exist. Set {} or {} to the folder that contains {}.",
                game.root().display(),
                config::GAME_DIR_ENV,
                config::CONFIG_PATH,
                config::GAME_DATA_DIR
            ))
        };
    }
    let data = game.data_dir();
    if !data.is_dir() {
        return if from_flag {
            Err(format!(
                "the folder given by {GAME_DIR_FLAG}, {}, is not an Azur Promilia JP \
                 installation: {} was not found. Choose the folder that contains \
                 AzurPromiliaJP.exe and {}.",
                game.root().display(),
                data.display(),
                config::GAME_DATA_DIR
            ))
        } else {
            Err(format!(
                "{} is not an Azur Promilia JP installation: {} was not found.",
                game.root().display(),
                data.display()
            ))
        };
    }
    Ok(())
}

fn extract(game_dir: Option<&std::ffi::OsStr>, output: &Path) -> Result<(), String> {
    let game = resolve_game(game_dir)?;
    check_install(&game)?;
    check_output(&game, output)?;

    let extraction = game::extract_installation(game.root()).map_err(|error| error.to_string())?;
    let bytes = catalog::render(&extraction.rows);
    write_file(output, &bytes)?;
    println!("{}", extraction.stats);
    println!("Wrote {}", output.display());
    Ok(())
}

fn update(
    game_dir: Option<&std::ffi::OsStr>,
    previous: &Path,
    output: &Path,
) -> Result<(), String> {
    let game = resolve_game(game_dir)?;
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
