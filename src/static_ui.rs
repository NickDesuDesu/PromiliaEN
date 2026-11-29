//! Read the Japanese static UI table and stage translated copies.
//!
//! The table is a Unity SerializedFile inside the `ast_staticTextKeyConfig`
//! bundle. Reading it validates the object table and returns id/source pairs.
//! Translating rebuilds only the table object, shifts the following object
//! offsets, and rebuilds the bundle. Staging writes the pack, its manifest, and
//! the manifest hash under a staging root and then reopens them to verify every
//! translated and unaffected row.

use std::collections::HashMap;
use std::error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use md5::{Digest as Md5Digest, Md5};
use sha2::Sha256;

use crate::bundle::Bundle;
use crate::catalog::{Row, RowKind, source_hash};
use crate::package::{Manifest, Package, PackageError};
use crate::unitycn::UnityKey;

/// SerializedFile table object name.
pub const TABLE: &str = "ast_staticTextKeyConfig";
/// Asset path that identifies the Japanese static UI table.
const ASSET: &[u8] = b"Assets/ResourcesLang/jp/UI/StaticText/ast_staticTextKeyConfig.asset";
/// Pack and bundle that hold the table for the supported build.
pub const STATIC_PACK: &str = "l6id5lhgpsnucovamff5a.r";
pub const STATIC_BUNDLE: usize = 369_183;
const HEADER_SIZE: usize = 48;
const DATA_CLASS: i32 = 114;
const MAX_ROWS: usize = 100_000;

/// One static UI table row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticRow {
    /// Stable row id.
    pub id: String,
    /// Japanese source text.
    pub source: String,
}

struct UiObject {
    record: usize,
    start: usize,
    size: usize,
    class: i32,
}

/// A static UI table and the bundle it came from.
pub struct StaticUi {
    bundle: Bundle,
    payload: Vec<u8>,
    data_start: usize,
    objects: Vec<UiObject>,
    target: usize,
    prefix: usize,
    rows: Vec<StaticRow>,
}

impl StaticUi {
    /// Parse the table out of a UnityFS bundle.
    pub fn read(bundle_bytes: &[u8], key: &UnityKey) -> Result<Self, StaticUiError> {
        let bundle = Bundle::parse(bundle_bytes, Some(key))
            .map_err(|error| StaticUiError::Bundle(error.to_string()))?;
        let payload = bundle.payload().to_vec();
        let (data_start, objects) = parse_serialized(&payload)?;
        let (target, prefix, rows) = find_table(&payload, &objects)?;
        Ok(Self {
            bundle,
            payload,
            data_start,
            objects,
            target,
            prefix,
            rows,
        })
    }

    /// Table rows in file order.
    pub fn rows(&self) -> &[StaticRow] {
        &self.rows
    }

    /// Rows as combined-catalog rows.
    pub fn catalog_rows(&self) -> Vec<Row> {
        self.rows
            .iter()
            .map(|row| {
                Row::new(
                    RowKind::StaticUi,
                    TABLE,
                    &row.id,
                    "value",
                    format!("static_ui:{}", row.id),
                    &row.source,
                )
            })
            .collect()
    }

    /// Rebuild the bundle with `translations` applied; ids without a
    /// translation keep their source.
    pub fn translate(
        &self,
        translations: &HashMap<String, String>,
    ) -> Result<Vec<u8>, StaticUiError> {
        let target = &self.objects[self.target];
        let mut replacement = Vec::with_capacity(target.size + 256);
        replacement.extend_from_slice(&self.payload[target.start..target.start + self.prefix]);
        for row in &self.rows {
            let value = translations
                .get(&row.id)
                .map(String::as_str)
                .unwrap_or(&row.source);
            encode_string(&mut replacement, &row.id);
            encode_string(&mut replacement, value);
        }
        let padding = (target.size % 8 + 8 - replacement.len() % 8) % 8;
        let shift = replacement.len() as i64 + padding as i64 - target.size as i64;
        let new_length = self
            .payload
            .len()
            .checked_add_signed(shift as isize)
            .ok_or_else(|| StaticUiError::Layout {
                detail: "the translated payload length overflows".to_owned(),
            })?;
        let mut payload = Vec::with_capacity(new_length);
        payload.extend_from_slice(&self.payload[..target.start]);
        payload.extend_from_slice(&replacement);
        payload.resize(payload.len() + padding, 0);
        payload.extend_from_slice(&self.payload[target.start + target.size..]);
        payload[24..32].copy_from_slice(&(new_length as u64).to_be_bytes());
        payload[target.record + 8..target.record + 12]
            .copy_from_slice(&(replacement.len() as u32).to_le_bytes());
        for object in &self.objects {
            if object.start > target.start {
                let offset = (object.start - self.data_start) as i64 + shift;
                payload[object.record..object.record + 8].copy_from_slice(&offset.to_le_bytes());
            }
        }
        self.bundle
            .rebuild(&payload)
            .map_err(|error| StaticUiError::Bundle(error.to_string()))
    }
}

/// Read the installed Japanese static UI table.
pub fn read_installed(data_dir: &Path, key: &UnityKey) -> Result<StaticUi, StaticUiError> {
    let located = locate(data_dir)?;
    let start = located.offset as usize;
    let end = start + located.size as usize;
    let bundle_bytes = located
        .pack
        .get(start..end)
        .ok_or_else(|| StaticUiError::Layout {
            detail: "the static UI bundle range is outside its pack".to_owned(),
        })?;
    StaticUi::read(bundle_bytes, key)
}

/// Files written by [`stage`].
#[derive(Debug)]
pub struct Staged {
    /// Written files, relative to the staging root.
    pub files: Vec<PathBuf>,
    /// Translations applied.
    pub applied: usize,
    /// Catalog rows whose id is not in the table.
    pub unknown: usize,
}

/// Apply catalog translations to a staging copy of the static UI pack,
/// manifest, and manifest hash, then reopen the staged files to verify them.
pub fn stage(
    data_dir: &Path,
    key: &UnityKey,
    rows: &[Row],
    staging_root: &Path,
) -> Result<Staged, StaticUiError> {
    let located = locate(data_dir)?;
    let bundle_bytes = located
        .pack
        .get(located.offset as usize..located.offset as usize + located.size as usize)
        .ok_or_else(|| StaticUiError::Layout {
            detail: "the static UI bundle range is outside its pack".to_owned(),
        })?;
    let ui = StaticUi::read(bundle_bytes, key)?;

    let mut translations = HashMap::new();
    let mut unknown = 0;
    for row in rows.iter().filter(|row| row.kind == RowKind::StaticUi) {
        if row.translation.trim().is_empty() || row.translation == row.source {
            continue;
        }
        let Some(table_row) = ui.rows().iter().find(|table| table.id == row.id) else {
            unknown += 1;
            continue;
        };
        if row.key != format!("static_ui:{}", row.id)
            || table_row.source != row.source
            || source_hash(&table_row.source) != row.source_sha256
        {
            return Err(StaticUiError::StaleSource { id: row.id.clone() });
        }
        translations.insert(row.id.clone(), row.translation.clone());
    }
    let applied = translations.len();
    let new_bundle = ui.translate(&translations)?;

    let mut new_pack = located.pack.clone();
    new_pack.splice(
        located.offset as usize..located.offset as usize + located.size as usize,
        new_bundle.iter().copied(),
    );

    let mut manifest_bytes = located.manifest_bytes.clone();
    let delta = new_bundle.len() as i64 - located.size as i64;
    let target_bundle = located
        .manifest
        .bundles()
        .get(located.bundle_index)
        .ok_or_else(|| StaticUiError::Layout {
            detail: "the static UI bundle disappeared from the manifest".to_owned(),
        })?;
    let pack_index = target_bundle.pack_index();
    for bundle in located.manifest.bundles_in_pack(pack_index) {
        if bundle.index() == located.bundle_index {
            located.manifest.write_bundle(
                &mut manifest_bytes,
                bundle.index(),
                new_bundle.len() as u64,
                crc32(&new_bundle),
                bundle.offset(),
            )?;
        } else if bundle.offset() > target_bundle.offset() {
            let offset =
                bundle
                    .offset()
                    .checked_add_signed(delta)
                    .ok_or_else(|| StaticUiError::Layout {
                        detail: "a following bundle offset underflows".to_owned(),
                    })?;
            located.manifest.write_bundle(
                &mut manifest_bytes,
                bundle.index(),
                bundle.size(),
                bundle.crc32(),
                offset,
            )?;
        }
    }
    located.manifest.write_pack(
        &mut manifest_bytes,
        pack_index as usize,
        new_pack.len() as u64,
        crc32(&new_pack),
    )?;

    let old_hash = fs::read(&located.hash_path).map_err(|source| StaticUiError::Io {
        path: located.hash_path.clone(),
        source,
    })?;
    let old_digest = format!("{:x}", Md5::digest(&located.manifest_bytes));
    if old_hash.get(..32).map(|head| head != old_digest.as_bytes()) != Some(false) {
        return Err(StaticUiError::HashMismatch {
            path: located.hash_path.clone(),
        });
    }
    let mut new_hash = format!("{:x}", Md5::digest(&manifest_bytes)).into_bytes();
    if old_hash.len() > 32 {
        new_hash.extend_from_slice(&old_hash[32..]);
    }

    let files = [
        (located.pack_path.clone(), new_pack.clone()),
        (located.manifest_path.clone(), manifest_bytes.clone()),
        (located.hash_path.clone(), new_hash.clone()),
    ];
    let mut written = Vec::new();
    for (path, bytes) in files {
        let relative = path
            .strip_prefix(data_dir)
            .map_err(|_| StaticUiError::Layout {
                detail: format!("{} is outside the data folder", path.display()),
            })?;
        let destination = staging_root.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|source| StaticUiError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(&destination, bytes).map_err(|source| StaticUiError::Io {
            path: destination.clone(),
            source,
        })?;
        written.push(relative.to_path_buf());
    }

    verify_staged(data_dir, staging_root, key, &ui, &translations, &old_hash)?;
    Ok(Staged {
        files: written,
        applied,
        unknown,
    })
}

fn verify_staged(
    data_dir: &Path,
    staging_root: &Path,
    key: &UnityKey,
    original: &StaticUi,
    translations: &HashMap<String, String>,
    old_hash: &[u8],
) -> Result<(), StaticUiError> {
    let relative = |path: &Path| {
        path.strip_prefix(data_dir)
            .map(|relative| staging_root.join(relative))
            .map_err(|_| StaticUiError::Layout {
                detail: format!("{} is outside the data folder", path.display()),
            })
    };
    let located = locate(data_dir)?;
    let staged_manifest_path = relative(&located.manifest_path)?;
    let staged_pack_path = relative(&located.pack_path)?;
    let staged_hash_path = relative(&located.hash_path)?;
    let manifest_bytes = fs::read(&staged_manifest_path).map_err(|source| StaticUiError::Io {
        path: staged_manifest_path.clone(),
        source,
    })?;
    let manifest = Manifest::parse(&manifest_bytes)
        .map_err(|error| StaticUiError::Package(error.to_string()))?;
    let seed = manifest
        .bundles()
        .get(located.bundle_index)
        .ok_or_else(|| StaticUiError::Layout {
            detail: "the staged manifest lost the static UI bundle".to_owned(),
        })?;
    let pack = fs::read(&staged_pack_path).map_err(|source| StaticUiError::Io {
        path: staged_pack_path.clone(),
        source,
    })?;
    let start = seed.offset() as usize;
    let end = start + seed.size() as usize;
    let bundle_bytes = pack.get(start..end).ok_or_else(|| StaticUiError::Layout {
        detail: "the staged bundle range is outside its pack".to_owned(),
    })?;
    let reopened = StaticUi::read(bundle_bytes, key)?;
    if reopened.rows().len() != original.rows().len() {
        return Err(StaticUiError::Verify {
            detail: "the staged table changed its row count".to_owned(),
        });
    }
    for (before, after) in original.rows().iter().zip(reopened.rows()) {
        if before.id != after.id {
            return Err(StaticUiError::Verify {
                detail: format!("row {} moved in the staged table", before.id),
            });
        }
        let expected = translations.get(&before.id).unwrap_or(&before.source);
        if &after.source != expected {
            return Err(StaticUiError::Verify {
                detail: format!("row {} did not keep the expected text", before.id),
            });
        }
    }
    let staged_hash = fs::read(&staged_hash_path).map_err(|source| StaticUiError::Io {
        path: staged_hash_path.clone(),
        source,
    })?;
    let expected_hash = format!("{:x}", Md5::digest(&manifest_bytes));
    if staged_hash
        .get(..32)
        .map(|head| head != expected_hash.as_bytes())
        != Some(false)
    {
        return Err(StaticUiError::HashMismatch {
            path: staged_hash_path,
        });
    }
    if old_hash.len() != staged_hash.len() {
        return Err(StaticUiError::HashMismatch {
            path: located.hash_path,
        });
    }
    Ok(())
}

struct Located {
    manifest: Manifest,
    manifest_bytes: Vec<u8>,
    manifest_path: PathBuf,
    hash_path: PathBuf,
    pack_path: PathBuf,
    pack: Vec<u8>,
    bundle_index: usize,
    offset: u64,
    size: u64,
}

fn locate(data_dir: &Path) -> Result<Located, StaticUiError> {
    for package in Package::layers(data_dir, "default_package")
        .map_err(|error| StaticUiError::Package(error.to_string()))?
    {
        let manifest_path = package.manifest_path().to_path_buf();
        let manifest_bytes = fs::read(&manifest_path).map_err(|source| StaticUiError::Io {
            path: manifest_path.clone(),
            source,
        })?;
        let manifest = Manifest::parse(&manifest_bytes)
            .map_err(|error| StaticUiError::Package(error.to_string()))?;
        let Some(pack) = manifest.find_pack(STATIC_PACK) else {
            continue;
        };
        let Some(bundle) = manifest
            .bundles_in_pack(pack.index() as u32)
            .find(|bundle| bundle.index() == STATIC_BUNDLE)
            .copied()
        else {
            continue;
        };
        let pack_path = package
            .bundle_path(&manifest, &bundle)
            .map_err(|error| StaticUiError::Package(error.to_string()))?;
        let pack = fs::read(&pack_path).map_err(|source| StaticUiError::Io {
            path: pack_path.clone(),
            source,
        })?;
        let hash_path = manifest_path.with_extension("hash");
        return Ok(Located {
            manifest,
            manifest_bytes,
            manifest_path,
            hash_path,
            pack_path,
            pack,
            bundle_index: bundle.index(),
            offset: bundle.offset(),
            size: bundle.size(),
        });
    }
    Err(StaticUiError::MissingBundle)
}

fn parse_serialized(payload: &[u8]) -> Result<(usize, Vec<UiObject>), StaticUiError> {
    if payload.len() < HEADER_SIZE
        || payload.len() < 48
        || u32::from_be_bytes(payload[8..12].try_into().expect("four bytes")) != 22
        || payload[16] != 0
    {
        return Err(StaticUiError::Layout {
            detail: "unsupported Unity SerializedFile header".to_owned(),
        });
    }
    let file_length = u64::from_be_bytes(payload[24..32].try_into().expect("eight bytes"));
    if file_length != payload.len() as u64 {
        return Err(StaticUiError::Layout {
            detail: "the SerializedFile length does not match its bytes".to_owned(),
        });
    }
    let metadata_end =
        HEADER_SIZE + u32::from_be_bytes(payload[20..24].try_into().expect("four bytes")) as usize;
    let data_start = u64::from_be_bytes(payload[32..40].try_into().expect("eight bytes")) as usize;
    if metadata_end > data_start || data_start > payload.len() {
        return Err(StaticUiError::Layout {
            detail: "the SerializedFile bounds are invalid".to_owned(),
        });
    }

    let mut reader =
        Reader::new(
            payload
                .get(..metadata_end)
                .ok_or_else(|| StaticUiError::Layout {
                    detail: "the SerializedFile metadata is truncated".to_owned(),
                })?,
        );
    reader.at = HEADER_SIZE;
    reader.cstring()?;
    reader.take(4)?;
    let tree = reader.u8()?;
    if tree > 1 {
        return Err(StaticUiError::Layout {
            detail: "the SerializedFile type-tree flag is invalid".to_owned(),
        });
    }
    let type_count = reader.u32()? as usize;
    let mut types = Vec::with_capacity(type_count);
    for _ in 0..type_count {
        let class = reader.i32()?;
        let mut skip = 3 + 16;
        if class == DATA_CLASS {
            skip += 16;
        }
        reader.take(skip)?;
        if tree != 0 {
            let nodes = reader.u32()? as usize;
            let strings = reader.u32()? as usize;
            reader.take(nodes * 32)?;
            reader.take(strings)?;
            let dependencies = reader.u32()? as usize;
            reader.take(dependencies * 4)?;
        }
        types.push(class);
    }
    let object_count = reader.u32()? as usize;
    if object_count > 1024 {
        return Err(StaticUiError::Layout {
            detail: "the SerializedFile has too many objects".to_owned(),
        });
    }
    let mut objects = Vec::with_capacity(object_count);
    for _ in 0..object_count {
        reader.align(4)?;
        reader.take(8)?; // Path id.
        let record = reader.at;
        let start = data_start
            .checked_add(reader.u64()? as usize)
            .ok_or_else(|| StaticUiError::Layout {
                detail: "a SerializedFile object offset overflows".to_owned(),
            })?;
        let size = reader.u32()? as usize;
        let type_index = reader.i32()?;
        let class = *types
            .get(type_index as usize)
            .ok_or_else(|| StaticUiError::Layout {
                detail: "a SerializedFile object refers to a missing type".to_owned(),
            })?;
        if start > payload.len() || size > payload.len() - start {
            return Err(StaticUiError::Layout {
                detail: "a SerializedFile object is outside the payload".to_owned(),
            });
        }
        objects.push(UiObject {
            record,
            start,
            size,
            class,
        });
    }
    objects.sort_by_key(|object| (object.start, object.size));
    if objects
        .windows(2)
        .any(|pair| pair[0].start + pair[0].size > pair[1].start)
    {
        return Err(StaticUiError::Layout {
            detail: "SerializedFile objects overlap".to_owned(),
        });
    }
    Ok((data_start, objects))
}

fn find_table(
    payload: &[u8],
    objects: &[UiObject],
) -> Result<(usize, usize, Vec<StaticRow>), StaticUiError> {
    if !payload.windows(ASSET.len()).any(|window| window == ASSET) {
        return Err(StaticUiError::MissingAsset);
    }
    let mut found = None;
    for (index, object) in objects.iter().enumerate() {
        if object.class != DATA_CLASS {
            continue;
        }
        let body = &payload[object.start..object.start + object.size];
        let mut reader = Reader::new(body);
        reader.take(12)?;
        reader.u8()?;
        reader.align(4)?;
        reader.take(12)?;
        if reader.aligned_string()? != TABLE.as_bytes() {
            continue;
        }
        let _version = reader.aligned_string()?;
        let count = reader.u32()? as usize;
        if count == 0 || count > MAX_ROWS {
            return Err(StaticUiError::Layout {
                detail: format!("invalid static UI row count {count}"),
            });
        }
        let prefix = reader.at;
        let mut rows = Vec::with_capacity(count);
        let mut ids = std::collections::HashSet::new();
        for _ in 0..count {
            let id = std::str::from_utf8(reader.aligned_string()?)
                .map_err(|_| StaticUiError::Layout {
                    detail: "a static UI id is not UTF-8".to_owned(),
                })?
                .to_owned();
            let source = std::str::from_utf8(reader.aligned_string()?)
                .map_err(|_| StaticUiError::Layout {
                    detail: "a static UI source is not UTF-8".to_owned(),
                })?
                .to_owned();
            if id.is_empty() || !ids.insert(id.clone()) {
                return Err(StaticUiError::Layout {
                    detail: "a static UI id is blank or duplicated".to_owned(),
                });
            }
            rows.push(StaticRow { id, source });
        }
        if reader.at != body.len() {
            return Err(StaticUiError::Layout {
                detail: "unexpected data after the static UI rows".to_owned(),
            });
        }
        if found.is_some() {
            return Err(StaticUiError::Layout {
                detail: "the static UI table is not unique".to_owned(),
            });
        }
        found = Some((index, prefix, rows));
    }
    found.ok_or(StaticUiError::MissingAsset)
}

fn encode_string(output: &mut Vec<u8>, value: &str) {
    output.extend_from_slice(&(value.len() as u32).to_le_bytes());
    output.extend_from_slice(value.as_bytes());
    output.resize(output.len().next_multiple_of(4), 0);
}

fn crc32(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], StaticUiError> {
        let available = self.bytes.len().saturating_sub(self.at);
        if count > available {
            return Err(StaticUiError::Layout {
                detail: "the SerializedFile is truncated".to_owned(),
            });
        }
        let start = self.at;
        self.at += count;
        Ok(&self.bytes[start..self.at])
    }

    fn u8(&mut self) -> Result<u8, StaticUiError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, StaticUiError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i32(&mut self) -> Result<i32, StaticUiError> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64, StaticUiError> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn align(&mut self, multiple: usize) -> Result<(), StaticUiError> {
        let padding = (multiple - self.at % multiple) % multiple;
        self.take(padding).map(|_| ())
    }

    fn aligned_string(&mut self) -> Result<&'a [u8], StaticUiError> {
        let length = self.u32()? as usize;
        let value = self.take(length)?;
        self.align(4)?;
        Ok(value)
    }

    fn cstring(&mut self) -> Result<&'a [u8], StaticUiError> {
        let length = self
            .bytes
            .get(self.at..)
            .and_then(|rest| rest.iter().position(|byte| *byte == 0))
            .ok_or_else(|| StaticUiError::Layout {
                detail: "unterminated SerializedFile string".to_owned(),
            })?;
        let value = self.take(length)?;
        self.take(1)?;
        Ok(value)
    }
}

/// A static UI bundle or table that cannot be read, translated, or staged.
#[derive(Debug)]
pub enum StaticUiError {
    /// The UnityFS bundle could not be read or rebuilt.
    Bundle(String),
    /// A package manifest could not be read or updated.
    Package(String),
    /// A file could not be read or written.
    Io { path: PathBuf, source: io::Error },
    /// The SerializedFile or table layout is unsupported.
    Layout { detail: String },
    /// The table bundle is not present in the installation.
    MissingBundle,
    /// The bundle payload does not contain the Japanese table asset.
    MissingAsset,
    /// A catalog translation no longer matches the table source.
    StaleSource { id: String },
    /// The manifest hash file does not match the manifest.
    HashMismatch { path: PathBuf },
    /// The staged files did not verify.
    Verify { detail: String },
}

impl fmt::Display for StaticUiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bundle(detail) => write!(formatter, "static UI bundle: {detail}"),
            Self::Package(detail) => write!(formatter, "static UI manifest: {detail}"),
            Self::Io { path, source } => {
                write!(formatter, "could not use {}: {source}", path.display())
            }
            Self::Layout { detail } => write!(formatter, "static UI layout: {detail}"),
            Self::MissingBundle => formatter
                .write_str("the Japanese static UI bundle is not present in this installation"),
            Self::MissingAsset => {
                formatter.write_str("the bundle does not contain the ast_staticTextKeyConfig table")
            }
            Self::StaleSource { id } => write!(
                formatter,
                "static UI row {id:?} no longer matches the catalog's source text or hash"
            ),
            Self::HashMismatch { path } => {
                write!(
                    formatter,
                    "{} does not match the manifest hash",
                    path.display()
                )
            }
            Self::Verify { detail } => {
                write!(formatter, "staged static UI failed readback: {detail}")
            }
        }
    }
}

impl error::Error for StaticUiError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<PackageError> for StaticUiError {
    fn from(error: PackageError) -> Self {
        Self::Package(error.to_string())
    }
}

impl From<io::Error> for StaticUiError {
    fn from(source: io::Error) -> Self {
        Self::Io {
            path: PathBuf::new(),
            source,
        }
    }
}

/// SHA-256 helper used by the staging tests and callers that re-check sources.
pub fn row_hash(source: &str) -> String {
    format!("{:x}", Sha256::digest(source.as_bytes()))
}

/// MD5 helper for manifest hash files.
pub fn manifest_digest(bytes: &[u8]) -> String {
    format!("{:x}", Md5::digest(bytes))
}
