//! Optional comparison of the wrapped-archive codec against the real game.
//!
//! The pool pack is large, so the check uses the staged baseline copy when it
//! exists and falls back to the installed update cache. It reports a visible
//! skip when neither is available.

use std::path::{Path, PathBuf};

use promiliaen::codec::{Codec, WRAPPED_HEADER_SIZE};
use promiliaen::config::{CONFIG_PATH, ProcessEnvironment, resolve_game_dir};

/// Pack that holds the VString pool for the captured revision.
const POOL_PACK: &str = "heqmts9lcjdvbupu0x2wpg.r";
/// Identity string the pool stores at index 1.
const POOL_IDENTITY: &str = "Assets/ResourcesAssets/Config/VString/vstring.bytes";

fn pool_archive_path() -> Option<PathBuf> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let staged = manifest_dir
        .join("tmp/baseline-game/AzurPromiliaJP_Data/.res/raw_base_package/BundleFiles");
    let staged = staged.join(POOL_PACK);
    if staged.is_file() {
        return Some(staged);
    }

    let config = manifest_dir.join(CONFIG_PATH);
    let game = resolve_game_dir(&config, &ProcessEnvironment).ok()?;
    let live = game
        .data_dir()
        .join(".res/raw_base_package/BundleFiles")
        .join(POOL_PACK);
    live.is_file().then_some(live)
}

fn u32_at(codec: &Codec, archive: &[u8], offset: usize) -> u32 {
    let bytes = codec
        .decode_slice(archive, offset, 4)
        .unwrap_or_else(|error| panic!("decode offset {offset}: {error}"));
    u32::from_le_bytes(bytes.try_into().expect("four bytes"))
}

fn i32_at(codec: &Codec, archive: &[u8], offset: usize) -> i32 {
    let bytes = codec
        .decode_slice(archive, offset, 4)
        .unwrap_or_else(|error| panic!("decode offset {offset}: {error}"));
    i32::from_le_bytes(bytes.try_into().expect("four bytes"))
}

#[test]
fn decodes_the_real_vstring_pool() {
    let Some(path) = pool_archive_path() else {
        eprintln!("skipping: no raw_base_package pool pack is available locally");
        return;
    };
    let archive =
        std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let codec = Codec::recover(&[&archive])
        .unwrap_or_else(|error| panic!("recover codec from {}: {error}", path.display()));

    // The pool states its own bounds; these checks mirror the reference
    // extractor's identity test.
    let hash_size = u32_at(&codec, &archive, WRAPPED_HEADER_SIZE) as usize;
    let header = WRAPPED_HEADER_SIZE + hash_size;
    let total = u32_at(&codec, &archive, header) as usize;
    let start = u32_at(&codec, &archive, header + 4) as usize;
    let offsets = u32_at(&codec, &archive, header + 8) as usize;
    let strings = u32_at(&codec, &archive, header + 12) as usize;
    let count = u32_at(&codec, &archive, header + 16) as usize;

    assert_eq!(start, header, "pool start follows its header");
    assert_eq!(total, archive.len() - start, "pool length covers the file");
    assert_eq!(offsets, start + 20, "offset table follows the header");
    assert_eq!(
        strings,
        offsets + count * 4,
        "string data follows the table"
    );
    assert!(strings <= archive.len(), "string data is inside the file");

    let identity_offset = u32_at(&codec, &archive, offsets + 4) as usize;
    let identity_length = i32_at(&codec, &archive, identity_offset);
    assert!(identity_length > 0, "pool index 1 has a string length");
    let identity = codec
        .decode_slice(&archive, identity_offset + 4, identity_length as usize)
        .expect("decode pool identity");
    assert_eq!(
        String::from_utf8(identity).expect("identity is UTF-8"),
        POOL_IDENTITY
    );
}
