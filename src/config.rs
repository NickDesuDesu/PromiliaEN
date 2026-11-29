//! Resolve the game installation folder.
//!
//! The folder the patcher needs is the one that contains
//! `AzurPromiliaJP_Data/`. A per-invocation `--game-dir` value comes first,
//! then `PROMILIAEN_GAME_DIR`, then `game_dir` in the local config file. When
//! none supplies a value the result is an error that names the ways to
//! configure it; guessing is worse than stopping.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::{error, fmt};

/// Environment variable that overrides the configured game folder.
pub const GAME_DIR_ENV: &str = "PROMILIAEN_GAME_DIR";
/// Command-line option that selects a game folder for one invocation.
pub const GAME_DIR_FLAG: &str = "--game-dir";
/// Config file, relative to the working directory, that may set `game_dir`.
pub const CONFIG_PATH: &str = "config/game.local.json";
/// Folder inside an installation that holds the game's Unity data.
pub const GAME_DATA_DIR: &str = "AzurPromiliaJP_Data";

/// Access to environment variables.
///
/// Abstracting the process environment keeps resolution testable without
/// mutating global state.
pub trait Environment {
    /// Return the value of `name`, or `None` when it is unset.
    fn var_os(&self, name: &str) -> Option<OsString>;
}

/// The real process environment.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessEnvironment;

impl Environment for ProcessEnvironment {
    fn var_os(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }
}

/// Where the game folder setting came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameDirSource {
    /// Read from the `--game-dir` command-line option.
    CommandLine,
    /// Read from [`GAME_DIR_ENV`].
    Environment,
    /// Read from `game_dir` in this config file.
    ConfigFile(PathBuf),
}

/// A resolved game installation folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameDir {
    root: PathBuf,
    source: GameDirSource,
}

impl GameDir {
    /// The folder the settings name: the one containing [`GAME_DATA_DIR`].
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the setting came from.
    pub fn source(&self) -> &GameDirSource {
        &self.source
    }

    /// The Unity data folder inside the installation.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join(GAME_DATA_DIR)
    }
}

/// Why a game folder could not be resolved.
#[derive(Debug)]
pub enum ConfigError {
    /// The `--game-dir` option was given without a folder path.
    EmptyCommandLine,
    /// Neither the environment variable nor the config file supplied a folder.
    Missing { config_path: PathBuf },
    /// The config file exists but could not be read.
    Unreadable { path: PathBuf, source: io::Error },
    /// The config file is not valid JSON.
    InvalidJson { path: PathBuf, detail: String },
    /// The config file has no `game_dir` member.
    MissingGameDir { path: PathBuf },
    /// The config file's `game_dir` member is not a string.
    NonStringGameDir { path: PathBuf },
    /// The config file's `game_dir` member is blank.
    EmptyGameDir { path: PathBuf },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCommandLine => write!(
                formatter,
                "{GAME_DIR_FLAG} needs a folder path, for example {GAME_DIR_FLAG} \
                 \"D:\\Games\\Azur Promilia JP\". Leave it out to use {GAME_DIR_ENV} or {}.",
                CONFIG_PATH
            ),
            Self::Missing { config_path } => write!(
                formatter,
                "no game folder is configured. Set {GAME_DIR_ENV} to the folder that contains \
                 {GAME_DATA_DIR}, or add {{\"game_dir\": \"C:/Games/AzurPromiliaJP\"}} to {}.",
                config_path.display()
            ),
            Self::Unreadable { path, source } => {
                write!(formatter, "could not read {}: {source}", path.display())
            }
            Self::InvalidJson { path, detail } => write!(
                formatter,
                "{} is not valid JSON: {detail}. Expected an object such as \
                 {{\"game_dir\": \"C:/Games/AzurPromiliaJP\"}}.",
                path.display()
            ),
            Self::MissingGameDir { path } => write!(
                formatter,
                "{} does not set \"game_dir\". Add {{\"game_dir\": \
                 \"C:/Games/AzurPromiliaJP\"}} or set {GAME_DIR_ENV}.",
                path.display()
            ),
            Self::NonStringGameDir { path } => write!(
                formatter,
                "{} sets \"game_dir\" to something other than a string. Use a quoted folder path.",
                path.display()
            ),
            Self::EmptyGameDir { path } => write!(
                formatter,
                "{} sets an empty \"game_dir\". Use the folder that contains {GAME_DATA_DIR}.",
                path.display()
            ),
        }
    }
}

impl error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Unreadable { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Resolve the game folder from the environment first and `config_path` second.
pub fn resolve_game_dir(
    config_path: &Path,
    environment: &impl Environment,
) -> Result<GameDir, ConfigError> {
    resolve_game_dir_with(None, config_path, environment)
}

/// Resolve the game folder with an optional command-line override.
///
/// An explicit `--game-dir` value wins over both fallbacks and is never
/// silently replaced: a blank value is an error rather than a fallback, so a
/// mistyped invocation cannot patch a different installation than the one the
/// user named.
pub fn resolve_game_dir_with(
    command_line: Option<&OsStr>,
    config_path: &Path,
    environment: &impl Environment,
) -> Result<GameDir, ConfigError> {
    if let Some(value) = command_line {
        let Some(root) = trimmed_path(&value.to_os_string()) else {
            return Err(ConfigError::EmptyCommandLine);
        };
        return Ok(GameDir {
            root,
            source: GameDirSource::CommandLine,
        });
    }
    if let Some(value) = environment.var_os(GAME_DIR_ENV) {
        if let Some(root) = trimmed_path(&value) {
            return Ok(GameDir {
                root,
                source: GameDirSource::Environment,
            });
        }
    }
    read_config_game_dir(config_path)
}

/// Trim a configured value and ignore blank ones.
///
/// Environment variables pick up stray whitespace from shell quoting, so a
/// blank value means "unset" and a padded one means the padded path.
fn trimmed_path(value: &OsString) -> Option<PathBuf> {
    match value.to_str() {
        Some(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| PathBuf::from(text))
        }
        None => Some(PathBuf::from(value)),
    }
}

fn read_config_game_dir(path: &Path) -> Result<GameDir, ConfigError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Err(ConfigError::Missing {
                config_path: path.to_path_buf(),
            });
        }
        Err(source) => {
            return Err(ConfigError::Unreadable {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    // Editors that save UTF-8 with a BOM are common on Windows.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| ConfigError::InvalidJson {
            path: path.to_path_buf(),
            detail: error.to_string(),
        })?;
    let Some(game_dir) = value.get("game_dir") else {
        return Err(ConfigError::MissingGameDir {
            path: path.to_path_buf(),
        });
    };
    let Some(text) = game_dir.as_str() else {
        return Err(ConfigError::NonStringGameDir {
            path: path.to_path_buf(),
        });
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(ConfigError::EmptyGameDir {
            path: path.to_path_buf(),
        });
    }
    Ok(GameDir {
        root: PathBuf::from(text),
        source: GameDirSource::ConfigFile(path.to_path_buf()),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use tempfile::TempDir;

    use super::*;

    #[derive(Default)]
    struct FakeEnvironment(HashMap<String, OsString>);

    impl FakeEnvironment {
        fn with(name: &str, value: impl Into<OsString>) -> Self {
            Self(HashMap::from([(name.to_owned(), value.into())]))
        }
    }

    impl Environment for FakeEnvironment {
        fn var_os(&self, name: &str) -> Option<OsString> {
            self.0.get(name).cloned()
        }
    }

    fn write_config(root: &Path, contents: &str) -> PathBuf {
        let directory = root.join("config");
        fs::create_dir_all(&directory).expect("create config directory");
        let path = directory.join("game.local.json");
        fs::write(&path, contents).expect("write config");
        path
    }

    /// Encode a path as a JSON string, escaping Windows backslashes.
    fn json_string(path: &Path) -> String {
        serde_json::to_string(&path.display().to_string()).expect("encode path as a JSON string")
    }

    #[test]
    fn environment_variable_wins_over_the_config_file() {
        let temp = TempDir::new().expect("temp directory");
        let configured = temp.path().join("Configured");
        let overridden = temp.path().join("Overridden");
        let config_path = write_config(
            temp.path(),
            &format!(r#"{{"game_dir": {}}}"#, json_string(&configured)),
        );

        let environment = FakeEnvironment::with(GAME_DIR_ENV, overridden.clone());
        let game = resolve_game_dir(&config_path, &environment).expect("resolve");

        assert_eq!(game.root(), overridden);
        assert_eq!(*game.source(), GameDirSource::Environment);
    }

    #[test]
    fn command_line_wins_over_both_fallbacks() {
        let temp = TempDir::new().expect("temp directory");
        let configured = temp.path().join("Configured");
        let environment_dir = temp.path().join("Environment");
        let requested = temp.path().join("Requested Game");
        let config_path = write_config(
            temp.path(),
            &format!(r#"{{"game_dir": {}}}"#, json_string(&configured)),
        );

        let environment = FakeEnvironment::with(GAME_DIR_ENV, environment_dir);
        let game = resolve_game_dir_with(Some(requested.as_os_str()), &config_path, &environment)
            .expect("resolve");

        assert_eq!(game.root(), requested);
        assert_eq!(*game.source(), GameDirSource::CommandLine);
    }

    #[test]
    fn command_line_folder_does_not_need_the_fallbacks_to_be_valid() {
        // The override decides the folder for this run, so a malformed config
        // file left from an earlier setup must not fail the invocation.
        let temp = TempDir::new().expect("temp directory");
        let requested = temp.path().join("Requested");
        let config_path = write_config(temp.path(), "{not json");

        let game = resolve_game_dir_with(
            Some(requested.as_os_str()),
            &config_path,
            &FakeEnvironment::default(),
        )
        .expect("resolve");

        assert_eq!(game.root(), requested);
    }

    #[test]
    fn a_blank_command_line_folder_is_not_a_fallback() {
        let temp = TempDir::new().expect("temp directory");
        let configured = temp.path().join("Configured");
        let config_path = write_config(
            temp.path(),
            &format!(r#"{{"game_dir": {}}}"#, json_string(&configured)),
        );
        let environment = FakeEnvironment::with(GAME_DIR_ENV, temp.path().join("Environment"));

        let error = resolve_game_dir_with(Some(OsStr::new("   ")), &config_path, &environment)
            .expect_err("a blank override is an error");

        assert!(matches!(error, ConfigError::EmptyCommandLine));
        let message = error.to_string();
        assert!(message.contains(GAME_DIR_FLAG), "{message}");
        assert!(message.contains(GAME_DIR_ENV), "{message}");
    }

    #[test]
    fn valid_configuration_does_not_excuse_a_broken_config_file() {
        // The environment is the only source consulted, so an unreadable or
        // malformed config file must not fail the resolution.
        let temp = TempDir::new().expect("temp directory");
        let config_path = write_config(temp.path(), "{not json");
        let overridden = temp.path().join("Overridden");
        let environment = FakeEnvironment::with(GAME_DIR_ENV, overridden.clone());

        let game = resolve_game_dir(&config_path, &environment).expect("resolve");

        assert_eq!(game.root(), overridden);
    }

    #[test]
    fn falls_back_to_the_config_file() {
        let temp = TempDir::new().expect("temp directory");
        let configured = temp.path().join("Game Folder");
        let config_path = write_config(
            temp.path(),
            &format!(r#"{{"game_dir": {}}}"#, json_string(&configured)),
        );

        let game = resolve_game_dir(&config_path, &FakeEnvironment::default()).expect("resolve");

        assert_eq!(game.root(), configured);
        assert_eq!(
            *game.source(),
            GameDirSource::ConfigFile(config_path.clone())
        );
    }

    #[test]
    fn config_file_may_carry_a_bom_and_extra_members() {
        let temp = TempDir::new().expect("temp directory");
        let configured = temp.path().join("Game");
        let config_path = write_config(
            temp.path(),
            &format!(
                "\u{feff}{{\"notes\": \"local only\", \"game_dir\": {}}}",
                json_string(&configured)
            ),
        );

        let game = resolve_game_dir(&config_path, &FakeEnvironment::default()).expect("resolve");

        assert_eq!(game.root(), configured);
    }

    #[test]
    fn missing_configuration_names_both_sources() {
        let temp = TempDir::new().expect("temp directory");
        let config_path = temp.path().join("config/game.local.json");

        let error = resolve_game_dir(&config_path, &FakeEnvironment::default())
            .expect_err("no source is configured");

        assert!(matches!(error, ConfigError::Missing { .. }));
        let message = error.to_string();
        assert!(message.contains(GAME_DIR_ENV), "{message}");
        assert!(message.contains("config/game.local.json"), "{message}");
    }

    #[test]
    fn blank_environment_variable_falls_back_to_the_config_file() {
        let temp = TempDir::new().expect("temp directory");
        let configured = temp.path().join("Configured");
        let config_path = write_config(
            temp.path(),
            &format!(r#"{{"game_dir": {}}}"#, json_string(&configured)),
        );
        let environment = FakeEnvironment::with(GAME_DIR_ENV, "   ");

        let game = resolve_game_dir(&config_path, &environment).expect("resolve");

        assert_eq!(game.root(), configured);
        assert!(matches!(
            game.source(),
            GameDirSource::ConfigFile(path) if *path == config_path
        ));
    }

    #[test]
    fn configured_paths_are_trimmed() {
        let temp = TempDir::new().expect("temp directory");
        let config_path = write_config(
            temp.path(),
            r#"{"game_dir": "  C:/Games/AzurPromiliaJP  "}"#,
        );

        let game = resolve_game_dir(&config_path, &FakeEnvironment::default()).expect("resolve");

        assert_eq!(game.root(), Path::new("C:/Games/AzurPromiliaJP"));

        let environment = FakeEnvironment::with(GAME_DIR_ENV, "  C:/Games/Other\t");
        let game = resolve_game_dir(&config_path, &environment).expect("resolve");
        assert_eq!(game.root(), Path::new("C:/Games/Other"));
    }

    #[test]
    fn config_without_game_dir_is_explained() {
        let temp = TempDir::new().expect("temp directory");
        let config_path = write_config(temp.path(), r#"{"other": true}"#);

        let error = resolve_game_dir(&config_path, &FakeEnvironment::default())
            .expect_err("game_dir is absent");

        assert!(matches!(error, ConfigError::MissingGameDir { .. }));
        assert!(error.to_string().contains("does not set \"game_dir\""));
    }

    #[test]
    fn config_with_a_non_string_game_dir_is_explained() {
        let temp = TempDir::new().expect("temp directory");
        let config_path = write_config(temp.path(), r#"{"game_dir": 42}"#);

        let error = resolve_game_dir(&config_path, &FakeEnvironment::default())
            .expect_err("game_dir is not a string");

        assert!(matches!(error, ConfigError::NonStringGameDir { .. }));
        assert!(error.to_string().contains("quoted folder path"));
    }

    #[test]
    fn config_with_a_blank_game_dir_is_explained() {
        let temp = TempDir::new().expect("temp directory");
        let config_path = write_config(temp.path(), r#"{"game_dir": "   "}"#);

        let error = resolve_game_dir(&config_path, &FakeEnvironment::default())
            .expect_err("game_dir is blank");

        assert!(matches!(error, ConfigError::EmptyGameDir { .. }));
        assert!(error.to_string().contains("empty"));
    }

    #[test]
    fn malformed_config_is_reported_with_its_path() {
        let temp = TempDir::new().expect("temp directory");
        let config_path = write_config(temp.path(), "{\"game_dir\":");

        let error = resolve_game_dir(&config_path, &FakeEnvironment::default())
            .expect_err("config is malformed");

        assert!(matches!(error, ConfigError::InvalidJson { .. }));
        let message = error.to_string();
        assert!(message.contains("not valid JSON"), "{message}");
        assert!(message.contains("game.local.json"), "{message}");
    }

    #[test]
    fn data_folder_sits_inside_the_game_folder() {
        let temp = TempDir::new().expect("temp directory");
        let config_path = write_config(temp.path(), r#"{"game_dir": "C:/Games/Game"}"#);
        let game = resolve_game_dir(&config_path, &FakeEnvironment::default()).expect("resolve");

        assert_eq!(
            game.data_dir(),
            Path::new("C:/Games/Game").join(GAME_DATA_DIR)
        );
    }

    #[test]
    fn unreadable_config_is_reported_as_such() {
        // A directory in place of the file cannot be read as a file, which is
        // a different failure from "no configuration".
        let temp = TempDir::new().expect("temp directory");
        let config_path = temp.path().join("game.local.json");
        fs::create_dir(&config_path).expect("create directory");

        let error = resolve_game_dir(&config_path, &FakeEnvironment::default())
            .expect_err("a directory is not a config file");

        assert!(matches!(error, ConfigError::Unreadable { .. }));
        assert!(error.to_string().contains("could not read"));
    }
}
