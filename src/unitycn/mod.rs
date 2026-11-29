//! Resolve the UnityCN bundle key.
//!
//! The key comes from `PROMILIAEN_UNITY_KEY` when it is set. Otherwise it is
//! derived from the installation: `global-metadata.dat` supplies the encoded
//! metadata container and the tables, and `GameAssembly.dll` supplies the
//! game's own decoder routine. Derivation never writes the key anywhere, and
//! every error path avoids repeating key material.

mod cpu;
mod metadata;
mod pe;

use std::error;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::config::{Environment, GAME_DATA_DIR};

/// Environment variable that overrides the derived key.
pub const KEY_ENV: &str = "PROMILIAEN_UNITY_KEY";
/// Required key length in bytes.
pub const KEY_LENGTH: usize = 16;

/// A 16-byte UnityCN bundle key.
///
/// The bytes are deliberately not exposed through `Debug` or `Display`.
#[derive(Clone)]
pub struct UnityKey {
    bytes: [u8; KEY_LENGTH],
}

impl UnityKey {
    /// Read the key from an environment value, rejecting anything that is not
    /// exactly 16 trimmed bytes.
    pub fn from_environment(value: &OsStr) -> Result<Self, KeyError> {
        let Some(text) = value.to_str() else {
            return Err(KeyError::EnvironmentNotUnicode);
        };
        let text = text.trim();
        if text.len() != KEY_LENGTH {
            return Err(KeyError::EnvironmentLength { length: text.len() });
        }
        let mut bytes = [0_u8; KEY_LENGTH];
        bytes.copy_from_slice(text.as_bytes());
        Ok(Self { bytes })
    }

    /// Build a key from raw bytes.
    ///
    /// Callers normally use [`resolve_key`]; this exists for tests and for
    /// embedding a key that came from another trusted source.
    pub fn from_bytes(bytes: [u8; KEY_LENGTH]) -> Self {
        Self { bytes }
    }

    /// The raw key bytes, for passing to a bundle codec.
    pub fn as_bytes(&self) -> &[u8; KEY_LENGTH] {
        &self.bytes
    }

    /// SHA-256 of the key, safe to compare or log without revealing it.
    pub fn fingerprint(&self) -> String {
        format!("{:x}", Sha256::digest(self.bytes))
    }
}

impl fmt::Debug for UnityKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("UnityKey(<redacted>)")
    }
}

/// Load the key from the environment or derive it from the installation.
pub fn resolve_key(game_root: &Path, environment: &impl Environment) -> Result<UnityKey, KeyError> {
    if let Some(value) = environment.var_os(KEY_ENV) {
        return UnityKey::from_environment(&value);
    }

    let data = game_root.join(GAME_DATA_DIR);
    let metadata = data
        .join("il2cpp_data")
        .join("Metadata")
        .join("global-metadata.dat");
    let assembly = game_root.join("GameAssembly.dll");
    if !metadata.is_file() {
        return Err(KeyError::MissingFile { path: metadata });
    }
    if !assembly.is_file() {
        return Err(KeyError::MissingFile { path: assembly });
    }
    let metadata = read_file(&metadata)?;
    let assembly = read_file(&assembly)?;
    derive_key(&metadata, &assembly)
}

/// Derive the key from the metadata and the game's decoder.
pub fn derive_key(metadata: &[u8], assembly: &[u8]) -> Result<UnityKey, KeyError> {
    let bytes = metadata::decode_key(metadata, assembly)?;
    Ok(UnityKey { bytes })
}

fn read_file(path: &Path) -> Result<Vec<u8>, KeyError> {
    fs::read(path).map_err(|source| KeyError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// A UnityCN key that could not be resolved.
#[derive(Debug)]
pub enum KeyError {
    /// The environment value is not valid Unicode.
    EnvironmentNotUnicode,
    /// The environment value is not 16 bytes long.
    EnvironmentLength { length: usize },
    /// A file needed for derivation is missing.
    MissingFile { path: PathBuf },
    /// A file needed for derivation could not be read.
    Io { path: PathBuf, source: io::Error },
    /// `global-metadata.dat` is not the supported container.
    Metadata { detail: String },
    /// `GameAssembly.dll` does not contain the expected decoder.
    Assembly { detail: String },
    /// The decoder routine failed while running.
    Decoder { detail: String },
    /// The decoder's fixed block test produced unexpected bytes.
    SelfTestFailed,
    /// The key literal is not 16 bytes.
    LiteralLength { found: u32 },
    /// A decoded range falls outside the metadata payload.
    MetadataRange {
        offset: usize,
        length: usize,
        available: usize,
    },
}

impl fmt::Display for KeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EnvironmentNotUnicode => write!(
                formatter,
                "{KEY_ENV} is not valid Unicode; use a {KEY_LENGTH}-byte ASCII key"
            ),
            Self::EnvironmentLength { length } => write!(
                formatter,
                "{KEY_ENV} must contain exactly {KEY_LENGTH} bytes (found {length})"
            ),
            Self::MissingFile { path } => write!(
                formatter,
                "could not find {}; set {KEY_ENV} to the {KEY_LENGTH}-byte key or restore \
                 the game files",
                path.display()
            ),
            Self::Io { path, source } => {
                write!(formatter, "could not read {}: {source}", path.display())
            }
            Self::Metadata { detail } => {
                write!(formatter, "invalid global-metadata.dat: {detail}")
            }
            Self::Assembly { detail } => {
                write!(formatter, "invalid GameAssembly.dll: {detail}")
            }
            Self::Decoder { detail } => {
                write!(formatter, "the game's metadata decoder failed: {detail}")
            }
            Self::SelfTestFailed => formatter.write_str(
                "the game's metadata decoder failed its block test; this build is unsupported",
            ),
            Self::LiteralLength { found } => write!(
                formatter,
                "the metadata key literal is {found} bytes; expected {KEY_LENGTH}"
            ),
            Self::MetadataRange {
                offset,
                length,
                available,
            } => write!(
                formatter,
                "the metadata range {offset}..{} is outside the {available}-byte payload",
                offset.saturating_add(*length)
            ),
        }
    }
}

impl error::Error for KeyError {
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

    struct FakeEnvironment(HashMap<String, std::ffi::OsString>);

    impl FakeEnvironment {
        fn empty() -> Self {
            Self(HashMap::new())
        }

        fn with(value: &str) -> Self {
            Self(HashMap::from([(
                KEY_ENV.to_owned(),
                std::ffi::OsString::from(value),
            )]))
        }
    }

    impl Environment for FakeEnvironment {
        fn var_os(&self, name: &str) -> Option<std::ffi::OsString> {
            self.0.get(name).cloned()
        }
    }

    fn synthetic_pe() -> Vec<u8> {
        let pe_offset = 0x80usize;
        let mut image = vec![0_u8; 0x600];
        image[0..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&(pe_offset as u32).to_le_bytes());
        image[pe_offset..pe_offset + 4].copy_from_slice(b"PE\0\0");
        image[pe_offset + 6..pe_offset + 8].copy_from_slice(&1_u16.to_le_bytes());
        image[pe_offset + 20..pe_offset + 22].copy_from_slice(&0xf0_u16.to_le_bytes());

        let section_table = pe_offset + 24 + 0xf0;
        let section = &mut image[section_table..section_table + 40];
        section[0..8].copy_from_slice(b".text\0\0\0");
        section[8..12].copy_from_slice(&0x400_u32.to_le_bytes());
        section[12..16].copy_from_slice(&0x1000_u32.to_le_bytes());
        section[16..20].copy_from_slice(&0x400_u32.to_le_bytes());
        section[20..24].copy_from_slice(&0x200_u32.to_le_bytes());

        image[0x200..0x206].copy_from_slice(&[0x81, 0x39, 0xda, 0xfe, 0x57, 0x13]);
        image[0x206] = 0xe8;
        let relative: i32 = 0x1100 - 0x1006 - 5;
        image[0x207..0x20b].copy_from_slice(&relative.to_le_bytes());
        image[0x300..0x304].copy_from_slice(&[0x41, 0x8b, 0x84, 0x86]);
        image[0x304..0x308].copy_from_slice(&0x1234_u32.to_le_bytes());
        image[0x308] = 0xc3;
        image
    }

    fn synthetic_metadata(key: &[u8; 16]) -> Vec<u8> {
        let payload_length = 700_000usize;
        let mut metadata = vec![0_u8; 0x148 + payload_length];
        metadata[0..4].copy_from_slice(&0x1357_FEDAu32.to_le_bytes());
        metadata[4..8].copy_from_slice(&(payload_length as u32).to_le_bytes());
        let payload = &mut metadata[0x148..];
        payload[0..20].copy_from_slice(&metadata::SELF_TEST);
        payload[20..24].copy_from_slice(&100_000_u32.to_le_bytes()); // literal count
        payload[24..28].copy_from_slice(&1_000_u32.to_le_bytes()); // literal data offset
        let literal_offset =
            u32::from_le_bytes(payload[16..20].try_into().expect("four bytes")) as usize;
        let entry = 8 + literal_offset + metadata::LITERAL_INDEX as usize * 8;
        payload[entry..entry + 4].copy_from_slice(&KEY_BYTES.to_le_bytes());
        payload[entry + 4..entry + 8].copy_from_slice(&0_u32.to_le_bytes());
        let key_at = 8 + 1_000;
        payload[key_at..key_at + 16].copy_from_slice(key);
        metadata
    }

    const KEY_BYTES: u32 = 16;

    #[test]
    fn uses_a_valid_environment_override() {
        let key = resolve_key(
            Path::new("Z:/missing-game"),
            &FakeEnvironment::with("0123456789abcdef"),
        )
        .expect("key from environment");

        assert_eq!(key.as_bytes(), b"0123456789abcdef");
        assert_eq!(
            key.fingerprint(),
            format!("{:x}", Sha256::digest(b"0123456789abcdef"))
        );
        assert_eq!(format!("{key:?}"), "UnityKey(<redacted>)");
    }

    #[test]
    fn rejects_environment_values_of_the_wrong_length() {
        for value in ["", "0123456789abcde", "0123456789abcdefg"] {
            let error = resolve_key(Path::new("Z:/missing-game"), &FakeEnvironment::with(value))
                .expect_err("wrong length");
            assert!(matches!(error, KeyError::EnvironmentLength { .. }));
            let message = error.to_string();
            assert!(message.contains(KEY_ENV), "{message}");
            if !value.is_empty() {
                assert!(!message.contains(value), "the error leaked the value");
            }
        }
    }

    #[test]
    fn reports_missing_derivation_files_with_the_override_hint() {
        let temp = TempDir::new().expect("temp directory");

        let error =
            resolve_key(temp.path(), &FakeEnvironment::empty()).expect_err("no metadata file");

        assert!(matches!(error, KeyError::MissingFile { .. }));
        let message = error.to_string();
        assert!(message.contains("global-metadata.dat"), "{message}");
        assert!(message.contains(KEY_ENV), "{message}");
    }

    #[test]
    fn derives_the_key_from_a_synthetic_container_and_decoder() {
        let key: [u8; 16] = *b"0123456789abcdef";
        let metadata = synthetic_metadata(&key);
        let assembly = synthetic_pe();

        let resolved = derive_key(&metadata, &assembly).expect("derive key");

        assert_eq!(resolved.as_bytes(), &key);
        assert_eq!(resolved.fingerprint(), format!("{:x}", Sha256::digest(key)));
        assert!(!format!("{resolved:?}").contains("0123456789abcdef"));
    }

    #[test]
    fn reports_a_decoder_self_test_mismatch() {
        let key: [u8; 16] = *b"0123456789abcdef";
        let mut metadata = synthetic_metadata(&key);
        metadata[0x148] ^= 0xff;

        let error = derive_key(&metadata, &synthetic_pe()).expect_err("self test fails");

        assert!(matches!(error, KeyError::SelfTestFailed));
        assert!(error.to_string().contains("block test"));
    }

    #[test]
    fn reports_a_literal_of_the_wrong_length() {
        let key: [u8; 16] = *b"0123456789abcdef";
        let mut metadata = synthetic_metadata(&key);
        let literal_offset = u32::from_le_bytes(
            metadata[0x148 + 16..0x148 + 20]
                .try_into()
                .expect("four bytes"),
        ) as usize;
        let entry = 0x148 + 8 + literal_offset + metadata::LITERAL_INDEX as usize * 8;
        metadata[entry..entry + 4].copy_from_slice(&15_u32.to_le_bytes());

        let error = derive_key(&metadata, &synthetic_pe()).expect_err("wrong literal length");

        assert!(matches!(error, KeyError::LiteralLength { found: 15 }));
    }

    #[test]
    fn rejects_a_malformed_metadata_container() {
        let mut metadata = vec![0_u8; 0x148];
        let error = derive_key(&metadata, &synthetic_pe()).expect_err("bad magic");
        assert!(matches!(error, KeyError::Metadata { .. }));

        metadata[0..4].copy_from_slice(&0x1357_FEDAu32.to_le_bytes());
        metadata[4..8].copy_from_slice(&1_u32.to_le_bytes());
        let error = derive_key(&metadata, &synthetic_pe()).expect_err("bad length");
        assert!(matches!(error, KeyError::Metadata { .. }));
    }

    #[test]
    fn rejects_an_assembly_that_does_not_contain_the_decoder() {
        let key: [u8; 16] = *b"0123456789abcdef";
        let metadata = synthetic_metadata(&key);

        let error = derive_key(&metadata, b"not a dll").expect_err("bad assembly");

        assert!(matches!(error, KeyError::Assembly { .. }));
        assert!(error.to_string().contains("GameAssembly.dll"));
    }

    #[test]
    fn rejects_an_assembly_without_the_decoder_signature() {
        let key: [u8; 16] = *b"0123456789abcdef";
        let metadata = synthetic_metadata(&key);
        let mut assembly = synthetic_pe();
        assembly[0x200] = 0;

        let error = derive_key(&metadata, &assembly).expect_err("no signature");

        assert!(matches!(error, KeyError::Assembly { .. }));
    }
}
