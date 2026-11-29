//! Validation for the two paths the desktop app selects.
//!
//! Each path is checked on its own so a moved or missing file leaves the other
//! selection usable. Problems carry a short message for the field's note and a
//! longer explanation for the status area.

use std::fs;
use std::path::{Path, PathBuf};

use crate::catalog;
use crate::config::GAME_DATA_DIR;

/// Executable a launchable installation contains.
pub const GAME_EXECUTABLE: &str = "AzurPromiliaJP.exe";

/// A validated game folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameFolder {
    /// Selected folder.
    pub root: PathBuf,
    /// `AzurPromiliaJP_Data` inside it.
    pub data_dir: PathBuf,
    /// Expected launcher executable.
    pub executable: PathBuf,
    /// Whether the launcher executable exists. T-021 enables Launch Game only
    /// when it does; a folder without it is still usable for extracting and
    /// installing.
    pub executable_found: bool,
}

impl GameFolder {
    /// One-line summary for the status area.
    pub fn summary(&self) -> String {
        if self.executable_found {
            "Game folder ready.".to_owned()
        } else {
            format!(
                "Game folder ready, but {GAME_EXECUTABLE} was not found; Launch Game will be \
                 unavailable."
            )
        }
    }
}

/// A validated translation catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogFile {
    /// Selected file.
    pub path: PathBuf,
    /// Rows in the catalog.
    pub rows: usize,
    /// Rows with a nonblank translation that differs from the source.
    pub translated: usize,
}

impl CatalogFile {
    /// One-line summary for the status area.
    pub fn summary(&self) -> String {
        format!(
            "{} {}, {} translated.",
            self.rows,
            if self.rows == 1 { "row" } else { "rows" },
            self.translated
        )
    }
}

/// Why a selection is not usable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Short text for the note beside the field.
    pub short: String,
    /// Full text for the status area.
    pub detail: String,
}

impl Problem {
    fn new(short: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            short: short.into(),
            detail: detail.into(),
        }
    }
}

/// Check that `root` is a game folder containing `AzurPromiliaJP_Data`.
pub fn check_game_folder(root: &Path) -> Result<GameFolder, Problem> {
    if !root.is_dir() {
        return Err(Problem::new(
            "This folder does not exist.",
            format!(
                "{} does not exist. Choose the folder that contains {GAME_EXECUTABLE}.",
                root.display()
            ),
        ));
    }
    let data_dir = root.join(GAME_DATA_DIR);
    if !data_dir.is_dir() {
        return Err(Problem::new(
            "Choose the folder that contains the game data.",
            format!(
                "{} is not an Azur Promilia JP installation: {} was not found. Choose the folder \
                 that contains {GAME_EXECUTABLE} and {GAME_DATA_DIR}.",
                root.display(),
                data_dir.display()
            ),
        ));
    }
    let executable = root.join(GAME_EXECUTABLE);
    Ok(GameFolder {
        root: root.to_path_buf(),
        data_dir,
        executable_found: executable.is_file(),
        executable,
    })
}

/// Check that `path` is a combined translation catalog this build can read.
pub fn check_catalog(path: &Path) -> Result<CatalogFile, Problem> {
    if !path.is_file() {
        return Err(Problem::new(
            "This file does not exist.",
            format!(
                "{} was not found. Choose an existing translation CSV.",
                path.display()
            ),
        ));
    }
    let bytes = fs::read(path).map_err(|error| {
        Problem::new(
            "This file could not be read.",
            format!("{} could not be read: {error}", path.display()),
        )
    })?;
    let catalog = catalog::read_combined(&bytes).map_err(|error| {
        Problem::new(
            "This is not a PromiliaEN catalog.",
            format!("{}: {error}", path.display()),
        )
    })?;
    Ok(CatalogFile {
        path: path.to_path_buf(),
        rows: catalog.rows.len(),
        translated: catalog.translated,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use sha2::{Digest, Sha256};
    use tempfile::TempDir;

    use super::*;

    fn catalog_bytes() -> Vec<u8> {
        let source = "クエスト開始";
        let hash = format!("{:x}", Sha256::digest(source.as_bytes()));
        format!(
            "\u{feff}kind,table,id,field,key,source,source_sha256,translation\r\n\
             \"table\",\"guide\",\"1001\",\"\",\"guide:1001\",\"{source}\",\"{hash}\",\"Quest start\"\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn a_game_folder_needs_the_data_folder() {
        let temp = TempDir::new().expect("temp directory");
        let game = temp.path().join("Game");
        fs::create_dir_all(&game).expect("create game");

        let problem = check_game_folder(&game).expect_err("no data folder");

        assert!(problem.short.contains("game data"), "{}", problem.short);
        assert!(problem.detail.contains(GAME_DATA_DIR), "{}", problem.detail);
    }

    #[test]
    fn a_missing_game_folder_is_reported() {
        let temp = TempDir::new().expect("temp directory");

        let problem = check_game_folder(&temp.path().join("Nowhere")).expect_err("missing");

        assert!(
            problem.short.contains("does not exist"),
            "{}",
            problem.short
        );
    }

    #[test]
    fn a_game_folder_is_usable_without_the_launcher() {
        let temp = TempDir::new().expect("temp directory");
        let game = temp.path().join("Game");
        fs::create_dir_all(game.join(GAME_DATA_DIR)).expect("create data folder");

        let folder = check_game_folder(&game).expect("valid game folder");

        assert!(!folder.executable_found);
        assert!(folder.summary().contains("Launch Game will be unavailable"));
    }

    #[test]
    fn a_game_folder_with_the_launcher_is_ready() {
        let temp = TempDir::new().expect("temp directory");
        let game = temp.path().join("Game");
        fs::create_dir_all(game.join(GAME_DATA_DIR)).expect("create data folder");
        fs::write(game.join(GAME_EXECUTABLE), b"stub").expect("write executable");

        let folder = check_game_folder(&game).expect("valid game folder");

        assert!(folder.executable_found);
        assert_eq!(folder.summary(), "Game folder ready.");
    }

    #[test]
    fn a_combined_catalog_reports_its_counts() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("catalog.csv");
        fs::write(&path, catalog_bytes()).expect("write catalog");

        let catalog = check_catalog(&path).expect("valid catalog");

        assert_eq!(catalog.rows, 1);
        assert_eq!(catalog.translated, 1);
        assert_eq!(catalog.summary(), "1 row, 1 translated.");
    }

    #[test]
    fn a_locale_file_is_not_a_combined_catalog() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("locale.csv");
        fs::write(&path, "key,source,translation\r\nstart,jp,Start\r\n").expect("write locale");

        let problem = check_catalog(&path).expect_err("wrong format");

        assert!(problem.short.contains("not a PromiliaEN catalog"));
        assert!(problem.detail.contains("combined catalog"));
    }

    #[test]
    fn a_missing_catalog_is_reported() {
        let temp = TempDir::new().expect("temp directory");

        let problem = check_catalog(&temp.path().join("missing.csv")).expect_err("missing");

        assert!(
            problem.short.contains("does not exist"),
            "{}",
            problem.short
        );
    }
}
