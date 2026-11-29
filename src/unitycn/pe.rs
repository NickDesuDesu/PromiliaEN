//! Read the parts of `GameAssembly.dll` that locate the metadata decoder.
//!
//! The game's own decoder routine is found by signature rather than by a
//! fixed address, so the same code works across supported builds. Counting is
//! done with checked bounds; a truncated or unrelated DLL produces a clear
//! error instead of a panic.

use std::fmt;

const CONTAINER_CHECK: [u8; 6] = [0x81, 0x39, 0xda, 0xfe, 0x57, 0x13];
const DISPATCH_LOAD: [u8; 4] = [0x41, 0x8b, 0x84, 0x86];

#[derive(Clone, Copy, Debug)]
struct Section {
    vsize: u32,
    vaddr: u32,
    rsize: u32,
    raw: u32,
}

/// A parsed PE image.
#[derive(Debug)]
pub(crate) struct Image<'a> {
    bytes: &'a [u8],
    sections: Vec<Section>,
}

/// RVA of the decoder and its dispatch table.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Decoder {
    pub(crate) func_rva: u32,
    #[allow(dead_code)]
    pub(crate) table_rva: u32,
}

impl<'a> Image<'a> {
    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, PeError> {
        if bytes.len() < 0x40 {
            return Err(PeError::Truncated);
        }
        if &bytes[0..2] != b"MZ" {
            return Err(PeError::NotPe);
        }
        let pe_offset = read_u32(bytes, 0x3c)? as usize;
        if bytes
            .get(pe_offset..pe_offset + 4)
            .ok_or(PeError::Truncated)?
            != b"PE\0\0"
        {
            return Err(PeError::NotPe);
        }
        let section_count = read_u16(bytes, pe_offset + 6)? as usize;
        let optional_size = read_u16(bytes, pe_offset + 20)? as usize;
        let section_table = pe_offset
            .checked_add(24)
            .and_then(|at| at.checked_add(optional_size))
            .ok_or(PeError::Truncated)?;
        let section_bytes = section_count.checked_mul(40).ok_or(PeError::Truncated)?;
        let table_end = section_table
            .checked_add(section_bytes)
            .ok_or(PeError::Truncated)?;
        if table_end > bytes.len() || section_count == 0 {
            return Err(PeError::Truncated);
        }

        let mut sections = Vec::with_capacity(section_count);
        for index in 0..section_count {
            let at = section_table + index * 40;
            let vsize = read_u32(bytes, at + 8)?;
            let vaddr = read_u32(bytes, at + 12)?;
            let rsize = read_u32(bytes, at + 16)?;
            let raw = read_u32(bytes, at + 20)?;
            let raw_end = raw.checked_add(rsize).ok_or(PeError::Truncated)? as usize;
            if raw_end > bytes.len() {
                return Err(PeError::Truncated);
            }
            sections.push(Section {
                vsize,
                vaddr,
                rsize,
                raw,
            });
        }
        Ok(Self { bytes, sections })
    }

    pub(crate) fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub(crate) fn rva_to_offset(&self, rva: u64) -> Option<usize> {
        for section in &self.sections {
            let start = section.vaddr as u64;
            let span = section.vsize.max(section.rsize) as u64;
            if rva >= start && rva < start + span {
                let offset = section.raw as u64 + (rva - start);
                return usize::try_from(offset)
                    .ok()
                    .filter(|at| *at < self.bytes.len());
            }
        }
        None
    }

    fn offset_to_rva(&self, offset: usize) -> Option<u32> {
        for section in &self.sections {
            let start = section.raw as u64;
            let end = start + section.rsize as u64;
            let offset = offset as u64;
            if offset >= start && offset < end {
                return u32::try_from(section.vaddr as u64 + (offset - start)).ok();
            }
        }
        None
    }

    /// Find the metadata container check, the decoder call after it, and the
    /// dispatch-table load in the decoder prologue.
    pub(crate) fn locate_decoder(&self) -> Result<Decoder, PeError> {
        let hit = find(&self.bytes, &CONTAINER_CHECK).ok_or(PeError::ContainerCheckMissing)?;
        let scan_end = (hit + 0x400).min(self.bytes.len().saturating_sub(5));
        let mut function = None;
        for at in hit..scan_end {
            if self.bytes[at] != 0xe8 {
                continue;
            }
            let Some(call_rva) = self.offset_to_rva(at) else {
                continue;
            };
            let relative =
                i32::from_le_bytes(self.bytes[at + 1..at + 5].try_into().expect("four bytes"))
                    as i64;
            let target = call_rva as i64 + 5 + relative;
            if target < 0 || target > u32::MAX as i64 {
                continue;
            }
            let target = target as u32;
            let Some(target_offset) = self.rva_to_offset(target as u64) else {
                continue;
            };
            let head_end = (target_offset + 0x80).min(self.bytes.len());
            if contains(&self.bytes[target_offset..head_end], &DISPATCH_LOAD) {
                function = Some(target);
                break;
            }
        }
        let func_rva = function.ok_or(PeError::DecoderMissing)?;
        let offset = self
            .rva_to_offset(func_rva as u64)
            .ok_or(PeError::DecoderMissing)?;
        let prologue_end = (offset + 0x80).min(self.bytes.len().saturating_sub(4));
        for at in offset..prologue_end {
            if self.bytes[at..at + 4] == DISPATCH_LOAD {
                let table_rva = read_u32(self.bytes, at + 4)?;
                return Ok(Decoder {
                    func_rva,
                    table_rva,
                });
            }
        }
        Err(PeError::DispatchTableMissing)
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    find(haystack, needle).is_some()
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, PeError> {
    let bytes = bytes.get(offset..offset + 2).ok_or(PeError::Truncated)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, PeError> {
    let bytes = bytes.get(offset..offset + 4).ok_or(PeError::Truncated)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// A `GameAssembly.dll` that does not expose the expected decoder.
#[derive(Debug)]
pub(crate) enum PeError {
    /// The image ended before a header or section table.
    Truncated,
    /// The file is not a PE image.
    NotPe,
    /// The metadata container check was not found in the image.
    ContainerCheckMissing,
    /// No call to the decoder routine followed the container check.
    DecoderMissing,
    /// The decoder prologue did not load its dispatch table.
    DispatchTableMissing,
}

impl fmt::Display for PeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Truncated => "the PE image is truncated",
            Self::NotPe => "the file is not a PE image",
            Self::ContainerCheckMissing => {
                "the metadata container check was not found; this game build is unsupported"
            }
            Self::DecoderMissing => "the metadata decoder routine was not found",
            Self::DispatchTableMissing => "the metadata decoder table was not found",
        })
    }
}

impl std::error::Error for PeError {}

#[cfg(test)]
mod tests {
    use super::*;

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
        section[8..12].copy_from_slice(&0x400_u32.to_le_bytes()); // virtual size
        section[12..16].copy_from_slice(&0x1000_u32.to_le_bytes()); // virtual address
        section[16..20].copy_from_slice(&0x400_u32.to_le_bytes()); // raw size
        section[20..24].copy_from_slice(&0x200_u32.to_le_bytes()); // raw offset

        // Container check, then a call to the decoder at RVA 0x1100.
        image[0x200..0x206].copy_from_slice(&CONTAINER_CHECK);
        image[0x206] = 0xe8;
        let call_rva = 0x1006i32;
        let relative = 0x1100 - call_rva - 5;
        image[0x207..0x20b].copy_from_slice(&relative.to_le_bytes());
        // Decoder prologue with the dispatch-table load.
        image[0x300..0x304].copy_from_slice(&DISPATCH_LOAD);
        image[0x304..0x308].copy_from_slice(&0x1234_u32.to_le_bytes());
        image[0x308] = 0xc3;
        image
    }

    #[test]
    fn locates_the_decoder() {
        let bytes = synthetic_pe();
        let image = Image::parse(&bytes).expect("parse PE");
        let decoder = image.locate_decoder().expect("locate decoder");
        assert_eq!(decoder.func_rva, 0x1100);
        assert_eq!(decoder.table_rva, 0x1234);
    }

    #[test]
    fn translates_between_offsets_and_rvas() {
        let bytes = synthetic_pe();
        let image = Image::parse(&bytes).expect("parse PE");
        assert_eq!(image.rva_to_offset(0x1006), Some(0x206));
        assert_eq!(image.rva_to_offset(0x1100), Some(0x300));
        assert_eq!(image.offset_to_rva(0x206), Some(0x1006));
        assert_eq!(image.rva_to_offset(0x9000), None);
    }

    #[test]
    fn reports_a_file_that_is_not_a_pe() {
        let error = Image::parse(b"not a dll").expect_err("not a PE");
        assert!(matches!(error, PeError::Truncated));

        let mut bytes = synthetic_pe();
        bytes[0] = b'X';
        let error = Image::parse(&bytes).expect_err("bad signature");
        assert!(matches!(error, PeError::NotPe));
    }

    #[test]
    fn reports_a_missing_decoder_signature() {
        let mut bytes = synthetic_pe();
        bytes[0x200] = 0;
        let error = Image::parse(&bytes)
            .expect("parse PE")
            .locate_decoder()
            .expect_err("no signature");
        assert!(matches!(error, PeError::ContainerCheckMissing));
    }
}
