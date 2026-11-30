//! Shared operations for the command line and the desktop window.
//!
//! Both interfaces resolve a game folder themselves and then call these
//! methods with an explicit installation root, so an apply started from the
//! desktop is recoverable from a terminal and the two cannot disagree about
//! which files to touch.
//!
//! Staging and backup state live in a per-user directory keyed by the
//! installation path instead of the working directory. The default is
//! `%LOCALAPPDATA%\PromiliaEN`; [`STATE_DIR_ENV`] overrides it for tests or
//! unusual setups. A backup left at the old `tmp/backup` location is still
//! found when its manifest records destinations inside the selected
//! installation, and a lock file serializes write operations across
//! processes.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::{error, fmt};

use sha2::{Digest, Sha256};

use crate::apply::{self, ApplyError, ApplyStats, InstallReport};
use crate::backup::{Backup, BackupError};
use crate::carry::CarryStats;
use crate::catalog::{self, CatalogError};
use crate::config::{Environment, GAME_DATA_DIR};
use crate::diag;
use crate::extract::ExtractionStats;
use crate::game::{self, GameError};
use crate::unitycn::UnityKey;

/// Environment variable that moves the per-user state directory.
pub const STATE_DIR_ENV: &str = "PROMILIAEN_STATE_DIR";
/// Application folder inside the per-user data directory.
pub const STATE_FOLDER: &str = "PromiliaEN";
/// Backup location the command line used before state was scoped per install.
pub const LEGACY_BACKUP_DIR: &str = "tmp/backup";

const MANIFEST: &str = "manifest.json";
const LOCK_FILE: &str = "install.lock";

/// Per-user root for installation state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    base: PathBuf,
}

impl Store {
    /// Use `base` as the state root. Intended for tests and for callers that
    /// already resolved a writable location.
    pub fn with_base(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    /// Resolve the state root from [`STATE_DIR_ENV`], then the per-user data
    /// folder, so a folder opened from Explorer and one opened from a
    /// terminal share state.
    pub fn from_environment(environment: &impl Environment) -> Result<Self, OpsError> {
        if let Some(value) = environment.var_os(STATE_DIR_ENV) {
            if let Some(base) = trimmed(&value) {
                return Ok(Self { base });
            }
        }
        if let Some(local) = environment.var_os("LOCALAPPDATA") {
            if let Some(local) = trimmed(&local) {
                return Ok(Self {
                    base: local.join(STATE_FOLDER),
                });
            }
        }
        if let Some(home) = environment.var_os("HOME") {
            if let Some(home) = trimmed(&home) {
                return Ok(Self {
                    base: home.join(".local/share/promiliaen"),
                });
            }
        }
        Err(OpsError::MissingStateRoot)
    }

    /// The directory that holds every installation's state.
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Scope state to `root`, a folder that contains [`GAME_DATA_DIR`].
    pub fn installation(&self, root: &Path) -> Installation {
        let root = canonical_or_absolute(root);
        let state = self
            .base
            .join("installations")
            .join(installation_key(&root));
        Installation {
            backup: state.join("backup"),
            build: state.join("build"),
            state,
            root,
        }
    }
}

/// One installation and the state that belongs to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    root: PathBuf,
    state: PathBuf,
    backup: PathBuf,
    build: PathBuf,
}

/// What one installation's backup directory holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackupState {
    /// Nothing is recorded, so there is nothing to restore.
    None,
    /// A backup with recorded originals that can be restored.
    Recoverable(BackupLocation),
    /// A valid zero-file manifest, which older releases wrote when an apply
    /// had nothing to translate. Applying may retire it; it cannot be restored.
    EmptyRecord { directory: PathBuf },
}

/// What a patch check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchKind {
    /// No PromiliaEN record; another tool's patch cannot be identified.
    NoRecord,
    /// A zero-file record from an older release, recoverable by apply.
    EmptyRecord,
    /// Every recorded file matches its installed hash.
    Installed,
    /// A recorded backup exists but not every file holds its installed bytes.
    Interrupted,
    /// A recorded file matches neither its original nor its installed bytes.
    Changed,
    /// The record or a backup copy could not be verified.
    Unresolved,
}

/// The result of checking an installation for a PromiliaEN patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchStatus {
    /// What the recorded destinations show.
    pub kind: PatchKind,
    /// Files recorded in the backup.
    pub files: usize,
    /// Files whose current bytes match their installed hash.
    pub installed: usize,
    /// Backup directory, when a record exists.
    pub backup: Option<PathBuf>,
    /// The specific verification problem, when one was found.
    pub problem: Option<String>,
    /// Whether restore can run without failing its preflight.
    pub restorable: bool,
}

impl PatchStatus {
    fn no_record() -> Self {
        Self {
            kind: PatchKind::NoRecord,
            files: 0,
            installed: 0,
            backup: None,
            problem: None,
            restorable: false,
        }
    }

    fn empty_record(directory: PathBuf) -> Self {
        Self {
            kind: PatchKind::EmptyRecord,
            files: 0,
            installed: 0,
            backup: Some(directory),
            problem: None,
            restorable: false,
        }
    }

    /// One line for the window and `doctor`.
    pub fn summary(&self) -> String {
        match self.kind {
            PatchKind::NoRecord => "No PromiliaEN patch recorded".to_owned(),
            PatchKind::EmptyRecord => {
                "No PromiliaEN patch recorded (an empty record from an earlier version will be \
                 cleared when you install)"
                    .to_owned()
            }
            PatchKind::Installed => format!(
                "Already patched ({} file{} verified)",
                self.files,
                if self.files == 1 { "" } else { "s" }
            ),
            PatchKind::Interrupted => format!(
                "Install interrupted ({} of {} files installed)",
                self.installed, self.files
            ),
            PatchKind::Changed => "A recorded file changed outside PromiliaEN".to_owned(),
            PatchKind::Unresolved => "The patch record needs attention".to_owned(),
        }
    }

    /// Why apply is blocked, or an empty string when it is not.
    pub fn install_block(&self) -> String {
        match self.kind {
            PatchKind::Installed => {
                "the game is already patched; restore the original files before installing again."
                    .to_owned()
            }
            PatchKind::Interrupted => format!(
                "an earlier install stopped after {} of {} files; restore the original files \
                 before installing again.",
                self.installed, self.files
            ),
            PatchKind::Changed | PatchKind::Unresolved => self
                .problem
                .clone()
                .unwrap_or_else(|| "the patch record could not be verified.".to_owned()),
            PatchKind::NoRecord | PatchKind::EmptyRecord => String::new(),
        }
    }
}

/// A backup that can be restored, and whether it lives at the old location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupLocation {
    directory: PathBuf,
    legacy: bool,
}

impl BackupLocation {
    /// Directory holding the manifest and `.original` copies.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Whether this is a `tmp/backup` capture from the old command line.
    pub fn is_legacy(&self) -> bool {
        self.legacy
    }
}

/// Counts and path for an extraction.
#[derive(Debug)]
pub struct ExtractReport {
    /// Extraction counts.
    pub stats: ExtractionStats,
    /// Catalog that was written.
    pub path: PathBuf,
}

/// Counts and path for an update.
#[derive(Debug)]
pub struct UpdateReport {
    /// Carryover counts.
    pub stats: CarryStats,
    /// Catalog that was written.
    pub path: PathBuf,
}

/// Result of building and installing a catalog.
#[derive(Debug)]
pub struct ApplyReport {
    /// Translation counts.
    pub stats: ApplyStats,
    /// Files written.
    pub installed: InstallReport,
    /// Backup directory holding the originals.
    pub backup: PathBuf,
    /// Staging directory used for the build.
    pub build: PathBuf,
    /// Whether a zero-file backup record from an older release was retired.
    pub recovered_empty: bool,
}

/// Result of restoring an installation.
#[derive(Debug)]
pub struct RestoreReport {
    /// Files returned to their original bytes.
    pub files: usize,
    /// Location the originals were read from.
    pub source: BackupLocation,
}

/// Serializes operations on one installation until it is dropped.
#[derive(Debug)]
pub struct OperationLock {
    file: File,
}

impl Drop for OperationLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl Installation {
    /// The game folder this state belongs to.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Per-installation state directory (lock, backup, and build).
    pub fn state_dir(&self) -> &Path {
        &self.state
    }

    /// Where originals are backed up.
    pub fn backup_dir(&self) -> &Path {
        &self.backup
    }

    /// Where patched files are staged before installation.
    pub fn build_dir(&self) -> &Path {
        &self.build
    }

    /// Fail unless the folder looks like an Azur Promilia JP installation.
    pub fn verify(&self) -> Result<(), OpsError> {
        if !self.root.is_dir() {
            return Err(OpsError::InvalidInstall {
                root: self.root.clone(),
                detail: "the folder does not exist".to_owned(),
            });
        }
        let data = self.root.join(GAME_DATA_DIR);
        if !data.is_dir() {
            return Err(OpsError::InvalidInstall {
                root: self.root.clone(),
                detail: format!("{} was not found", data.display()),
            });
        }
        Ok(())
    }

    /// Take the exclusive lock used by apply and restore.
    pub fn lock_exclusive(&self) -> Result<OperationLock, OpsError> {
        self.acquire(true)
    }

    /// Take a shared lock used by read-only operations.
    pub fn lock_shared(&self) -> Result<OperationLock, OpsError> {
        self.acquire(false)
    }

    fn acquire(&self, exclusive: bool) -> Result<OperationLock, OpsError> {
        fs::create_dir_all(&self.state).map_err(|source| OpsError::Io {
            path: self.state.clone(),
            source,
        })?;
        let path = self.state.join(LOCK_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|source| OpsError::Io {
                path: path.clone(),
                source,
            })?;
        let result = if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        result.map_err(|error| OpsError::Busy {
            path: path.clone(),
            detail: error.to_string(),
        })?;
        Ok(OperationLock { file })
    }

    /// Inspect the backup for this installation, preferring the per-install
    /// location and falling back to a legacy `tmp/backup` manifest whose
    /// destinations are inside this installation.
    pub fn backup_state(&self) -> Result<BackupState, OpsError> {
        if self.backup.join(MANIFEST).is_file() {
            let backup = Backup::open(&self.backup).map_err(OpsError::Backup)?;
            if backup.files().is_empty() {
                // A zero-file manifest is the no-op an older release wrote
                // when an apply had nothing to translate. Treat it as
                // recoverable only when it is this installation's own clean
                // record; anything else is preserved and reported.
                self.check_empty_record(&self.backup)?;
                return Ok(BackupState::EmptyRecord {
                    directory: self.backup.clone(),
                });
            }
            if !belongs_to(&backup, &self.root) {
                return Err(OpsError::ForeignBackup {
                    path: self.backup.join(MANIFEST),
                    install: self.root.clone(),
                });
            }
            return Ok(BackupState::Recoverable(BackupLocation {
                directory: self.backup.clone(),
                legacy: false,
            }));
        }
        for candidate in self.legacy_candidates() {
            if !candidate.join(MANIFEST).is_file() {
                continue;
            }
            let backup = Backup::open(&candidate).map_err(OpsError::Backup)?;
            if belongs_to(&backup, &self.root) {
                return Ok(BackupState::Recoverable(BackupLocation {
                    directory: candidate,
                    legacy: true,
                }));
            }
            // Another installation owns this one, or a zero-file legacy record
            // has no destinations to prove ownership. Leave it in place.
        }
        Ok(BackupState::None)
    }

    /// Find the backup that belongs to this installation.
    ///
    /// A confirmed zero-file record from an older release is not a backup, so
    /// it is reported as `None` here; [`Installation::backup_state`] exposes
    /// it so the window can explain it.
    pub fn backup_location(&self) -> Result<Option<BackupLocation>, OpsError> {
        match self.backup_state()? {
            BackupState::Recoverable(location) => Ok(Some(location)),
            BackupState::None | BackupState::EmptyRecord { .. } => Ok(None),
        }
    }

    /// Recheck that `directory` is this installation's own zero-file record:
    /// the per-install backup folder, a valid manifest, and nothing else.
    fn check_empty_record(&self, directory: &Path) -> Result<(), OpsError> {
        if directory != self.backup.as_path() || directory.parent() != Some(self.state.as_path()) {
            return Err(OpsError::EmptyBackupContent {
                directory: directory.to_path_buf(),
                detail: "it is not this installation's own backup folder".to_owned(),
            });
        }
        let entries = fs::read_dir(directory).map_err(|source| OpsError::Io {
            path: directory.to_path_buf(),
            source,
        })?;
        let mut unexpected = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|source| OpsError::Io {
                path: directory.to_path_buf(),
                source,
            })?;
            if entry.file_name().to_string_lossy() != MANIFEST {
                unexpected.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        if unexpected.is_empty() {
            return Ok(());
        }
        unexpected.sort();
        let shown = unexpected
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        Err(OpsError::EmptyBackupContent {
            directory: directory.to_path_buf(),
            detail: format!(
                "it also contains {} unexpected file(s): {shown}",
                unexpected.len()
            ),
        })
    }

    /// Retire a confirmed zero-file record. The caller holds the exclusive
    /// lock, so the format and contents are rechecked immediately before the
    /// folder is removed.
    fn retire_empty_record(&self) -> Result<(), OpsError> {
        let backup = Backup::open(&self.backup).map_err(OpsError::Backup)?;
        if !backup.files().is_empty() {
            return Err(OpsError::BackupExists {
                path: self.backup.join(MANIFEST),
            });
        }
        self.check_empty_record(&self.backup)?;
        fs::remove_dir_all(&self.backup).map_err(|source| OpsError::Io {
            path: self.backup.clone(),
            source,
        })
    }

    /// Check whether this installation carries a PromiliaEN patch.
    ///
    /// Every recorded destination and every backup copy is hashed, so a caller
    /// can trust the result. The window runs this in the background; apply
    /// runs it under the exclusive lock immediately before writing.
    pub fn patch_status(&self) -> Result<PatchStatus, OpsError> {
        let result = self.patch_status_run();
        match &result {
            Ok(status) => diag::info(
                "status",
                "check",
                &format!(
                    "install={} {} files={} installed={} restorable={} backup={}",
                    self.root.display(),
                    status.summary(),
                    status.files,
                    status.installed,
                    status.restorable,
                    status
                        .backup
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "(none)".to_owned())
                ),
            ),
            Err(error) => diag::failure_from("status", "check", error),
        }
        result
    }

    fn patch_status_run(&self) -> Result<PatchStatus, OpsError> {
        match self.backup_state()? {
            BackupState::None => Ok(PatchStatus::no_record()),
            BackupState::EmptyRecord { directory } => Ok(PatchStatus::empty_record(directory)),
            BackupState::Recoverable(location) => {
                let backup = Backup::open(location.directory()).map_err(OpsError::Backup)?;
                let files = backup.files().len();
                let mut installed = 0;
                let mut changed = None;
                let mut copy_problem = None;
                for entry in backup.files() {
                    let destination = Path::new(&entry.path);
                    match sha256_file(destination) {
                        Ok(hash) => {
                            if entry.installed_sha256.as_deref() == Some(hash.as_str()) {
                                installed += 1;
                            } else if hash != entry.sha256 {
                                changed.get_or_insert_with(|| {
                                    format!(
                                        "{} does not match its original or installed hash",
                                        destination.display()
                                    )
                                });
                            }
                        }
                        Err(error) => {
                            changed.get_or_insert_with(|| {
                                format!("{} could not be read: {error}", destination.display())
                            });
                        }
                    }
                    let copy = location.directory().join(&entry.backup);
                    match sha256_file(&copy) {
                        Ok(hash) if hash == entry.sha256 => {}
                        Ok(_) => {
                            copy_problem.get_or_insert_with(|| {
                                format!("{} does not match its recorded hash", copy.display())
                            });
                        }
                        Err(error) => {
                            copy_problem.get_or_insert_with(|| {
                                format!("{} could not be read: {error}", copy.display())
                            });
                        }
                    }
                }
                let (kind, problem, restorable) = if let Some(problem) = changed {
                    (PatchKind::Changed, Some(problem), false)
                } else if let Some(problem) = copy_problem {
                    (PatchKind::Unresolved, Some(problem), false)
                } else if installed == files {
                    (PatchKind::Installed, None, true)
                } else {
                    (PatchKind::Interrupted, None, true)
                };
                Ok(PatchStatus {
                    kind,
                    files,
                    installed,
                    backup: Some(location.directory().to_path_buf()),
                    problem,
                    restorable,
                })
            }
        }
    }

    fn legacy_candidates(&self) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        candidates.push(canonical_or_absolute(&cwd.join(LEGACY_BACKUP_DIR)));
        if let Ok(executable) = std::env::current_exe() {
            if let Some(directory) = executable.parent() {
                let beside = canonical_or_absolute(&directory.join(LEGACY_BACKUP_DIR));
                if !candidates.contains(&beside) {
                    candidates.push(beside);
                }
            }
        }
        candidates
    }

    /// Extract the current Japanese catalog to `output`.
    pub fn extract_catalog(&self, output: &Path) -> Result<ExtractReport, OpsError> {
        diag::info(
            "extract",
            "start",
            &format!(
                "install={} output={}",
                self.root.display(),
                output.display()
            ),
        );
        let result = self.extract_catalog_run(output);
        log_outcome("extract", &result);
        result
    }

    fn extract_catalog_run(&self, output: &Path) -> Result<ExtractReport, OpsError> {
        diag::info(
            "extract",
            "lock",
            "waiting for the shared installation lock",
        );
        let _lock = self.lock_shared()?;
        diag::info("extract", "verify", "checking the installation layout");
        self.verify()?;
        self.check_output(output)?;
        diag::info(
            "extract",
            "scan",
            &format!("reading {}", self.root.display()),
        );
        let extraction = game::extract_installation(&self.root).map_err(OpsError::Game)?;
        let bytes = catalog::render(&extraction.rows);
        diag::info(
            "extract",
            "write",
            &format!(
                "{} rows ({} bytes) to {}",
                extraction.rows.len(),
                bytes.len(),
                output.display()
            ),
        );
        write_new_file(output, &bytes)?;
        diag::info("extract", "summary", &extraction.stats.to_string());
        Ok(ExtractReport {
            stats: extraction.stats,
            path: output.to_path_buf(),
        })
    }

    /// Extract the current catalog and carry translations from `previous`.
    pub fn update_catalog(&self, previous: &Path, output: &Path) -> Result<UpdateReport, OpsError> {
        diag::info(
            "update",
            "start",
            &format!(
                "install={} previous={} output={}",
                self.root.display(),
                previous.display(),
                output.display()
            ),
        );
        let result = self.update_catalog_run(previous, output);
        log_outcome("update", &result);
        result
    }

    fn update_catalog_run(&self, previous: &Path, output: &Path) -> Result<UpdateReport, OpsError> {
        diag::info("update", "lock", "waiting for the shared installation lock");
        let _lock = self.lock_shared()?;
        diag::info("update", "verify", "checking the installation layout");
        self.verify()?;
        self.check_output(output)?;
        diag::info(
            "update",
            "previous",
            &format!("reading {}", previous.display()),
        );
        let previous_bytes = fs::read(previous).map_err(|source| OpsError::Io {
            path: previous.to_path_buf(),
            source,
        })?;
        let previous =
            catalog::read_combined(&previous_bytes).map_err(|error| OpsError::Catalog {
                path: previous.to_path_buf(),
                error,
            })?;
        diag::info(
            "update",
            "previous",
            &format!(
                "{} rows, {} translated",
                previous.rows.len(),
                previous.translated
            ),
        );
        let extraction_started = Instant::now();
        diag::info(
            "update",
            "scan",
            &format!("reading {}", self.root.display()),
        );
        let extraction = game::extract_installation(&self.root).map_err(OpsError::Game)?;
        diag::info(
            "update",
            "scan",
            &format!(
                "{} rows in {:.3}s",
                extraction.rows.len(),
                extraction_started.elapsed().as_secs_f64()
            ),
        );
        let carry_started = Instant::now();
        let (rows, stats) = crate::carry::carry(&extraction.rows, &previous.rows);
        diag::info(
            "update",
            "carry",
            &format!(
                "{} rows, {} carried ({} remapped), {} changed, {} missing in {:.3}s",
                rows.len(),
                stats.carried,
                stats.remapped,
                stats.changed,
                stats.missing,
                carry_started.elapsed().as_secs_f64()
            ),
        );
        let bytes = catalog::render(&rows);
        diag::info(
            "update",
            "write",
            &format!("{} bytes to {}", bytes.len(), output.display()),
        );
        write_new_file(output, &bytes)?;
        Ok(UpdateReport {
            stats,
            path: output.to_path_buf(),
        })
    }

    /// Build `catalog_path` and install it after backing up every original.
    pub fn apply_catalog(
        &self,
        catalog_path: &Path,
        key: Option<&UnityKey>,
    ) -> Result<ApplyReport, OpsError> {
        diag::info(
            "apply",
            "start",
            &format!(
                "install={} catalog={}",
                self.root.display(),
                catalog_path.display()
            ),
        );
        let result = self.apply_catalog_run(catalog_path, key);
        log_outcome("apply", &result);
        result
    }

    fn apply_catalog_run(
        &self,
        catalog_path: &Path,
        key: Option<&UnityKey>,
    ) -> Result<ApplyReport, OpsError> {
        diag::info(
            "apply",
            "lock",
            "waiting for the exclusive installation lock",
        );
        let _lock = self.lock_exclusive()?;
        diag::info("apply", "verify", "checking the installation layout");
        self.verify()?;
        let patch = self.patch_status()?;
        match patch.kind {
            PatchKind::NoRecord | PatchKind::EmptyRecord => {}
            _ => {
                diag::warn("apply", "blocked", &patch.install_block());
                return Err(OpsError::InstallBlocked {
                    detail: patch.install_block(),
                });
            }
        }
        diag::info(
            "apply",
            "catalog",
            &format!("reading {}", catalog_path.display()),
        );
        let bytes = fs::read(catalog_path).map_err(|source| OpsError::Io {
            path: catalog_path.to_path_buf(),
            source,
        })?;
        let parsed = catalog::read_combined(&bytes).map_err(|error| OpsError::Catalog {
            path: catalog_path.to_path_buf(),
            error,
        })?;
        diag::info(
            "apply",
            "catalog",
            &format!(
                "{} rows, {} translated",
                parsed.rows.len(),
                parsed.translated
            ),
        );
        if parsed.translated == 0 {
            diag::warn("apply", "blocked", "the catalog has 0 translated rows");
            return Err(OpsError::NoTranslations {
                path: catalog_path.to_path_buf(),
            });
        }
        let recovered_empty = patch.kind == PatchKind::EmptyRecord;
        if recovered_empty {
            diag::info(
                "backup",
                "recover",
                &format!("retiring the empty record in {}", self.backup.display()),
            );
            self.retire_empty_record()?;
            diag::info("backup", "recover", "the empty record was removed");
        }
        if self.build.exists() {
            fs::remove_dir_all(&self.build).map_err(|source| OpsError::Io {
                path: self.build.clone(),
                source,
            })?;
        }
        diag::info(
            "apply",
            "stage",
            &format!("building under {}", self.build.display()),
        );
        let build =
            apply::build(&self.root, &parsed.rows, key, &self.build).map_err(OpsError::Apply)?;
        diag::info(
            "apply",
            "stage",
            &format!("{} files staged; {}", build.files.len(), build.stats),
        );
        diag::info(
            "backup",
            "create",
            &format!(
                "{} target files into {}",
                build.files.len(),
                self.backup.display()
            ),
        );
        let installed =
            apply::install(&self.root, &build, &self.backup, None).map_err(OpsError::Apply)?;
        diag::info(
            "apply",
            "install",
            &format!(
                "{} files written{}",
                installed.files,
                if installed.partial { " (partial)" } else { "" }
            ),
        );
        diag::info(
            "apply",
            "summary",
            &format!("{}; originals in {}", build.stats, self.backup.display()),
        );
        Ok(ApplyReport {
            stats: build.stats,
            installed,
            backup: self.backup.clone(),
            build: self.build.clone(),
            recovered_empty,
        })
    }

    /// Restore the originals recorded for this installation.
    pub fn restore(&self) -> Result<RestoreReport, OpsError> {
        diag::info(
            "restore",
            "start",
            &format!("install={}", self.root.display()),
        );
        let result = self.restore_run();
        log_outcome("restore", &result);
        result
    }

    fn restore_run(&self) -> Result<RestoreReport, OpsError> {
        diag::info(
            "restore",
            "lock",
            "waiting for the exclusive installation lock",
        );
        let _lock = self.lock_exclusive()?;
        diag::info("restore", "verify", "checking the installation layout");
        self.verify()?;
        diag::info("restore", "discover", "looking for a backup record");
        let Some(location) = self.backup_location()? else {
            diag::warn("restore", "discover", "no backup record was found");
            return Err(OpsError::NoBackup {
                install: self.root.clone(),
                searched: self.searched_backups(),
            });
        };
        let backup = Backup::open(location.directory()).map_err(OpsError::Backup)?;
        let files = backup.files().len();
        diag::info(
            "restore",
            "discover",
            &format!(
                "{} files in {}{}",
                files,
                location.directory().display(),
                if location.is_legacy() {
                    " (legacy)"
                } else {
                    ""
                }
            ),
        );
        diag::info(
            "restore",
            "verify",
            "checking every backup copy and destination",
        );
        apply::restore(location.directory()).map_err(OpsError::Apply)?;
        diag::info("restore", "install", &format!("{files} files restored"));
        fs::remove_dir_all(location.directory()).map_err(|source| OpsError::Io {
            path: location.directory().to_path_buf(),
            source,
        })?;
        diag::info(
            "restore",
            "cleanup",
            &format!("removed {}", location.directory().display()),
        );
        Ok(RestoreReport {
            files,
            source: location,
        })
    }

    fn searched_backups(&self) -> Vec<PathBuf> {
        let mut searched = vec![self.backup.clone()];
        searched.extend(self.legacy_candidates());
        searched
    }

    /// Refuse outputs that already exist or sit inside the installation.
    fn check_output(&self, output: &Path) -> Result<(), OpsError> {
        let parent = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let parent = fs::canonicalize(parent).map_err(|source| OpsError::OutputFolder {
            path: parent.to_path_buf(),
            source,
        })?;
        let root = fs::canonicalize(&self.root).map_err(|source| OpsError::OutputFolder {
            path: self.root.clone(),
            source,
        })?;
        if parent.starts_with(&root) {
            return Err(OpsError::OutputInsideInstall {
                path: output.to_path_buf(),
            });
        }
        if output.exists() {
            return Err(OpsError::OutputExists {
                path: output.to_path_buf(),
            });
        }
        Ok(())
    }
}

/// Record the end of a shared operation and its error chain.
fn log_outcome<T>(operation: &str, result: &Result<T, OpsError>) {
    match result {
        Ok(_) => diag::info(operation, "outcome", "success"),
        Err(error) => diag::failure_from(operation, "outcome", error),
    }
}

/// SHA-256 of a file, streamed so a large pack does not need to fit in memory.
fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn write_new_file(output: &Path, bytes: &[u8]) -> Result<(), OpsError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|source| OpsError::Io {
            path: output.to_path_buf(),
            source,
        })?;
    if let Err(source) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(output);
        return Err(OpsError::Io {
            path: output.to_path_buf(),
            source,
        });
    }
    Ok(())
}

/// Whether every recorded destination sits inside `root`'s data folder.
fn belongs_to(backup: &Backup, root: &Path) -> bool {
    let data = normalized(&resolved(&root.join(GAME_DATA_DIR)));
    !backup.files().is_empty()
        && backup.files().iter().all(|file| {
            let path = normalized(&resolved(Path::new(&file.path)));
            path == data || path.starts_with(&format!("{data}/"))
        })
}

/// One spelling for a folder or file, whichever spelling the caller used.
///
/// `%TEMP%` can be the 8.3 short name (`C:\Users\RUNNER~1\...`) while
/// `canonicalize` returns the long name, and a manifest written through a
/// junction or a `..` segment records that spelling. Resolving both sides
/// before comparing keeps one installation's backup from looking foreign.
/// Parts that do not exist keep their spelling after the deepest existing
/// folder is resolved, so a deleted destination still matches its installation.
fn resolved(path: &Path) -> PathBuf {
    let mut candidate = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        if let Ok(canonical) = fs::canonicalize(&candidate) {
            let mut full = canonical;
            for part in missing.iter().rev() {
                full.push(part);
            }
            return full;
        }
        match (candidate.file_name(), candidate.parent()) {
            (Some(name), Some(parent)) => {
                missing.push(name.to_os_string());
                candidate = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn normalized(path: &Path) -> String {
    let mut text = path.to_string_lossy().replace('\\', "/").to_lowercase();
    // `canonicalize` returns a `\\?\` verbatim path on Windows while a backup
    // manifest records the path the caller supplied; compare the plain form.
    if let Some(rest) = text.strip_prefix("//?/unc/") {
        text = format!("//{rest}");
    } else if let Some(rest) = text.strip_prefix("//?/") {
        text = rest.to_owned();
    }
    while text.ends_with('/') {
        text.pop();
    }
    text
}

fn canonical_or_absolute(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Stable directory name for an installation path.
fn installation_key(root: &Path) -> String {
    let normalized = normalized(root);
    let digest = format!("{:x}", Sha256::digest(normalized.as_bytes()));
    let slug = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let slug = slug
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .take(32)
        .collect::<String>();
    let slug = slug.trim_matches('_');
    let slug = if slug.is_empty() { "game" } else { slug };
    format!("{slug}-{}", &digest[..16])
}

fn trimmed(value: &OsString) -> Option<PathBuf> {
    match value.to_str() {
        Some(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| PathBuf::from(text))
        }
        None => Some(PathBuf::from(value)),
    }
}

/// An operation that could not be completed.
#[derive(Debug)]
pub enum OpsError {
    /// A file could not be read or written.
    Io { path: PathBuf, source: io::Error },
    /// No per-user data folder could be found and no override was set.
    MissingStateRoot,
    /// The selected folder is not an Azur Promilia JP installation.
    InvalidInstall { root: PathBuf, detail: String },
    /// Another operation holds the installation lock.
    Busy { path: PathBuf, detail: String },
    /// The saved backup belongs to a different installation.
    ForeignBackup { path: PathBuf, install: PathBuf },
    /// A zero-file backup record has unexpected contents, so it was preserved.
    EmptyBackupContent { directory: PathBuf, detail: String },
    /// A backup already exists and must be restored before another apply.
    BackupExists { path: PathBuf },
    /// An existing patch or its recovery state blocks a new install.
    InstallBlocked { detail: String },
    /// The catalog has no translated rows, so there is nothing to install.
    NoTranslations { path: PathBuf },
    /// No backup was found for this installation.
    NoBackup {
        install: PathBuf,
        searched: Vec<PathBuf>,
    },
    /// The output's parent folder is missing or unreadable.
    OutputFolder { path: PathBuf, source: io::Error },
    /// The output would be written inside the installation.
    OutputInsideInstall { path: PathBuf },
    /// The output already exists.
    OutputExists { path: PathBuf },
    /// The previous catalog is invalid.
    Catalog { path: PathBuf, error: CatalogError },
    /// Reading the installation failed.
    Game(GameError),
    /// Building or installing the patch failed.
    Apply(ApplyError),
    /// The backup or restore failed.
    Backup(BackupError),
}

impl fmt::Display for OpsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "could not use {}: {source}", path.display())
            }
            Self::MissingStateRoot => write!(
                formatter,
                "no per-user data folder was found for backups. Set {STATE_DIR_ENV} to a \
                 writable folder."
            ),
            Self::InvalidInstall { root, detail } => write!(
                formatter,
                "{} is not an Azur Promilia JP installation: {detail}. Choose the folder that \
                 contains AzurPromiliaJP.exe and {GAME_DATA_DIR}.",
                root.display()
            ),
            Self::Busy { path, detail } => write!(
                formatter,
                "another PromiliaEN operation is using this installation ({detail}). Wait for it \
                 to finish; if no other window is open, delete {} and try again.",
                path.display()
            ),
            Self::ForeignBackup { path, install } => write!(
                formatter,
                "the backup in {} belongs to a different installation, not {}. Move it back or \
                 remove it.",
                path.display(),
                install.display()
            ),
            Self::EmptyBackupContent { directory, detail } => write!(
                formatter,
                "the backup in {} is an empty record from an earlier version, but {detail}. \
                 Nothing was changed; inspect that folder and remove it before installing.",
                directory.display()
            ),
            Self::BackupExists { path } => write!(
                formatter,
                "a backup already exists in {}. Run restore before applying another patch.",
                path.parent().unwrap_or(Path::new("")).display()
            ),
            Self::InstallBlocked { detail } => {
                write!(formatter, "a backup already exists. {detail}")
            }
            Self::NoTranslations { path } => write!(
                formatter,
                "{} has 0 translated rows. Add a translation or select another CSV.",
                path.display()
            ),
            Self::NoBackup { install, searched } => {
                write!(formatter, "no backup was found for {}", install.display())?;
                if !searched.is_empty() {
                    write!(formatter, ". Searched:")?;
                    for path in searched {
                        write!(formatter, "\n  {}", path.display())?;
                    }
                }
                Ok(())
            }
            Self::OutputFolder { path, source } => {
                write!(
                    formatter,
                    "the output folder {} is not available: {source}",
                    path.display()
                )
            }
            Self::OutputInsideInstall { path } => write!(
                formatter,
                "choose an output file outside the game installation: {} is inside it.",
                path.display()
            ),
            Self::OutputExists { path } => write!(
                formatter,
                "{} already exists. Choose a new output file.",
                path.display()
            ),
            Self::Catalog { path, error } => write!(formatter, "{}: {error}", path.display()),
            Self::Game(error) => error.fmt(formatter),
            Self::Apply(error) => error.fmt(formatter),
            Self::Backup(error) => error.fmt(formatter),
        }
    }
}

impl error::Error for OpsError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Io { source, .. } | Self::OutputFolder { source, .. } => Some(source),
            Self::Catalog { error, .. } => Some(error),
            Self::Game(error) => Some(error),
            Self::Apply(error) => Some(error),
            Self::Backup(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use sha2::{Digest, Sha256};

    fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    /// A game with two data files and a backup that records patched bytes for
    /// every file that was written.
    fn patched_game(
        temp: &TempDir,
        patched: &[bool],
    ) -> (Installation, Vec<PathBuf>, Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let game = temp.path().join("Game");
        let data = game.join(GAME_DATA_DIR);
        fs::create_dir_all(&data).expect("create data folder");
        let originals = vec![b"original one".to_vec(), b"original two!".to_vec()];
        let patches = vec![b"patched one".to_vec(), b"patched two!".to_vec()];
        let files = vec![data.join("one.bin"), data.join("two.bin")];
        for (path, bytes) in files.iter().zip(&originals) {
            fs::write(path, bytes).expect("write original");
        }
        let installation = Store::with_base(temp.path().join("state")).installation(&game);
        let mut backup = Backup::create(installation.backup_dir(), &files).expect("create backup");
        for (index, ((path, patch), written)) in
            files.iter().zip(&patches).zip(patched.iter()).enumerate()
        {
            backup
                .record_installed_hash(path, &digest(patch))
                .unwrap_or_else(|error| panic!("record file {index}: {error}"));
            if *written {
                fs::write(path, patch).expect("write patched file");
            }
        }
        (installation, files, originals, patches)
    }

    #[test]
    fn a_missing_record_is_reported() {
        let temp = TempDir::new().expect("temp directory");
        let installation =
            Store::with_base(temp.path().join("state")).installation(&temp.path().join("Game"));

        let status = installation.patch_status().expect("check");

        assert_eq!(status.kind, PatchKind::NoRecord);
        assert_eq!(status.files, 0);
        assert!(!status.restorable);
        assert_eq!(status.summary(), "No PromiliaEN patch recorded");
    }

    #[test]
    fn a_fully_written_patch_is_installed_and_restorable() {
        let temp = TempDir::new().expect("temp directory");
        let (installation, _, _, _) = patched_game(&temp, &[true, true]);

        let status = installation.patch_status().expect("check");

        assert_eq!(status.kind, PatchKind::Installed);
        assert_eq!((status.files, status.installed), (2, 2));
        assert!(status.restorable);
        assert!(status.summary().contains("Already patched"));
        assert_eq!(
            status.install_block(),
            "the game is already patched; restore the original files before installing again."
        );
    }

    #[test]
    fn a_partly_written_patch_is_interrupted_and_restorable() {
        let temp = TempDir::new().expect("temp directory");
        let (installation, _, _, _) = patched_game(&temp, &[true, false]);

        let status = installation.patch_status().expect("check");

        assert_eq!(status.kind, PatchKind::Interrupted);
        assert_eq!((status.files, status.installed), (2, 1));
        assert!(status.restorable);
        assert!(status.summary().contains("Install interrupted"));
    }

    #[test]
    fn a_file_changed_after_install_is_reported_and_blocks_restore() {
        let temp = TempDir::new().expect("temp directory");
        let (installation, files, _, _) = patched_game(&temp, &[true, true]);
        fs::write(&files[1], b"changed by another tool").expect("change a file");

        let status = installation.patch_status().expect("check");

        assert_eq!(status.kind, PatchKind::Changed);
        assert!(!status.restorable);
        let problem = status.problem.clone().expect("problem names the file");
        assert!(problem.contains("two.bin"), "{problem}");
        assert!(status.install_block().contains("two.bin"));
    }

    #[test]
    fn a_damaged_backup_copy_is_reported_and_blocks_restore() {
        let temp = TempDir::new().expect("temp directory");
        let (installation, _, _, _) = patched_game(&temp, &[true, true]);
        fs::write(installation.backup_dir().join("0001.original"), b"damaged")
            .expect("damage a backup copy");

        let status = installation.patch_status().expect("check");

        assert_eq!(status.kind, PatchKind::Unresolved);
        assert!(!status.restorable);
        assert!(
            status
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("0001.original")),
            "{:?}",
            status.problem
        );
    }

    #[test]
    fn a_confirmed_empty_record_is_reported_but_not_restorable() {
        let temp = TempDir::new().expect("temp directory");
        let game = temp.path().join("Game");
        fs::create_dir_all(game.join(GAME_DATA_DIR)).expect("create data folder");
        let installation = Store::with_base(temp.path().join("state")).installation(&game);
        fs::create_dir_all(installation.backup_dir()).expect("create backup folder");
        fs::write(
            installation.backup_dir().join("manifest.json"),
            br#"{"version":1,"files":[]}"#,
        )
        .expect("write empty manifest");

        let status = installation.patch_status().expect("check");

        assert_eq!(status.kind, PatchKind::EmptyRecord);
        assert!(!status.restorable);
        assert!(status.summary().contains("No PromiliaEN patch recorded"));
    }

    #[test]
    fn state_is_keyed_by_installation_not_working_directory() {
        let temp = TempDir::new().expect("temp directory");
        let store = Store::with_base(temp.path().join("state"));
        let first = store.installation(&temp.path().join("Game A"));
        let again = store.installation(&temp.path().join("Game A"));
        let second = store.installation(&temp.path().join("Game B"));

        assert_eq!(first.state_dir(), again.state_dir());
        assert_ne!(first.state_dir(), second.state_dir());
        assert!(
            first
                .state_dir()
                .starts_with(temp.path().join("state").join("installations"))
        );
    }

    #[test]
    fn legacy_manifest_must_name_destinations_inside_the_installation() {
        let temp = TempDir::new().expect("temp directory");
        let install = temp.path().join("Game");
        let data = install.join(GAME_DATA_DIR);
        fs::create_dir_all(&data).expect("create data folder");
        let destination = data.join("resources.assets");
        fs::write(&destination, b"original").expect("write destination");
        let backup_dir = temp.path().join("legacy");
        Backup::create(&backup_dir, &[destination]).expect("backup");
        let backup = Backup::open(&backup_dir).expect("open");

        assert!(belongs_to(&backup, &install));
        assert!(!belongs_to(&backup, &temp.path().join("Other Game")));
    }

    #[test]
    fn a_relative_or_absolute_path_spelling_matches_the_same_install() {
        let temp = TempDir::new().expect("temp directory");
        let install = temp.path().join("Game");
        fs::create_dir_all(install.join(GAME_DATA_DIR)).expect("create data folder");
        let destination = install.join(GAME_DATA_DIR).join("resources.assets");
        let backup_dir = temp.path().join("legacy");
        fs::write(&destination, b"original").expect("write destination");
        Backup::create(&backup_dir, &[destination]).expect("backup");
        let backup = Backup::open(&backup_dir).expect("open");

        assert!(belongs_to(&backup, &install));
        // On a runner, `%TEMP%` is the 8.3 short name (`C:\Users\RUNNER~1\...`)
        // while `canonicalize` returns `\\?\C:\Users\runneradmin\...`, so this
        // asserts that two Windows spellings of one folder are the same folder.
        assert!(belongs_to(&backup, &canonical_or_absolute(&install)));
    }

    #[test]
    fn a_folder_spelled_through_a_parent_segment_matches_the_same_install() {
        let temp = TempDir::new().expect("temp directory");
        let install = temp.path().join("Game");
        fs::create_dir_all(install.join(GAME_DATA_DIR)).expect("create data folder");
        let destination = install.join(GAME_DATA_DIR).join("resources.assets");
        let backup_dir = temp.path().join("legacy");
        fs::write(&destination, b"original").expect("write destination");
        Backup::create(&backup_dir, &[destination]).expect("backup");
        let backup = Backup::open(&backup_dir).expect("open");

        let through_parent = temp.path().join("Game").join("..").join("Game");
        assert!(belongs_to(&backup, &through_parent));
        // A folder that does not exist keeps the spelling of its deepest
        // existing parent, so it is still a different installation.
        assert!(!belongs_to(&backup, &temp.path().join("Other Game")));
    }
}
