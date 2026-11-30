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

/// Message shown in Step 3 when the catalog has no translated rows.
pub const NO_TRANSLATIONS: &str = "0 translated rows. Add a translation or select another CSV.";

const INSTALL_READY: &str = "Close the game and launcher before installing.";
const INSTALL_NEEDS_GAME: &str = "Choose a valid game folder first.";
const INSTALL_NEEDS_CATALOG: &str = "Choose a valid translation CSV first.";
const INSTALL_CHECKING: &str = "Checking whether the game is already patched...";
const INSTALL_ALREADY: &str =
    "The game is already patched. Restore the original files to install again.";
const INSTALL_INTERRUPTED: &str =
    "An earlier install is incomplete. Restore the original files before installing again.";
const INSTALL_ATTENTION: &str =
    "The patch record needs attention. See the translation status below.";

/// The patch state the window knows about, in display-independent form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchReadiness {
    /// A status check is running; Install stays off until it finishes.
    Checking,
    /// No PromiliaEN patch record.
    NoRecord,
    /// A clean zero-file record from an older release.
    EmptyRecord,
    /// A verified installed patch.
    Installed,
    /// An earlier install stopped partway but every file verifies.
    Interrupted,
    /// A recorded file changed outside PromiliaEN.
    Changed,
    /// The record or a backup copy could not be verified.
    Unresolved,
}

impl PatchReadiness {
    /// Whether this state allows a first install (subject to the CSV checks).
    pub fn permits_install(self) -> bool {
        matches!(self, Self::NoRecord | Self::EmptyRecord)
    }

    /// Whether Restore can run without failing its preflight.
    pub fn restorable(self) -> bool {
        matches!(self, Self::Installed | Self::Interrupted)
    }

    /// Whether the status line should be shown as a problem.
    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Changed | Self::Unresolved)
    }
}

/// Which actions the current selections allow, and why Install is blocked.
///
/// The window uses this for its button state and its Step 3 note. Keeping the
/// decision here means it can be tested without a display, and the translated
/// row count is the same one the apply path enforces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readiness {
    /// Extract CSV is available.
    pub extract: bool,
    /// Update CSV is available.
    pub update: bool,
    /// Install Translation is available.
    pub install: bool,
    /// Restore Original Files is available.
    pub restore: bool,
    /// Launch Game is available.
    pub launch: bool,
    /// Reason Install is blocked, or a reminder when it is available.
    pub install_note: &'static str,
}

impl Readiness {
    /// Compute the action state. `busy` disables every action while a task runs.
    pub fn compute(
        game: Option<&GameFolder>,
        catalog: Option<&CatalogFile>,
        patch: PatchReadiness,
        busy: bool,
    ) -> Self {
        let has_game = game.is_some();
        let has_catalog = catalog.is_some();
        let translated = catalog.is_some_and(|catalog| catalog.translated > 0);
        let (install_ready, install_note) = if !has_game {
            (false, INSTALL_NEEDS_GAME)
        } else if !has_catalog {
            (false, INSTALL_NEEDS_CATALOG)
        } else if patch == PatchReadiness::Checking {
            (false, INSTALL_CHECKING)
        } else if !translated {
            (false, NO_TRANSLATIONS)
        } else if !patch.permits_install() {
            let note = match patch {
                PatchReadiness::Installed => INSTALL_ALREADY,
                PatchReadiness::Interrupted => INSTALL_INTERRUPTED,
                _ => INSTALL_ATTENTION,
            };
            (false, note)
        } else {
            (true, INSTALL_READY)
        };
        Self {
            extract: !busy && has_game,
            update: !busy && has_game && has_catalog,
            install: !busy && install_ready,
            restore: !busy && patch.restorable(),
            launch: !busy && game.is_some_and(|game| game.executable_found),
            install_note,
        }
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

    fn game(executable_found: bool) -> GameFolder {
        GameFolder {
            root: PathBuf::from("C:/Games/Azur Promilia JP"),
            data_dir: PathBuf::from("C:/Games/Azur Promilia JP/AzurPromiliaJP_Data"),
            executable: PathBuf::from("C:/Games/Azur Promilia JP/AzurPromiliaJP.exe"),
            executable_found,
        }
    }

    fn catalog(translated: usize) -> CatalogFile {
        CatalogFile {
            path: PathBuf::from("C:/catalogs/translation.csv"),
            rows: 10,
            translated,
        }
    }

    #[test]
    fn an_untranslated_catalog_blocks_install_and_keeps_extract_and_update() {
        let game = game(true);
        let catalog = catalog(0);

        let readiness =
            Readiness::compute(Some(&game), Some(&catalog), PatchReadiness::NoRecord, false);

        assert!(!readiness.install, "nothing to translate");
        assert_eq!(readiness.install_note, NO_TRANSLATIONS);
        assert!(readiness.extract, "extract needs only a game folder");
        assert!(readiness.update, "update needs the selected CSV");
        assert!(!readiness.restore, "there is no backup");
        assert!(readiness.launch);
    }

    #[test]
    fn only_nonblank_translations_that_differ_from_the_source_count() {
        let temp = TempDir::new().expect("temp directory");
        let path = temp.path().join("catalog.csv");
        let source = "クエスト開始";
        let hash = format!("{:x}", Sha256::digest(source.as_bytes()));
        let rows = [
            format!("\"table\",\"guide\",\"1\",\"\",\"guide:1\",\"{source}\",\"{hash}\",\"\"\r\n"),
            format!(
                "\"table\",\"guide\",\"2\",\"\",\"guide:2\",\"{source}\",\"{hash}\",\"  \"\r\n"
            ),
            format!(
                "\"table\",\"guide\",\"3\",\"\",\"guide:3\",\"{source}\",\"{hash}\",\"{source}\"\r\n"
            ),
        ];
        let mut bytes = Vec::new();
        bytes.extend_from_slice(catalog::BOM);
        bytes.extend_from_slice(b"kind,table,id,field,key,source,source_sha256,translation\r\n");
        for row in rows {
            bytes.extend_from_slice(row.as_bytes());
        }
        fs::write(&path, bytes).expect("write catalog");

        let selected = check_catalog(&path).expect("valid catalog");

        assert_eq!(selected.rows, 3);
        assert_eq!(selected.translated, 0);
        let readiness = Readiness::compute(
            Some(&game(true)),
            Some(&selected),
            PatchReadiness::NoRecord,
            false,
        );
        assert!(!readiness.install);
        assert_eq!(readiness.install_note, NO_TRANSLATIONS);
    }

    #[test]
    fn a_translated_catalog_allows_install() {
        let readiness = Readiness::compute(
            Some(&game(true)),
            Some(&catalog(1)),
            PatchReadiness::NoRecord,
            false,
        );

        assert!(readiness.install);
        assert_eq!(readiness.install_note, INSTALL_READY);
    }

    #[test]
    fn an_empty_record_still_allows_install() {
        let readiness = Readiness::compute(
            Some(&game(true)),
            Some(&catalog(2)),
            PatchReadiness::EmptyRecord,
            false,
        );

        assert!(readiness.install, "apply can clear the empty record");
        assert!(!readiness.restore, "an empty record has nothing to restore");
        assert_eq!(readiness.install_note, INSTALL_READY);
    }

    #[test]
    fn an_installed_patch_blocks_install_and_keeps_restore() {
        let readiness = Readiness::compute(
            Some(&game(false)),
            Some(&catalog(3)),
            PatchReadiness::Installed,
            false,
        );

        assert!(!readiness.install);
        assert_eq!(readiness.install_note, INSTALL_ALREADY);
        assert!(readiness.restore, "restore needs the backup, not the CSV");
        assert!(!readiness.launch, "launch needs the executable");
    }

    #[test]
    fn an_interrupted_install_keeps_restore_and_blocks_install() {
        let readiness = Readiness::compute(
            Some(&game(true)),
            Some(&catalog(3)),
            PatchReadiness::Interrupted,
            false,
        );

        assert!(!readiness.install);
        assert_eq!(readiness.install_note, INSTALL_INTERRUPTED);
        assert!(readiness.restore);
    }

    #[test]
    fn unresolved_records_block_both_install_and_restore() {
        for patch in [PatchReadiness::Changed, PatchReadiness::Unresolved] {
            let readiness = Readiness::compute(Some(&game(true)), Some(&catalog(3)), patch, false);

            assert!(!readiness.install, "{patch:?}");
            assert!(!readiness.restore, "{patch:?}");
            assert_eq!(readiness.install_note, INSTALL_ATTENTION);
        }
    }

    #[test]
    fn a_running_status_check_keeps_install_off() {
        let readiness = Readiness::compute(
            Some(&game(true)),
            Some(&catalog(3)),
            PatchReadiness::Checking,
            false,
        );

        assert!(!readiness.install, "the check must finish first");
        assert!(!readiness.restore);
        assert_eq!(readiness.install_note, INSTALL_CHECKING);
    }

    #[test]
    fn missing_selections_explain_which_step_is_incomplete() {
        assert_eq!(
            Readiness::compute(None, Some(&catalog(1)), PatchReadiness::NoRecord, false)
                .install_note,
            INSTALL_NEEDS_GAME
        );
        assert_eq!(
            Readiness::compute(Some(&game(true)), None, PatchReadiness::NoRecord, false)
                .install_note,
            INSTALL_NEEDS_CATALOG
        );
    }

    #[test]
    fn a_running_task_disables_every_action() {
        let readiness = Readiness::compute(
            Some(&game(true)),
            Some(&catalog(1)),
            PatchReadiness::Installed,
            true,
        );

        assert!(!readiness.extract);
        assert!(!readiness.update);
        assert!(!readiness.install);
        assert!(!readiness.restore);
        assert!(!readiness.launch);
    }
}
