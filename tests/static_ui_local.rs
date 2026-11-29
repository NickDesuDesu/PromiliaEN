//! Optional end-to-end check for static UI translation staging.
//!
//! Reads the real Japanese table, translates a few rows, stages the pack,
//! manifest, and hash under a temporary directory, and reopens the staged
//! bundle to verify translated and unaffected rows. Reports a visible skip
//! when the game or key is unavailable.

use std::fs;
use std::path::{Path, PathBuf};

use md5::Digest as _;
use promiliaen::catalog::{Row, RowKind, source_hash};
use promiliaen::config::{CONFIG_PATH, ProcessEnvironment, resolve_game_dir};
use promiliaen::package::{Manifest, Package};
use promiliaen::static_ui::{StaticUi, stage};
use promiliaen::unitycn::resolve_key;
use tempfile::TempDir;

fn installed_bundle(data_dir: &Path) -> Option<Vec<u8>> {
    for package in Package::layers(data_dir, "default_package").ok()? {
        let manifest = package.manifest().ok()?;
        let pack = manifest.find_pack("l6id5lhgpsnucovamff5a.r")?;
        let bundle = manifest
            .bundles_in_pack(pack.index() as u32)
            .find(|bundle| bundle.index() == 369_183)?;
        return package.read_bundle(&manifest, bundle).ok();
    }
    None
}

fn find_staged_manifest(root: &Path) -> Option<PathBuf> {
    for entry in fs::read_dir(root).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_staged_manifest(&path) {
                return Some(found);
            }
        } else if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.starts_with("0release_default_package_") && name.ends_with(".bytes")
            })
        {
            return Some(path);
        }
    }
    None
}

#[test]
fn stages_and_reopens_translated_static_ui() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Ok(game) = resolve_game_dir(&manifest_dir.join(CONFIG_PATH), &ProcessEnvironment) else {
        eprintln!("skipping: no local game is configured");
        return;
    };
    let data = game.data_dir();
    let Ok(key) = resolve_key(game.root(), &ProcessEnvironment) else {
        eprintln!("skipping: the UnityCN key is unavailable");
        return;
    };
    let Some(bundle_bytes) = installed_bundle(&data) else {
        eprintln!("skipping: the static UI bundle is not installed");
        return;
    };
    let table = StaticUi::read(&bundle_bytes, &key).expect("read static UI table");
    assert!(table.rows().len() > 3, "table has rows");

    let mut catalog = Vec::new();
    for (index, row) in table.rows().iter().take(3).enumerate() {
        let translation = format!("TEST TRANSLATION {}", index + 1);
        let mut catalog_row = Row::new(
            RowKind::StaticUi,
            "ast_staticTextKeyConfig",
            &row.id,
            "value",
            format!("static_ui:{}", row.id),
            &row.source,
        );
        catalog_row.translation = translation;
        catalog.push(catalog_row);
    }

    let staging = TempDir::new().expect("staging directory");
    let staged = stage(&data, &key, &catalog, staging.path()).expect("stage static UI");
    assert_eq!(staged.applied, 3);
    assert_eq!(staged.unknown, 0);
    assert_eq!(staged.files.len(), 3, "pack, manifest, and hash");

    let manifest_path = find_staged_manifest(staging.path()).expect("staged manifest");
    let manifest_bytes = fs::read(&manifest_path).expect("read staged manifest");
    let manifest = Manifest::parse(&manifest_bytes).expect("parse staged manifest");
    let pack = manifest
        .find_pack("l6id5lhgpsnucovamff5a.r")
        .expect("staged pack entry");
    let bundle = manifest
        .bundles_in_pack(pack.index() as u32)
        .find(|bundle| bundle.index() == 369_183)
        .expect("staged bundle entry");
    let pack_path = manifest_path
        .parent()
        .and_then(Path::parent)
        .expect("ManifestFiles parent")
        .join("BundleFiles")
        .join(pack.name());
    let pack_bytes = fs::read(&pack_path).expect("read staged pack");
    assert_eq!(pack.size(), pack_bytes.len() as u64, "pack size updated");
    let start = bundle.offset() as usize;
    let end = start + bundle.size() as usize;
    let packed = &pack_bytes[start..end];
    assert_eq!(
        bundle.crc32(),
        crc32fast::hash(packed),
        "bundle CRC updated"
    );
    let reopened = StaticUi::read(packed, &key).expect("reopen staged bundle");

    assert_eq!(reopened.rows().len(), table.rows().len());
    let expected = catalog
        .iter()
        .map(|row| (row.id.as_str(), row.translation.as_str()))
        .collect::<std::collections::HashMap<_, _>>();
    for (before, after) in table.rows().iter().zip(reopened.rows()) {
        assert_eq!(before.id, after.id);
        let want = expected
            .get(before.id.as_str())
            .copied()
            .unwrap_or(&before.source);
        assert_eq!(&after.source, want, "row {}", before.id);
    }

    let hash_path = manifest_path.with_extension("hash");
    let hash = fs::read(&hash_path).expect("read staged hash");
    let digest = format!("{:x}", md5::Md5::digest(&manifest_bytes));
    assert_eq!(&hash[..32], digest.as_bytes(), "manifest hash updated");

    // A stale catalog row must be rejected before anything is written.
    let stale = TempDir::new().expect("second staging directory");
    let mut bad = catalog[0].clone();
    bad.source = "different text".to_owned();
    bad.source_sha256 = source_hash(&bad.source);
    let error = stage(&data, &key, &[bad], stale.path()).expect_err("stale source");
    assert!(error.to_string().contains("no longer matches"), "{error}");
    assert!(
        find_staged_manifest(stale.path()).is_none(),
        "nothing is staged after a stale row"
    );
}
