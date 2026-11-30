//! Locate YooAsset packages and read bounded archive slices.
//!
//! Every package keeps a manifest that lists its packs (`.r` files) and the
//! bundles inside those packs as byte ranges. Reading a bundle through the
//! manifest keeps the patcher from scanning a pack blindly and lets it reject
//! a changed installation before any text is touched.
//!
//! Two package variants share the same 2.3.1 manifest layout:
//!
//! - `raw_*_package` manifests wrap each pack as one bundle at offset zero;
//!   the extractor decodes those wrapped archives in [`crate::package`]'s
//!   consumers.
//! - `default_package` manifests place several UnityFS bundles in each pack.
//!
//! A manifest in the update cache (`.res/<package>/ManifestFiles`) takes
//! precedence over the build that shipped in
//! `StreamingAssets/.res/<package>`.

use std::collections::HashMap;
use std::error;
use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crc32fast::hash as crc32;

/// Manifest format version this reader understands.
pub const MANIFEST_VERSION: &str = "2.3.1";
/// Byte width of one bundle record.
pub const BUNDLE_RECORD_SIZE: usize = 56;
/// Byte width of one pack record.
pub const PACK_RECORD_SIZE: usize = 48;
const MANIFEST_MAGIC: &[u8; 4] = b"OOY\0";
const ASSET_RECORD_SIZE: usize = 24;
const BASE38_DIGITS: &[u8; 38] = b" 0123456789abcdefghijklmnopqrstuvwxyz.";

/// One pack (a `.r` file) declared by a manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackEntry {
    index: usize,
    name: String,
    size: u64,
    crc32: u32,
}

impl PackEntry {
    /// Position of the pack in the manifest's pack table.
    pub fn index(&self) -> usize {
        self.index
    }

    /// File name inside the package's pack folder.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Expected file size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Expected CRC-32 of the whole pack.
    pub fn crc32(&self) -> u32 {
        self.crc32
    }
}

/// One bundle inside a pack, addressed by byte range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundleEntry {
    index: usize,
    size: u64,
    crc32: u32,
    pack_index: u32,
    offset: u64,
}

impl BundleEntry {
    /// Position of the bundle in the manifest's bundle table.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Bundle size in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Expected CRC-32 of the bundle's bytes.
    pub fn crc32(&self) -> u32 {
        self.crc32
    }

    /// Index of the pack that contains this bundle.
    pub fn pack_index(&self) -> u32 {
        self.pack_index
    }

    /// Byte offset of the bundle inside its pack.
    pub fn offset(&self) -> u64 {
        self.offset
    }
}

/// A parsed package manifest.
#[derive(Debug)]
pub struct Manifest {
    pipeline: String,
    package: String,
    revision: String,
    build_time: String,
    asset_count: usize,
    bundles: Vec<BundleEntry>,
    packs: Vec<PackEntry>,
    bundles_offset: usize,
    packs_offset: usize,
    raw_length: usize,
}

impl Manifest {
    /// Parse a manifest and validate every declared byte range.
    pub fn parse(bytes: &[u8]) -> Result<Self, PackageError> {
        let mut cursor = Cursor::new(bytes);
        if cursor.take(MANIFEST_MAGIC.len())? != MANIFEST_MAGIC {
            return Err(PackageError::UnsupportedLayout {
                detail: "the OOY manifest signature is missing".to_owned(),
            });
        }
        let version = cursor.string()?.to_owned();
        if version != MANIFEST_VERSION {
            return Err(PackageError::UnsupportedVersion { found: version });
        }
        // Eleven bytes of build flags follow the version string in both
        // supported pipelines; the manifest does not expose them.
        cursor.skip(11)?;
        let pipeline = cursor.string()?.to_owned();
        let package = cursor.string()?.to_owned();
        let revision = cursor.string()?.to_owned();
        let build_time = cursor.string()?.to_owned();

        // Asset ids, asset paths, and two auxiliary tables are not needed to
        // read bundles, but skipping them proves the record sizes are sane.
        let asset_count = cursor.table(ASSET_RECORD_SIZE)?;
        cursor.table(4)?;
        let bundles_position = cursor.at;
        let bundles = read_bundle_table(&mut cursor)?;
        let bundles_offset = bundles_position + 4;
        cursor.table(4)?;
        cursor.table(16)?;
        let packs_position = cursor.at;
        let packs = read_pack_table(&mut cursor)?;
        let packs_offset = packs_position + 4;
        if cursor.remaining() != 0 {
            return Err(PackageError::UnsupportedLayout {
                detail: format!(
                    "{} unexpected trailing bytes after the pack table",
                    cursor.remaining()
                ),
            });
        }

        // Bundles refer to packs by index, so validate them after both tables
        // are decoded.
        let bundles = bundles
            .into_iter()
            .map(|(index, size, crc32, pack_index, offset)| {
                let pack =
                    packs
                        .get(pack_index as usize)
                        .ok_or_else(|| PackageError::InvalidBundle {
                            index,
                            detail: format!(
                                "refers to pack {pack_index}, but the manifest lists {} packs",
                                packs.len()
                            ),
                        })?;
                let end = offset
                    .checked_add(size)
                    .ok_or_else(|| PackageError::InvalidBundle {
                        index,
                        detail: "size and offset overflow".to_owned(),
                    })?;
                if end > pack.size {
                    return Err(PackageError::InvalidBundle {
                        index,
                        detail: format!(
                            "range {offset}..{end} exceeds pack {} ({} bytes)",
                            pack.name, pack.size
                        ),
                    });
                }
                Ok(BundleEntry {
                    index,
                    size,
                    crc32,
                    pack_index,
                    offset,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(Self {
            pipeline,
            package,
            revision,
            build_time,
            asset_count,
            bundles,
            packs,
            bundles_offset,
            packs_offset,
            raw_length: bytes.len(),
        })
    }

    /// Build pipeline that produced the package.
    pub fn pipeline(&self) -> &str {
        &self.pipeline
    }

    /// Package name stored in the manifest.
    pub fn package(&self) -> &str {
        &self.package
    }

    /// Build revision stored in the manifest.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Build timestamp stored in the manifest.
    pub fn build_time(&self) -> &str {
        &self.build_time
    }

    /// Number of assets in the manifest's asset table.
    pub fn asset_count(&self) -> usize {
        self.asset_count
    }

    /// Every bundle in manifest order.
    pub fn bundles(&self) -> &[BundleEntry] {
        &self.bundles
    }

    /// Every pack in manifest order.
    pub fn packs(&self) -> &[PackEntry] {
        &self.packs
    }

    /// Look up a pack by its table index.
    pub fn pack(&self, index: u32) -> Option<&PackEntry> {
        self.packs.get(index as usize)
    }

    /// Look up a pack by file name.
    pub fn find_pack(&self, name: &str) -> Option<&PackEntry> {
        self.packs.iter().find(|pack| pack.name == name)
    }

    /// Bundles stored in the pack at `pack_index`, in manifest order.
    pub fn bundles_in_pack(&self, pack_index: u32) -> impl Iterator<Item = &BundleEntry> {
        self.bundles
            .iter()
            .filter(move |bundle| bundle.pack_index == pack_index)
    }

    /// Offset of the first bundle record in the raw manifest.
    pub fn bundles_offset(&self) -> usize {
        self.bundles_offset
    }

    /// Offset of the first pack record in the raw manifest.
    pub fn packs_offset(&self) -> usize {
        self.packs_offset
    }

    /// Length of the raw manifest this layout was parsed from.
    pub fn raw_length(&self) -> usize {
        self.raw_length
    }

    /// Update a bundle entry in a raw manifest buffer.
    pub fn write_bundle(
        &self,
        bytes: &mut [u8],
        index: usize,
        size: u64,
        crc32: u32,
        offset: u64,
    ) -> Result<(), PackageError> {
        let at = self.record_offset(
            self.bundles_offset,
            index,
            self.bundles.len(),
            BUNDLE_RECORD_SIZE,
            bytes.len(),
        )?;
        write_u64_le(bytes, at, size);
        write_u32_le(bytes, at + 8, crc32);
        write_u64_le(bytes, at + 36, offset);
        Ok(())
    }

    /// Update a pack entry in a raw manifest buffer.
    pub fn write_pack(
        &self,
        bytes: &mut [u8],
        index: usize,
        size: u64,
        crc32: u32,
    ) -> Result<(), PackageError> {
        let at = self.record_offset(
            self.packs_offset,
            index,
            self.packs.len(),
            PACK_RECORD_SIZE,
            bytes.len(),
        )?;
        write_u64_le(bytes, at + 32, size);
        write_u32_le(bytes, at + 44, crc32);
        Ok(())
    }

    fn record_offset(
        &self,
        table_offset: usize,
        index: usize,
        count: usize,
        width: usize,
        length: usize,
    ) -> Result<usize, PackageError> {
        if index >= count || length != self.raw_length {
            return Err(PackageError::ManifestWrite {
                detail: "the manifest buffer does not match its parsed layout".to_owned(),
            });
        }
        let at =
            table_offset
                .checked_add(index.checked_mul(width).ok_or_else(|| {
                    PackageError::ManifestWrite {
                        detail: "record offset overflows".to_owned(),
                    }
                })?)
                .ok_or_else(|| PackageError::ManifestWrite {
                    detail: "record offset overflows".to_owned(),
                })?;
        if at + width > length {
            return Err(PackageError::ManifestWrite {
                detail: "the record is outside the manifest".to_owned(),
            });
        }
        Ok(at)
    }
}

fn write_u32_le(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64_le(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn read_bundle_table(
    cursor: &mut Cursor<'_>,
) -> Result<Vec<(usize, u64, u32, u32, u64)>, PackageError> {
    let count = cursor.count()?;
    let bytes = cursor.take_records(count, BUNDLE_RECORD_SIZE)?;
    let mut entries = Vec::with_capacity(count);
    for (index, entry) in bytes.chunks_exact(BUNDLE_RECORD_SIZE).enumerate() {
        entries.push((
            index,
            read_u64(&entry[0..8]),
            read_u32(&entry[8..12]),
            read_u32(&entry[32..36]),
            read_u64(&entry[36..44]),
        ));
    }
    Ok(entries)
}

fn read_pack_table(cursor: &mut Cursor<'_>) -> Result<Vec<PackEntry>, PackageError> {
    let count = cursor.count()?;
    let bytes = cursor.take_records(count, PACK_RECORD_SIZE)?;
    let mut packs = Vec::with_capacity(count);
    for (index, entry) in bytes.chunks_exact(PACK_RECORD_SIZE).enumerate() {
        let name = format!(
            "{}{}",
            base38(read_u64(&entry[0..8])),
            base38(read_u64(&entry[8..16]))
        );
        let stem = name.strip_suffix(".r").unwrap_or_default();
        let valid_name = !stem.is_empty()
            && stem
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        if !valid_name {
            return Err(PackageError::InvalidPackName { index, name });
        }
        packs.push(PackEntry {
            index,
            name,
            size: read_u64(&entry[32..40]),
            crc32: read_u32(&entry[44..48]),
        });
    }
    Ok(packs)
}

fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn read_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// Decode one half of a pack name. The game stores names as two base-38
/// numbers and concatenates their digits.
fn base38(mut value: u64) -> String {
    if value == 0 {
        return String::new();
    }
    let mut digits = Vec::new();
    while value > 0 {
        digits.push(BASE38_DIGITS[(value % 38) as usize]);
        value /= 38;
    }
    digits.reverse();
    String::from_utf8(digits).expect("base-38 digits are ASCII")
}

/// Which layer a package manifest came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageLayer {
    /// Downloaded update cache under `.res`.
    Update,
    /// Build shipped in `StreamingAssets/.res`.
    Base,
}

impl fmt::Display for PackageLayer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Update => "update cache",
            Self::Base => "installed build",
        })
    }
}

/// A package manifest and the folders that hold its packs.
#[derive(Clone, Debug)]
pub struct Package {
    package: String,
    layer: PackageLayer,
    revision: u64,
    manifest_path: PathBuf,
    pack_dirs: Vec<PathBuf>,
}

impl Package {
    /// Find every manifest-bearing layer for `package`, update cache first.
    pub fn layers(data_dir: &Path, package: &str) -> Result<Vec<Self>, PackageError> {
        let valid_name = !package.is_empty()
            && package
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if !valid_name {
            return Err(PackageError::InvalidPackageName {
                package: package.to_owned(),
            });
        }

        let update_dir = data_dir.join(".res").join(package);
        let base_dir = data_dir.join("StreamingAssets").join(".res").join(package);
        let update_manifests = update_dir.join("ManifestFiles");

        let mut layers = Vec::new();
        if let Some((revision, manifest_path)) = newest_manifest(&update_manifests, package)? {
            layers.push(Self {
                package: package.to_owned(),
                layer: PackageLayer::Update,
                revision,
                manifest_path,
                pack_dirs: vec![update_dir.join("BundleFiles"), base_dir.clone()],
            });
        }
        if let Some((revision, manifest_path)) = newest_manifest(&base_dir, package)? {
            layers.push(Self {
                package: package.to_owned(),
                layer: PackageLayer::Base,
                revision,
                manifest_path,
                pack_dirs: vec![base_dir.clone()],
            });
        }

        if layers.is_empty() {
            return Err(PackageError::MissingManifest {
                package: package.to_owned(),
                searched: vec![update_manifests, base_dir],
            });
        }
        Ok(layers)
    }

    /// Find the newest manifest for `package` under `data_dir`
    /// (`AzurPromiliaJP_Data`), preferring the update cache on a tie.
    pub fn open(data_dir: &Path, package: &str) -> Result<Self, PackageError> {
        Self::layers(data_dir, package)?
            .into_iter()
            .max_by(|left, right| {
                left.revision
                    .cmp(&right.revision)
                    .then(layer_rank(left.layer).cmp(&layer_rank(right.layer)))
            })
            .ok_or_else(|| PackageError::MissingManifest {
                package: package.to_owned(),
                searched: vec![
                    data_dir.join(".res").join(package).join("ManifestFiles"),
                    data_dir.join("StreamingAssets").join(".res").join(package),
                ],
            })
    }

    /// Package name.
    pub fn name(&self) -> &str {
        &self.package
    }

    /// Layer that supplied the selected manifest.
    pub fn layer(&self) -> PackageLayer {
        self.layer
    }

    /// Numeric revision from the selected manifest's file name.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Path of the selected manifest.
    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    /// Folders searched for pack files, in order.
    pub fn pack_dirs(&self) -> &[PathBuf] {
        &self.pack_dirs
    }

    /// Read and parse the selected manifest.
    pub fn manifest(&self) -> Result<Manifest, PackageError> {
        let bytes = read_file(&self.manifest_path)?;
        Manifest::parse(&bytes)
    }

    /// Resolve the pack file that holds `bundle` without reading its bytes.
    pub fn bundle_path(
        &self,
        manifest: &Manifest,
        bundle: &BundleEntry,
    ) -> Result<PathBuf, PackageError> {
        let pack = manifest
            .pack(bundle.pack_index)
            .ok_or_else(|| PackageError::InvalidBundle {
                index: bundle.index,
                detail: format!(
                    "refers to pack {}, which is not in the manifest",
                    bundle.pack_index
                ),
            })?;
        let end =
            bundle
                .offset
                .checked_add(bundle.size)
                .ok_or_else(|| PackageError::InvalidBundle {
                    index: bundle.index,
                    detail: "size and offset overflow".to_owned(),
                })?;
        if end > pack.size {
            return Err(PackageError::InvalidBundle {
                index: bundle.index,
                detail: format!(
                    "range {}..{end} exceeds pack {} ({} bytes)",
                    bundle.offset, pack.name, pack.size
                ),
            });
        }
        self.pack_path(pack)
    }

    /// List the pack files in this package's pack folders once.
    ///
    /// A manifest can list tens of thousands of bundles but only a few packs
    /// may exist in a cached install. This replaces one metadata lookup per
    /// bundle with one directory scan per pack folder. Returns `None` when a
    /// pack folder cannot be read, so the caller can fall back to the exact
    /// per-bundle lookup.
    pub fn existing_packs(&self) -> Option<HashMap<String, Vec<PathBuf>>> {
        let mut packs: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for dir in &self.pack_dirs {
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                packs.entry(name.to_owned()).or_default().push(entry.path());
            }
        }
        Some(packs)
    }

    /// Resolve `bundle`'s pack from a listing made by [`Package::existing_packs`].
    ///
    /// The same pack/range and declared-size checks as [`Package::bundle_path`]
    /// apply, but packs that are absent are reported as `None` (skip the
    /// bundle) without a filesystem lookup per bundle.
    pub fn bundle_path_from(
        &self,
        manifest: &Manifest,
        bundle: &BundleEntry,
        packs: &HashMap<String, Vec<PathBuf>>,
    ) -> Result<Option<PathBuf>, PackageError> {
        let pack = manifest
            .pack(bundle.pack_index)
            .ok_or_else(|| PackageError::InvalidBundle {
                index: bundle.index,
                detail: format!(
                    "refers to pack {}, which is not in the manifest",
                    bundle.pack_index
                ),
            })?;
        let end =
            bundle
                .offset
                .checked_add(bundle.size)
                .ok_or_else(|| PackageError::InvalidBundle {
                    index: bundle.index,
                    detail: "size and offset overflow".to_owned(),
                })?;
        if end > pack.size {
            return Err(PackageError::InvalidBundle {
                index: bundle.index,
                detail: format!(
                    "range {}..{end} exceeds pack {} ({} bytes)",
                    bundle.offset, pack.name, pack.size
                ),
            });
        }
        let mut mismatched = None;
        if let Some(paths) = packs.get(&pack.name) {
            for path in paths {
                let Ok(metadata) = std::fs::metadata(path) else {
                    continue;
                };
                if !metadata.is_file() {
                    continue;
                }
                if metadata.len() == pack.size {
                    return Ok(Some(path.clone()));
                }
                mismatched.get_or_insert((path.clone(), metadata.len()));
            }
        }
        if let Some((path, actual)) = mismatched {
            return Err(PackageError::PackSize {
                path,
                declared: pack.size,
                actual,
            });
        }
        Ok(None)
    }

    /// Read the bytes of `bundle` from the pack that contains it.
    ///
    /// The pack's size and the slice's CRC-32 must match the manifest, so a
    /// changed or truncated installation fails here instead of producing
    /// damaged output.
    pub fn read_bundle(
        &self,
        manifest: &Manifest,
        bundle: &BundleEntry,
    ) -> Result<Vec<u8>, PackageError> {
        let pack = manifest
            .pack(bundle.pack_index)
            .ok_or_else(|| PackageError::InvalidBundle {
                index: bundle.index,
                detail: format!(
                    "refers to pack {}, which is not in the manifest",
                    bundle.pack_index
                ),
            })?;
        let end =
            bundle
                .offset
                .checked_add(bundle.size)
                .ok_or_else(|| PackageError::InvalidBundle {
                    index: bundle.index,
                    detail: "size and offset overflow".to_owned(),
                })?;
        if end > pack.size {
            return Err(PackageError::InvalidBundle {
                index: bundle.index,
                detail: format!(
                    "range {}..{end} exceeds pack {} ({} bytes)",
                    bundle.offset, pack.name, pack.size
                ),
            });
        }

        let path = self.pack_path(pack)?;
        let mut file = File::open(&path).map_err(|source| PackageError::Io {
            path: path.clone(),
            source,
        })?;
        let actual = file
            .metadata()
            .map_err(|source| PackageError::Io {
                path: path.clone(),
                source,
            })?
            .len();
        if actual != pack.size {
            return Err(PackageError::PackSize {
                path,
                declared: pack.size,
                actual,
            });
        }
        let size = usize::try_from(bundle.size).map_err(|_| PackageError::InvalidBundle {
            index: bundle.index,
            detail: "bundle is too large for this platform".to_owned(),
        })?;
        file.seek(SeekFrom::Start(bundle.offset))
            .map_err(|source| PackageError::Io {
                path: path.clone(),
                source,
            })?;
        let mut bytes = vec![0; size];
        file.read_exact(&mut bytes).map_err(|source| {
            if source.kind() == io::ErrorKind::UnexpectedEof {
                PackageError::TruncatedPack {
                    path: path.clone(),
                    offset: bundle.offset,
                    needed: bundle.size,
                }
            } else {
                PackageError::Io {
                    path: path.clone(),
                    source,
                }
            }
        })?;
        let actual = crc32(&bytes);
        if actual != bundle.crc32 {
            return Err(PackageError::Checksum {
                path,
                offset: bundle.offset,
                expected: bundle.crc32,
                actual,
            });
        }
        Ok(bytes)
    }

    fn pack_path(&self, pack: &PackEntry) -> Result<PathBuf, PackageError> {
        let mut mismatched = None;
        for dir in &self.pack_dirs {
            let path = dir.join(&pack.name);
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            if metadata.len() == pack.size {
                return Ok(path);
            }
            mismatched.get_or_insert((path, metadata.len()));
        }
        if let Some((path, actual)) = mismatched {
            return Err(PackageError::PackSize {
                path,
                declared: pack.size,
                actual,
            });
        }
        Err(PackageError::PackNotFound {
            name: pack.name.clone(),
            size: pack.size,
            searched: self.pack_dirs.clone(),
        })
    }
}

fn layer_rank(layer: PackageLayer) -> u8 {
    match layer {
        PackageLayer::Update => 1,
        PackageLayer::Base => 0,
    }
}

fn newest_manifest(dir: &Path, package: &str) -> Result<Option<(u64, PathBuf)>, PackageError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(PackageError::Io {
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut newest: Option<(u64, PathBuf)> = None;
    for entry in entries {
        let entry = entry.map_err(|source| PackageError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        if !entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false)
        {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(revision) = manifest_revision(name, package) else {
            continue;
        };
        let path = entry.path();
        if newest.as_ref().is_none_or(|(best, _)| revision > *best) {
            newest = Some((revision, path));
        }
    }
    Ok(newest)
}

/// Extract the numeric revision from `0release_<package>_<revision>.bytes`.
fn manifest_revision(file_name: &str, package: &str) -> Option<u64> {
    let stem = file_name
        .strip_prefix("0release_")?
        .strip_suffix(".bytes")?;
    let (stem_package, revision) = stem.rsplit_once('_')?;
    if stem_package != package
        || revision.is_empty()
        || !revision.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    revision.parse().ok()
}

fn read_file(path: &Path) -> Result<Vec<u8>, PackageError> {
    std::fs::read(path).map_err(|source| PackageError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// A manifest, pack, or slice that could not be read safely.
#[derive(Debug)]
pub enum PackageError {
    /// The manifest structure is not the supported layout.
    UnsupportedLayout { detail: String },
    /// The manifest uses a version this reader does not know.
    UnsupportedVersion { found: String },
    /// The manifest ended before a record or string was complete.
    TruncatedManifest {
        offset: usize,
        needed: usize,
        available: usize,
    },
    /// A package name is blank or contains path separators.
    InvalidPackageName { package: String },
    /// No manifest for the package exists under the installation.
    MissingManifest {
        package: String,
        searched: Vec<PathBuf>,
    },
    /// A pack table entry did not decode to a `<name>.r` file name.
    InvalidPackName { index: usize, name: String },
    /// A bundle entry refers outside its pack.
    InvalidBundle { index: usize, detail: String },
    /// A declared pack file is missing.
    PackNotFound {
        name: String,
        size: u64,
        searched: Vec<PathBuf>,
    },
    /// A pack file's size differs from the manifest's declaration.
    PackSize {
        path: PathBuf,
        declared: u64,
        actual: u64,
    },
    /// A pack ended before the whole bundle could be read.
    TruncatedPack {
        path: PathBuf,
        offset: u64,
        needed: u64,
    },
    /// The bundle's bytes do not match the manifest checksum.
    Checksum {
        path: PathBuf,
        offset: u64,
        expected: u32,
        actual: u32,
    },
    /// A file could not be opened or read.
    Io { path: PathBuf, source: io::Error },
    /// A raw manifest buffer could not be updated in place.
    ManifestWrite { detail: String },
}

impl fmt::Display for PackageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedLayout { detail } => {
                write!(formatter, "unsupported package manifest: {detail}")
            }
            Self::UnsupportedVersion { found } => write!(
                formatter,
                "unsupported package manifest version {found}; expected {MANIFEST_VERSION}"
            ),
            Self::TruncatedManifest {
                offset,
                needed,
                available,
            } => write!(
                formatter,
                "truncated package manifest: needed {needed} bytes at offset {offset}, \
                 but only {available} remain"
            ),
            Self::InvalidPackageName { package } => {
                write!(formatter, "invalid package name {package:?}")
            }
            Self::MissingManifest { package, searched } => write!(
                formatter,
                "no manifest for the {package} package was found; looked in {}",
                join_paths(searched)
            ),
            Self::InvalidPackName { index, name } => {
                write!(formatter, "pack {index} has invalid name {name:?}")
            }
            Self::InvalidBundle { index, detail } => {
                write!(formatter, "invalid bundle entry {index}: {detail}")
            }
            Self::PackNotFound {
                name,
                size,
                searched,
            } => write!(
                formatter,
                "could not find pack {name} ({size} bytes); looked in {}",
                join_paths(searched)
            ),
            Self::PackSize {
                path,
                declared,
                actual,
            } => write!(
                formatter,
                "{} is {actual} bytes, but the manifest declares {declared}; \
                 the installation changed",
                path.display()
            ),
            Self::TruncatedPack {
                path,
                offset,
                needed,
            } => write!(
                formatter,
                "{} ended before the bundle at offset {offset} ({needed} bytes) was read",
                path.display()
            ),
            Self::Checksum {
                path,
                offset,
                expected,
                actual,
            } => write!(
                formatter,
                "{}: bundle at offset {offset} has checksum {actual:08x}, \
                 expected {expected:08x}",
                path.display()
            ),
            Self::Io { path, source } => {
                write!(formatter, "could not read {}: {source}", path.display())
            }
            Self::ManifestWrite { detail } => {
                write!(formatter, "could not update the package manifest: {detail}")
            }
        }
    }
}

impl error::Error for PackageError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn join_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], PackageError> {
        let available = self.remaining();
        if count > available {
            return Err(PackageError::TruncatedManifest {
                offset: self.at,
                needed: count,
                available,
            });
        }
        let start = self.at;
        self.at += count;
        Ok(&self.bytes[start..self.at])
    }

    fn skip(&mut self, count: usize) -> Result<(), PackageError> {
        self.take(count).map(|_| ())
    }

    fn u16(&mut self) -> Result<u16, PackageError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, PackageError> {
        let bytes = self.take(4)?;
        Ok(read_u32(bytes))
    }

    fn count(&mut self) -> Result<usize, PackageError> {
        self.u32().map(|count| count as usize)
    }

    fn string(&mut self) -> Result<&'a str, PackageError> {
        let length = self.u16()? as usize;
        let bytes = self.take(length)?;
        std::str::from_utf8(bytes).map_err(|_| PackageError::UnsupportedLayout {
            detail: "a manifest string is not valid UTF-8".to_owned(),
        })
    }

    fn table(&mut self, width: usize) -> Result<usize, PackageError> {
        let count = self.count()?;
        let bytes = count
            .checked_mul(width)
            .ok_or_else(|| PackageError::TruncatedManifest {
                offset: self.at,
                needed: usize::MAX,
                available: self.remaining(),
            })?;
        self.skip(bytes)?;
        Ok(count)
    }

    fn take_records(&mut self, count: usize, width: usize) -> Result<&'a [u8], PackageError> {
        let need = count
            .checked_mul(width)
            .ok_or_else(|| PackageError::TruncatedManifest {
                offset: self.at,
                needed: usize::MAX,
                available: self.remaining(),
            })?;
        self.take(need)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn push_u16(out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_u32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_str(out: &mut Vec<u8>, value: &str) {
        push_u16(out, value.len() as u16);
        out.extend_from_slice(value.as_bytes());
    }

    fn base38_value(text: &str) -> u64 {
        text.bytes().fold(0, |value, byte| {
            let digit = BASE38_DIGITS
                .iter()
                .position(|candidate| *candidate == byte)
                .expect("base-38 digit") as u64;
            value * 38 + digit
        })
    }

    fn split_base38(name: &str) -> (u64, u64) {
        let middle = name.len() / 2;
        (base38_value(&name[..middle]), base38_value(&name[middle..]))
    }

    struct SyntheticBundle {
        size: u64,
        crc32: u32,
        pack_index: u32,
        offset: u64,
    }

    struct SyntheticPack {
        name: String,
        size: u64,
        crc32: u32,
    }

    fn build_manifest(
        package: &str,
        revision: &str,
        bundles: &[SyntheticBundle],
        packs: &[SyntheticPack],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MANIFEST_MAGIC);
        push_str(&mut out, MANIFEST_VERSION);
        out.extend_from_slice(&[0; 11]);
        push_str(&mut out, "RawFileBuildPipeline");
        push_str(&mut out, package);
        push_str(&mut out, revision);
        push_str(&mut out, "2026/01/01 00:00:00");
        push_u32(&mut out, 0); // asset table
        push_u32(&mut out, 0); // 4-byte records
        push_u32(&mut out, bundles.len() as u32);
        for bundle in bundles {
            let mut entry = [0_u8; BUNDLE_RECORD_SIZE];
            entry[0..8].copy_from_slice(&bundle.size.to_le_bytes());
            entry[8..12].copy_from_slice(&bundle.crc32.to_le_bytes());
            entry[32..36].copy_from_slice(&bundle.pack_index.to_le_bytes());
            entry[36..44].copy_from_slice(&bundle.offset.to_le_bytes());
            out.extend_from_slice(&entry);
        }
        push_u32(&mut out, 0); // 4-byte records
        push_u32(&mut out, 0); // 16-byte records
        push_u32(&mut out, packs.len() as u32);
        for pack in packs {
            let mut entry = [0_u8; PACK_RECORD_SIZE];
            let (first, second) = split_base38(&pack.name);
            entry[0..8].copy_from_slice(&first.to_le_bytes());
            entry[8..16].copy_from_slice(&second.to_le_bytes());
            entry[32..40].copy_from_slice(&pack.size.to_le_bytes());
            entry[44..48].copy_from_slice(&pack.crc32.to_le_bytes());
            out.extend_from_slice(&entry);
        }
        out
    }

    fn pack_bytes(len: usize) -> Vec<u8> {
        (0..len).map(|index| (index * 37 % 251) as u8).collect()
    }

    struct Fixture {
        data: TempDir,
        pack: Vec<u8>,
        manifest: Vec<u8>,
        bundle_offset: u64,
        bundle_size: u64,
    }

    impl Fixture {
        fn new() -> Self {
            let data = TempDir::new().expect("temp directory");
            let pack = pack_bytes(400);
            let bundle_offset = 64;
            let bundle_size = 100;
            let slice = &pack[bundle_offset as usize..(bundle_offset + bundle_size) as usize];
            let manifest = build_manifest(
                "raw_base_package",
                "7",
                &[SyntheticBundle {
                    size: bundle_size,
                    crc32: crc32(slice),
                    pack_index: 0,
                    offset: bundle_offset,
                }],
                &[SyntheticPack {
                    name: "aaaa.r".to_owned(),
                    size: pack.len() as u64,
                    crc32: crc32(&pack),
                }],
            );
            write_package(
                data.path(),
                PackageLayer::Update,
                "raw_base_package",
                "7",
                &manifest,
                &[("aaaa.r", &pack)],
            );
            Self {
                data,
                pack,
                manifest,
                bundle_offset,
                bundle_size,
            }
        }

        fn package(&self) -> Package {
            Package::open(self.data.path(), "raw_base_package").expect("open package")
        }
    }

    fn write_package(
        data_dir: &Path,
        layer: PackageLayer,
        package: &str,
        revision: &str,
        manifest: &[u8],
        packs: &[(&str, &[u8])],
    ) {
        let package_dir = match layer {
            PackageLayer::Update => data_dir.join(".res").join(package),
            PackageLayer::Base => data_dir.join("StreamingAssets").join(".res").join(package),
        };
        let manifest_dir = match layer {
            PackageLayer::Update => package_dir.join("ManifestFiles"),
            PackageLayer::Base => package_dir.clone(),
        };
        let pack_dir = match layer {
            PackageLayer::Update => package_dir.join("BundleFiles"),
            PackageLayer::Base => package_dir.clone(),
        };
        fs::create_dir_all(&manifest_dir).expect("create manifest directory");
        fs::create_dir_all(&pack_dir).expect("create pack directory");
        fs::write(
            manifest_dir.join(format!("0release_{package}_{revision}.bytes")),
            manifest,
        )
        .expect("write manifest");
        for (name, bytes) in packs {
            fs::write(pack_dir.join(name), bytes).expect("write pack");
        }
    }

    #[test]
    fn reads_the_bundle_slice_declared_by_the_manifest() {
        let fixture = Fixture::new();
        let package = fixture.package();
        let manifest = package.manifest().expect("parse manifest");

        assert_eq!(package.layer(), PackageLayer::Update);
        assert_eq!(manifest.package(), "raw_base_package");
        assert_eq!(manifest.revision(), "7");
        assert_eq!(manifest.packs().len(), 1);
        assert_eq!(manifest.packs()[0].name(), "aaaa.r");
        assert_eq!(manifest.bundles().len(), 1);

        let bundle = manifest.bundles()[0];
        let bytes = package
            .read_bundle(&manifest, &bundle)
            .expect("read bundle");
        assert_eq!(
            bytes,
            &fixture.pack[fixture.bundle_offset as usize
                ..(fixture.bundle_offset + fixture.bundle_size) as usize]
        );
    }

    #[test]
    fn prefers_the_newest_manifest_and_the_update_cache_on_a_tie() {
        let data = TempDir::new().expect("temp directory");
        let pack = pack_bytes(80);
        let manifest_with = |revision: &str| {
            build_manifest(
                "raw_base_package",
                revision,
                &[SyntheticBundle {
                    size: 40,
                    crc32: crc32(&pack[..40]),
                    pack_index: 0,
                    offset: 0,
                }],
                &[SyntheticPack {
                    name: "aaaa.r".to_owned(),
                    size: pack.len() as u64,
                    crc32: crc32(&pack),
                }],
            )
        };
        let base_manifest = manifest_with("3");
        write_package(
            data.path(),
            PackageLayer::Base,
            "raw_base_package",
            "3",
            &base_manifest,
            &[("aaaa.r", &pack)],
        );
        let update_manifest = manifest_with("9");
        write_package(
            data.path(),
            PackageLayer::Update,
            "raw_base_package",
            "9",
            &update_manifest,
            &[],
        );

        let package = Package::open(data.path(), "raw_base_package").expect("open");
        assert_eq!(package.layer(), PackageLayer::Update);
        assert_eq!(package.manifest().expect("parse").revision(), "9");
    }

    #[test]
    fn falls_back_to_the_base_layer_when_only_it_has_a_manifest() {
        let data = TempDir::new().expect("temp directory");
        let pack = pack_bytes(64);
        let manifest = build_manifest(
            "raw_base_package",
            "1",
            &[SyntheticBundle {
                size: 64,
                crc32: crc32(&pack),
                pack_index: 0,
                offset: 0,
            }],
            &[SyntheticPack {
                name: "base.r".to_owned(),
                size: pack.len() as u64,
                crc32: crc32(&pack),
            }],
        );
        write_package(
            data.path(),
            PackageLayer::Base,
            "raw_base_package",
            "1",
            &manifest,
            &[("base.r", &pack)],
        );

        let package = Package::open(data.path(), "raw_base_package").expect("open");
        assert_eq!(package.layer(), PackageLayer::Base);
        let manifest = package.manifest().expect("parse");
        assert_eq!(
            package
                .read_bundle(&manifest, &manifest.bundles()[0])
                .expect("read"),
            pack
        );
    }

    #[test]
    fn rejects_a_bundle_range_outside_its_pack() {
        let manifest = build_manifest(
            "raw_base_package",
            "1",
            &[SyntheticBundle {
                size: 200,
                crc32: 0,
                pack_index: 0,
                offset: 100,
            }],
            &[SyntheticPack {
                name: "aaaa.r".to_owned(),
                size: 250,
                crc32: 0,
            }],
        );

        let error = Manifest::parse(&manifest).expect_err("range exceeds the pack");

        assert!(matches!(error, PackageError::InvalidBundle { .. }));
        let message = error.to_string();
        assert!(message.contains("100..300"), "{message}");
        assert!(message.contains("aaaa.r"), "{message}");
    }

    #[test]
    fn rejects_a_bundle_that_refers_to_a_missing_pack() {
        let manifest = build_manifest(
            "raw_base_package",
            "1",
            &[SyntheticBundle {
                size: 10,
                crc32: 0,
                pack_index: 3,
                offset: 0,
            }],
            &[SyntheticPack {
                name: "aaaa.r".to_owned(),
                size: 100,
                crc32: 0,
            }],
        );

        let error = Manifest::parse(&manifest).expect_err("pack index is out of range");

        assert!(matches!(error, PackageError::InvalidBundle { .. }));
        assert!(error.to_string().contains("pack 3"), "{error}");
    }

    #[test]
    fn reports_a_truncated_manifest_with_its_offset() {
        let mut manifest = Fixture::new().manifest;
        manifest.truncate(manifest.len() - 12);

        let error = Manifest::parse(&manifest).expect_err("truncated");

        assert!(matches!(error, PackageError::TruncatedManifest { .. }));
        let message = error.to_string();
        assert!(message.contains("truncated package manifest"), "{message}");
        assert!(message.contains("offset"), "{message}");
    }

    #[test]
    fn rejects_trailing_bytes_after_the_pack_table() {
        let mut manifest = Fixture::new().manifest;
        manifest.push(0);

        let error = Manifest::parse(&manifest).expect_err("trailing byte");

        assert!(matches!(error, PackageError::UnsupportedLayout { .. }));
        assert!(error.to_string().contains("trailing bytes"), "{error}");
    }

    #[test]
    fn rejects_an_unknown_manifest_version() {
        let mut manifest = Fixture::new().manifest;
        let version = b"2.3.1";
        let at = MANIFEST_MAGIC.len() + 2;
        assert_eq!(&manifest[at..at + version.len()], version);
        manifest[at..at + version.len()].copy_from_slice(b"9.9.9");

        let error = Manifest::parse(&manifest).expect_err("unsupported version");

        assert!(matches!(error, PackageError::UnsupportedVersion { .. }));
        assert!(error.to_string().contains("9.9.9"), "{error}");
    }

    #[test]
    fn reports_a_pack_whose_file_is_shorter_than_declared() {
        let fixture = Fixture::new();
        let package = fixture.package();
        let manifest = package.manifest().expect("parse");
        let pack_path = fixture
            .data
            .path()
            .join(".res/raw_base_package/BundleFiles/aaaa.r");
        fs::write(&pack_path, &fixture.pack[..300]).expect("truncate pack");

        let error = package
            .read_bundle(&manifest, &manifest.bundles()[0])
            .expect_err("pack shrank");

        assert!(matches!(error, PackageError::PackSize { .. }));
        let message = error.to_string();
        assert!(message.contains("manifest declares"), "{message}");
        assert!(message.contains("400"), "{message}");
    }

    #[test]
    fn reports_a_bundle_checksum_mismatch() {
        let fixture = Fixture::new();
        let package = fixture.package();
        let manifest = package.manifest().expect("parse");
        let mut damaged = fixture.pack.clone();
        damaged[fixture.bundle_offset as usize] ^= 0xff;
        fs::write(
            fixture
                .data
                .path()
                .join(".res/raw_base_package/BundleFiles/aaaa.r"),
            damaged,
        )
        .expect("damage pack");

        let error = package
            .read_bundle(&manifest, &manifest.bundles()[0])
            .expect_err("checksum differs");

        assert!(matches!(error, PackageError::Checksum { .. }));
        let message = error.to_string();
        assert!(message.contains("checksum"), "{message}");
        assert!(message.contains("expected"), "{message}");
    }

    #[test]
    fn reports_a_missing_pack_and_the_folders_it_searched() {
        let fixture = Fixture::new();
        let package = fixture.package();
        let manifest = package.manifest().expect("parse");
        fs::remove_file(
            fixture
                .data
                .path()
                .join(".res/raw_base_package/BundleFiles/aaaa.r"),
        )
        .expect("remove pack");

        let error = package
            .read_bundle(&manifest, &manifest.bundles()[0])
            .expect_err("pack is gone");

        assert!(matches!(error, PackageError::PackNotFound { .. }));
        let message = error.to_string();
        assert!(message.contains("aaaa.r"), "{message}");
        assert!(message.contains("looked in"), "{message}");
    }

    #[test]
    fn reports_a_package_without_a_manifest() {
        let data = TempDir::new().expect("temp directory");

        let error = Package::open(data.path(), "raw_base_package").expect_err("no manifests");

        assert!(matches!(error, PackageError::MissingManifest { .. }));
        let message = error.to_string();
        assert!(message.contains("raw_base_package"), "{message}");
        assert!(message.contains("looked in"), "{message}");
    }

    #[test]
    fn rejects_package_names_that_could_escape_the_data_folder() {
        let data = TempDir::new().expect("temp directory");

        let error = Package::open(data.path(), "../default_package").expect_err("bad name");

        assert!(matches!(error, PackageError::InvalidPackageName { .. }));
    }

    #[test]
    fn decodes_pack_names_split_across_two_base38_numbers() {
        for name in ["a.r", "aaaa.r", "l6id5lhgpsnucovamff5a.r"] {
            let (first, second) = split_base38(name);
            assert_eq!(format!("{}{}", base38(first), base38(second)), name);
        }
    }

    #[test]
    fn a_pack_listing_skips_absent_packs_and_resolves_present_ones() {
        let data = TempDir::new().expect("temp directory");
        let pack = pack_bytes(300);
        let manifest = build_manifest(
            "raw_base_package",
            "7",
            &[
                SyntheticBundle {
                    size: 100,
                    crc32: crc32(&pack[0..100]),
                    pack_index: 0,
                    offset: 0,
                },
                SyntheticBundle {
                    size: 100,
                    crc32: crc32(&pack[100..200]),
                    pack_index: 1,
                    offset: 0,
                },
            ],
            &[
                SyntheticPack {
                    name: "present.r".to_owned(),
                    size: pack.len() as u64,
                    crc32: crc32(&pack),
                },
                SyntheticPack {
                    name: "absent.r".to_owned(),
                    size: pack.len() as u64,
                    crc32: crc32(&pack),
                },
            ],
        );
        write_package(
            data.path(),
            PackageLayer::Update,
            "raw_base_package",
            "7",
            &manifest,
            &[("present.r", &pack)],
        );
        let package = Package::open(data.path(), "raw_base_package").expect("open package");
        let manifest = package.manifest().expect("parse manifest");
        let packs = package.existing_packs().expect("list packs");

        assert_eq!(packs.get("present.r").map(Vec::len), Some(1));
        assert!(!packs.contains_key("absent.r"));
        let present = package
            .bundle_path_from(&manifest, &manifest.bundles()[0], &packs)
            .expect("present bundle");
        assert!(present.is_some_and(|path| path.ends_with("present.r")));
        let absent = package
            .bundle_path_from(&manifest, &manifest.bundles()[1], &packs)
            .expect("absent pack is skipped");
        assert!(absent.is_none());
    }

    #[test]
    fn a_listed_pack_still_checks_its_declared_size() {
        let data = TempDir::new().expect("temp directory");
        let pack = pack_bytes(300);
        let manifest = build_manifest(
            "raw_base_package",
            "8",
            &[SyntheticBundle {
                size: 100,
                crc32: crc32(&pack[0..100]),
                pack_index: 0,
                offset: 0,
            }],
            &[SyntheticPack {
                name: "short.r".to_owned(),
                size: pack.len() as u64,
                crc32: crc32(&pack),
            }],
        );
        write_package(
            data.path(),
            PackageLayer::Update,
            "raw_base_package",
            "8",
            &manifest,
            &[("short.r", &pack[..40])],
        );
        let package = Package::open(data.path(), "raw_base_package").expect("open package");
        let manifest = package.manifest().expect("parse manifest");
        let packs = package.existing_packs().expect("list packs");

        let error = package
            .bundle_path_from(&manifest, &manifest.bundles()[0], &packs)
            .expect_err("the pack is shorter than declared");

        assert!(matches!(error, PackageError::PackSize { .. }), "{error}");
    }

    #[test]
    fn reads_every_bundle_in_a_pack() {
        let data = TempDir::new().expect("temp directory");
        let pack = pack_bytes(300);
        let first = &pack[0..100];
        let second = &pack[100..300];
        let manifest = build_manifest(
            "raw_base_package",
            "2",
            &[
                SyntheticBundle {
                    size: 100,
                    crc32: crc32(first),
                    pack_index: 0,
                    offset: 0,
                },
                SyntheticBundle {
                    size: 200,
                    crc32: crc32(second),
                    pack_index: 0,
                    offset: 100,
                },
            ],
            &[SyntheticPack {
                name: "multi.r".to_owned(),
                size: pack.len() as u64,
                crc32: crc32(&pack),
            }],
        );
        write_package(
            data.path(),
            PackageLayer::Update,
            "raw_base_package",
            "2",
            &manifest,
            &[("multi.r", &pack)],
        );

        let package = Package::open(data.path(), "raw_base_package").expect("open");
        let manifest = package.manifest().expect("parse");
        assert_eq!(manifest.bundles_in_pack(0).count(), 2);
        let slices = manifest
            .bundles()
            .iter()
            .map(|bundle| package.read_bundle(&manifest, bundle).expect("read"))
            .collect::<Vec<_>>();
        assert_eq!(slices, vec![first.to_vec(), second.to_vec()]);
    }
}
