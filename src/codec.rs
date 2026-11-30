//! Decode the wrapped payload used by the game's raw packages.
//!
//! A wrapped archive starts with a 4120-byte header followed by a payload
//! XORed with a one-mebibyte mask (`4096 * 256`). Each 4096-byte slice of the
//! mask is a rotation of one shared block, but the block and rotation schedule
//! are not stored anywhere in the archive. The game relies on the payload's
//! structural redundancy: most byte positions in table and pool data repeat
//! one value, so the most common wrapped byte at a position is the mask byte
//! for that position. Recovery aligns those peaks, votes a block, and checks
//! that the rotation schedule has exactly one consistent origin.
//!
//! The algorithm mirrors the reference extractor's recovery, including its
//! tie-breaking, so both tools read the same bytes from the same build.

use std::error;
use std::fmt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Size of the unwrapped archive header.
pub const WRAPPED_HEADER_SIZE: usize = 4120;
/// Size of one mask slice.
pub const WRAPPED_BLOCK_SIZE: usize = 4096;
/// Number of mask slices in one period.
pub const WRAPPED_BLOCKS: usize = 256;
/// Length of the repeating mask.
pub const WRAPPED_PERIOD: usize = WRAPPED_BLOCK_SIZE * WRAPPED_BLOCKS;
/// Number of mask slices recovered at once; bounds the histogram memory.
const RECOVERY_CHUNK: usize = 8;
/// Independent histogram chunks a recovery can split across workers.
pub const RECOVERY_CHUNKS: usize = (WRAPPED_BLOCKS + RECOVERY_CHUNK - 1) / RECOVERY_CHUNK;
/// Approximate memory one recovery chunk allocates, in MiB.
pub const RECOVERY_CHUNK_MIB: u64 =
    (RECOVERY_CHUNK * WRAPPED_BLOCK_SIZE * 256 * std::mem::size_of::<u32>()) as u64 / (1024 * 1024);

/// A recovered XOR mask for wrapped archives that share a header.
#[derive(Clone, Debug)]
pub struct Codec {
    mask: Vec<u8>,
}

impl Codec {
    /// Recover the mask shared by `archives` with one worker.
    ///
    /// All archives must belong to the same wrapper build; group them by their
    /// 4120-byte headers before calling. Recovery needs enough structured
    /// payload data to make the peaks unambiguous, so pass every archive in a
    /// group rather than a tiny fragment.
    pub fn recover(archives: &[&[u8]]) -> Result<Self, CodecError> {
        Self::recover_with(archives, 1)
    }

    /// Recover the mask using at most `workers` threads for the independent
    /// histogram chunks.
    ///
    /// The result does not depend on the worker count: chunks are assembled in
    /// mask order and each chunk's tie-breaking is unchanged.
    pub fn recover_with(archives: &[&[u8]], workers: usize) -> Result<Self, CodecError> {
        if archives.is_empty() {
            return Err(CodecError::NoSamples);
        }
        for archive in archives {
            validate_wrapped(archive)?;
        }

        let samples = collect_samples(archives, workers.max(1));

        // The strongest sample becomes the alignment anchor. The first sample
        // wins a tie, matching the reference implementation.
        let mut anchor_index = 0;
        for (index, sample) in samples.iter().enumerate().skip(1) {
            if sample.strength > samples[anchor_index].strength {
                anchor_index = index;
            }
        }
        let anchor = &samples[anchor_index];

        let mut shifts = Vec::with_capacity(WRAPPED_BLOCKS);
        let mut votes = vec![0_u64; WRAPPED_BLOCK_SIZE * 256];
        for (sample_index, sample) in samples.iter().enumerate() {
            let (shift, score, second) = align(sample, anchor);
            if score <= second {
                return Err(CodecError::AmbiguousAlignment {
                    sample: sample_index,
                });
            }
            shifts.push(shift);
            for i in 0..WRAPPED_BLOCK_SIZE {
                let at = i.wrapping_add_signed(shift as isize) & (WRAPPED_BLOCK_SIZE - 1);
                votes[at * 256 + sample.top[i] as usize] += u64::from(sample.weights[i]);
            }
        }

        let mut block = vec![0_u8; WRAPPED_BLOCK_SIZE];
        for (i, slot) in block.iter_mut().enumerate() {
            *slot = peak(&votes[i * 256..(i + 1) * 256]).0;
        }

        // The recovered block records the rotation schedule at fixed
        // positions; exactly one origin must explain every slice.
        let rotations = (0..WRAPPED_BLOCKS)
            .filter(|&rot| {
                shifts.iter().enumerate().all(|(j, shift)| {
                    let at = j.wrapping_add_signed(-(rot as isize)) & (WRAPPED_BLOCK_SIZE - 1);
                    i32::from(block[at]) == rot as i32 + *shift
                })
            })
            .count();
        if rotations != 1 {
            return Err(CodecError::RotationCount { found: rotations });
        }

        let mut mask = vec![0_u8; WRAPPED_PERIOD];
        for (j, shift) in shifts.iter().enumerate() {
            for i in 0..WRAPPED_BLOCK_SIZE {
                let at = i.wrapping_add_signed(*shift as isize) & (WRAPPED_BLOCK_SIZE - 1);
                mask[j * WRAPPED_BLOCK_SIZE + i] = block[at];
            }
        }
        Ok(Self { mask })
    }

    /// The recovered mask, indexed by absolute position modulo
    /// [`WRAPPED_PERIOD`].
    pub fn mask(&self) -> &[u8] {
        &self.mask
    }

    /// Decode a whole archive, returning the payload without its header.
    pub fn decode(&self, archive: &[u8]) -> Result<Vec<u8>, CodecError> {
        validate_wrapped(archive)?;
        self.decode_slice(
            archive,
            WRAPPED_HEADER_SIZE,
            archive.len() - WRAPPED_HEADER_SIZE,
        )
    }

    /// Encode a payload behind a copy of `header` (the first 4120 bytes of the
    /// original archive).
    pub fn encode(&self, header: &[u8], payload: &[u8]) -> Result<Vec<u8>, CodecError> {
        if header.len() != WRAPPED_HEADER_SIZE {
            return Err(CodecError::SliceOutOfBounds {
                offset: 0,
                length: header.len(),
                archive_length: WRAPPED_HEADER_SIZE,
            });
        }
        let mut encoded = Vec::with_capacity(WRAPPED_HEADER_SIZE + payload.len());
        encoded.extend_from_slice(header);
        for (index, byte) in payload.iter().enumerate() {
            let position = WRAPPED_HEADER_SIZE + index;
            encoded.push(byte ^ self.mask[position & (WRAPPED_PERIOD - 1)]);
        }
        Ok(encoded)
    }

    /// Decode `length` bytes starting at the absolute archive offset `offset`.
    ///
    /// `offset` must point past the header; callers that read a table usually
    /// use offsets from the archive's own index plus [`WRAPPED_HEADER_SIZE`].
    pub fn decode_slice(
        &self,
        archive: &[u8],
        offset: usize,
        length: usize,
    ) -> Result<Vec<u8>, CodecError> {
        validate_wrapped(archive)?;
        let end = offset
            .checked_add(length)
            .ok_or(CodecError::SliceOutOfBounds {
                offset,
                length,
                archive_length: archive.len(),
            })?;
        if offset < WRAPPED_HEADER_SIZE || end > archive.len() {
            return Err(CodecError::SliceOutOfBounds {
                offset,
                length,
                archive_length: archive.len(),
            });
        }
        let mut decoded = Vec::with_capacity(length);
        for position in offset..end {
            decoded.push(archive[position] ^ self.mask[position & (WRAPPED_PERIOD - 1)]);
        }
        Ok(decoded)
    }
}

/// Check the fixed prefix that marks a wrapped archive.
pub fn validate_wrapped(archive: &[u8]) -> Result<(), CodecError> {
    if archive.len() <= WRAPPED_HEADER_SIZE {
        return Err(CodecError::ArchiveTooShort {
            length: archive.len(),
        });
    }
    let first = u32::from_le_bytes([archive[0], archive[1], archive[2], archive[3]]);
    let second = u32::from_le_bytes([archive[4], archive[5], archive[6], archive[7]]);
    if first != 1 || second as usize != WRAPPED_HEADER_SIZE - 8 {
        return Err(CodecError::NotWrapped { first, second });
    }
    Ok(())
}

struct Sample {
    top: Vec<u8>,
    weights: Vec<u32>,
    strength: u64,
}

/// Build one peak sample per mask slice.
fn collect_samples(archives: &[&[u8]], workers: usize) -> Vec<Sample> {
    let chunks = WRAPPED_BLOCKS.div_ceil(RECOVERY_CHUNK);
    if workers <= 1 || chunks <= 1 {
        let mut samples = Vec::with_capacity(WRAPPED_BLOCKS);
        for chunk in 0..chunks {
            samples.extend(collect_chunk(archives, chunk));
        }
        return samples;
    }

    let next = AtomicUsize::new(0);
    let collected = Mutex::new(Vec::with_capacity(chunks));
    std::thread::scope(|scope| {
        for _ in 0..workers.min(chunks) {
            scope.spawn(|| {
                loop {
                    let chunk = next.fetch_add(1, Ordering::Relaxed);
                    if chunk >= chunks {
                        break;
                    }
                    let samples = collect_chunk(archives, chunk);
                    collected
                        .lock()
                        .expect("the sample collector is not poisoned")
                        .push((chunk, samples));
                }
            });
        }
    });
    let mut collected = collected
        .into_inner()
        .expect("the sample collector is not poisoned");
    collected.sort_by_key(|(chunk, _)| *chunk);
    let mut samples = Vec::with_capacity(WRAPPED_BLOCKS);
    for (_, chunk) in collected {
        samples.extend(chunk);
    }
    samples
}

/// Build the samples for one chunk of mask slices.
fn collect_chunk(archives: &[&[u8]], chunk: usize) -> Vec<Sample> {
    let first_block = chunk * RECOVERY_CHUNK;
    let last_block = (first_block + RECOVERY_CHUNK).min(WRAPPED_BLOCKS);
    let chunk_blocks = last_block - first_block;
    let mut histograms = vec![0_u32; chunk_blocks * WRAPPED_BLOCK_SIZE * 256];

    for archive in archives {
        for (slot, block_index) in (first_block..last_block).enumerate() {
            let mut start = block_index * WRAPPED_BLOCK_SIZE;
            while start < archive.len() {
                let from = WRAPPED_HEADER_SIZE.saturating_sub(start);
                let to = WRAPPED_BLOCK_SIZE.min(archive.len() - start);
                for i in from..to {
                    let value = archive[start + i] as usize;
                    let base = (slot * WRAPPED_BLOCK_SIZE + i) * 256;
                    histograms[base + value] += 1;
                }
                start += WRAPPED_PERIOD;
            }
        }
    }

    let mut samples = Vec::with_capacity(chunk_blocks);
    for slot in 0..chunk_blocks {
        let mut top = vec![0_u8; WRAPPED_BLOCK_SIZE];
        let mut weights = vec![0_u32; WRAPPED_BLOCK_SIZE];
        let mut strength = 0_u64;
        for i in 0..WRAPPED_BLOCK_SIZE {
            let base = (slot * WRAPPED_BLOCK_SIZE + i) * 256;
            let (value, weight) = peak(&histograms[base..base + 256]);
            top[i] = value;
            weights[i] = weight;
            strength += u64::from(weight);
        }
        samples.push(Sample {
            top,
            weights,
            strength,
        });
    }
    samples
}

/// Find the shift that best aligns `sample` with `anchor`.
///
/// Returns the shift, its score, and the second-best score.
fn align(sample: &Sample, anchor: &Sample) -> (i32, i64, i64) {
    let mut best = -1_i64;
    let mut second = -1_i64;
    let mut best_shift = 0_i32;
    for shift in -255..=255_i32 {
        let mut score = 0_i64;
        let mut i = 0;
        while i < WRAPPED_BLOCK_SIZE {
            let at = i.wrapping_add_signed(shift as isize) & (WRAPPED_BLOCK_SIZE - 1);
            if sample.top[i] == anchor.top[at] {
                score += i64::from(sample.weights[i].min(anchor.weights[at]));
            }
            i += 13;
        }
        if score > best {
            second = best;
            best = score;
            best_shift = shift;
        } else if score > second {
            second = score;
        }
    }
    (best_shift, best, second)
}

/// The most frequent byte value and the gap to the runner-up.
fn peak<T>(counts: &[T]) -> (u8, T)
where
    T: Copy + Default + Ord + std::ops::Sub<Output = T>,
{
    let mut value = 0_u8;
    let mut best = T::default();
    let mut second = T::default();
    for (candidate, count) in counts.iter().enumerate() {
        let count = *count;
        if count > best {
            second = best;
            best = count;
            value = candidate as u8;
        } else if count > second {
            second = count;
        }
    }
    (value, best - second)
}

/// A wrapped archive that does not follow the supported format, or data whose
/// codec cannot be recovered unambiguously.
#[derive(Debug)]
pub enum CodecError {
    /// Recovery was called without any archive.
    NoSamples,
    /// The archive is not longer than its header.
    ArchiveTooShort { length: usize },
    /// The fixed 1/4112 prefix is missing.
    NotWrapped { first: u32, second: u32 },
    /// A sample's best alignment was not better than its runner-up.
    AmbiguousAlignment { sample: usize },
    /// The rotation schedule did not have exactly one consistent origin.
    RotationCount { found: usize },
    /// A requested slice falls outside the archive payload.
    SliceOutOfBounds {
        offset: usize,
        length: usize,
        archive_length: usize,
    },
}

impl fmt::Display for CodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSamples => formatter
                .write_str("cannot recover the wrapped archive codec without at least one archive"),
            Self::ArchiveTooShort { length } => write!(
                formatter,
                "wrapped archive is {length} bytes; expected more than {WRAPPED_HEADER_SIZE}"
            ),
            Self::NotWrapped { first, second } => write!(
                formatter,
                "not a wrapped archive: header prefix is {first}/{second}, \
                 expected 1/{}",
                WRAPPED_HEADER_SIZE - 8
            ),
            Self::AmbiguousAlignment { sample } => write!(
                formatter,
                "could not uniquely align wrapped archive sample {sample}; \
                 the payload is too uniform to recover the codec"
            ),
            Self::RotationCount { found } => write!(
                formatter,
                "recovered {found} candidate rotations for the wrapped archive codec; \
                 expected exactly one"
            ),
            Self::SliceOutOfBounds {
                offset,
                length,
                archive_length,
            } => write!(
                formatter,
                "cannot decode {length} bytes at offset {offset} from a {archive_length}-byte archive"
            ),
        }
    }
}

impl error::Error for CodecError {}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN_PERIODS: usize = 4;
    const FILLER: u8 = 0x5a;

    /// A deterministic pseudo-random byte for positions the rotation schedule
    /// does not pin down.
    fn filler(index: usize) -> u8 {
        let mut value = index as u64 ^ 0x9e37_79b9_7f4a_7c15;
        value ^= value >> 30;
        value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value ^= value >> 27;
        value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^= value >> 31;
        (value & 0xff) as u8
    }

    struct Synthetic {
        mask: Vec<u8>,
        plaintext: Vec<u8>,
        archive: Vec<u8>,
    }

    /// Build a wrapped archive whose rotation schedule is self-describing:
    /// block position `j` rotates the base by `j`, and the first 256 base
    /// bytes hold those rotation numbers.
    fn synthetic() -> Synthetic {
        let mut base = vec![0_u8; WRAPPED_BLOCK_SIZE];
        for (position, value) in base.iter_mut().enumerate().take(WRAPPED_BLOCKS) {
            *value = position as u8;
        }
        for position in WRAPPED_BLOCKS..WRAPPED_BLOCK_SIZE {
            base[position] = filler(position);
        }

        let mut mask = vec![0_u8; WRAPPED_PERIOD];
        for j in 0..WRAPPED_BLOCKS {
            for i in 0..WRAPPED_BLOCK_SIZE {
                mask[j * WRAPPED_BLOCK_SIZE + i] = base[(i + j) & (WRAPPED_BLOCK_SIZE - 1)];
            }
        }

        let plaintext_length = PLAIN_PERIODS * WRAPPED_PERIOD;
        let mut plaintext = vec![0_u8; plaintext_length];
        for period in 0..PLAIN_PERIODS {
            for offset in 0..WRAPPED_PERIOD {
                if period == (offset % WRAPPED_BLOCK_SIZE) % PLAIN_PERIODS {
                    plaintext[period * WRAPPED_PERIOD + offset] = FILLER;
                }
            }
        }

        let mut archive = vec![0_u8; WRAPPED_HEADER_SIZE + plaintext_length];
        archive[0..4].copy_from_slice(&1_u32.to_le_bytes());
        archive[4..8].copy_from_slice(&((WRAPPED_HEADER_SIZE - 8) as u32).to_le_bytes());
        for (index, plain) in plaintext.iter().enumerate() {
            let position = WRAPPED_HEADER_SIZE + index;
            archive[position] = plain ^ mask[position & (WRAPPED_PERIOD - 1)];
        }

        Synthetic {
            mask,
            plaintext,
            archive,
        }
    }

    #[test]
    fn every_worker_count_recovers_the_same_mask() {
        let fixture = synthetic();
        let serial = Codec::recover(&[&fixture.archive]).expect("serial recovery");

        for workers in [1, 2, 3, 4, 8] {
            let codec = Codec::recover_with(&[&fixture.archive], workers)
                .unwrap_or_else(|error| panic!("{workers} workers: {error}"));

            assert_eq!(codec.mask(), serial.mask(), "{workers} workers");
            assert_eq!(
                codec.decode(&fixture.archive).expect("decode"),
                fixture.plaintext,
                "{workers} workers"
            );
        }
    }

    #[test]
    fn recovers_the_mask_and_decodes_the_payload() {
        let fixture = synthetic();

        let codec = Codec::recover(&[&fixture.archive]).expect("recover codec");

        assert_eq!(codec.mask(), fixture.mask.as_slice());
        assert_eq!(
            codec.decode(&fixture.archive).expect("decode"),
            fixture.plaintext
        );
    }

    #[test]
    fn decodes_a_slice_at_an_absolute_offset() {
        let fixture = synthetic();
        let codec = Codec::recover(&[&fixture.archive]).expect("recover codec");
        let absolute = WRAPPED_HEADER_SIZE + 12_345;
        let length = 5_000;

        let slice = codec
            .decode_slice(&fixture.archive, absolute, length)
            .expect("decode slice");

        assert_eq!(slice, fixture.plaintext[12_345..17_345]);
    }

    #[test]
    fn rejects_an_empty_sample_set() {
        let error = Codec::recover(&[]).expect_err("no samples");
        assert!(matches!(error, CodecError::NoSamples));
    }

    #[test]
    fn rejects_an_archive_that_is_too_short() {
        let error = Codec::recover(&[&[0_u8; 16]]).expect_err("too short");
        assert!(matches!(error, CodecError::ArchiveTooShort { length: 16 }));
    }

    #[test]
    fn rejects_a_file_without_the_wrapped_prefix() {
        let mut archive = synthetic().archive;
        archive[0..8].fill(0);

        let error = Codec::recover(&[&archive]).expect_err("not wrapped");

        assert!(matches!(error, CodecError::NotWrapped { .. }));
        let message = error.to_string();
        assert!(message.contains("not a wrapped archive"), "{message}");
    }

    #[test]
    fn rejects_a_slice_that_starts_inside_the_header() {
        let fixture = synthetic();
        let codec = Codec::recover(&[&fixture.archive]).expect("recover codec");

        let error = codec
            .decode_slice(&fixture.archive, 12, 4)
            .expect_err("header is not payload");

        assert!(matches!(error, CodecError::SliceOutOfBounds { .. }));
    }

    #[test]
    fn rejects_a_slice_that_runs_past_the_end() {
        let fixture = synthetic();
        let codec = Codec::recover(&[&fixture.archive]).expect("recover codec");
        let length = fixture.archive.len() - WRAPPED_HEADER_SIZE;

        let error = codec
            .decode_slice(&fixture.archive, WRAPPED_HEADER_SIZE, length + 1)
            .expect_err("slice is too long");

        assert!(matches!(error, CodecError::SliceOutOfBounds { .. }));
        let message = error.to_string();
        assert!(message.contains("cannot decode"), "{message}");
    }
}
