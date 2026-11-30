use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use promiliaen::config::{
    self, GAME_DIR_FLAG, GameDir, GameDirSource, ProcessEnvironment, resolve_game_dir_with,
};
use promiliaen::diag;
use promiliaen::ops::{Installation, Store};
use promiliaen::unitycn::{self, KeyError, UnityKey};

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
    if let Err(error) = diag::start(diag::EntryPoint::Cli) {
        eprintln!("Warning: {error}");
    }
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    diag::info("startup", "command", &format!("{args:?}"));
    let code = match run(&args) {
        Ok(code) => {
            diag::finish("the command finished");
            code
        }
        Err(message) => {
            diag::failure("command", "failed", &message);
            diag::finish("the command failed");
            eprintln!("Error: {message}");
            ExitCode::FAILURE
        }
    };
    if let Some(error) = diag::write_error() {
        eprintln!("Warning: {error}");
    }
    code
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
        [name] if name == "restore" => {
            restore(invocation.game_dir.as_deref()).map(|()| ExitCode::SUCCESS)
        }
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
    match resolve_game_dir_with(game_dir, config_path, &ProcessEnvironment) {
        Ok(game) => {
            let source = match game.source() {
                GameDirSource::CommandLine => GAME_DIR_FLAG.to_owned(),
                GameDirSource::Environment => config::GAME_DIR_ENV.to_owned(),
                GameDirSource::ConfigFile(path) => path.display().to_string(),
            };
            diag::info(
                "game",
                "resolve",
                &format!("{} (source: {source})", game.root().display()),
            );
            Ok(game)
        }
        Err(error) => {
            diag::warn("game", "resolve", &error.to_string());
            Err(error.to_string())
        }
    }
}

fn optional_key(game: &GameDir) -> Result<Option<UnityKey>, String> {
    match unitycn::resolve_key(game.root(), &ProcessEnvironment) {
        Ok(key) => Ok(Some(key)),
        Err(KeyError::MissingFile { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn installation(game: &GameDir) -> Result<Installation, String> {
    let store = Store::from_environment(&ProcessEnvironment).map_err(|error| error.to_string())?;
    Ok(store.installation(game.root()))
}

fn apply_catalog(game_dir: Option<&std::ffi::OsStr>, catalog_path: &Path) -> Result<(), String> {
    let game = resolve_game(game_dir)?;
    check_install(&game)?;
    let key = optional_key(&game)?;
    let report = installation(&game)?
        .apply_catalog(catalog_path, key.as_ref())
        .map_err(|error| error.to_string())?;
    println!("{}", report.stats);
    println!(
        "Installed {} file(s){}",
        report.installed.files,
        if report.installed.partial {
            " (partial)"
        } else {
            ""
        }
    );
    if report.recovered_empty {
        println!("Cleared an empty backup record left by an earlier version.");
    }
    println!("Originals are backed up in {}", report.backup.display());
    Ok(())
}

fn restore(game_dir: Option<&std::ffi::OsStr>) -> Result<(), String> {
    let game = resolve_game(game_dir)?;
    check_install(&game)?;
    installation(&game)?
        .restore()
        .map_err(|error| error.to_string())?;
    println!("Original files restored.");
    Ok(())
}

fn doctor(game_dir: Option<&std::ffi::OsStr>) -> Result<(), String> {
    diag::info("doctor", "start", "checking the resolved installation");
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
    let installation = installation(&game)?;
    match installation.patch_status() {
        Ok(status) => {
            diag::info(
                "doctor",
                "status",
                &format!("{} ({} files)", status.summary(), status.files),
            );
            println!("Translation status: {}", status.summary());
            if let Some(problem) = &status.problem {
                println!("  {problem}");
            }
        }
        Err(error) => {
            diag::warn("doctor", "status", &error.to_string());
            return Err(format!("the patch status could not be checked: {error}"));
        }
    }
    diag::info("doctor", "done", "the installation is ready");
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
    let report = installation(&game)?
        .extract_catalog(output)
        .map_err(|error| error.to_string())?;
    println!("{}", report.stats);
    println!("Wrote {}", report.path.display());
    Ok(())
}

fn update(
    game_dir: Option<&std::ffi::OsStr>,
    previous: &Path,
    output: &Path,
) -> Result<(), String> {
    let game = resolve_game(game_dir)?;
    check_install(&game)?;
    let report = installation(&game)?
        .update_catalog(previous, output)
        .map_err(|error| error.to_string())?;
    println!("{}", report.stats);
    println!("Wrote {}", report.path.display());
    Ok(())
}
