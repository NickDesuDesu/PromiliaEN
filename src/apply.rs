//! Apply catalog translations by building and installing patched files.
//!
//! `build` writes patched outputs under a build directory: gameplay table
//! archives with an extended string pool and rewritten cells, the startup
//! TextAsset, and the static UI pack/manifest/hash. `install` copies them over
//! the game only after a backup exists, and `restore` returns every original
//! byte. Interrupted installs are recoverable because the backup records the
//! expected installed hashes before any write.

use std::collections::{HashMap, HashSet};
use std::error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use md5::{Digest as Md5Digest, Md5};
use sha2::Sha256;

use crate::backup::{Backup, BackupError};
use crate::bundle::BundleError;
use crate::catalog::{Row, RowKind, is_translated, source_hash};
use crate::codec::{Codec, CodecError, WRAPPED_HEADER_SIZE};
use crate::config::GAME_DATA_DIR;
use crate::diag;
use crate::package::{Manifest, Package, PackageError};
use crate::pool::{Pool, PoolError};
use crate::static_ui::{self, StaticUiError};
use crate::tables::{LanguageTables, TableError};
use crate::unity::{self, UnityError};
use crate::unitycn::UnityKey;

const POOL_PACKAGE: &str = "raw_base_package";
const TABLE_PACKAGE: &str = "raw_streaming_package";
const POOL_PACK: &str = "heqmts9lcjdvbupu0x2wpg.r";
const TABLE_PACK: &str = "5g1m5b4sbqlfalcxoaquw.r";

/// One patched file to stage or install, relative to the game root.
#[derive(Debug)]
pub struct PlannedFile {
    /// Path relative to the game installation.
    pub relative: PathBuf,
    /// Patched bytes.
    pub bytes: Vec<u8>,
}

/// Counts for a built patch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ApplyStats {
    /// Gameplay table cells translated.
    pub table: usize,
    /// Startup strings translated.
    pub startup: usize,
    /// Static UI rows translated.
    pub static_ui: usize,
}

impl fmt::Display for ApplyStats {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} table cells, {} startup strings, {} static UI rows",
            self.table, self.startup, self.static_ui
        )
    }
}

/// A built patch ready to install.
#[derive(Debug)]
pub struct Build {
    /// Patched files.
    pub files: Vec<PlannedFile>,
    /// Translation counts.
    pub stats: ApplyStats,
}

/// Build patched outputs for `rows` and write them under `build_dir`.
pub fn build(
    game_root: &Path,
    rows: &[Row],
    key: Option<&UnityKey>,
    build_dir: &Path,
) -> Result<Build, ApplyError> {
    let data_dir = game_root.join(GAME_DATA_DIR);
    let mut files = Vec::new();
    let mut stats = ApplyStats::default();
    if !rows.iter().any(translated) {
        return Err(ApplyError::NothingToTranslate);
    }

    let table_rows = selected(rows, RowKind::Table);
    let startup_rows = selected(rows, RowKind::Startup);
    let static_rows = selected(rows, RowKind::StaticUi);
    if selected(rows, RowKind::Shared)
        .iter()
        .any(|row| translated(row))
    {
        return Err(ApplyError::UnsupportedShared);
    }

    if !table_rows.is_empty() {
        diag::info(
            "apply",
            "stage",
            &format!("{} translated table rows", table_rows.len()),
        );
        let (pool_plan, table_plan, cells) = build_gameplay(game_root, &data_dir, &table_rows)?;
        files.extend(pool_plan);
        files.extend(table_plan);
        stats.table = cells;
    }
    if !startup_rows.is_empty() {
        diag::info(
            "apply",
            "stage",
            &format!("{} translated startup strings", startup_rows.len()),
        );
        files.push(build_startup(&data_dir, &startup_rows)?);
        stats.startup = startup_rows.iter().filter(|row| translated(row)).count();
    }
    if static_rows.iter().any(|row| translated(row)) {
        diag::info(
            "apply",
            "stage",
            &format!("{} translated static UI rows", static_rows.len()),
        );
        let key = key.ok_or(ApplyError::StaticKeyRequired)?;
        let staging_root = build_dir.join(GAME_DATA_DIR);
        let staged =
            static_ui::stage(&data_dir, key, rows, &staging_root).map_err(ApplyError::StaticUi)?;
        if staged.unknown > 0 {
            return Err(ApplyError::UnknownKey {
                key: format!("{} static UI rows", staged.unknown),
            });
        }
        stats.static_ui = staged.applied;
        for relative in staged.files {
            let path = staging_root.join(&relative);
            let bytes = fs::read(&path).map_err(|source| ApplyError::Io {
                path: path.clone(),
                source,
            })?;
            files.push(PlannedFile {
                relative: Path::new(GAME_DATA_DIR).join(relative),
                bytes,
            });
        }
    }

    if files.is_empty() {
        return Err(ApplyError::NothingToApply);
    }
    for file in &files {
        let path = build_dir.join(&file.relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ApplyError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(&path, &file.bytes).map_err(|source| ApplyError::Io {
            path: path.clone(),
            source,
        })?;
    }
    Ok(Build { files, stats })
}

fn translated(row: &Row) -> bool {
    is_translated(&row.source, &row.translation)
}

fn selected(rows: &[Row], kind: RowKind) -> Vec<Row> {
    rows.iter()
        .filter(|row| row.kind == kind && translated(row))
        .cloned()
        .collect()
}

fn build_gameplay(
    game_root: &Path,
    data_dir: &Path,
    rows: &[Row],
) -> Result<(Vec<PlannedFile>, Vec<PlannedFile>, usize), ApplyError> {
    let pool_archive = locate_pack(data_dir, POOL_PACKAGE, POOL_PACK)?;
    let table_archive = locate_pack(data_dir, TABLE_PACKAGE, TABLE_PACK)?;
    let pool_codec = recover(&pool_archive.bytes)?;
    let table_codec = recover(&table_archive.bytes)?;
    let pool_payload = pool_codec
        .decode(&pool_archive.bytes)
        .map_err(ApplyError::Codec)?;
    let table_payload = table_codec
        .decode(&table_archive.bytes)
        .map_err(ApplyError::Codec)?;
    let pool = Pool::parse(&pool_payload).map_err(ApplyError::Pool)?;
    let tables = LanguageTables::parse(&table_payload).map_err(ApplyError::Table)?;

    let wanted = rows
        .iter()
        .map(|row| (row.key.clone(), row))
        .collect::<HashMap<_, _>>();
    let mut cells = Vec::new();
    let mut seen = HashSet::new();
    let language = tables.japanese().map_err(ApplyError::Table)?;
    for entry in language.tables() {
        let table = tables.table_at(entry.offset()).map_err(ApplyError::Table)?;
        if table.columns() != 2 || (table.stride() != 12 && table.rows() != 0) {
            return Err(ApplyError::UnsupportedLayout {
                detail: format!("Japanese table {:?} is not two columns", entry.name()),
            });
        }
        for index in 0..table.rows() {
            let record = table.record(index).expect("row in range");
            let id = i64::from_le_bytes(record[0..8].try_into().expect("eight bytes")).to_string();
            let key = format!("{}:{id}", entry.name());
            let Some(row) = wanted.get(&key) else {
                continue;
            };
            let pool_key = u32::from_le_bytes(record[8..12].try_into().expect("four bytes"));
            let source = pool.text(pool_key).map_err(ApplyError::Pool)?;
            if source != row.source || source_hash(source) != row.source_sha256 {
                return Err(ApplyError::StaleSource { key });
            }
            let offset = entry.offset() + 4 + table.body() + index * table.stride() + 8;
            cells.push((offset, row.translation.clone()));
            seen.insert(key);
        }
    }
    if let Some(missing) = wanted.keys().find(|key| !seen.contains(*key)) {
        return Err(ApplyError::UnknownKey {
            key: missing.clone(),
        });
    }

    let additions = unique_texts(&cells);
    let (new_pool, keys) = extend_pool(&pool_payload, &additions)?;
    let mut new_table = table_payload.clone();
    for (offset, translation) in &cells {
        let key = keys[additions
            .iter()
            .position(|text| text == translation)
            .expect("translation was added")];
        new_table[*offset..*offset + 4].copy_from_slice(&key.to_le_bytes());
    }
    verify_gameplay(&new_pool, &new_table, &cells, &additions, &keys)?;

    let new_pool_archive = pool_codec
        .encode(&pool_archive.bytes[..WRAPPED_HEADER_SIZE], &new_pool)
        .map_err(ApplyError::Codec)?;
    let new_table_archive = table_codec
        .encode(&table_archive.bytes[..WRAPPED_HEADER_SIZE], &new_table)
        .map_err(ApplyError::Codec)?;
    let pool_files = staged_archive(game_root, &pool_archive, &new_pool_archive)?;
    let table_files = staged_archive(game_root, &table_archive, &new_table_archive)?;
    Ok((pool_files, table_files, cells.len()))
}

fn unique_texts(cells: &[(usize, String)]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut texts = Vec::new();
    for (_, text) in cells {
        if seen.insert(text.clone()) {
            texts.push(text.clone());
        }
    }
    texts
}

fn verify_gameplay(
    pool_payload: &[u8],
    table_payload: &[u8],
    cells: &[(usize, String)],
    additions: &[String],
    keys: &[u32],
) -> Result<(), ApplyError> {
    let pool = Pool::parse(pool_payload).map_err(ApplyError::Pool)?;
    let tables = LanguageTables::parse(table_payload).map_err(ApplyError::Table)?;
    let language = tables.japanese().map_err(ApplyError::Table)?;
    let expected = cells
        .iter()
        .map(|(offset, text)| (*offset, text))
        .collect::<HashMap<_, _>>();
    for entry in language.tables() {
        let table = tables.table_at(entry.offset()).map_err(ApplyError::Table)?;
        for index in 0..table.rows() {
            let offset = entry.offset() + 4 + table.body() + index * table.stride() + 8;
            let Some(translation) = expected.get(&offset) else {
                continue;
            };
            let pool_key = u32::from_le_bytes(
                table_payload[offset..offset + 4]
                    .try_into()
                    .expect("four bytes"),
            );
            if pool.text(pool_key).map_err(ApplyError::Pool)? != *translation {
                return Err(ApplyError::Verify {
                    detail: format!("cell at {offset} did not read back"),
                });
            }
        }
    }
    for (text, key) in additions.iter().zip(keys) {
        if pool.text(*key).map_err(ApplyError::Pool)? != text {
            return Err(ApplyError::Verify {
                detail: "a new pool string did not read back".to_owned(),
            });
        }
    }
    Ok(())
}

fn staged_archive(
    game_root: &Path,
    archive: &Archive,
    bytes: &[u8],
) -> Result<Vec<PlannedFile>, ApplyError> {
    let mut manifest_bytes = archive.manifest_bytes.clone();
    let bundle = archive
        .manifest
        .bundles()
        .get(archive.bundle_index)
        .ok_or_else(|| ApplyError::UnsupportedLayout {
            detail: "the package bundle is missing".to_owned(),
        })?;
    if bundle.offset() != 0 || bundle.size() != archive.bytes.len() as u64 {
        return Err(ApplyError::UnsupportedLayout {
            detail: "a raw package bundle is not the whole pack".to_owned(),
        });
    }
    let pack_index = bundle.pack_index();
    archive
        .manifest
        .write_bundle(
            &mut manifest_bytes,
            bundle.index(),
            bytes.len() as u64,
            crc32(bytes),
            bundle.offset(),
        )
        .map_err(ApplyError::Package)?;
    archive
        .manifest
        .write_pack(
            &mut manifest_bytes,
            pack_index as usize,
            bytes.len() as u64,
            crc32(bytes),
        )
        .map_err(ApplyError::Package)?;
    let old_hash = fs::read(&archive.hash_path).map_err(|source| ApplyError::Io {
        path: archive.hash_path.clone(),
        source,
    })?;
    let old_digest = format!("{:x}", Md5::digest(&archive.manifest_bytes));
    if old_hash.get(..32).map(|head| head != old_digest.as_bytes()) != Some(false) {
        return Err(ApplyError::ManifestHash {
            path: archive.hash_path.clone(),
        });
    }
    let mut new_hash = format!("{:x}", Md5::digest(&manifest_bytes)).into_bytes();
    if old_hash.len() > 32 {
        new_hash.extend_from_slice(&old_hash[32..]);
    }
    let relative = |path: &Path| -> Result<PathBuf, ApplyError> {
        path.strip_prefix(game_root)
            .map(Path::to_path_buf)
            .map_err(|_| ApplyError::UnsupportedLayout {
                detail: format!("{} is outside the game folder", path.display()),
            })
    };
    let files = vec![
        PlannedFile {
            relative: relative(&archive.pack_path)?,
            bytes: bytes.to_vec(),
        },
        PlannedFile {
            relative: relative(&archive.manifest_path)?,
            bytes: manifest_bytes,
        },
        PlannedFile {
            relative: relative(&archive.hash_path)?,
            bytes: new_hash,
        },
    ];
    Ok(files)
}

fn build_startup(data_dir: &Path, rows: &[Row]) -> Result<PlannedFile, ApplyError> {
    let path = data_dir.join("resources.assets");
    let assets = fs::read(&path).map_err(|source| ApplyError::Io {
        path: path.clone(),
        source,
    })?;
    let original_csv = unity::startup_csv(&assets).map_err(ApplyError::Unity)?;
    let new_csv = rewrite_startup_csv(original_csv, rows)?;
    let new_assets = unity::replace_startup_csv(&assets, &new_csv).map_err(ApplyError::Unity)?;
    let readback = unity::startup_csv(&new_assets).map_err(ApplyError::Unity)?;
    let expected = startup_map(&new_csv)?;
    if startup_map(readback)? != expected {
        return Err(ApplyError::Verify {
            detail: "the startup TextAsset did not read back".to_owned(),
        });
    }
    Ok(PlannedFile {
        relative: Path::new(GAME_DATA_DIR).join("resources.assets"),
        bytes: new_assets,
    })
}

fn rewrite_startup_csv(original: &[u8], rows: &[Row]) -> Result<Vec<u8>, ApplyError> {
    let bom = original.starts_with(crate::catalog::BOM);
    let bare = original
        .strip_prefix(crate::catalog::BOM)
        .unwrap_or(original);
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(bare);
    let headers = reader
        .headers()
        .map_err(|error| ApplyError::Startup {
            detail: error.to_string(),
        })?
        .clone();
    let key_column = headers
        .iter()
        .position(|name| name == "key")
        .ok_or_else(|| ApplyError::Startup {
            detail: "the startup CSV has no key column".to_owned(),
        })?;
    let jp_column = headers
        .iter()
        .position(|name| name == "jp")
        .ok_or_else(|| ApplyError::Startup {
            detail: "the startup CSV has no jp column".to_owned(),
        })?;
    let wanted = rows
        .iter()
        .map(|row| (row.id.clone(), row))
        .collect::<HashMap<_, _>>();
    let mut records = Vec::new();
    let mut seen = HashSet::new();
    for record in reader.records() {
        let mut record = record.map_err(|error| ApplyError::Startup {
            detail: error.to_string(),
        })?;
        let id = record[key_column].to_owned();
        if let Some(row) = wanted.get(&id) {
            if record[jp_column] != row.source
                || source_hash(&record[jp_column]) != row.source_sha256
            {
                return Err(ApplyError::StaleSource {
                    key: row.key.clone(),
                });
            }
            record = record
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    if index == jp_column {
                        row.translation.clone()
                    } else {
                        value.to_owned()
                    }
                })
                .collect();
            seen.insert(id);
        }
        records.push(record);
    }
    if let Some(missing) = wanted.keys().find(|key| !seen.contains(*key)) {
        return Err(ApplyError::UnknownKey {
            key: format!("startup:{missing}"),
        });
    }
    let crlf = bare.windows(2).any(|window| window == b"\r\n");
    let mut writer = csv::WriterBuilder::new()
        .terminator(if crlf {
            csv::Terminator::CRLF
        } else {
            csv::Terminator::Any(b'\n')
        })
        .from_writer(Vec::new());
    writer
        .write_record(&headers)
        .map_err(|error| ApplyError::Startup {
            detail: error.to_string(),
        })?;
    for record in &records {
        writer
            .write_record(record)
            .map_err(|error| ApplyError::Startup {
                detail: error.to_string(),
            })?;
    }
    let body = writer.into_inner().map_err(|error| ApplyError::Startup {
        detail: error.to_string(),
    })?;
    let mut output = Vec::new();
    if bom {
        output.extend_from_slice(crate::catalog::BOM);
    }
    output.extend_from_slice(&body);
    Ok(output)
}

fn startup_map(bytes: &[u8]) -> Result<HashMap<String, String>, ApplyError> {
    let bare = bytes.strip_prefix(crate::catalog::BOM).unwrap_or(bytes);
    let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(bare);
    let headers = reader
        .headers()
        .map_err(|error| ApplyError::Startup {
            detail: error.to_string(),
        })?
        .clone();
    let key = headers
        .iter()
        .position(|name| name == "key")
        .ok_or_else(|| ApplyError::Startup {
            detail: "missing key column".to_owned(),
        })?;
    let jp = headers
        .iter()
        .position(|name| name == "jp")
        .ok_or_else(|| ApplyError::Startup {
            detail: "missing jp column".to_owned(),
        })?;
    let mut map = HashMap::new();
    for record in reader.records() {
        let record = record.map_err(|error| ApplyError::Startup {
            detail: error.to_string(),
        })?;
        map.insert(record[key].to_owned(), record[jp].to_owned());
    }
    Ok(map)
}

struct Archive {
    manifest: Manifest,
    manifest_bytes: Vec<u8>,
    manifest_path: PathBuf,
    hash_path: PathBuf,
    pack_path: PathBuf,
    bundle_index: usize,
    bytes: Vec<u8>,
}

fn locate_pack(
    data_dir: &Path,
    package_name: &str,
    pack_name: &str,
) -> Result<Archive, ApplyError> {
    let packages = Package::layers(data_dir, package_name).map_err(ApplyError::Package)?;
    for package in packages {
        let manifest_bytes =
            fs::read(package.manifest_path()).map_err(|source| ApplyError::Io {
                path: package.manifest_path().to_path_buf(),
                source,
            })?;
        let manifest = Manifest::parse(&manifest_bytes).map_err(ApplyError::Package)?;
        let Some(pack) = manifest.find_pack(pack_name) else {
            continue;
        };
        let Some(bundle) = manifest
            .bundles_in_pack(pack.index() as u32)
            .next()
            .copied()
        else {
            continue;
        };
        let pack_path = package
            .bundle_path(&manifest, &bundle)
            .map_err(ApplyError::Package)?;
        let bytes = fs::read(&pack_path).map_err(|source| ApplyError::Io {
            path: pack_path.clone(),
            source,
        })?;
        return Ok(Archive {
            manifest_path: package.manifest_path().to_path_buf(),
            hash_path: package.manifest_path().with_extension("hash"),
            manifest,
            manifest_bytes,
            pack_path,
            bundle_index: bundle.index(),
            bytes,
        });
    }
    Err(ApplyError::MissingArchive {
        package: package_name.to_owned(),
        pack: pack_name.to_owned(),
    })
}

fn recover(archive: &[u8]) -> Result<Codec, ApplyError> {
    Codec::recover(&[archive]).map_err(ApplyError::Codec)
}

fn extend_pool(payload: &[u8], additions: &[String]) -> Result<(Vec<u8>, Vec<u32>), ApplyError> {
    let hash_size = u32::from_le_bytes(payload[0..4].try_into().expect("four bytes")) as usize;
    let start = u32::from_le_bytes(
        payload[hash_size + 4..hash_size + 8]
            .try_into()
            .expect("four bytes"),
    ) as usize;
    let offsets = u32::from_le_bytes(
        payload[hash_size + 8..hash_size + 12]
            .try_into()
            .expect("four bytes"),
    ) as usize;
    let strings = u32::from_le_bytes(
        payload[hash_size + 12..hash_size + 16]
            .try_into()
            .expect("four bytes"),
    ) as usize;
    let count = u32::from_le_bytes(
        payload[hash_size + 16..hash_size + 20]
            .try_into()
            .expect("four bytes"),
    ) as usize;
    if start != WRAPPED_HEADER_SIZE + hash_size
        || offsets.checked_sub(WRAPPED_HEADER_SIZE) != Some(hash_size + 20)
        || strings != offsets + count * 4
        || strings < WRAPPED_HEADER_SIZE
    {
        return Err(ApplyError::UnsupportedLayout {
            detail: "the VString pool header is unsupported".to_owned(),
        });
    }
    let table_offset = offsets - WRAPPED_HEADER_SIZE;
    let string_offset = strings - WRAPPED_HEADER_SIZE;
    let extra_offsets = additions.len() * 4;
    let extra_strings = additions.iter().map(|text| 4 + text.len()).sum::<usize>();
    let new_length = payload.len() + extra_offsets + extra_strings;
    let mut output = Vec::with_capacity(new_length);
    output.extend_from_slice(&payload[..table_offset]);
    for index in 0..count {
        let at = table_offset + index * 4;
        let old = u32::from_le_bytes(payload[at..at + 4].try_into().expect("four bytes"));
        let shifted =
            old.checked_add(extra_offsets as u32)
                .ok_or_else(|| ApplyError::UnsupportedLayout {
                    detail: "a VString offset overflows".to_owned(),
                })?;
        output.extend_from_slice(&shifted.to_le_bytes());
    }
    let mut cursor = payload.len() + extra_offsets;
    let mut keys = Vec::with_capacity(additions.len());
    for (index, _) in additions.iter().enumerate() {
        keys.push((count + index) as u32);
        output.extend_from_slice(&((WRAPPED_HEADER_SIZE + cursor) as u32).to_le_bytes());
        cursor += 4 + additions[index].len();
    }
    output.extend_from_slice(&payload[string_offset..]);
    for text in additions {
        output.extend_from_slice(&(text.len() as i32).to_le_bytes());
        output.extend_from_slice(text.as_bytes());
    }
    output[hash_size..hash_size + 4]
        .copy_from_slice(&((new_length - hash_size) as u32).to_le_bytes());
    output[hash_size + 12..hash_size + 16]
        .copy_from_slice(&((strings + extra_offsets) as u32).to_le_bytes());
    output[hash_size + 16..hash_size + 20]
        .copy_from_slice(&((count + additions.len()) as u32).to_le_bytes());
    Ok((output, keys))
}

fn crc32(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}

/// Install a build over `game_root` after backing up every destination.
///
/// `limit` stops after that many files, which exercises recovery from an
/// interrupted install.
pub fn install(
    game_root: &Path,
    build: &Build,
    backup_dir: &Path,
    limit: Option<usize>,
) -> Result<InstallReport, ApplyError> {
    if build.files.is_empty() {
        return Err(ApplyError::NothingToApply);
    }
    let targets = build
        .files
        .iter()
        .map(|file| game_root.join(&file.relative))
        .collect::<Vec<_>>();
    let mut backup = Backup::create(backup_dir, &targets).map_err(ApplyError::Backup)?;
    diag::info(
        "backup",
        "create",
        &format!(
            "{} original files in {}",
            targets.len(),
            backup_dir.display()
        ),
    );
    for (file, target) in build.files.iter().zip(&targets) {
        backup
            .record_installed_hash(target, &format!("{:x}", Sha256::digest(&file.bytes)))
            .map_err(ApplyError::Backup)?;
    }
    let mut written = 0;
    for (index, file) in build.files.iter().enumerate() {
        if limit.is_some_and(|limit| index >= limit) {
            diag::warn(
                "apply",
                "install",
                &format!("stopped after {written} files (interrupted install)"),
            );
            return Ok(InstallReport {
                files: written,
                partial: true,
            });
        }
        let target = &targets[index];
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|source| ApplyError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(target, &file.bytes).map_err(|source| ApplyError::Io {
            path: target.clone(),
            source,
        })?;
        let installed = fs::read(target).map_err(|source| ApplyError::Io {
            path: target.clone(),
            source,
        })?;
        if installed != file.bytes {
            return Err(ApplyError::Verify {
                detail: format!("{} did not install intact", target.display()),
            });
        }
        diag::info(
            "apply",
            "install",
            &format!("wrote {} ({} bytes)", target.display(), file.bytes.len()),
        );
        written += 1;
    }
    Ok(InstallReport {
        files: written,
        partial: false,
    })
}

/// Result of an installation pass.
#[derive(Debug)]
pub struct InstallReport {
    /// Files written.
    pub files: usize,
    /// Whether the pass stopped early.
    pub partial: bool,
}

/// Restore every file from a backup.
pub fn restore(backup_dir: &Path) -> Result<(), ApplyError> {
    let mut backup = Backup::open(backup_dir).map_err(ApplyError::Backup)?;
    backup.restore().map_err(ApplyError::Backup)
}

/// A build or installation that could not be completed.
#[derive(Debug)]
pub enum ApplyError {
    /// A package or manifest failed.
    Package(PackageError),
    /// The wrapped archive codec failed.
    Codec(CodecError),
    /// The VString pool failed.
    Pool(PoolError),
    /// The language tables failed.
    Table(TableError),
    /// The Unity asset failed.
    Unity(UnityError),
    /// The static UI stage failed.
    StaticUi(StaticUiError),
    /// The backup or restore failed.
    Backup(BackupError),
    /// A file could not be read or written.
    Io { path: PathBuf, source: io::Error },
    /// The active raw package or pack is missing.
    MissingArchive { package: String, pack: String },
    /// The package layout is not supported for writing.
    UnsupportedLayout { detail: String },
    /// A catalog row no longer matches the current source.
    StaleSource { key: String },
    /// A catalog key does not exist in the current game data.
    UnknownKey { key: String },
    /// Shared-row translations are not written by this build.
    UnsupportedShared,
    /// The catalog has no rows to translate.
    NothingToTranslate,
    /// The translated rows produce no patch file to install.
    NothingToApply,
    /// Static UI translations need the UnityCN key.
    StaticKeyRequired,
    /// The manifest hash file does not match.
    ManifestHash { path: PathBuf },
    /// The startup CSV could not be rewritten.
    Startup { detail: String },
    /// A built file did not verify.
    Verify { detail: String },
}

impl fmt::Display for ApplyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Package(error) => write!(formatter, "{error}"),
            Self::Codec(error) => write!(formatter, "{error}"),
            Self::Pool(error) => write!(formatter, "{error}"),
            Self::Table(error) => write!(formatter, "{error}"),
            Self::Unity(error) => write!(formatter, "{error}"),
            Self::StaticUi(error) => write!(formatter, "{error}"),
            Self::Backup(error) => write!(formatter, "{error}"),
            Self::Io { path, source } => write!(formatter, "could not use {}: {source}", path.display()),
            Self::MissingArchive { package, pack } => write!(
                formatter,
                "could not find {pack} in the {package} package; the game build is unsupported"
            ),
            Self::UnsupportedLayout { detail } => write!(formatter, "unsupported layout: {detail}"),
            Self::StaleSource { key } => write!(
                formatter,
                "catalog key {key:?} no longer matches the current source text or hash"
            ),
            Self::UnknownKey { key } => {
                write!(formatter, "catalog key {key:?} is not present in the game data")
            }
            Self::UnsupportedShared => formatter.write_str(
                "shared-row translations are not supported by this build; leave them blank",
            ),
            Self::NothingToTranslate => formatter.write_str(
                "the catalog has no translated rows; add a translation or choose another CSV",
            ),
            Self::NothingToApply => formatter.write_str(
                "the catalog's translated rows produce no changes this build can apply; nothing \
                 was installed",
            ),
            Self::StaticKeyRequired => formatter.write_str(
                "static UI translations need the UnityCN key; set PROMILIAEN_UNITY_KEY or restore the game key files",
            ),
            Self::ManifestHash { path } => write!(
                formatter,
                "{} does not match the package manifest hash",
                path.display()
            ),
            Self::Startup { detail } => write!(formatter, "invalid startup CSV: {detail}"),
            Self::Verify { detail } => write!(formatter, "patch verification failed: {detail}"),
        }
    }
}

impl error::Error for ApplyError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Package(error) => Some(error),
            Self::Codec(error) => Some(error),
            Self::Pool(error) => Some(error),
            Self::Table(error) => Some(error),
            Self::Unity(error) => Some(error),
            Self::StaticUi(error) => Some(error),
            Self::Backup(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<BundleError> for ApplyError {
    fn from(error: BundleError) -> Self {
        Self::UnsupportedLayout {
            detail: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn a_build_without_translations_is_refused_before_reading_the_game() {
        let temp = TempDir::new().expect("temp directory");
        let root = temp.path().join("missing game");
        let rows = [Row::new(
            RowKind::Table,
            "guide",
            "1001",
            "",
            "guide:1001",
            "設定",
        )];

        let error = build(&root, &rows, None, &temp.path().join("build"))
            .expect_err("nothing to translate");

        assert!(matches!(error, ApplyError::NothingToTranslate), "{error}");
        assert!(!root.exists());
        assert!(!temp.path().join("build").exists());
    }

    #[test]
    fn an_empty_build_is_refused_before_a_backup_is_created() {
        let temp = TempDir::new().expect("temp directory");
        let game = temp.path().join("game");
        fs::create_dir_all(&game).expect("create game folder");
        let build = Build {
            files: Vec::new(),
            stats: ApplyStats::default(),
        };
        let backup = temp.path().join("backup");

        let error = install(&game, &build, &backup, None).expect_err("no files to install");

        assert!(matches!(error, ApplyError::NothingToApply), "{error}");
        assert!(!backup.exists(), "an empty backup is not created");
    }
}
