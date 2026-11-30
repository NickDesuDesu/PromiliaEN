//! Build a tiny, complete game installation for CLI tests.
//!
//! Each wrapped archive carries a real pool or table payload at its start
//! followed by a deterministic self-describing rotation pattern, so the
//! production codec recovery succeeds on synthetic data without any game
//! material.

#![allow(dead_code)]

#[cfg(windows)]
pub mod gui;

use std::fs;
use std::path::{Path, PathBuf};

use crc32fast::hash as crc32;
use md5::Digest as _;
use promiliaen::codec::{WRAPPED_BLOCK_SIZE, WRAPPED_BLOCKS, WRAPPED_HEADER_SIZE, WRAPPED_PERIOD};

/// Identity string stored at pool index 1.
pub const POOL_IDENTITY: &str = "Assets/ResourcesAssets/Config/VString/vstring.bytes";
/// Sources for the two table rows.
pub const TABLE_SOURCES: [&str; 2] = ["クエスト開始 {0}", "せってい"];
/// Startup rows in the TextAsset.
pub const STARTUP_ROWS: [(&str, &str); 1] = [("start", "ゲームを開始")];
/// Complete startup CSV, including a BOM and CRLF endings.
pub const STARTUP_CSV: &str = "\u{feff}key,jp,en\r\nstart,ゲームを開始,Start\r\n";

/// Pack file names for the fixture. Real raw pack names are randomized by the
/// build, so these deliberately match no game revision and prove that install
/// discovers the pool and table by content.
pub const POOL_PACK: &str = "q7m2x9z1pk3v8n5rt4wcya.r";
pub const TABLE_PACK: &str = "w3f8kbn6uz2ec9v1mq7pxa.r";

/// Build the installation and return its game root.
pub fn build_synthetic_game(root: &Path) -> PathBuf {
    let data = root.join("AzurPromiliaJP_Data");

    let pool_payload = pool_payload(
        &["", POOL_IDENTITY, TABLE_SOURCES[0], TABLE_SOURCES[1]],
        4 * WRAPPED_PERIOD,
    );
    let pool_archive = wrap(&pool_payload);

    let table_payload = table_payload();
    let table_archive = wrap(&table_payload);

    write_package(&data, "raw_base_package", "1", POOL_PACK, &pool_archive);
    write_package(
        &data,
        "raw_streaming_package",
        "1",
        TABLE_PACK,
        &table_archive,
    );
    fs::write(data.join("resources.assets"), startup_asset(STARTUP_CSV))
        .expect("write resources.assets");

    root.to_path_buf()
}

fn write_package(data: &Path, package: &str, revision: &str, pack: &str, archive: &[u8]) {
    let dir = data.join(".res").join(package);
    fs::create_dir_all(dir.join("ManifestFiles")).expect("create manifest folder");
    fs::create_dir_all(dir.join("BundleFiles")).expect("create bundle folder");
    fs::write(dir.join("BundleFiles").join(pack), archive).expect("write pack");
    let manifest = manifest(
        package,
        revision,
        pack,
        archive.len() as u64,
        crc32(archive),
    );
    let manifest_path = dir
        .join("ManifestFiles")
        .join(format!("0release_{package}_{revision}.bytes"));
    let digest = format!("{:x}", md5::Md5::digest(&manifest));
    fs::write(
        dir.join("ManifestFiles")
            .join(format!("0release_{package}_{revision}.hash")),
        digest,
    )
    .expect("write manifest hash");
    fs::write(manifest_path, manifest).expect("write manifest");
}

fn push_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn push_index_name(output: &mut Vec<u8>, value: &str) {
    push_u32(output, value.len() as u32);
    output.extend_from_slice(value.as_bytes());
}

fn push_manifest_string(output: &mut Vec<u8>, value: &str) {
    output.extend_from_slice(&(value.len() as u16).to_le_bytes());
    output.extend_from_slice(value.as_bytes());
}

fn manifest(package: &str, revision: &str, pack: &str, size: u64, crc: u32) -> Vec<u8> {
    let mut output = Vec::new();
    output.extend_from_slice(b"OOY\0");
    push_manifest_string(&mut output, "2.3.1");
    output.extend_from_slice(&[0_u8; 11]);
    push_manifest_string(&mut output, "RawFileBuildPipeline");
    push_manifest_string(&mut output, package);
    push_manifest_string(&mut output, revision);
    push_manifest_string(&mut output, "2026/01/01 00:00:00");

    push_u32(&mut output, 0); // asset records
    push_u32(&mut output, 0); // 4-byte records
    push_u32(&mut output, 1); // one bundle
    let mut bundle = [0_u8; 56];
    bundle[0..8].copy_from_slice(&size.to_le_bytes());
    bundle[8..12].copy_from_slice(&crc.to_le_bytes());
    bundle[32..36].copy_from_slice(&0_u32.to_le_bytes()); // pack index
    bundle[36..44].copy_from_slice(&0_u64.to_le_bytes()); // offset in pack
    output.extend_from_slice(&bundle);
    push_u32(&mut output, 0); // 4-byte records
    push_u32(&mut output, 0); // 16-byte records
    push_u32(&mut output, 1); // one pack

    let mut pack_entry = [0_u8; 48];
    let (first, second) = split_base38(pack);
    pack_entry[0..8].copy_from_slice(&first.to_le_bytes());
    pack_entry[8..16].copy_from_slice(&second.to_le_bytes());
    pack_entry[32..40].copy_from_slice(&size.to_le_bytes());
    pack_entry[44..48].copy_from_slice(&crc.to_le_bytes());
    output.extend_from_slice(&pack_entry);
    output
}

const BASE38: &[u8; 38] = b" 0123456789abcdefghijklmnopqrstuvwxyz.";

fn base38_value(text: &str) -> u64 {
    text.bytes().fold(0, |value, byte| {
        let digit = BASE38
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

fn pool_payload(strings: &[&str], decoded_length: usize) -> Vec<u8> {
    let hash_size = 8_usize;
    let table_length = strings.len() * 4;
    let string_bytes = strings.iter().map(|text| 4 + text.len()).sum::<usize>();
    let real_length = hash_size + 20 + table_length + string_bytes;
    assert!(real_length < decoded_length);
    let mut payload = vec![0_u8; real_length];
    payload[0..4].copy_from_slice(&(hash_size as u32).to_le_bytes());

    let start = WRAPPED_HEADER_SIZE + hash_size;
    let offsets = start + 20;
    let strings_at = offsets + table_length;
    payload[hash_size..hash_size + 4]
        .copy_from_slice(&((decoded_length - hash_size) as u32).to_le_bytes());
    payload[hash_size + 4..hash_size + 8].copy_from_slice(&(start as u32).to_le_bytes());
    payload[hash_size + 8..hash_size + 12].copy_from_slice(&(offsets as u32).to_le_bytes());
    payload[hash_size + 12..hash_size + 16].copy_from_slice(&(strings_at as u32).to_le_bytes());
    payload[hash_size + 16..hash_size + 20].copy_from_slice(&(strings.len() as u32).to_le_bytes());

    let mut cursor = hash_size + 20 + table_length;
    for (index, text) in strings.iter().enumerate() {
        let at = hash_size + 20 + index * 4;
        payload[at..at + 4].copy_from_slice(&((WRAPPED_HEADER_SIZE + cursor) as u32).to_le_bytes());
        payload[cursor..cursor + 4].copy_from_slice(&(text.len() as i32).to_le_bytes());
        payload[cursor + 4..cursor + 4 + text.len()].copy_from_slice(text.as_bytes());
        cursor += 4 + text.len();
    }
    payload
}

fn table_payload() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&1001_i64.to_le_bytes());
    push_u32(&mut body, 2);
    body.extend_from_slice(&1002_i64.to_le_bytes());
    push_u32(&mut body, 3);
    let blob = table_blob(2, 2, 12, &body);
    let code = "jp";
    let name = "guide";
    let index_length = 4 + 4 + (4 + code.len()) + 4 + (4 + name.len() + 4);
    let table_offset = WRAPPED_HEADER_SIZE + index_length;

    let mut payload = Vec::new();
    push_u32(&mut payload, 0); // base tables
    push_u32(&mut payload, 1); // languages
    push_index_name(&mut payload, code);
    push_u32(&mut payload, 1); // tables
    push_index_name(&mut payload, name);
    push_u32(&mut payload, table_offset as u32);
    assert_eq!(payload.len(), index_length);
    payload.extend_from_slice(&blob);
    payload
}

fn table_blob(columns: u32, rows: usize, stride: usize, body: &[u8]) -> Vec<u8> {
    assert_eq!(body.len(), rows * stride);
    let mut content = Vec::new();
    content.extend_from_slice(b"LRGB1001");
    content.extend_from_slice(&columns.to_be_bytes());
    content.extend_from_slice(&((rows as u32) + 3).to_be_bytes());
    for _ in 0..4 {
        content.extend_from_slice(&0_u32.to_be_bytes());
    }
    content.extend_from_slice(&0_u32.to_be_bytes()); // reserved
    push_u32(&mut content, stride as u32);
    push_u32(&mut content, 0); // id table length
    content.extend_from_slice(body);
    let mut blob = Vec::new();
    push_u32(&mut blob, content.len() as u32);
    blob.extend_from_slice(&content);
    blob
}

fn startup_asset(csv: &str) -> Vec<u8> {
    let mut image = vec![0_u8; 48];
    image.extend_from_slice(b"2022.3.61f1\0");
    image.extend_from_slice(&19_i32.to_le_bytes());
    image.push(0);
    image.extend_from_slice(&1_i32.to_le_bytes());
    image.extend_from_slice(&49_i32.to_le_bytes());
    image.extend_from_slice(&[0, 0xff, 0xff]);
    image.extend_from_slice(&[0_u8; 16]);
    image.extend_from_slice(&1_i32.to_le_bytes());

    let mut asset = Vec::new();
    for value in [b"builtInLangString".as_slice(), csv.as_bytes()] {
        asset.extend_from_slice(&(value.len() as i32).to_le_bytes());
        asset.extend_from_slice(value);
        asset.resize(asset.len().next_multiple_of(4), 0);
    }

    image.resize(image.len().next_multiple_of(4), 0);
    image.extend_from_slice(&11_i64.to_le_bytes());
    image.extend_from_slice(&0_u64.to_le_bytes());
    image.extend_from_slice(&(asset.len() as u32).to_le_bytes());
    image.extend_from_slice(&0_i32.to_le_bytes());
    image.extend_from_slice(&[0_u8; 13]);

    let metadata_size = (image.len() - 48) as u32;
    image.resize(image.len().next_multiple_of(16), 0);
    let data_start = image.len() as u64;
    image.extend_from_slice(&asset);
    let file_size = image.len() as u64;
    image[8..12].copy_from_slice(&22_u32.to_be_bytes());
    image[20..24].copy_from_slice(&metadata_size.to_be_bytes());
    image[24..32].copy_from_slice(&file_size.to_be_bytes());
    image[32..40].copy_from_slice(&data_start.to_be_bytes());
    image
}

fn wrap(real_payload: &[u8]) -> Vec<u8> {
    const FILLER: u8 = 0x5a;
    let decoded_length = 4 * WRAPPED_PERIOD;
    assert!(real_payload.len() < WRAPPED_PERIOD);

    // For every mask position, three periods hold a zero and one holds a
    // non-zero byte, so the wrapped byte frequency peaks at the mask value.
    let mut plaintext = vec![0_u8; decoded_length];
    for period in 1..4 {
        for residue in 0..WRAPPED_PERIOD {
            if period == 1 + residue % 3 {
                let index = period * WRAPPED_PERIOD + residue - WRAPPED_HEADER_SIZE;
                plaintext[index] = FILLER;
            }
        }
    }
    plaintext[..real_payload.len()].copy_from_slice(real_payload);

    let mask = synthetic_mask();
    let mut archive = vec![0_u8; WRAPPED_HEADER_SIZE + decoded_length];
    archive[0..4].copy_from_slice(&1_u32.to_le_bytes());
    archive[4..8].copy_from_slice(&((WRAPPED_HEADER_SIZE - 8) as u32).to_le_bytes());
    for (index, plain) in plaintext.iter().enumerate() {
        let position = WRAPPED_HEADER_SIZE + index;
        archive[position] = plain ^ mask[position & (WRAPPED_PERIOD - 1)];
    }
    archive
}

fn synthetic_mask() -> Vec<u8> {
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
    mask
}

fn filler(index: usize) -> u8 {
    let mut value = index as u64 ^ 0x9e37_79b9_7f4a_7c15;
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    (value & 0xff) as u8
}
