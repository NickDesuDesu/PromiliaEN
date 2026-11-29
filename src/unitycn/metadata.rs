//! Decode the IL2CPP metadata block that holds the UnityCN key.
//!
//! `global-metadata.dat` is a `0x1357FEDA` container. Its payload is encoded
//! by the game's own generated decoder, so the key literal is read by running
//! that decoder through [`super::cpu`] and then following the decoded header's
//! literal table. Only a few 64-byte blocks are decoded; the rest of the
//! metadata is never expanded.

use super::KeyError;
use super::cpu::Cpu;
use super::pe::Image;

const CONTAINER_MAGIC: u32 = 0x1357_FEDA;
const CONTAINER_HEADER: usize = 0x148;
const TABLE_A: std::ops::Range<usize> = 0x008..0x108;
const TABLE_B: std::ops::Range<usize> = 0x108..0x148;
const BLOCK: usize = 64;
pub(crate) const SELF_TEST: [u8; 20] = [
    0x43, 0x4f, 0x44, 0x45, 0x50, 0x48, 0x49, 0x4c, 0xaf, 0x1b, 0xb1, 0xfa, 0x1f, 0x00, 0x00, 0x00,
    0x00, 0x01, 0x00, 0x00,
];
/// Index of the 16-byte UnityCN key in the decoded literal table.
pub(crate) const LITERAL_INDEX: u32 = 83_277;

/// Run the game's decoder and return the 16-byte key.
pub(crate) fn decode_key(metadata: &[u8], assembly: &[u8]) -> Result<[u8; 16], KeyError> {
    let payload = container_payload(metadata)?;
    let image = Image::parse(assembly).map_err(|error| KeyError::Assembly {
        detail: error.to_string(),
    })?;
    let decoder = image.locate_decoder().map_err(|error| KeyError::Assembly {
        detail: error.to_string(),
    })?;
    let cpu =
        Cpu::new(&metadata[TABLE_A], &metadata[TABLE_B]).map_err(|error| KeyError::Decoder {
            detail: error.to_string(),
        })?;

    let self_test = decode_range(payload, &cpu, &image, decoder.func_rva, 0, SELF_TEST.len())?;
    if self_test != SELF_TEST {
        return Err(KeyError::SelfTestFailed);
    }

    let header = decode_range(payload, &cpu, &image, decoder.func_rva, 8, 20)?;
    let literal_offset = read_u32(&header, 8)?;
    let data_offset = read_u32(&header, 16)?;
    let entry_offset = 8_u64 + u64::from(literal_offset) + u64::from(LITERAL_INDEX) * 8;
    let entry_offset = usize::try_from(entry_offset).map_err(|_| KeyError::Metadata {
        detail: "the literal table offset is too large".to_owned(),
    })?;
    let entry = decode_range(payload, &cpu, &image, decoder.func_rva, entry_offset, 8)?;
    let length = read_u32(&entry, 0)?;
    if length != 16 {
        return Err(KeyError::LiteralLength { found: length });
    }
    let data_index = read_u32(&entry, 4)?;
    let key_offset = 8_u64 + u64::from(data_offset) + u64::from(data_index);
    let key_offset = usize::try_from(key_offset).map_err(|_| KeyError::Metadata {
        detail: "the literal data offset is too large".to_owned(),
    })?;
    let key = decode_range(payload, &cpu, &image, decoder.func_rva, key_offset, 16)?;
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&key);
    Ok(bytes)
}

fn container_payload(metadata: &[u8]) -> Result<&[u8], KeyError> {
    if metadata.len() < CONTAINER_HEADER {
        return Err(KeyError::Metadata {
            detail: "the file is shorter than its container header".to_owned(),
        });
    }
    let magic = u32::from_le_bytes(metadata[0..4].try_into().expect("four bytes"));
    if magic != CONTAINER_MAGIC {
        return Err(KeyError::Metadata {
            detail: "the container signature is missing".to_owned(),
        });
    }
    let payload_length =
        u32::from_le_bytes(metadata[4..8].try_into().expect("four bytes")) as usize;
    if payload_length.checked_add(CONTAINER_HEADER) != Some(metadata.len()) {
        return Err(KeyError::Metadata {
            detail: "the declared payload length does not match the file".to_owned(),
        });
    }
    Ok(&metadata[CONTAINER_HEADER..])
}

fn decode_range(
    payload: &[u8],
    cpu: &Cpu,
    image: &Image<'_>,
    func_rva: u32,
    offset: usize,
    length: usize,
) -> Result<Vec<u8>, KeyError> {
    let end = offset.checked_add(length).ok_or(KeyError::MetadataRange {
        offset,
        length,
        available: payload.len(),
    })?;
    if end > payload.len() {
        return Err(KeyError::MetadataRange {
            offset,
            length,
            available: payload.len(),
        });
    }
    let start = offset / BLOCK * BLOCK;
    let padded_end = end
        .checked_add(BLOCK - 1)
        .map(|end| end / BLOCK * BLOCK)
        .unwrap_or(payload.len())
        .min(payload.len());
    let mut buffer = payload[start..padded_end].to_vec();
    for block in (0..buffer.len()).step_by(BLOCK) {
        let count = (buffer.len() - block).min(BLOCK) as u64;
        cpu.run(image, &mut buffer[block..], func_rva, count)
            .map_err(|error| KeyError::Decoder {
                detail: error.to_string(),
            })?;
    }
    Ok(buffer[offset - start..offset - start + length].to_vec())
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, KeyError> {
    let bytes = bytes.get(offset..offset + 4).ok_or(KeyError::Metadata {
        detail: "the decoded literal table is truncated".to_owned(),
    })?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn self_test_bytes() -> [u8; 20] {
        SELF_TEST
    }
}
