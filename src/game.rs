//! Extract a whole catalog from an installed game.
//!
//! Discovery mirrors the reference extractor: collect the wrapped archives of
//! the `raw_base_package` (VString pool) and `raw_streaming_package` (language
//! tables) layers, group them by their 4120-byte header, recover the codec for
//! each group, and keep the first pool and table that share a layer and
//! revision. Only bundles that exist on disk are read, so a cache that holds
//! just the active build works.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::catalog::Row;
use crate::codec::{self, Codec, CodecError, WRAPPED_HEADER_SIZE};
use crate::concurrency;
use crate::config::{GAME_DATA_DIR, ProcessEnvironment};
use crate::diag;
use crate::extract::{self, ExtractError, ExtractionStats};
use crate::package::{BundleEntry, Package, PackageError, PackageLayer};
use crate::pool::{Pool, PoolError};
use crate::static_ui::{self, StaticUiError};
use crate::tables::{LanguageTables, TableError};
use crate::unity::{self, UnityError};
use crate::unitycn::{self, KeyError};

const POOL_PACKAGE: &str = "raw_base_package";
const TABLE_PACKAGE: &str = "raw_streaming_package";
const POOL_IDENTITY: &str = "Assets/ResourcesAssets/Config/VString/vstring.bytes";

/// Rows and counts produced by an installation extraction.
pub struct Extraction {
    /// Combined catalog rows.
    pub rows: Vec<Row>,
    /// Extraction counts.
    pub stats: ExtractionStats,
}

/// Extract the combined catalog from an installation.
pub fn extract_installation(game_root: &Path) -> Result<Extraction, GameError> {
    let data_dir = game_root.join(GAME_DATA_DIR);
    let key = match unitycn::resolve_key(game_root, &ProcessEnvironment) {
        Ok(key) => {
            diag::info("extract", "key", "the static UI key is available");
            Some(key)
        }
        Err(KeyError::MissingFile { .. }) => {
            diag::info("extract", "key", "the static UI key is unavailable");
            None
        }
        Err(error) => return Err(GameError::Key(error)),
    };
    diag::info("extract", "startup", "reading resources.assets");
    let startup_csv = read_startup_csv(&data_dir)?;
    let pair = locate_archives(&data_dir)?;
    let pool_reader = Pool::parse(&pair.pool.payload).map_err(GameError::Pool)?;
    let table_reader = LanguageTables::parse(&pair.table.payload).map_err(GameError::Table)?;
    let (mut rows, mut stats) = extract::extract_rows(&table_reader, &pool_reader, &startup_csv)
        .map_err(GameError::Extract)?;
    if let Some(key) = &key {
        diag::info(
            "extract",
            "static_ui",
            "reading the Japanese static UI table",
        );
        let ui = static_ui::read_installed(&data_dir, key).map_err(GameError::StaticUi)?;
        let static_rows = ui.catalog_rows();
        stats.static_ui = static_rows.len();
        rows.extend(static_rows);
    }
    diag::info("extract", "done", &format!("{stats}"));
    Ok(Extraction { rows, stats })
}

/// A wrapped raw-package archive selected by content.
pub(crate) struct LocatedArchive {
    /// Package that declares the archive.
    pub package: Package,
    /// Bundle range inside the package.
    pub bundle: BundleEntry,
    /// Layer that supplied the manifest.
    pub layer: PackageLayer,
    /// Revision of the selected manifest.
    pub revision: u64,
    /// Codec recovered for the archive's header group.
    pub codec: Codec,
    /// Wrapped archive bytes.
    pub bytes: Vec<u8>,
    /// Decoded archive payload.
    pub payload: Vec<u8>,
}

/// The VString pool and Japanese table archives used by one operation.
pub(crate) struct LocatedPair {
    /// VString pool archive.
    pub pool: LocatedArchive,
    /// Japanese language-table archive.
    pub table: LocatedArchive,
}

/// Find the VString pool and Japanese table archives in an installation.
///
/// Raw pack names change with every game build, so the pair is discovered by
/// content: decode each wrapped archive in a header group, keep the pool whose
/// index 1 is the VString identity and tables whose index has a Japanese
/// language, then pair them by layer and revision. Extraction and apply share
/// this selection so both read the same archives.
pub(crate) fn locate_archives(data_dir: &Path) -> Result<LocatedPair, GameError> {
    diag::info("extract", "scan", "collecting wrapped archives");
    let candidates = collect_candidates(data_dir)?;
    if candidates.is_empty() {
        return Err(GameError::NoWrappedArchives {
            data_dir: data_dir.to_path_buf(),
        });
    }
    diag::info(
        "extract",
        "scan",
        &format!("{} candidate archives", candidates.len()),
    );

    let workers = concurrency::resolve(
        &ProcessEnvironment,
        codec::RECOVERY_CHUNKS,
        codec::RECOVERY_CHUNK_MIB,
        2,
    );
    diag::info(
        "extract",
        "workers",
        &format!("{} workers: {}", workers.workers, workers.reason),
    );

    let mut last_codec_error = None;
    for (group_index, group) in group_candidates(candidates).into_iter().enumerate() {
        diag::info(
            "extract",
            "group",
            &format!(
                "group {} of candidates carries {} archives",
                group_index + 1,
                group.candidates.len()
            ),
        );
        let mut archives = Vec::with_capacity(group.candidates.len());
        let candidate_count = group.candidates.len();
        let load_started = std::time::Instant::now();
        for (index, candidate) in group.candidates.into_iter().enumerate() {
            if index > 0 && index % 200 == 0 {
                diag::info(
                    "extract",
                    "load",
                    &format!(
                        "group {} archives {index}/{} read",
                        group_index + 1,
                        candidate_count
                    ),
                );
            }
            let bytes = candidate.load()?;
            archives.push((candidate, bytes));
        }
        diag::info(
            "extract",
            "load",
            &format!(
                "{} archives read in {:.3}s",
                archives.len(),
                load_started.elapsed().as_secs_f64()
            ),
        );
        let references = archives
            .iter()
            .map(|(_, bytes)| bytes.as_slice())
            .collect::<Vec<&[u8]>>();
        let codec_started = std::time::Instant::now();
        let codec = match Codec::recover_with(&references, workers.workers) {
            Ok(codec) => {
                diag::info(
                    "extract",
                    "codec",
                    &format!(
                        "codec recovered in {:.3}s",
                        codec_started.elapsed().as_secs_f64()
                    ),
                );
                codec
            }
            Err(error) => {
                diag::warn("extract", "codec", &error.to_string());
                last_codec_error = Some(error);
                continue;
            }
        };

        let mut pools = Vec::new();
        let mut tables = Vec::new();
        for (candidate, bytes) in archives {
            let Ok(payload) = codec.decode(&bytes) else {
                continue;
            };
            match candidate.kind {
                CandidateKind::Pool => {
                    if let Ok(pool) = Pool::parse(&payload) {
                        if pool.text(1).is_ok_and(|identity| identity == POOL_IDENTITY) {
                            pools.push(LocatedArchive {
                                package: candidate.package,
                                bundle: candidate.bundle,
                                layer: candidate.layer,
                                revision: candidate.revision,
                                codec: codec.clone(),
                                bytes,
                                payload,
                            });
                        }
                    }
                }
                CandidateKind::Tables => {
                    if let Ok(tables_reader) = LanguageTables::parse(&payload) {
                        if tables_reader.japanese().is_ok() {
                            tables.push(LocatedArchive {
                                package: candidate.package,
                                bundle: candidate.bundle,
                                layer: candidate.layer,
                                revision: candidate.revision,
                                codec: codec.clone(),
                                bytes,
                                payload,
                            });
                        }
                    }
                }
            }
        }
        diag::info(
            "extract",
            "decode",
            &format!(
                "{} verified pools, {} verified table archives",
                pools.len(),
                tables.len()
            ),
        );

        for pool in pools {
            let Some(index) = tables
                .iter()
                .position(|table| table.layer == pool.layer && table.revision == pool.revision)
            else {
                continue;
            };
            diag::info(
                "extract",
                "pair",
                &format!(
                    "{} revision {} (table archive found)",
                    pool.layer, pool.revision
                ),
            );
            return Ok(LocatedPair {
                pool,
                table: tables.swap_remove(index),
            });
        }
    }

    match last_codec_error {
        Some(error) => Err(GameError::Codec(error)),
        None => Err(GameError::NoPoolAndTable),
    }
}

fn read_startup_csv(data_dir: &Path) -> Result<Vec<u8>, GameError> {
    let path = data_dir.join("resources.assets");
    let bytes = fs::read(&path).map_err(|source| GameError::Io {
        path: path.clone(),
        source,
    })?;
    let csv = unity::startup_csv(&bytes).map_err(GameError::Unity)?;
    Ok(csv.to_vec())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CandidateKind {
    Pool,
    Tables,
}

struct Candidate {
    kind: CandidateKind,
    layer: PackageLayer,
    revision: u64,
    package: Package,
    bundle: BundleEntry,
    header_hash: [u8; 32],
}

impl Candidate {
    fn load(&self) -> Result<Vec<u8>, GameError> {
        let manifest = self.package.manifest().map_err(GameError::Package)?;
        self.package
            .read_bundle(&manifest, &self.bundle)
            .map_err(GameError::Package)
    }
}

fn collect_candidates(data_dir: &Path) -> Result<Vec<Candidate>, GameError> {
    let mut candidates = Vec::new();
    for (kind, package_name) in [
        (CandidateKind::Pool, POOL_PACKAGE),
        (CandidateKind::Tables, TABLE_PACKAGE),
    ] {
        let layers = Package::layers(data_dir, package_name).map_err(GameError::Package)?;
        for package in layers {
            let manifest = package.manifest().map_err(GameError::Package)?;
            let packs = package.existing_packs();
            diag::info(
                "extract",
                "package",
                &format!(
                    "{package_name} {} revision {} ({} bundles, {} pack files present)",
                    package.layer(),
                    package.revision(),
                    manifest.bundles().len(),
                    packs
                        .as_ref()
                        .map(|packs| packs.values().map(Vec::len).sum::<usize>())
                        .unwrap_or(0)
                ),
            );
            for (index, bundle) in manifest.bundles().iter().enumerate() {
                if index > 0 && index % 10_000 == 0 {
                    diag::info(
                        "extract",
                        "scan",
                        &format!(
                            "{package_name} revision {}: {index}/{} bundles inspected",
                            package.revision(),
                            manifest.bundles().len()
                        ),
                    );
                }
                let path = match &packs {
                    Some(packs) => match package.bundle_path_from(&manifest, bundle, packs) {
                        Ok(Some(path)) => path,
                        Ok(None) => continue,
                        Err(error) => return Err(GameError::Package(error)),
                    },
                    None => match package.bundle_path(&manifest, bundle) {
                        Ok(path) => path,
                        Err(PackageError::PackNotFound { .. }) => continue,
                        Err(error) => return Err(GameError::Package(error)),
                    },
                };
                let Some(header) = read_header(&path)? else {
                    continue;
                };
                if !is_wrapped_header(&header) {
                    continue;
                }
                candidates.push(Candidate {
                    kind,
                    layer: package.layer(),
                    revision: package.revision(),
                    bundle: *bundle,
                    package: package.clone(),
                    header_hash: Sha256::digest(header).into(),
                });
            }
            diag::info(
                "extract",
                "package",
                &format!(
                    "{package_name} {} revision {} done; {} candidates so far",
                    package.layer(),
                    package.revision(),
                    candidates.len()
                ),
            );
        }
    }
    Ok(candidates)
}

fn read_header(path: &Path) -> Result<Option<[u8; WRAPPED_HEADER_SIZE]>, GameError> {
    use std::io::Read;

    let mut file = fs::File::open(path).map_err(|source| GameError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut header = [0_u8; WRAPPED_HEADER_SIZE];
    match file.read_exact(&mut header) {
        Ok(()) => Ok(Some(header)),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(source) => Err(GameError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn is_wrapped_header(header: &[u8; WRAPPED_HEADER_SIZE]) -> bool {
    u32::from_le_bytes([header[0], header[1], header[2], header[3]]) == 1
        && u32::from_le_bytes([header[4], header[5], header[6], header[7]])
            == (WRAPPED_HEADER_SIZE - 8) as u32
}

struct Group {
    candidates: Vec<Candidate>,
}

fn group_candidates(candidates: Vec<Candidate>) -> Vec<Group> {
    let mut groups: Vec<([u8; 32], Group)> = Vec::new();
    for candidate in candidates {
        if let Some((_, group)) = groups
            .iter_mut()
            .find(|(hash, _)| *hash == candidate.header_hash)
        {
            group.candidates.push(candidate);
        } else {
            groups.push((
                candidate.header_hash,
                Group {
                    candidates: vec![candidate],
                },
            ));
        }
    }
    groups.into_iter().map(|(_, group)| group).collect()
}

/// An installation that cannot be turned into a combined catalog.
#[derive(Debug)]
pub enum GameError {
    /// A package manifest or pack could not be read.
    Package(PackageError),
    /// The wrapped archive codec could not be recovered.
    Codec(CodecError),
    /// The VString pool could not be parsed.
    Pool(PoolError),
    /// The language tables could not be parsed.
    Table(TableError),
    /// The startup TextAsset could not be read.
    Unity(UnityError),
    /// A row could not be extracted.
    Extract(ExtractError),
    /// The UnityCN key could not be resolved.
    Key(KeyError),
    /// The static UI table could not be read.
    StaticUi(StaticUiError),
    /// A game file could not be read.
    Io { path: PathBuf, source: io::Error },
    /// No wrapped archive exists in the raw packages.
    NoWrappedArchives { data_dir: PathBuf },
    /// No pool/table pair was found in the wrapped archives.
    NoPoolAndTable,
}

impl std::fmt::Display for GameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Package(error) => write!(formatter, "{error}"),
            Self::Codec(error) => write!(formatter, "{error}"),
            Self::Pool(error) => write!(formatter, "{error}"),
            Self::Table(error) => write!(formatter, "{error}"),
            Self::Unity(error) => write!(formatter, "{error}"),
            Self::Extract(error) => write!(formatter, "{error}"),
            Self::Key(error) => write!(formatter, "{error}"),
            Self::StaticUi(error) => write!(formatter, "{error}"),
            Self::Io { path, source } => {
                write!(formatter, "could not read {}: {source}", path.display())
            }
            Self::NoWrappedArchives { data_dir } => write!(
                formatter,
                "no wrapped archives were found in the raw packages under {}",
                data_dir.display()
            ),
            Self::NoPoolAndTable => formatter.write_str(
                "no verified VString pool and Japanese table pair was found in the \
                 installed raw packages; the game build may be unsupported",
            ),
        }
    }
}

impl std::error::Error for GameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Package(error) => Some(error),
            Self::Codec(error) => Some(error),
            Self::Pool(error) => Some(error),
            Self::Table(error) => Some(error),
            Self::Unity(error) => Some(error),
            Self::Extract(error) => Some(error),
            Self::Key(error) => Some(error),
            Self::StaticUi(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
