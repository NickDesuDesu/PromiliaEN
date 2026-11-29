//! Read the VString pool that supplies every translated string.
//!
//! The decoded pool payload starts with a length (`hash_size`) followed by a
//! 20-byte header at that offset and then two tables: absolute offsets into the
//! string data and the string data itself. Offsets are stored as absolute
//! positions in the wrapped archive, so this reader adds the 4120-byte wrapper
//! header when converting them.

use std::error;
use std::fmt;

use crate::codec::WRAPPED_HEADER_SIZE;

/// Length of the pool header that starts at `hash_size`.
const POOL_HEADER_SIZE: usize = 20;

/// A VString pool parsed from a decoded archive payload.
#[derive(Debug)]
pub struct Pool<'a> {
    payload: &'a [u8],
    offsets: usize,
    strings: usize,
    count: usize,
}

impl<'a> Pool<'a> {
    /// Parse a decoded pool payload.
    pub fn parse(payload: &'a [u8]) -> Result<Self, PoolError> {
        if payload.len() < 4 {
            return Err(PoolError::Truncated {
                offset: 0,
                needed: 4,
                available: payload.len(),
            });
        }
        let hash_size =
            u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
        let header_end = hash_size
            .checked_add(POOL_HEADER_SIZE)
            .ok_or(PoolError::BadLayout {
                detail: "hash size overflows the pool header".to_owned(),
            })?;
        if header_end > payload.len() {
            return Err(PoolError::Truncated {
                offset: hash_size,
                needed: POOL_HEADER_SIZE,
                available: payload.len().saturating_sub(hash_size),
            });
        }

        let total = read_u32(payload, hash_size) as u64;
        let start = read_u32(payload, hash_size + 4) as u64;
        let offsets = read_u32(payload, hash_size + 8) as u64;
        let strings = read_u32(payload, hash_size + 12) as u64;
        let count = read_u32(payload, hash_size + 16) as u64;
        let archive_length = (WRAPPED_HEADER_SIZE as u64)
            .checked_add(payload.len() as u64)
            .ok_or_else(|| PoolError::BadLayout {
                detail: "pool is too large".to_owned(),
            })?;
        let expected_start = WRAPPED_HEADER_SIZE as u64 + hash_size as u64;

        if start != expected_start {
            return Err(PoolError::BadLayout {
                detail: format!("header starts at {start}, expected {expected_start}"),
            });
        }
        if total != archive_length - start {
            return Err(PoolError::BadLayout {
                detail: format!(
                    "declared length {total} does not match the {} remaining bytes",
                    archive_length - start
                ),
            });
        }
        let expected_offsets = start + POOL_HEADER_SIZE as u64;
        if offsets != expected_offsets {
            return Err(PoolError::BadLayout {
                detail: format!("offset table starts at {offsets}, expected {expected_offsets}"),
            });
        }
        let table_end = offsets
            .checked_add(count.checked_mul(4).ok_or_else(|| PoolError::BadLayout {
                detail: "string count is too large".to_owned(),
            })?)
            .ok_or_else(|| PoolError::BadLayout {
                detail: "offset table overflows".to_owned(),
            })?;
        if strings != table_end {
            return Err(PoolError::BadLayout {
                detail: format!("string data starts at {strings}, expected {table_end}"),
            });
        }
        if strings > archive_length {
            return Err(PoolError::BadLayout {
                detail: "string data starts past the end of the archive".to_owned(),
            });
        }

        Ok(Self {
            payload,
            offsets: usize::try_from(offsets - WRAPPED_HEADER_SIZE as u64).map_err(|_| {
                PoolError::BadLayout {
                    detail: "offset table is outside the payload".to_owned(),
                }
            })?,
            strings: usize::try_from(strings - WRAPPED_HEADER_SIZE as u64).map_err(|_| {
                PoolError::BadLayout {
                    detail: "string data is outside the payload".to_owned(),
                }
            })?,
            count: usize::try_from(count).map_err(|_| PoolError::BadLayout {
                detail: "string count is too large".to_owned(),
            })?,
        })
    }

    /// Number of strings in the pool.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The decoded string for `key`, or an empty string for a negative entry.
    pub fn text(&self, key: u32) -> Result<&'a str, PoolError> {
        let key = key as usize;
        if key >= self.count {
            return Err(PoolError::KeyOutOfRange {
                key,
                count: self.count,
            });
        }
        let table_at = self.offsets + key * 4;
        if table_at + 4 > self.payload.len() {
            return Err(PoolError::Truncated {
                offset: table_at,
                needed: 4,
                available: self.payload.len().saturating_sub(table_at),
            });
        }
        let absolute = read_u32(self.payload, table_at) as u64;
        let archive_length = WRAPPED_HEADER_SIZE as u64 + self.payload.len() as u64;
        if absolute < WRAPPED_HEADER_SIZE as u64 || absolute + 4 > archive_length {
            return Err(PoolError::StringOffsetOutOfRange {
                key,
                offset: absolute,
            });
        }
        let at = usize::try_from(absolute - WRAPPED_HEADER_SIZE as u64).expect("fits the payload");
        if at + 4 > self.payload.len() {
            return Err(PoolError::Truncated {
                offset: at,
                needed: 4,
                available: self.payload.len().saturating_sub(at),
            });
        }
        let size = i32::from_le_bytes([
            self.payload[at],
            self.payload[at + 1],
            self.payload[at + 2],
            self.payload[at + 3],
        ]);
        if size < 0 {
            return Ok("");
        }
        let size = size as usize;
        let end = at + 4 + size;
        if end > self.payload.len() {
            return Err(PoolError::Truncated {
                offset: at + 4,
                needed: size,
                available: self.payload.len().saturating_sub(at + 4),
            });
        }
        std::str::from_utf8(&self.payload[at + 4..end]).map_err(|_| PoolError::InvalidUtf8 { key })
    }

    /// The stored string count, useful for identity checks.
    pub fn table_len(&self) -> usize {
        self.strings - self.offsets
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// A VString pool with an unsupported or damaged layout.
#[derive(Debug)]
pub enum PoolError {
    /// The payload ended before a header, table entry, or string.
    Truncated {
        offset: usize,
        needed: usize,
        available: usize,
    },
    /// Header fields disagree with the payload length.
    BadLayout { detail: String },
    /// A string key is outside the pool.
    KeyOutOfRange { key: usize, count: usize },
    /// A string offset points outside the archive.
    StringOffsetOutOfRange { key: usize, offset: u64 },
    /// A string is not valid UTF-8.
    InvalidUtf8 { key: usize },
}

impl fmt::Display for PoolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated {
                offset,
                needed,
                available,
            } => write!(
                formatter,
                "truncated VString pool: needed {needed} bytes at offset {offset}, \
                 but only {available} remain"
            ),
            Self::BadLayout { detail } => write!(formatter, "invalid VString pool: {detail}"),
            Self::KeyOutOfRange { key, count } => {
                write!(
                    formatter,
                    "VString key {key} is outside the pool of {count}"
                )
            }
            Self::StringOffsetOutOfRange { key, offset } => write!(
                formatter,
                "VString {key} points to offset {offset}, outside the archive"
            ),
            Self::InvalidUtf8 { key } => {
                write!(formatter, "VString {key} is not valid UTF-8")
            }
        }
    }
}

impl error::Error for PoolError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a decoded pool payload with the given strings. A string of `None`
    /// is stored as a negative-length entry, which reads back as empty.
    fn build_pool(hash_size: usize, strings: &[Option<&str>]) -> Vec<u8> {
        assert!(hash_size >= 4);
        let count = strings.len();
        let string_bytes = strings
            .iter()
            .map(|text| 4 + text.map_or(0, |value| value.len()))
            .sum::<usize>();
        let payload_length = hash_size + POOL_HEADER_SIZE + count * 4 + string_bytes;
        let mut payload = vec![0_u8; payload_length];
        payload[0..4].copy_from_slice(&(hash_size as u32).to_le_bytes());

        let header = hash_size;
        let start = WRAPPED_HEADER_SIZE + header;
        let offsets = start + POOL_HEADER_SIZE;
        let strings_at = offsets + count * 4;
        payload[header..header + 4]
            .copy_from_slice(&((payload_length - header) as u32).to_le_bytes());
        payload[header + 4..header + 8].copy_from_slice(&(start as u32).to_le_bytes());
        payload[header + 8..header + 12].copy_from_slice(&(offsets as u32).to_le_bytes());
        payload[header + 12..header + 16].copy_from_slice(&(strings_at as u32).to_le_bytes());
        payload[header + 16..header + 20].copy_from_slice(&(count as u32).to_le_bytes());

        let mut cursor = header + POOL_HEADER_SIZE + count * 4;
        for (index, text) in strings.iter().enumerate() {
            let table = header + POOL_HEADER_SIZE + index * 4;
            payload[table..table + 4]
                .copy_from_slice(&((WRAPPED_HEADER_SIZE + cursor) as u32).to_le_bytes());
            match text {
                Some(value) => {
                    payload[cursor..cursor + 4]
                        .copy_from_slice(&(value.len() as i32).to_le_bytes());
                    payload[cursor + 4..cursor + 4 + value.len()].copy_from_slice(value.as_bytes());
                    cursor += 4 + value.len();
                }
                None => {
                    payload[cursor..cursor + 4].copy_from_slice(&(-1_i32).to_le_bytes());
                    cursor += 4;
                }
            }
        }
        assert_eq!(cursor, payload_length);
        payload
    }

    const POOL_ASSET: &str = "Assets/ResourcesAssets/Config/VString/vstring.bytes";

    #[test]
    fn reads_strings_by_key() {
        let payload = build_pool(
            16,
            &[
                Some(""),
                Some(POOL_ASSET),
                Some("こんにちは"),
                Some("進捗 {0}%"),
            ],
        );

        let pool = Pool::parse(&payload).expect("parse pool");

        assert_eq!(pool.count(), 4);
        assert_eq!(pool.text(0).expect("text 0"), "");
        assert_eq!(pool.text(1).expect("identity"), POOL_ASSET);
        assert_eq!(pool.text(2).expect("text 2"), "こんにちは");
        assert_eq!(pool.text(3).expect("text 3"), "進捗 {0}%");
    }

    #[test]
    fn negative_length_entries_read_as_empty_strings() {
        let payload = build_pool(8, &[None, Some("present")]);

        let pool = Pool::parse(&payload).expect("parse pool");

        assert_eq!(pool.text(0).expect("empty entry"), "");
        assert_eq!(pool.text(1).expect("present entry"), "present");
    }

    #[test]
    fn rejects_a_key_outside_the_pool() {
        let payload = build_pool(8, &[Some("one")]);
        let pool = Pool::parse(&payload).expect("parse pool");

        let error = pool.text(1).expect_err("key is outside the pool");

        assert!(matches!(
            error,
            PoolError::KeyOutOfRange { key: 1, count: 1 }
        ));
        assert!(error.to_string().contains("outside the pool"));
    }

    #[test]
    fn rejects_a_header_that_does_not_match_the_payload() {
        let mut payload = build_pool(8, &[Some("one")]);
        // The offset table must directly follow the header.
        payload[8 + 8..8 + 12].copy_from_slice(&9999_u32.to_le_bytes());

        let error = Pool::parse(&payload).expect_err("offset table is misplaced");

        assert!(matches!(error, PoolError::BadLayout { .. }));
        assert!(error.to_string().contains("offset table"), "{error}");
    }

    #[test]
    fn rejects_a_truncated_header() {
        let payload = vec![0_u8; 2];

        let error = Pool::parse(&payload).expect_err("payload is too short");

        assert!(matches!(error, PoolError::Truncated { .. }));
    }

    #[test]
    fn rejects_a_string_offset_outside_the_archive() {
        let mut payload = build_pool(8, &[Some("one")]);
        let count = payload.len();
        let table = 8 + POOL_HEADER_SIZE;
        payload[table..table + 4].copy_from_slice(&((count + 100) as u32).to_le_bytes());

        let pool = Pool::parse(&payload).expect("parse pool");
        let error = pool.text(0).expect_err("offset is outside the payload");

        assert!(matches!(
            error,
            PoolError::StringOffsetOutOfRange { key: 0, .. }
        ));
    }

    #[test]
    fn rejects_string_data_that_is_not_utf8() {
        let mut payload = build_pool(8, &[Some("abc")]);
        let string_at = payload.len() - 3;
        payload[string_at] = 0xff;

        let pool = Pool::parse(&payload).expect("parse pool");
        let error = pool.text(0).expect_err("string is not UTF-8");

        assert!(matches!(error, PoolError::InvalidUtf8 { key: 0 }));
        assert!(error.to_string().contains("UTF-8"));
    }
}
