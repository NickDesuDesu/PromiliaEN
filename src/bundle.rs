//! Read and rebuild the UnityFS bundles used by the game's asset packs.
//!
//! Only the layout the supported game revision uses is accepted: LZ4 (or
//! uncompressed) blocks, an optional UnityCN header and block cipher, and a
//! single-node directory. Rebuilding recompresses the block payload with LZ4
//! literals, preserves the header and codec settings, updates the bundle size
//! and info table, and writes a correctly aligned node entry.

use std::fmt;

use aes::Aes128;
use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockEncrypt, KeyInit};

use crate::unitycn::UnityKey;

/// Largest supported expanded bundle payload.
pub const BUNDLE_LIMIT: usize = 16 * 1024 * 1024;
/// Marker used by the UnityCN header cipher.
const UNITYCN_SIGNATURE: &[u8; 16] = b"#$manjuuunity*!@";

/// One compressed block in the bundle's info table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// Uncompressed size.
    pub size: u32,
    /// Stored size.
    pub compressed: u32,
    /// Per-block flags (bit 0x100 marks the UnityCN block cipher).
    pub flags: u16,
}

/// One file node in the bundle directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Offset inside the concatenated payload.
    pub offset: u64,
    /// Node size.
    pub size: u64,
    /// Node flags.
    pub flags: u32,
    /// Node name.
    pub name: String,
}

/// A parsed UnityFS bundle.
#[derive(Debug)]
pub struct Bundle {
    header: Vec<u8>,
    length_offset: usize,
    flags: u32,
    content_hash: [u8; 16],
    blocks: Vec<Block>,
    nodes: Vec<Node>,
    cipher: Option<BlockCipher>,
    payload: Vec<u8>,
}

impl Bundle {
    /// Parse a bundle, optionally with the UnityCN key for encrypted blocks.
    pub fn parse(raw: &[u8], key: Option<&UnityKey>) -> Result<Self, BundleError> {
        let mut reader = Reader::new(raw);
        if reader.cstring()? != b"UnityFS" {
            return Err(BundleError::BadSignature);
        }
        let version = reader.u32_be()?;
        if version != 7 && version != 8 {
            return Err(BundleError::UnsupportedVersion { version });
        }
        reader.cstring()?; // Unity version.
        reader.cstring()?; // Unity revision.
        let length_offset = reader.position();
        let declared = reader.u64_be()?;
        if declared != raw.len() as u64 {
            return Err(BundleError::BadLength {
                declared,
                actual: raw.len(),
            });
        }
        let info_size = reader.u32_be()? as usize;
        let info_expanded = reader.u32_be()? as usize;
        let flags = reader.u32_be()?;
        if flags & 0x1080 != 0 {
            return Err(BundleError::UnsupportedFlags { flags });
        }
        if info_expanded > BUNDLE_LIMIT {
            return Err(BundleError::LimitExceeded {
                size: info_expanded,
            });
        }

        let cipher = if flags & 0x400 != 0 {
            let key = key.ok_or(BundleError::KeyRequired)?;
            let header = reader.take(70)?;
            Some(BlockCipher::new(header, key)?)
        } else {
            None
        };
        reader.align(16)?;
        let header_end = reader.position();
        let header = raw[..header_end].to_vec();

        let info_bytes = reader.take(info_size)?;
        let info_expanded = expand(info_bytes, info_expanded, flags)?;
        let mut info = Reader::new(&info_expanded);
        let mut content_hash = [0_u8; 16];
        content_hash.copy_from_slice(info.take(16)?);
        let block_count = info.u32_be()? as usize;
        if block_count == 0 || block_count > 1024 {
            return Err(BundleError::BadInfo {
                detail: format!("invalid block count {block_count}"),
            });
        }
        let mut blocks = Vec::with_capacity(block_count);
        for _ in 0..block_count {
            blocks.push(Block {
                size: info.u32_be()?,
                compressed: info.u32_be()?,
                flags: info.u16_be()?,
            });
        }
        let node_count = info.u32_be()? as usize;
        if node_count == 0 || node_count > 64 {
            return Err(BundleError::BadInfo {
                detail: format!("invalid directory count {node_count}"),
            });
        }
        let mut nodes = Vec::with_capacity(node_count);
        for index in 0..node_count {
            let offset = info.u64_be()?;
            let size = info.u64_be()?;
            let flags = info.u32_be()?;
            let name =
                String::from_utf8(info.cstring()?.to_vec()).map_err(|_| BundleError::BadInfo {
                    detail: format!("node {index} has a non-UTF-8 name"),
                })?;
            nodes.push(Node {
                offset,
                size,
                flags,
                name,
            });
        }
        if info.remaining() != 0 {
            return Err(BundleError::BadInfo {
                detail: "unexpected data after the directory".to_owned(),
            });
        }

        if flags & 0x200 != 0 {
            reader.align(16)?;
        }
        let mut total = 0_usize;
        let mut payload = Vec::new();
        for (index, block) in blocks.iter().enumerate() {
            let raw_block = reader.take(block.compressed as usize)?;
            if block.flags & 0x100 != 0 && cipher.is_none() {
                return Err(BundleError::KeyRequired);
            }
            let expanded = if block.flags & 0x100 != 0 {
                let cipher = cipher.as_ref().ok_or(BundleError::KeyRequired)?;
                cipher.apply(raw_block, index, false)?
            } else {
                raw_block.to_vec()
            };
            let block_payload = expand(&expanded, block.size as usize, u32::from(block.flags))
                .map_err(|error| match error {
                    BundleError::BadLz4 { detail } => BundleError::BadLz4 {
                        detail: format!("block {index}: {detail}"),
                    },
                    other => other,
                })?;
            total = total
                .checked_add(block_payload.len())
                .ok_or(BundleError::LimitExceeded { size: usize::MAX })?;
            if total > BUNDLE_LIMIT {
                return Err(BundleError::LimitExceeded { size: total });
            }
            payload.extend_from_slice(&block_payload);
        }
        if reader.remaining() != 0 {
            return Err(BundleError::TrailingData);
        }
        for (index, node) in nodes.iter().enumerate() {
            let end = node
                .offset
                .checked_add(node.size)
                .ok_or(BundleError::BadNode { index })?;
            if end > payload.len() as u64 {
                return Err(BundleError::BadNode { index });
            }
        }

        Ok(Self {
            header,
            length_offset,
            flags,
            content_hash,
            blocks,
            nodes,
            cipher,
            payload,
        })
    }

    /// The concatenated block payload.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Directory nodes.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Block table.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// Bundle flags.
    pub fn flags(&self) -> u32 {
        self.flags
    }

    /// Rebuild the bundle with a new payload, preserving its header, codec,
    /// and directory flags.
    pub fn rebuild(&self, payload: &[u8]) -> Result<Vec<u8>, BundleError> {
        let node = self.nodes.first().ok_or(BundleError::UnsupportedLayout {
            detail: "the bundle has no directory node".to_owned(),
        })?;
        let block_size = self.blocks.first().map(|block| block.size).unwrap_or(0);
        let codec = self.flags & 0x3f;
        let layout_supported = self.nodes.len() == 1
            && node.offset == 0
            && node.size == self.payload.len() as u64
            && self.content_hash.iter().all(|byte| *byte == 0)
            && (2..=3).contains(&codec)
            && !self.blocks.is_empty()
            && self
                .blocks
                .iter()
                .all(|block| block.flags == self.blocks[0].flags)
            && block_size > 0;
        if !layout_supported || payload.len() > BUNDLE_LIMIT {
            return Err(BundleError::UnsupportedLayout {
                detail: "the bundle is not a single-node LZ4 text bundle".to_owned(),
            });
        }
        if payload.is_empty() {
            return Err(BundleError::UnsupportedLayout {
                detail: "an empty payload cannot be rebuilt".to_owned(),
            });
        }

        let entry_flags = self.blocks[0].flags;
        let mut chunks = Vec::new();
        let mut directory = Vec::new();
        for (index, chunk) in payload.chunks(block_size as usize).enumerate() {
            let compressed = literals(chunk);
            let stored = if entry_flags & 0x100 != 0 {
                self.cipher
                    .as_ref()
                    .ok_or(BundleError::KeyRequired)?
                    .apply(&compressed, index, true)?
            } else {
                compressed
            };
            let mut entry = [0_u8; 10];
            entry[0..4].copy_from_slice(&(chunk.len() as u32).to_be_bytes());
            entry[4..8].copy_from_slice(&(stored.len() as u32).to_be_bytes());
            entry[8..10].copy_from_slice(&entry_flags.to_be_bytes());
            directory.extend_from_slice(&entry);
            chunks.push(stored);
        }

        let mut info = Vec::new();
        info.extend_from_slice(&self.content_hash);
        info.extend_from_slice(&(chunks.len() as u32).to_be_bytes());
        info.extend_from_slice(&directory);
        // Directory: node count, then offset, size, flags, and name.
        info.extend_from_slice(&1_u32.to_be_bytes());
        info.extend_from_slice(&0_u64.to_be_bytes());
        info.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        info.extend_from_slice(&node.flags.to_be_bytes());
        info.extend_from_slice(node.name.as_bytes());
        info.push(0);
        let info_block = literals(&info);

        let mut header = self.header.clone();
        let unaligned = header
            .len()
            .checked_add(info_block.len())
            .ok_or(BundleError::LimitExceeded { size: usize::MAX })?;
        let padding = if self.flags & 0x200 != 0 {
            (16 - unaligned % 16) % 16
        } else {
            0
        };
        let chunks_size = chunks
            .iter()
            .try_fold(0_usize, |total, chunk| total.checked_add(chunk.len()))
            .ok_or(BundleError::LimitExceeded { size: usize::MAX })?;
        let total = unaligned
            .checked_add(padding)
            .and_then(|size| size.checked_add(chunks_size))
            .ok_or(BundleError::LimitExceeded { size: usize::MAX })?;
        header[self.length_offset..self.length_offset + 8]
            .copy_from_slice(&(total as u64).to_be_bytes());
        header[self.length_offset + 8..self.length_offset + 12]
            .copy_from_slice(&(info_block.len() as u32).to_be_bytes());
        header[self.length_offset + 12..self.length_offset + 16]
            .copy_from_slice(&(info.len() as u32).to_be_bytes());

        let mut output = Vec::with_capacity(total);
        output.extend_from_slice(&header);
        output.extend_from_slice(&info_block);
        output.resize(output.len() + padding, 0);
        for chunk in chunks {
            output.extend_from_slice(&chunk);
        }
        debug_assert_eq!(output.len(), total);
        Ok(output)
    }
}

/// The UnityCN block cipher derived from the 70-byte bundle header block.
#[derive(Debug)]
struct BlockCipher {
    index: [u8; 16],
    inverse: [u8; 16],
    substitute: [u8; 16],
}

impl BlockCipher {
    fn new(header: &[u8], key: &UnityKey) -> Result<Self, BundleError> {
        if header.len() < 70 {
            return Err(BundleError::KeyMismatch);
        }
        if vector(header, 37, key)? != *UNITYCN_SIGNATURE {
            return Err(BundleError::KeyMismatch);
        }
        let encoded = vector(header, 4, key)?;
        let mut nibbles = [0_u8; 32];
        for (index, byte) in encoded.iter().enumerate() {
            nibbles[index * 2] = byte >> 4;
            nibbles[index * 2 + 1] = byte & 0x0f;
        }
        let mut index = [0_u8; 16];
        index.copy_from_slice(&nibbles[..16]);
        let mut seen = [false; 16];
        for value in index {
            if value >= 16 || seen[value as usize] {
                return Err(BundleError::BadCipher);
            }
            seen[value as usize] = true;
        }
        let mut inverse = [0_u8; 16];
        for (position, value) in index.iter().enumerate() {
            inverse[*value as usize] = position as u8;
        }
        let mut substitute = [0_u8; 16];
        for (i, slot) in substitute.iter_mut().enumerate() {
            *slot = nibbles[16 + (i % 4) * 4 + (i >> 2)];
        }
        Ok(Self {
            index,
            inverse,
            substitute,
        })
    }

    fn step(
        &self,
        bytes: &mut [u8],
        at: &mut usize,
        cursor: &mut u64,
        encrypt: bool,
    ) -> Result<u8, BundleError> {
        if *at >= bytes.len() {
            return Err(BundleError::Cipher {
                detail: "truncated UnityCN block".to_owned(),
            });
        }
        let base = u16::from(self.substitute[(*cursor & 3) as usize])
            + u16::from(self.substitute[4 + ((*cursor >> 2) & 3) as usize])
            + u16::from(self.substitute[8 + ((*cursor >> 4) & 3) as usize])
            + u16::from(self.substitute[12 + ((*cursor >> 6) & 3) as usize]);
        let input = bytes[*at];
        let lower = u16::from(input & 0x0f);
        let upper = u16::from(input >> 4);
        let output = if encrypt {
            self.inverse[((lower + base) & 15) as usize]
                | (self.inverse[((upper + base) & 15) as usize] << 4)
        } else {
            (self.index[lower as usize].wrapping_sub(base as u8) & 15)
                | ((self.index[upper as usize].wrapping_sub(base as u8) & 15) << 4)
        };
        bytes[*at] = output;
        *at += 1;
        *cursor += 1;
        Ok(if encrypt { input } else { output })
    }

    fn apply(
        &self,
        source: &[u8],
        start_block: usize,
        encrypt: bool,
    ) -> Result<Vec<u8>, BundleError> {
        let mut bytes = source.to_vec();
        let mut at = 0_usize;
        let mut block = start_block as u64;
        while at < bytes.len() {
            let mut cursor = block;
            let token = self.step(&mut bytes, &mut at, &mut cursor, encrypt)?;
            let mut literals = usize::from(token >> 4);
            if literals == 15 {
                loop {
                    let extra =
                        usize::from(self.step(&mut bytes, &mut at, &mut cursor, encrypt)?);
                    literals += extra;
                    if extra != 255 {
                        break;
                    }
                }
            }
            if at + literals > bytes.len() {
                return Err(BundleError::Cipher {
                    detail: "invalid UnityCN literal count".to_owned(),
                });
            }
            at += literals;
            if at == bytes.len() {
                break;
            }
            self.step(&mut bytes, &mut at, &mut cursor, encrypt)?;
            self.step(&mut bytes, &mut at, &mut cursor, encrypt)?;
            if token & 15 == 15 {
                while self.step(&mut bytes, &mut at, &mut cursor, encrypt)? == 255 {}
            }
            block += 1;
        }
        Ok(bytes)
    }
}

fn vector(header: &[u8], start: usize, key: &UnityKey) -> Result<[u8; 16], BundleError> {
    let mut block = GenericArray::clone_from_slice(&header[start + 16..start + 32]);
    Aes128::new(GenericArray::from_slice(key.as_bytes())).encrypt_block(&mut block);
    let mut output = [0_u8; 16];
    for (index, value) in output.iter_mut().enumerate() {
        *value = header[start + index] ^ block[index];
    }
    Ok(output)
}

fn expand(bytes: &[u8], size: usize, flags: u32) -> Result<Vec<u8>, BundleError> {
    if size > BUNDLE_LIMIT {
        return Err(BundleError::LimitExceeded { size });
    }
    match flags & 0x3f {
        0 => {
            if bytes.len() != size {
                return Err(BundleError::UnsupportedCompression {
                    detail: "an uncompressed block has the wrong length".to_owned(),
                });
            }
            Ok(bytes.to_vec())
        }
        2 | 3 => lz4(bytes, size),
        codec => Err(BundleError::UnsupportedCompression {
            detail: format!("compression codec {codec} is unsupported"),
        }),
    }
}

fn lz4(bytes: &[u8], size: usize) -> Result<Vec<u8>, BundleError> {
    let mut reader = Reader::new(bytes);
    let mut output = vec![0_u8; size];
    let mut at = 0_usize;
    while reader.remaining() > 0 {
        let token = reader.u8()?;
        let mut literals = usize::from(token >> 4);
        if literals == 15 {
            loop {
                let extra = reader.u8()?;
                literals += usize::from(extra);
                if extra != 255 {
                    break;
                }
            }
        }
        if at + literals > size {
            return Err(BundleError::BadLz4 {
                detail: "literal count exceeds the block".to_owned(),
            });
        }
        output[at..at + literals].copy_from_slice(reader.take(literals)?);
        at += literals;
        if reader.remaining() == 0 {
            break;
        }
        let gap = usize::from(reader.u16_le()?);
        let mut count = usize::from(token & 15);
        if count == 15 {
            loop {
                let extra = reader.u8()?;
                count += usize::from(extra);
                if extra != 255 {
                    break;
                }
            }
        }
        let count = count + 4;
        if gap == 0 || gap > at || at + count > size {
            return Err(BundleError::BadLz4 {
                detail: format!(
                    "match range is invalid (gap {gap}, count {count}, at {at}, size {size})"
                ),
            });
        }
        if gap >= count {
            let (front, back) = output.split_at_mut(at);
            back[..count].copy_from_slice(&front[at - gap..at - gap + count]);
        } else {
            for j in 0..count {
                output[at + j] = output[at - gap + j];
            }
        }
        at += count;
    }
    if at != size {
        return Err(BundleError::BadLz4 {
            detail: "output length does not match the block".to_owned(),
        });
    }
    Ok(output)
}

fn literals(bytes: &[u8]) -> Vec<u8> {
    let length = bytes.len();
    let mut output = Vec::with_capacity(length + length / 255 + 2);
    output.push(if length < 15 {
        (length as u8) << 4
    } else {
        0xf0
    });
    if length >= 15 {
        let mut remaining = length - 15;
        while remaining >= 255 {
            output.push(255);
            remaining -= 255;
        }
        output.push(remaining as u8);
    }
    output.extend_from_slice(bytes);
    output
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn position(&self) -> usize {
        self.at
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.at)
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], BundleError> {
        let available = self.remaining();
        if count > available {
            return Err(BundleError::Truncated {
                offset: self.at,
                needed: count,
                available,
            });
        }
        let start = self.at;
        self.at += count;
        Ok(&self.bytes[start..self.at])
    }

    fn u8(&mut self) -> Result<u8, BundleError> {
        Ok(self.take(1)?[0])
    }

    fn u16_be(&mut self) -> Result<u16, BundleError> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u16_le(&mut self) -> Result<u16, BundleError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32_be(&mut self) -> Result<u32, BundleError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64_be(&mut self) -> Result<u64, BundleError> {
        let bytes = self.take(8)?;
        Ok(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn cstring(&mut self) -> Result<&'a [u8], BundleError> {
        let length = self
            .bytes
            .get(self.at..)
            .and_then(|rest| rest.iter().position(|byte| *byte == 0))
            .ok_or_else(|| BundleError::BadInfo {
                detail: "unterminated string".to_owned(),
            })?;
        let value = self.take(length)?;
        self.take(1)?;
        Ok(value)
    }

    fn align(&mut self, multiple: usize) -> Result<(), BundleError> {
        let padding = (multiple - self.at % multiple) % multiple;
        self.take(padding).map(|_| ())
    }
}

/// A bundle that is not in the supported format.
#[derive(Debug)]
pub enum BundleError {
    /// The bundle does not start with the UnityFS signature.
    BadSignature,
    /// The bundle version is not 7 or 8.
    UnsupportedVersion { version: u32 },
    /// The declared bundle length does not match the input.
    BadLength { declared: u64, actual: usize },
    /// The bundle uses unsupported flag bits.
    UnsupportedFlags { flags: u32 },
    /// The bundle is larger than the supported limit.
    LimitExceeded { size: usize },
    /// The input ended before a field or block.
    Truncated {
        offset: usize,
        needed: usize,
        available: usize,
    },
    /// The info table or directory is malformed.
    BadInfo { detail: String },
    /// A node points outside the payload.
    BadNode { index: usize },
    /// There is unexpected data after the blocks.
    TrailingData,
    /// The bundle is encrypted and no key was supplied.
    KeyRequired,
    /// The key does not match the bundle header.
    KeyMismatch,
    /// The bundle header does not contain a valid cipher table.
    BadCipher,
    /// The UnityCN block cipher failed.
    Cipher { detail: String },
    /// A block uses an unsupported compression codec.
    UnsupportedCompression { detail: String },
    /// An LZ4 block is malformed.
    BadLz4 { detail: String },
    /// The bundle layout cannot be rebuilt.
    UnsupportedLayout { detail: String },
}

impl fmt::Display for BundleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadSignature => formatter.write_str("the file is not a UnityFS bundle"),
            Self::UnsupportedVersion { version } => {
                write!(formatter, "unsupported UnityFS version {version}")
            }
            Self::BadLength { declared, actual } => write!(
                formatter,
                "the bundle declares {declared} bytes but the input is {actual}"
            ),
            Self::UnsupportedFlags { flags } => {
                write!(formatter, "unsupported UnityFS flags 0x{flags:x}")
            }
            Self::LimitExceeded { size } => write!(
                formatter,
                "the bundle expands to {size} bytes, above the {BUNDLE_LIMIT}-byte limit"
            ),
            Self::Truncated {
                offset,
                needed,
                available,
            } => write!(
                formatter,
                "truncated UnityFS data: needed {needed} bytes at offset {offset}, \
                 but only {available} remain"
            ),
            Self::BadInfo { detail } => write!(formatter, "invalid UnityFS info: {detail}"),
            Self::BadNode { index } => {
                write!(formatter, "UnityFS node {index} points outside the payload")
            }
            Self::TrailingData => formatter.write_str("unexpected data after the UnityFS blocks"),
            Self::KeyRequired => {
                formatter.write_str("this bundle is encrypted; a UnityCN key is required")
            }
            Self::KeyMismatch => formatter.write_str("the UnityCN key does not match this bundle"),
            Self::BadCipher => {
                formatter.write_str("the bundle header has an invalid UnityCN cipher table")
            }
            Self::Cipher { detail } => write!(formatter, "UnityCN block error: {detail}"),
            Self::UnsupportedCompression { detail } => {
                write!(formatter, "unsupported UnityFS compression: {detail}")
            }
            Self::BadLz4 { detail } => write!(formatter, "invalid LZ4 block: {detail}"),
            Self::UnsupportedLayout { detail } => {
                write!(formatter, "unsupported UnityFS layout: {detail}")
            }
        }
    }
}

impl std::error::Error for BundleError {}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK_SIZE: usize = 4096;

    fn bytes(length: usize, seed: usize) -> Vec<u8> {
        (0..length)
            .map(|index| ((index.wrapping_mul(31).wrapping_add(seed)) % 251) as u8)
            .collect()
    }

    fn aes_block(key: &[u8; 16], data: &[u8]) -> [u8; 16] {
        let mut block = GenericArray::clone_from_slice(data);
        Aes128::new(GenericArray::from_slice(key)).encrypt_block(&mut block);
        let mut output = [0_u8; 16];
        output.copy_from_slice(&block);
        output
    }

    fn header(flags: u32) -> (Vec<u8>, usize) {
        let mut header = Vec::new();
        header.extend_from_slice(b"UnityFS\0");
        header.extend_from_slice(&7_u32.to_be_bytes());
        header.extend_from_slice(b"5.x.x\0");
        header.extend_from_slice(b"2022.3.61f1\0");
        let length_offset = header.len();
        header.extend_from_slice(&0_u64.to_be_bytes());
        header.extend_from_slice(&0_u32.to_be_bytes());
        header.extend_from_slice(&0_u32.to_be_bytes());
        header.extend_from_slice(&flags.to_be_bytes());
        (header, length_offset)
    }

    fn cipher_header(key: &UnityKey) -> ([u8; 70], BlockCipher) {
        let mut block = [0_u8; 70];
        for (index, byte) in block.iter_mut().enumerate() {
            *byte = (index.wrapping_mul(7).wrapping_add(3) % 251) as u8;
        }
        let mut nibbles = [0_u8; 32];
        for i in 0..16 {
            nibbles[i] = i as u8;
            nibbles[16 + i] = ((i * 7 + 3) % 16) as u8;
        }
        let mut desired = [0_u8; 16];
        for i in 0..16 {
            desired[i] = (nibbles[i * 2] << 4) | nibbles[i * 2 + 1];
        }
        let pad = aes_block(key.as_bytes(), &block[20..36]);
        for i in 0..16 {
            block[4 + i] = pad[i] ^ desired[i];
        }
        let pad = aes_block(key.as_bytes(), &block[53..69]);
        for i in 0..16 {
            block[37 + i] = pad[i] ^ UNITYCN_SIGNATURE[i];
        }
        let cipher = BlockCipher::new(&block, key).expect("build cipher");
        (block, cipher)
    }

    fn build(payload: &[u8], encrypted: Option<&UnityKey>) -> Vec<u8> {
        let flags = 0x202 | if encrypted.is_some() { 0x400 } else { 0 };
        let entry_flags: u16 = 2 | if encrypted.is_some() { 0x100 } else { 0 };
        let (mut header, length_offset) = header(flags);
        let cipher = encrypted.map(|key| {
            let (block, cipher) = cipher_header(key);
            header.extend_from_slice(&block);
            cipher
        });
        while header.len() % 16 != 0 {
            header.push(0);
        }

        let mut chunks = Vec::new();
        let mut directory = Vec::new();
        for (index, chunk) in payload.chunks(BLOCK_SIZE).enumerate() {
            let compressed = literals(chunk);
            let stored = match &cipher {
                Some(cipher) => cipher.apply(&compressed, index, true).expect("encrypt"),
                None => compressed,
            };
            let mut entry = [0_u8; 10];
            entry[0..4].copy_from_slice(&(chunk.len() as u32).to_be_bytes());
            entry[4..8].copy_from_slice(&(stored.len() as u32).to_be_bytes());
            entry[8..10].copy_from_slice(&entry_flags.to_be_bytes());
            directory.extend_from_slice(&entry);
            chunks.push(stored);
        }

        let mut info = vec![0_u8; 16];
        info.extend_from_slice(&(chunks.len() as u32).to_be_bytes());
        info.extend_from_slice(&directory);
        info.extend_from_slice(&1_u32.to_be_bytes());
        info.extend_from_slice(&0_u64.to_be_bytes());
        info.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        info.extend_from_slice(&0_u32.to_be_bytes());
        info.extend_from_slice(b"data\0");
        let info_block = literals(&info);
        let padding = (16 - (header.len() + info_block.len()) % 16) % 16;
        let total =
            header.len() + info_block.len() + padding + chunks.iter().map(Vec::len).sum::<usize>();
        header[length_offset..length_offset + 8].copy_from_slice(&(total as u64).to_be_bytes());
        header[length_offset + 8..length_offset + 12]
            .copy_from_slice(&(info_block.len() as u32).to_be_bytes());
        header[length_offset + 12..length_offset + 16]
            .copy_from_slice(&(info.len() as u32).to_be_bytes());
        let mut output = Vec::with_capacity(total);
        output.extend_from_slice(&header);
        output.extend_from_slice(&info_block);
        output.resize(output.len() + padding, 0);
        for chunk in chunks {
            output.extend_from_slice(&chunk);
        }
        output
    }

    #[test]
    fn round_trips_an_unencrypted_bundle() {
        let payload = bytes(10_000, 5);
        let raw = build(&payload, None);

        let parsed = Bundle::parse(&raw, None).expect("parse bundle");
        assert_eq!(parsed.payload(), payload);
        assert_eq!(parsed.nodes().len(), 1);
        assert_eq!(parsed.nodes()[0].name, "data");

        let updated = bytes(12_345, 9);
        let rebuilt = parsed.rebuild(&updated).expect("rebuild bundle");
        let reopened = Bundle::parse(&rebuilt, None).expect("reopen bundle");

        assert_eq!(reopened.payload(), updated);
        assert_eq!(reopened.nodes().len(), 1);
        assert_eq!(reopened.nodes()[0].offset, 0);
        assert_eq!(reopened.nodes()[0].size, updated.len() as u64);
    }

    #[test]
    fn round_trips_an_encrypted_bundle() {
        let key = UnityKey::from_bytes(*b"0123456789abcdef");
        let payload = bytes(9_000, 17);
        let raw = build(&payload, Some(&key));

        let error = Bundle::parse(&raw, None).expect_err("key is required");
        assert!(matches!(error, BundleError::KeyRequired));

        let wrong = UnityKey::from_bytes(*b"fedcba9876543210");
        let error = Bundle::parse(&raw, Some(&wrong)).expect_err("wrong key");
        assert!(matches!(error, BundleError::KeyMismatch));

        let parsed = Bundle::parse(&raw, Some(&key)).expect("parse bundle");
        assert_eq!(parsed.payload(), payload);

        let updated = bytes(11_111, 23);
        let rebuilt = parsed.rebuild(&updated).expect("rebuild encrypted bundle");
        let reopened = Bundle::parse(&rebuilt, Some(&key)).expect("reopen bundle");
        assert_eq!(reopened.payload(), updated);
        assert_eq!(reopened.nodes()[0].size, updated.len() as u64);
    }

    #[test]
    fn rebuild_requires_the_supported_layout() {
        let payload = bytes(1_000, 1);
        let raw = build(&payload, None);
        let mut parsed = Bundle::parse(&raw, None).expect("parse bundle");

        parsed.content_hash[0] = 1;
        let error = parsed.rebuild(&payload).expect_err("nonzero content hash");
        assert!(matches!(error, BundleError::UnsupportedLayout { .. }));

        let mut parsed = Bundle::parse(&raw, None).expect("parse bundle");
        parsed.nodes[0].offset = 1;
        let error = parsed.rebuild(&payload).expect_err("node offset");
        assert!(matches!(error, BundleError::UnsupportedLayout { .. }));
    }

    #[test]
    fn rejects_a_damaged_header() {
        let payload = bytes(500, 2);
        let raw = build(&payload, None);

        let mut bad = raw.clone();
        bad[0] = b'X';
        assert!(matches!(
            Bundle::parse(&bad, None),
            Err(BundleError::BadSignature)
        ));

        let mut bad = raw.clone();
        bad[8..12].copy_from_slice(&9_u32.to_be_bytes());
        assert!(matches!(
            Bundle::parse(&bad, None),
            Err(BundleError::UnsupportedVersion { version: 9 })
        ));

        let mut bad = raw.clone();
        bad[30..38].copy_from_slice(&1_u64.to_be_bytes());
        assert!(matches!(
            Bundle::parse(&bad, None),
            Err(BundleError::BadLength { .. })
        ));

        let error = Bundle::parse(&raw[..raw.len() - 10], None).expect_err("truncated");
        assert!(matches!(
            error,
            BundleError::BadLength { .. } | BundleError::Truncated { .. }
        ));
    }

    #[test]
    fn decodes_lz4_matches() {
        // One literal 'a', then a seven-byte match at distance one.
        let mut block = vec![0x13, b'a'];
        block.extend_from_slice(&1_u16.to_le_bytes());
        let decoded = lz4(&block, 8).expect("decode lz4");
        assert_eq!(decoded, b"aaaaaaaa");
    }

    #[test]
    fn rejects_a_damaged_lz4_block() {
        let error = lz4(&[0x13, b'a', 0, 0], 8).expect_err("gap is zero");
        assert!(matches!(error, BundleError::BadLz4 { .. }));
    }
}
