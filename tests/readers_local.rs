//! Optional checks that the pool and table readers accept the real archives.
//!
//! Uses the staged baseline copies when present, then the installed update
//! cache. Reports a visible skip when neither is available.

use std::path::{Path, PathBuf};

use promiliaen::codec::Codec;
use promiliaen::config::{CONFIG_PATH, ProcessEnvironment, resolve_game_dir};
use promiliaen::pool::Pool;
use promiliaen::tables::LanguageTables;

const POOL_PACK: &str = "heqmts9lcjdvbupu0x2wpg.r";
const TABLE_PACK: &str = "5g1m5b4sbqlfalcxoaquw.r";
const POOL_IDENTITY: &str = "Assets/ResourcesAssets/Config/VString/vstring.bytes";

fn locate(package: &str, pack: &str) -> Option<PathBuf> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let staged = manifest_dir
        .join("tmp/baseline-game/AzurPromiliaJP_Data/.res")
        .join(package)
        .join("BundleFiles")
        .join(pack);
    if staged.is_file() {
        return Some(staged);
    }

    let config = manifest_dir.join(CONFIG_PATH);
    let game = resolve_game_dir(&config, &ProcessEnvironment).ok()?;
    let live = game
        .data_dir()
        .join(".res")
        .join(package)
        .join("BundleFiles")
        .join(pack);
    live.is_file().then_some(live)
}

#[test]
fn reads_the_real_pool_and_language_tables() {
    let Some(pool_path) = locate("raw_base_package", POOL_PACK) else {
        eprintln!("skipping: no raw_base_package pool pack is available locally");
        return;
    };
    let Some(table_path) = locate("raw_streaming_package", TABLE_PACK) else {
        eprintln!("skipping: no raw_streaming_package table pack is available locally");
        return;
    };

    let pool_archive = std::fs::read(&pool_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", pool_path.display()));
    let pool_codec = Codec::recover(&[&pool_archive])
        .unwrap_or_else(|error| panic!("recover codec from {}: {error}", pool_path.display()));
    let pool_payload = pool_codec
        .decode(&pool_archive)
        .unwrap_or_else(|error| panic!("decode {}: {error}", pool_path.display()));
    let pool = Pool::parse(&pool_payload)
        .unwrap_or_else(|error| panic!("parse {}: {error}", pool_path.display()));
    assert!(pool.count() > 0, "pool has strings");
    assert_eq!(
        pool.text(1).expect("pool identity"),
        POOL_IDENTITY,
        "pool identity"
    );

    let table_archive = std::fs::read(&table_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", table_path.display()));
    let table_codec = Codec::recover(&[&table_archive])
        .unwrap_or_else(|error| panic!("recover codec from {}: {error}", table_path.display()));
    let table_payload = table_codec
        .decode(&table_archive)
        .unwrap_or_else(|error| panic!("decode {}: {error}", table_path.display()));
    let tables = LanguageTables::parse(&table_payload)
        .unwrap_or_else(|error| panic!("parse {}: {error}", table_path.display()));
    assert_eq!(
        tables.japanese_code().expect("Japanese language"),
        "jp",
        "table archive language"
    );
    let japanese = tables.japanese().expect("Japanese language");
    assert!(!japanese.tables().is_empty(), "Japanese index lists tables");

    let entry = &japanese.tables()[0];
    let table = tables
        .table_at(entry.offset())
        .unwrap_or_else(|error| panic!("table {:?}: {error}", entry.name()));
    assert_eq!(table.columns(), 2, "Japanese tables have two columns");
    assert_eq!(table.stride(), 12, "Japanese records are twelve bytes");
    assert!(table.rows() > 0, "the first Japanese table has records");
}
