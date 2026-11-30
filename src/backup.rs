//! Back up original game files and restore them byte-for-byte.
//!
//! A backup lives in one directory: a JSON manifest plus one numbered
//! `.original` file per destination. The manifest records each destination
//! path, the backup file, the original size and SHA-256, and optionally the
//! hash of the file that was installed afterwards. Restoring verifies every
//! backup copy and every destination before replacing anything; a failed
//! preflight leaves the backup and all destinations untouched.

use std::collections::HashSet;
use std::error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MANIFEST: &str = "manifest.json";
const MANIFEST_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct BackupManifest {
    version: u32,
    files: Vec<BackupFile>,
}

/// One file recorded in a backup.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupFile {
    /// Absolute destination path.
    pub path: String,
    /// File name of the copy inside the backup directory.
    pub backup: String,
    /// Original size in bytes.
    pub size: u64,
    /// Original SHA-256, lowercase hex.
    pub sha256: String,
    /// SHA-256 of the patched file, when one was installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_sha256: Option<String>,
}

/// A backup directory and its manifest.
#[derive(Debug)]
pub struct Backup {
    directory: PathBuf,
    manifest: BackupManifest,
}

impl Backup {
    /// Copy `files` into `directory` and write the manifest.
    ///
    /// Refuses to reuse a directory that already contains a backup.
    pub fn create(directory: &Path, files: &[PathBuf]) -> Result<Self, BackupError> {
        if files.is_empty() {
            return Err(BackupError::NoTargets);
        }
        if directory.join(MANIFEST).exists() {
            return Err(BackupError::AlreadyExists {
                path: directory.join(MANIFEST),
            });
        }
        fs::create_dir_all(directory).map_err(|source| BackupError::Io {
            path: directory.to_path_buf(),
            source,
        })?;

        let mut entries = Vec::with_capacity(files.len());
        let mut seen = HashSet::new();
        for (index, path) in files.iter().enumerate() {
            let key = path
                .to_str()
                .ok_or_else(|| BackupError::InvalidPath { path: path.clone() })?;
            if !seen.insert(key.to_owned()) {
                return Err(BackupError::DuplicatePath { path: path.clone() });
            }
            let bytes = fs::read(path).map_err(|source| BackupError::Io {
                path: path.clone(),
                source,
            })?;
            let backup_name = format!("{index:04}.original");
            let backup_path = directory.join(&backup_name);
            fs::write(&backup_path, &bytes).map_err(|source| BackupError::Io {
                path: backup_path.clone(),
                source,
            })?;
            let copied = fs::read(&backup_path).map_err(|source| BackupError::Io {
                path: backup_path.clone(),
                source,
            })?;
            if copied != bytes {
                return Err(BackupError::Verify {
                    path: backup_path,
                    detail: "the backup copy does not match the source".to_owned(),
                });
            }
            entries.push(BackupFile {
                path: key.to_owned(),
                backup: backup_name,
                size: bytes.len() as u64,
                sha256: digest(&bytes),
                installed_sha256: None,
            });
        }

        let manifest = BackupManifest {
            version: MANIFEST_VERSION,
            files: entries,
        };
        write_manifest(directory, &manifest)?;
        Ok(Self {
            directory: directory.to_path_buf(),
            manifest,
        })
    }

    /// Open an existing backup directory.
    pub fn open(directory: &Path) -> Result<Self, BackupError> {
        let path = directory.join(MANIFEST);
        let bytes = fs::read(&path).map_err(|source| BackupError::Io {
            path: path.clone(),
            source,
        })?;
        let manifest: BackupManifest =
            serde_json::from_slice(&bytes).map_err(|error| BackupError::InvalidManifest {
                path: path.clone(),
                detail: error.to_string(),
            })?;
        if manifest.version != MANIFEST_VERSION {
            return Err(BackupError::InvalidManifest {
                path,
                detail: format!("unsupported backup version {}", manifest.version),
            });
        }
        Ok(Self {
            directory: directory.to_path_buf(),
            manifest,
        })
    }

    /// Directory that holds the manifest and the `.original` copies.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Recorded files.
    pub fn files(&self) -> &[BackupFile] {
        &self.manifest.files
    }

    /// Record the expected hash of a patched destination before writing it.
    pub fn record_installed_hash(&mut self, path: &Path, sha256: &str) -> Result<(), BackupError> {
        let key = path.to_str().ok_or_else(|| BackupError::InvalidPath {
            path: path.to_path_buf(),
        })?;
        let entry = self
            .manifest
            .files
            .iter_mut()
            .find(|entry| entry.path == key)
            .ok_or_else(|| BackupError::UnknownPath {
                path: path.to_path_buf(),
            })?;
        entry.installed_sha256 = Some(sha256.to_owned());
        write_manifest(&self.directory, &self.manifest)
    }

    /// Record the hash of a patched destination.
    pub fn mark_installed(&mut self, path: &Path) -> Result<(), BackupError> {
        let key = path.to_str().ok_or_else(|| BackupError::InvalidPath {
            path: path.to_path_buf(),
        })?;
        let bytes = fs::read(path).map_err(|source| BackupError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let entry = self
            .manifest
            .files
            .iter_mut()
            .find(|entry| entry.path == key)
            .ok_or_else(|| BackupError::UnknownPath {
                path: path.to_path_buf(),
            })?;
        entry.installed_sha256 = Some(digest(&bytes));
        write_manifest(&self.directory, &self.manifest)
    }

    /// Verify every backup copy and destination, then restore all files.
    pub fn restore(&mut self) -> Result<(), BackupError> {
        let mut failures = Vec::new();
        for entry in &self.manifest.files {
            let backup_path = self.directory.join(&entry.backup);
            match fs::read(&backup_path) {
                Ok(bytes) => {
                    if bytes.len() as u64 != entry.size || digest(&bytes) != entry.sha256 {
                        failures.push(format!(
                            "{} does not match its recorded size or hash",
                            backup_path.display()
                        ));
                    }
                }
                Err(error) => failures.push(format!(
                    "{} could not be read: {error}",
                    backup_path.display()
                )),
            }
            let destination = Path::new(&entry.path);
            match fs::read(destination) {
                Ok(bytes) => {
                    let current = digest(&bytes);
                    let expected = entry.installed_sha256.as_deref();
                    if current != entry.sha256 && Some(current.as_str()) != expected {
                        failures.push(format!(
                            "{} does not match the original or installed file; another tool may have changed it",
                            destination.display()
                        ));
                    }
                }
                Err(error) => failures.push(format!(
                    "{} could not be read: {error}",
                    destination.display()
                )),
            }
        }
        if !failures.is_empty() {
            return Err(BackupError::Preflight { failures });
        }

        for entry in &mut self.manifest.files {
            let backup_path = self.directory.join(&entry.backup);
            let bytes = fs::read(&backup_path).map_err(|source| BackupError::Io {
                path: backup_path.clone(),
                source,
            })?;
            let destination = PathBuf::from(&entry.path);
            fs::write(&destination, &bytes).map_err(|source| BackupError::Io {
                path: destination.clone(),
                source,
            })?;
            let written = fs::read(&destination).map_err(|source| BackupError::Io {
                path: destination.clone(),
                source,
            })?;
            if digest(&written) != entry.sha256 {
                return Err(BackupError::Verify {
                    path: destination,
                    detail: "the restored file does not match its backup".to_owned(),
                });
            }
            entry.installed_sha256 = None;
        }
        write_manifest(&self.directory, &self.manifest)
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn write_manifest(directory: &Path, manifest: &BackupManifest) -> Result<(), BackupError> {
    let path = directory.join(MANIFEST);
    let bytes = serde_json::to_vec_pretty(manifest).map_err(|error| BackupError::Io {
        path: path.clone(),
        source: io::Error::other(error),
    })?;
    let temporary = directory.join(".manifest.tmp");
    fs::write(&temporary, bytes).map_err(|source| BackupError::Io {
        path: temporary.clone(),
        source,
    })?;
    fs::rename(&temporary, &path).map_err(|source| BackupError::Io { path, source })
}

/// A backup that could not be created, read, or restored.
#[derive(Debug)]
pub enum BackupError {
    /// A file could not be read or written.
    Io { path: PathBuf, source: io::Error },
    /// A backup already exists in the target directory.
    AlreadyExists { path: PathBuf },
    /// No destination files were supplied, so no backup was created.
    NoTargets,
    /// A destination path is not valid Unicode.
    InvalidPath { path: PathBuf },
    /// The same destination was listed twice.
    DuplicatePath { path: PathBuf },
    /// The manifest is missing or malformed.
    InvalidManifest { path: PathBuf, detail: String },
    /// A destination is not part of this backup.
    UnknownPath { path: PathBuf },
    /// At least one file failed verification; nothing was restored.
    Preflight { failures: Vec<String> },
    /// A restored file did not match its backup.
    Verify { path: PathBuf, detail: String },
}

impl fmt::Display for BackupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(formatter, "could not use {}: {source}", path.display())
            }
            Self::AlreadyExists { path } => write!(
                formatter,
                "{} already exists; a backup was not overwritten",
                path.display()
            ),
            Self::NoTargets => {
                formatter.write_str("there are no files to back up; nothing was installed")
            }
            Self::InvalidPath { path } => write!(
                formatter,
                "{} is not a valid Unicode path for a backup",
                path.display()
            ),
            Self::DuplicatePath { path } => {
                write!(
                    formatter,
                    "{} is listed twice in the backup",
                    path.display()
                )
            }
            Self::InvalidManifest { path, detail } => {
                write!(
                    formatter,
                    "invalid backup manifest {}: {detail}",
                    path.display()
                )
            }
            Self::UnknownPath { path } => {
                write!(formatter, "{} is not part of this backup", path.display())
            }
            Self::Preflight { failures } => {
                write!(formatter, "restore stopped before changing any file:")?;
                for failure in failures {
                    write!(formatter, "\n  {failure}")?;
                }
                Ok(())
            }
            Self::Verify { path, detail } => {
                write!(formatter, "{}: {detail}", path.display())
            }
        }
    }
}

impl error::Error for BackupError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use tempfile::TempDir;

    use super::*;

    fn file(temp: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let path = temp.path().join(name);
        fs::write(&path, bytes).expect("write file");
        path
    }

    fn read(path: &Path) -> Vec<u8> {
        fs::read(path).expect("read file")
    }

    #[test]
    fn backs_up_paths_sizes_and_hashes() {
        let temp = TempDir::new().expect("temp directory");
        let first = file(&temp, "resources.assets", b"original assets");
        let second = file(&temp, "a bundle.r", b"original bundle");
        let backup_dir = temp.path().join("backup");

        let backup = Backup::create(&backup_dir, &[first.clone(), second.clone()]).expect("backup");

        assert_eq!(backup.files().len(), 2);
        assert_eq!(backup.files()[0].path, first.to_str().expect("path"));
        assert_eq!(backup.files()[0].size, 15);
        assert_eq!(backup.files()[0].sha256, digest(b"original assets"));
        let record = read(&backup_dir.join("manifest.json"));
        let text = String::from_utf8(record).expect("manifest text");
        assert!(text.contains("0000.original"), "{text}");
        assert_eq!(read(&backup_dir.join("0000.original")), b"original assets");
        assert_eq!(read(&backup_dir.join("0001.original")), b"original bundle");
    }

    #[test]
    fn restores_every_original_byte() {
        let temp = TempDir::new().expect("temp directory");
        let first = file(&temp, "first.bin", b"japanese first");
        let second = file(&temp, "second.bin", b"japanese second");
        let backup_dir = temp.path().join("backup");
        let mut backup =
            Backup::create(&backup_dir, &[first.clone(), second.clone()]).expect("backup");

        fs::write(&first, b"translated first").expect("patch first");
        fs::write(&second, b"translated second!").expect("patch second");
        backup.mark_installed(&first).expect("mark first");
        backup.mark_installed(&second).expect("mark second");
        backup.restore().expect("restore");

        assert_eq!(read(&first), b"japanese first");
        assert_eq!(read(&second), b"japanese second");
        assert!(backup_dir.join("manifest.json").is_file());
        // A second restore is a no-op and still succeeds.
        backup.restore().expect("restore again");
    }

    #[test]
    fn a_failed_preflight_changes_nothing() {
        let temp = TempDir::new().expect("temp directory");
        let first = file(&temp, "first.bin", b"first original");
        let second = file(&temp, "second.bin", b"second original");
        let backup_dir = temp.path().join("backup");
        let mut backup =
            Backup::create(&backup_dir, &[first.clone(), second.clone()]).expect("backup");
        fs::write(&first, b"first patched").expect("patch first");
        fs::write(&second, b"second patched").expect("patch second");
        backup.mark_installed(&first).expect("mark first");
        backup.mark_installed(&second).expect("mark second");
        // Another tool changes the second file after installation.
        fs::write(&second, b"changed by launcher").expect("modify second");

        let error = backup.restore().expect_err("preflight fails");

        assert!(matches!(error, BackupError::Preflight { .. }));
        assert!(error.to_string().contains("restore stopped"));
        assert_eq!(read(&first), b"first patched", "first was not restored");
        assert_eq!(read(&second), b"changed by launcher");
        assert_eq!(read(&backup_dir.join("0000.original")), b"first original");
        assert_eq!(read(&backup_dir.join("0001.original")), b"second original");
    }

    #[test]
    fn a_corrupt_backup_copy_changes_nothing() {
        let temp = TempDir::new().expect("temp directory");
        let destination = file(&temp, "file.bin", b"original");
        let backup_dir = temp.path().join("backup");
        let mut backup = Backup::create(&backup_dir, &[destination.clone()]).expect("backup");
        fs::write(&destination, b"patched").expect("patch");
        backup.mark_installed(&destination).expect("mark");
        fs::write(backup_dir.join("0000.original"), b"corrupt").expect("corrupt backup");

        let error = backup.restore().expect_err("backup is corrupt");

        assert!(matches!(error, BackupError::Preflight { .. }));
        assert_eq!(read(&destination), b"patched");
    }

    #[test]
    fn a_missing_destination_stops_the_restore() {
        let temp = TempDir::new().expect("temp directory");
        let destination = file(&temp, "file.bin", b"original");
        let backup_dir = temp.path().join("backup");
        let mut backup = Backup::create(&backup_dir, &[destination.clone()]).expect("backup");
        fs::write(&destination, b"patched").expect("patch");
        backup.mark_installed(&destination).expect("mark");
        fs::remove_file(&destination).expect("remove");

        let error = backup.restore().expect_err("destination is gone");

        assert!(matches!(error, BackupError::Preflight { .. }));
        assert!(!destination.exists());
        assert_eq!(read(&backup_dir.join("0000.original")), b"original");
    }

    #[test]
    fn refuses_to_overwrite_an_existing_backup() {
        let temp = TempDir::new().expect("temp directory");
        let destination = file(&temp, "file.bin", b"original");
        let backup_dir = temp.path().join("backup");
        Backup::create(&backup_dir, &[destination.clone()]).expect("backup");

        let error = Backup::create(&backup_dir, &[destination]).expect_err("already backed up");

        assert!(matches!(error, BackupError::AlreadyExists { .. }));
    }

    #[test]
    fn refuses_an_empty_target_list() {
        let temp = TempDir::new().expect("temp directory");
        let backup_dir = temp.path().join("backup");

        let error = Backup::create(&backup_dir, &[]).expect_err("nothing to back up");

        assert!(matches!(error, BackupError::NoTargets), "{error}");
        assert!(!backup_dir.exists(), "no directory or manifest was created");
    }

    #[test]
    fn rejects_a_duplicate_destination() {
        let temp = TempDir::new().expect("temp directory");
        let destination = file(&temp, "file.bin", b"original");
        let backup_dir = temp.path().join("backup");

        let error = Backup::create(&backup_dir, &[destination.clone(), destination])
            .expect_err("duplicate path");

        assert!(matches!(error, BackupError::DuplicatePath { .. }));
    }

    #[test]
    fn reopens_and_restores_a_saved_backup() {
        let temp = TempDir::new().expect("temp directory");
        let destination = file(&temp, "file.bin", b"original");
        let backup_dir = temp.path().join("backup");
        let mut backup = Backup::create(&backup_dir, &[destination.clone()]).expect("backup");
        fs::write(&destination, b"patched").expect("patch");
        backup.mark_installed(&destination).expect("mark");
        drop(backup);

        let mut reopened = Backup::open(&backup_dir).expect("open backup");
        reopened.restore().expect("restore");

        assert_eq!(read(&destination), b"original");
        let manifest = Backup::open(&backup_dir).expect("open again");
        let hashes = manifest
            .files()
            .iter()
            .map(|file| (file.sha256.as_str(), file.installed_sha256.is_none()))
            .collect::<HashMap<_, _>>();
        assert!(hashes.values().all(|cleared| *cleared));
    }
}
