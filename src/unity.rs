//! Read the startup locale text out of `resources.assets`.
//!
//! The game keeps it in a Unity SerializedFile (little-endian, version 22) as
//! a TextAsset named `builtInLangString`. This reader validates the file
//! bounds and object table, then returns the TextAsset bytes unchanged; the
//! startup CSV is parsed by the extractor.

use std::error;
use std::fmt;

const HEADER_SIZE: usize = 48;
const TEXT_ASSET_CLASS: i32 = 49;
/// Unity TextAsset name that holds the startup locale CSV.
pub const STARTUP_ASSET: &str = "builtInLangString";

/// Return the startup locale CSV stored in `resources.assets`.
pub fn startup_csv(bytes: &[u8]) -> Result<&[u8], UnityError> {
    SerializedFile::read(bytes)?
        .text_asset(STARTUP_ASSET)
        .map(|(_, value, _)| value)
}

/// Replace the startup CSV, preserving all other SerializedFile objects.
pub fn replace_startup_csv(bytes: &[u8], script: &[u8]) -> Result<Vec<u8>, UnityError> {
    let file = SerializedFile::read(bytes)?;
    let target = file.text_asset(STARTUP_ASSET)?.0.id;
    let output = file.replace_text_asset(STARTUP_ASSET, script)?;
    let check = SerializedFile::read(&output)?;
    if check.text_asset(STARTUP_ASSET)?.1 != script || !same_objects(&file, &check, target) {
        return Err(UnityError::UnsupportedLayout {
            detail: "the replacement TextAsset failed readback".to_owned(),
        });
    }
    drop(check);
    Ok(output)
}

struct Object {
    id: i64,
    record: usize,
    class: i32,
    start: usize,
    size: usize,
}

struct SerializedFile<'a> {
    bytes: &'a [u8],
    data_start: usize,
    objects: Vec<Object>,
}

impl<'a> SerializedFile<'a> {
    fn read(bytes: &'a [u8]) -> Result<Self, UnityError> {
        let header = bytes.get(..HEADER_SIZE).ok_or(UnityError::Truncated {
            offset: 0,
            needed: HEADER_SIZE,
            available: bytes.len(),
        })?;
        let version = u32::from_be_bytes(header[8..12].try_into().expect("four bytes"));
        if version != 22 || header[16] != 0 {
            return Err(UnityError::UnsupportedVersion { version });
        }
        let metadata_end = usize::try_from(u32::from_be_bytes(
            header[20..24].try_into().expect("four bytes"),
        ))
        .ok()
        .and_then(|size| HEADER_SIZE.checked_add(size))
        .ok_or(UnityError::BadBounds {
            detail: "metadata size overflows".to_owned(),
        })?;
        let file_size = u64::from_be_bytes(header[24..32].try_into().expect("eight bytes"));
        let data_start = u64::from_be_bytes(header[32..40].try_into().expect("eight bytes"));
        if file_size != bytes.len() as u64
            || metadata_end as u64 > data_start
            || data_start > file_size
        {
            return Err(UnityError::BadBounds {
                detail: "the serialized file header does not match its length".to_owned(),
            });
        }
        let data_start = usize::try_from(data_start).map_err(|_| UnityError::BadBounds {
            detail: "data offset is too large".to_owned(),
        })?;

        let mut reader = Reader::new(&bytes[..metadata_end]);
        reader.at = HEADER_SIZE;
        let engine_version = reader.c_string()?;
        if engine_version.len() > 128 || !engine_version.iter().all(u8::is_ascii_graphic) {
            return Err(UnityError::UnsupportedLayout {
                detail: "the Unity engine version is invalid".to_owned(),
            });
        }
        reader.i32()?; // Target platform.
        let type_tree = match reader.u8()? {
            0 => false,
            1 => true,
            _ => {
                return Err(UnityError::UnsupportedLayout {
                    detail: "the type-tree flag is invalid".to_owned(),
                });
            }
        };
        let type_count = reader.count(23)?;
        let mut types = Vec::with_capacity(type_count);
        for _ in 0..type_count {
            let class = reader.i32()?;
            reader.u8()?; // Is stripped.
            reader.i16()?; // Script type index.
            if class == 114 {
                reader.take(16)?; // Script ID.
            }
            reader.take(16)?; // Type hash.
            if type_tree {
                let nodes = reader.count(32)?;
                let strings = reader.count(1)?;
                reader.take(nodes * 32)?;
                reader.take(strings)?;
                let dependencies = reader.count(4)?;
                reader.take(dependencies * 4)?;
            }
            types.push(class);
        }

        let object_count = reader.count(24)?;
        let mut objects = Vec::with_capacity(object_count);
        let mut ids = std::collections::HashSet::new();
        for _ in 0..object_count {
            reader.align(4)?;
            let id = reader.i64()?;
            let record = reader.at;
            let relative = reader.i64()?;
            let size = reader.u32()? as usize;
            let type_index = reader.i32()?;
            if type_index < 0 {
                return Err(UnityError::UnsupportedLayout {
                    detail: "negative object type index".to_owned(),
                });
            }
            let class = *types
                .get(type_index as usize)
                .ok_or(UnityError::UnsupportedLayout {
                    detail: "an object refers to a missing type".to_owned(),
                })?;
            let start = usize::try_from(relative)
                .ok()
                .and_then(|offset| data_start.checked_add(offset))
                .ok_or(UnityError::BadBounds {
                    detail: "an object offset is invalid".to_owned(),
                })?;
            if start > bytes.len() || size > bytes.len() - start {
                return Err(UnityError::BadBounds {
                    detail: "an object range exceeds the file".to_owned(),
                });
            }
            if !ids.insert(id) {
                return Err(UnityError::BadBounds {
                    detail: "duplicate object id".to_owned(),
                });
            }
            objects.push(Object {
                id,
                record,
                class,
                start,
                size,
            });
        }

        Ok(Self {
            bytes,
            data_start,
            objects,
        })
    }

    fn text_asset(&self, name: &str) -> Result<(&Object, &'a [u8], usize), UnityError> {
        let mut found = None;
        for object in self
            .objects
            .iter()
            .filter(|object| object.class == TEXT_ASSET_CLASS)
        {
            let bytes = &self.bytes[object.start..object.start + object.size];
            let mut reader = Reader::new(bytes);
            if reader.string()? != name.as_bytes() {
                continue;
            }
            let prefix = reader.at;
            let value = reader.string()?;
            if reader.at != bytes.len() {
                return Err(UnityError::UnsupportedLayout {
                    detail: format!("TextAsset {name:?} has trailing data"),
                });
            }
            if found.is_some() {
                return Err(UnityError::DuplicateAsset {
                    name: name.to_owned(),
                });
            }
            found = Some((object, value, prefix));
        }
        found.ok_or_else(|| UnityError::MissingAsset {
            name: name.to_owned(),
        })
    }

    /// Replace the startup CSV inside a serialized file, keeping every other
    /// object and alignment intact.
    fn replace_text_asset(&self, name: &str, script: &[u8]) -> Result<Vec<u8>, UnityError> {
        let (target, _, prefix) = self.text_asset(name)?;
        let mut replacement = self.bytes[target.start..target.start + prefix].to_vec();
        replacement.extend_from_slice(
            &(i32::try_from(script.len()).map_err(|_| UnityError::UnsupportedLayout {
                detail: "the replacement text is too large".to_owned(),
            })?)
            .to_le_bytes(),
        );
        replacement.extend_from_slice(script);
        replacement.resize(replacement.len().next_multiple_of(4), 0);
        let padding = (target.size % 8 + 8 - replacement.len() % 8) % 8;
        let shift = replacement.len() as i64 + padding as i64 - target.size as i64;
        let new_length =
            self.bytes
                .len()
                .checked_add_signed(shift as isize)
                .ok_or(UnityError::BadBounds {
                    detail: "the replacement changes the file size unexpectedly".to_owned(),
                })?;
        let mut output = Vec::with_capacity(new_length);
        output.extend_from_slice(&self.bytes[..target.start]);
        output.extend_from_slice(&replacement);
        output.resize(output.len() + padding, 0);
        output.extend_from_slice(&self.bytes[target.start + target.size..]);
        output[24..32].copy_from_slice(&(new_length as u64).to_be_bytes());
        output[target.record + 8..target.record + 12]
            .copy_from_slice(&(replacement.len() as u32).to_le_bytes());
        for object in &self.objects {
            if object.start > target.start {
                let offset = (object.start - self.data_start) as i64 + shift;
                output[object.record..object.record + 8].copy_from_slice(&offset.to_le_bytes());
            }
        }
        Ok(output)
    }
}

/// A SerializedFile object unchanged by a replacement.
fn same_objects(before: &SerializedFile<'_>, after: &SerializedFile<'_>, target: i64) -> bool {
    before.objects.len() == after.objects.len()
        && before
            .objects
            .iter()
            .zip(&after.objects)
            .all(|(left, right)| {
                left.id == right.id
                    && left.class == right.class
                    && (left.id == target
                        || before.bytes[left.start..left.start + left.size]
                            == after.bytes[right.start..right.start + right.size])
            })
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], UnityError> {
        let available = self.bytes.len().saturating_sub(self.at);
        if count > available {
            return Err(UnityError::Truncated {
                offset: self.at,
                needed: count,
                available,
            });
        }
        let start = self.at;
        self.at += count;
        Ok(&self.bytes[start..self.at])
    }

    fn u8(&mut self) -> Result<u8, UnityError> {
        Ok(self.take(1)?[0])
    }

    fn i16(&mut self) -> Result<i16, UnityError> {
        let bytes = self.take(2)?;
        Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn i32(&mut self) -> Result<i32, UnityError> {
        let bytes = self.take(4)?;
        Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i64(&mut self) -> Result<i64, UnityError> {
        let bytes = self.take(8)?;
        Ok(i64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn u32(&mut self) -> Result<u32, UnityError> {
        Ok(self.i32()? as u32)
    }

    fn count(&mut self, minimum_bytes_per_entry: usize) -> Result<usize, UnityError> {
        let count = self.i32()?;
        if count < 0 {
            return Err(UnityError::UnsupportedLayout {
                detail: "negative metadata count".to_owned(),
            });
        }
        let count = count as usize;
        let remaining = self.bytes.len().saturating_sub(self.at);
        if count > remaining / minimum_bytes_per_entry.max(1) {
            return Err(UnityError::UnsupportedLayout {
                detail: "a metadata count exceeds its bounds".to_owned(),
            });
        }
        Ok(count)
    }

    fn align(&mut self, multiple: usize) -> Result<(), UnityError> {
        let padding = (multiple - self.at % multiple) % multiple;
        self.take(padding)?;
        Ok(())
    }

    fn string(&mut self) -> Result<&'a [u8], UnityError> {
        let length = self.count(1)?;
        let bytes = self.take(length)?;
        self.align(4)?;
        Ok(bytes)
    }

    fn c_string(&mut self) -> Result<&'a [u8], UnityError> {
        let length = self
            .bytes
            .get(self.at..)
            .and_then(|rest| rest.iter().position(|&byte| byte == 0))
            .ok_or(UnityError::UnsupportedLayout {
                detail: "unterminated Unity version string".to_owned(),
            })?;
        let value = self.take(length)?;
        self.take(1)?;
        Ok(value)
    }
}

/// A Unity asset that does not contain the expected startup text asset.
#[derive(Debug)]
pub enum UnityError {
    /// The file ended before a header, record, or TextAsset field.
    Truncated {
        offset: usize,
        needed: usize,
        available: usize,
    },
    /// The SerializedFile version or endianness is unsupported.
    UnsupportedVersion { version: u32 },
    /// The header bounds, object table, or object ranges are inconsistent.
    BadBounds { detail: String },
    /// A metadata field has an unsupported form.
    UnsupportedLayout { detail: String },
    /// The requested TextAsset is absent.
    MissingAsset { name: String },
    /// The requested TextAsset appears more than once.
    DuplicateAsset { name: String },
}

impl fmt::Display for UnityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated {
                offset,
                needed,
                available,
            } => write!(
                formatter,
                "truncated Unity file: needed {needed} bytes at offset {offset}, \
                 but only {available} remain"
            ),
            Self::UnsupportedVersion { version } => write!(
                formatter,
                "unsupported Unity SerializedFile version {version}; expected 22 (little-endian)"
            ),
            Self::BadBounds { detail } => {
                write!(formatter, "invalid Unity SerializedFile: {detail}")
            }
            Self::UnsupportedLayout { detail } => {
                write!(
                    formatter,
                    "unsupported Unity SerializedFile layout: {detail}"
                )
            }
            Self::MissingAsset { name } => {
                write!(formatter, "Unity TextAsset {name:?} is missing")
            }
            Self::DuplicateAsset { name } => {
                write!(formatter, "Unity TextAsset {name:?} appears more than once")
            }
        }
    }
}

impl error::Error for UnityError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_asset(name: &str, body: &[u8]) -> Vec<u8> {
        let mut output = Vec::new();
        for value in [name.as_bytes(), body] {
            output.extend_from_slice(&(value.len() as i32).to_le_bytes());
            output.extend_from_slice(value);
            output.resize(output.len().next_multiple_of(4), 0);
        }
        output
    }

    fn serialized_file(objects: &[(i64, &[u8])]) -> Vec<u8> {
        let mut image = vec![0_u8; HEADER_SIZE];
        image.extend_from_slice(b"2022.3.61f1\0");
        image.extend_from_slice(&19_i32.to_le_bytes());
        image.push(0);
        image.extend_from_slice(&1_i32.to_le_bytes());
        image.extend_from_slice(&TEXT_ASSET_CLASS.to_le_bytes());
        image.extend_from_slice(&[0, 0xff, 0xff]);
        image.extend_from_slice(&[0_u8; 16]);
        image.extend_from_slice(&(objects.len() as i32).to_le_bytes());

        let mut payload = Vec::new();
        for (id, body) in objects {
            image.resize(image.len().next_multiple_of(4), 0);
            payload.resize(payload.len().next_multiple_of(8), 0);
            image.extend_from_slice(&id.to_le_bytes());
            image.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            image.extend_from_slice(&(body.len() as u32).to_le_bytes());
            image.extend_from_slice(&0_i32.to_le_bytes());
            payload.extend_from_slice(body);
        }
        image.extend_from_slice(&[0_u8; 13]);

        let metadata_size = (image.len() - HEADER_SIZE) as u32;
        image.resize(image.len().next_multiple_of(16), 0);
        let data_start = image.len() as u64;
        image.extend_from_slice(&payload);
        let file_size = image.len() as u64;

        image[8..12].copy_from_slice(&22_u32.to_be_bytes());
        image[20..24].copy_from_slice(&metadata_size.to_be_bytes());
        image[24..32].copy_from_slice(&file_size.to_be_bytes());
        image[32..40].copy_from_slice(&data_start.to_be_bytes());
        image
    }

    const STARTUP_CSV: &[u8] = "\u{feff}key,jp,en\r\nstart,ゲームを開始,Start\r\n".as_bytes();

    #[test]
    fn reads_the_startup_text_asset() {
        let file = serialized_file(&[
            (11, &text_asset("builtInLangString", STARTUP_CSV)),
            (12, &text_asset("unrelated", b"keep me")),
        ]);

        assert_eq!(startup_csv(&file).expect("startup CSV"), STARTUP_CSV);
    }

    #[test]
    fn reports_a_missing_startup_asset() {
        let file = serialized_file(&[(11, &text_asset("other", b"text"))]);

        let error = startup_csv(&file).expect_err("startup asset is absent");

        assert!(matches!(error, UnityError::MissingAsset { .. }));
        assert!(error.to_string().contains("builtInLangString"), "{error}");
    }

    #[test]
    fn reports_a_duplicate_startup_asset() {
        let first = text_asset("builtInLangString", b"one");
        let second = text_asset("builtInLangString", b"two");
        let file = serialized_file(&[(11, &first), (12, &second)]);

        let error = startup_csv(&file).expect_err("asset is duplicated");

        assert!(matches!(error, UnityError::DuplicateAsset { .. }));
    }

    #[test]
    fn rejects_an_unsupported_serialized_file_version() {
        let mut file = serialized_file(&[(11, &text_asset("builtInLangString", b"text"))]);
        file[8..12].copy_from_slice(&21_u32.to_be_bytes());

        let error = startup_csv(&file).expect_err("version 21 is unsupported");

        assert!(matches!(
            error,
            UnityError::UnsupportedVersion { version: 21 }
        ));
        assert!(error.to_string().contains("version 21"));
    }

    #[test]
    fn rejects_an_object_range_past_the_file() {
        let id = 0x0102_0304_0506_0708_i64;
        let mut file = serialized_file(&[(id, &text_asset("builtInLangString", b"text"))]);
        let id_at = file
            .windows(8)
            .position(|window| window == id.to_le_bytes())
            .expect("object id");
        // The object record is the id, its data offset, the size, and the type
        // index.
        file[id_at + 16..id_at + 20].copy_from_slice(&u32::MAX.to_le_bytes());

        let error = startup_csv(&file).expect_err("object is out of bounds");

        assert!(matches!(error, UnityError::BadBounds { .. }));
    }

    #[test]
    fn rejects_a_truncated_file() {
        let file = serialized_file(&[(11, &text_asset("builtInLangString", b"text"))]);

        let error = startup_csv(&file[..20]).expect_err("header is truncated");

        assert!(matches!(error, UnityError::Truncated { .. }));
    }
}
