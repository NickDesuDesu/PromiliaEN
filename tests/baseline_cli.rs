//! Optional comparison of the CLI extraction with the captured baseline.
//!
//! Requires the staged originals from T-002 under `tmp/baseline-game` and the
//! captured `data/golden/japanese_local.csv`. Both are local and git-ignored,
//! so the check reports a visible skip elsewhere.

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

#[test]
fn extract_matches_the_local_baseline() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let game_root = manifest_dir.join("tmp/baseline-game");
    let data_dir = game_root.join("AzurPromiliaJP_Data");
    let baseline = manifest_dir.join("data/golden/japanese_local.csv");
    if !data_dir.join("resources.assets").is_file()
        || !data_dir
            .join(".res/raw_base_package/BundleFiles/heqmts9lcjdvbupu0x2wpg.r")
            .is_file()
    {
        eprintln!(
            "skipping: no staged baseline under {} (see tools/README.md)",
            game_root.display()
        );
        return;
    }
    if !baseline.is_file() {
        eprintln!(
            "skipping: no captured baseline at {} (see tools/README.md)",
            baseline.display()
        );
        return;
    }

    let temp = TempDir::new().expect("temp directory");
    let output = temp.path().join("japanese_local.csv");
    let result = Command::new(env!("CARGO_BIN_EXE_promiliaen"))
        .current_dir(temp.path())
        .env_remove("PROMILIAEN_GAME_DIR")
        .env("PROMILIAEN_GAME_DIR", &game_root)
        .args(["extract", output.to_str().expect("output path")])
        .output()
        .expect("run the promiliaen binary");
    assert!(
        result.status.success(),
        "extract failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );

    let produced = fs::read(&output).expect("read produced catalog");
    let expected = fs::read(&baseline).expect("read baseline");
    assert_eq!(
        produced, expected,
        "the CLI extraction differs from the captured baseline"
    );
}
