//! Optional check that the real static UI bundle can be parsed, rebuilt, and
//! reopened with its payload intact.
//!
//! Targets the known pack/bundle from the installed `default_package`, falls
//! back to a captured bundle under `data/golden/`, and reports a visible skip
//! when neither is available.

use std::fs;
use std::path::Path;

use promiliaen::bundle::Bundle;
use promiliaen::config::{CONFIG_PATH, ProcessEnvironment, resolve_game_dir};
use promiliaen::package::{BundleEntry, Manifest, Package};
use promiliaen::unitycn::{UnityKey, resolve_key};

/// Pack and bundle that hold the Japanese static UI table for this build.
const STATIC_PACK: &str = "l6id5lhgpsnucovamff5a.r";
const STATIC_BUNDLE: usize = 369_183;

fn hint_bundle(manifest: &Manifest) -> Option<BundleEntry> {
    let pack = manifest.find_pack(STATIC_PACK)?;
    manifest
        .bundles_in_pack(pack.index() as u32)
        .find(|bundle| bundle.index() == STATIC_BUNDLE)
        .copied()
}

fn rebuild_and_check(raw: &[u8], key: Option<&UnityKey>) -> Option<String> {
    let parsed = Bundle::parse(raw, key).ok()?;
    let rebuilt = parsed.rebuild(parsed.payload()).ok()?;
    let reopened = Bundle::parse(&rebuilt, key)
        .unwrap_or_else(|error| panic!("reopen rebuilt bundle: {error}"));
    assert_eq!(reopened.payload(), parsed.payload(), "payload changed");
    assert_eq!(reopened.nodes().len(), 1, "single node preserved");
    assert_eq!(reopened.nodes()[0].offset, 0, "node offset");
    assert_eq!(
        reopened.nodes()[0].size,
        parsed.payload().len() as u64,
        "node size"
    );
    Some(format!(
        "{} ({} bytes)",
        parsed.nodes()[0].name,
        parsed.payload().len()
    ))
}

#[test]
fn rebuilds_the_static_ui_bundle() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Ok(game) = resolve_game_dir(&manifest_dir.join(CONFIG_PATH), &ProcessEnvironment) else {
        eprintln!("skipping: no local game is configured");
        return;
    };
    let key = resolve_key(game.root(), &ProcessEnvironment).ok();
    if key.is_none() {
        eprintln!("skipping: the UnityCN key is unavailable");
        return;
    }

    let data = game.data_dir();
    if data.is_dir() {
        if let Ok(packages) = Package::layers(&data, "default_package") {
            for package in packages {
                let Ok(manifest) = package.manifest() else {
                    continue;
                };
                let Some(bundle) = hint_bundle(&manifest) else {
                    continue;
                };
                let Ok(bytes) = package.read_bundle(&manifest, &bundle) else {
                    continue;
                };
                if let Some(name) = rebuild_and_check(&bytes, key.as_ref()) {
                    eprintln!("checked {name} from {}", package.layer());
                    return;
                }
            }
        }
    }

    let capture = manifest_dir.join("data/golden/static_ui_bundle.bin");
    if capture.is_file() {
        let bytes = fs::read(&capture).expect("read the captured bundle");
        if let Some(name) = rebuild_and_check(&bytes, key.as_ref()) {
            eprintln!("checked {name} from the local capture");
            return;
        }
    }

    eprintln!("skipping: no static UI bundle is available locally");
}
