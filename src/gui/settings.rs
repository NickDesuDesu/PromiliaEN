//! Per-user window settings.
//!
//! The desktop app remembers the selected game folder and translation CSV so
//! reopening it continues where the user left off. Settings live beside the
//! installation state in the per-user data folder, with
//! [`SETTINGS_ENV`] as an override for tests and portable setups. A missing or
//! unreadable file is a clean first run, not a failure: the window opens with
//! empty fields and reports the problem in its status area.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Environment;

/// Environment variable that selects the settings file.
pub const SETTINGS_ENV: &str = "PROMILIAEN_SETTINGS_PATH";
/// Application folder inside the per-user data directory.
pub const SETTINGS_FOLDER: &str = "PromiliaEN";
const SETTINGS_FILE: &str = "settings.json";
const SETTINGS_VERSION: u32 = 1;

/// The remembered selections.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Folder containing the game's `AzurPromiliaJP_Data`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_dir: Option<PathBuf>,
    /// Combined translation catalog chosen by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_csv: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct StoredSettings {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    translation_csv: Option<PathBuf>,
}

/// A loaded settings file, the path it came from, and any warning to show.
#[derive(Debug)]
pub struct Loaded {
    /// Values to start with.
    pub settings: Settings,
    /// Path that would be written next, or why none could be resolved.
    pub path: Result<PathBuf, String>,
    /// Why the file could not be used, when it could not.
    pub warning: Option<String>,
}

/// Resolve the per-user settings path.
pub fn default_path(environment: &impl Environment) -> Result<PathBuf, String> {
    if let Some(value) = environment.var_os(SETTINGS_ENV) {
        if let Some(path) = trimmed(&value) {
            return Ok(path);
        }
    }
    if let Some(local) = environment.var_os("LOCALAPPDATA") {
        if let Some(local) = trimmed(&local) {
            return Ok(local.join(SETTINGS_FOLDER).join(SETTINGS_FILE));
        }
    }
    if let Some(home) = environment.var_os("HOME") {
        if let Some(home) = trimmed(&home) {
            return Ok(home.join(".local/share/promiliaen").join(SETTINGS_FILE));
        }
    }
    Err(format!(
        "no per-user settings folder was found. Set {SETTINGS_ENV} to a writable file path."
    ))
}

/// Load the remembered selections from the per-user settings path.
pub fn load_default(environment: &impl Environment) -> Loaded {
    match default_path(environment) {
        Ok(path) => load(&path),
        Err(problem) => Loaded {
            settings: Settings::default(),
            path: Err(problem.clone()),
            warning: Some(problem),
        },
    }
}

/// Load the remembered selections from `path`.
pub fn load(path: &Path) -> Loaded {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Loaded {
                settings: Settings::default(),
                path: Ok(path.to_path_buf()),
                warning: None,
            };
        }
        Err(error) => {
            return Loaded {
                settings: Settings::default(),
                path: Ok(path.to_path_buf()),
                warning: Some(format!(
                    "{} could not be read: {error}. Starting fresh.",
                    path.display()
                )),
            };
        }
    };
    // Editors on Windows commonly save a UTF-8 BOM with JSON.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    match serde_json::from_slice::<StoredSettings>(bytes) {
        Ok(stored) if stored.version == SETTINGS_VERSION => Loaded {
            settings: Settings {
                game_dir: stored.game_dir,
                translation_csv: stored.translation_csv,
            },
            path: Ok(path.to_path_buf()),
            warning: None,
        },
        Ok(stored) => Loaded {
            settings: Settings::default(),
            path: Ok(path.to_path_buf()),
            warning: Some(format!(
                "{} has settings version {}, which this build does not read. Starting fresh.",
                path.display(),
                stored.version
            )),
        },
        Err(error) => Loaded {
            settings: Settings::default(),
            path: Ok(path.to_path_buf()),
            warning: Some(format!(
                "{} is not readable settings ({error}). Starting fresh; it will be replaced \
                 when you choose a path.",
                path.display()
            )),
        },
    }
}
/// Save `settings`, replacing the previous file only after a complete write.
pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
    }
    let stored = StoredSettings {
        version: SETTINGS_VERSION,
        game_dir: settings.game_dir.clone(),
        translation_csv: settings.translation_csv.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&stored)
        .map_err(|error| format!("could not encode settings: {error}"))?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, &bytes)
        .map_err(|error| format!("could not write {}: {error}", temporary.display()))?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!("could not replace {}: {error}", path.display())
    })?;
    Ok(())
}

fn trimmed(value: &std::ffi::OsString) -> Option<PathBuf> {
    match value.to_str() {
        Some(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| PathBuf::from(text))
        }
        None => Some(PathBuf::from(value)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;

    use tempfile::TempDir;

    use super::*;

    #[derive(Default)]
    struct FakeEnvironment(HashMap<String, OsString>);

    impl Environment for FakeEnvironment {
        fn var_os(&self, name: &str) -> Option<OsString> {
            self.0.get(name).cloned()
        }
    }

    fn settings(game: &str, csv: &str) -> Settings {
        Settings {
            game_dir: Some(PathBuf::from(game)),
            translation_csv: Some(PathBuf::from(csv)),
        }
    }

    #[test]
    fn a_missing_file_is_a_clean_first_run() {
        let temp = TempDir::new().expect("temp directory");
        let loaded = load(&temp.path().join("settings.json"));

        assert_eq!(loaded.settings, Settings::default());
        assert_eq!(loaded.warning, None);
        assert!(loaded.path.is_ok());
    }

    #[test]
    fn saves_and_reloads_both_paths() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("nested/settings.json");
        let expected = settings("C:/Games/Game", "C:/Users/Me/catalog.csv");

        save(&path, &expected).expect("save");
        let loaded = load(&path);

        assert_eq!(loaded.settings, expected);
        assert_eq!(loaded.warning, None);
        let text = fs::read_to_string(&path).expect("read settings");
        assert!(text.contains("\"version\": 1"), "{text}");
        assert!(text.contains("catalog.csv"), "{text}");
    }

    #[test]
    fn one_selection_can_be_remembered_alone() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("settings.json");
        let selected = Settings {
            game_dir: Some(PathBuf::from("C:/Games/Game")),
            translation_csv: None,
        };

        save(&path, &selected).expect("save");

        assert_eq!(load(&path).settings, selected);
    }

    #[test]
    fn settings_file_may_carry_a_utf8_bom() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("settings.json");
        let mut bytes = b"\xef\xbb\xbf".to_vec();
        bytes.extend_from_slice(
            br#"{"version": 1, "game_dir": "C:/Games/Game", "translation_csv": "C:/catalog.csv"}"#,
        );
        fs::write(&path, bytes).expect("write settings with BOM");

        let loaded = load(&path);

        assert_eq!(loaded.settings, settings("C:/Games/Game", "C:/catalog.csv"));
        assert_eq!(loaded.warning, None);
    }

    #[test]
    fn corrupt_settings_start_fresh_with_a_warning() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("settings.json");
        fs::write(&path, b"{not json").expect("write corrupt settings");

        let loaded = load(&path);

        assert_eq!(loaded.settings, Settings::default());
        let warning = loaded.warning.expect("warning");
        assert!(warning.contains("not readable settings"), "{warning}");
        // A later save replaces the broken file.
        let selected = settings("C:/Games/Game", "C:/catalog.csv");
        save(&path, &selected).expect("save");
        assert_eq!(load(&path).settings, selected);
    }

    #[test]
    fn a_newer_settings_version_starts_fresh() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("settings.json");
        fs::write(&path, br#"{"version": 99, "game_dir": "C:/Games/Game"}"#)
            .expect("write settings");

        let loaded = load(&path);

        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.warning.expect("warning").contains("version 99"));
    }

    #[test]
    fn the_environment_override_wins() {
        let environment = FakeEnvironment(HashMap::from([
            (
                SETTINGS_ENV.to_owned(),
                OsString::from("D:/Portable/settings.json"),
            ),
            (
                "LOCALAPPDATA".to_owned(),
                OsString::from("C:/Users/Me/AppData/Local"),
            ),
        ]));

        let path = default_path(&environment).expect("path");

        assert_eq!(path, Path::new("D:/Portable/settings.json"));
    }

    #[test]
    fn the_default_path_sits_in_the_per_user_folder() {
        let environment = FakeEnvironment(HashMap::from([(
            "LOCALAPPDATA".to_owned(),
            OsString::from("C:/Users/Me/AppData/Local"),
        )]));

        let path = default_path(&environment).expect("path");

        assert_eq!(
            path,
            Path::new("C:/Users/Me/AppData/Local/PromiliaEN/settings.json")
        );
    }
}
