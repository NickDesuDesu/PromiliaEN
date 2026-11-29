//! Optional self-test: derive the UnityCN key from the installed game and
//! compare it with the private baseline captured in T-002.
//!
//! Both the game and the baseline are local, so the check reports a visible
//! skip elsewhere. Only the fingerprint is compared; the key is never printed.

use std::fs;
use std::path::Path;

use promiliaen::config::{CONFIG_PATH, ProcessEnvironment, resolve_game_dir};
use promiliaen::unitycn::derive_key;

#[test]
fn derived_key_matches_the_private_baseline() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let baseline_path = manifest_dir.join("data/golden/key_selftest.txt");
    if !baseline_path.is_file() {
        eprintln!(
            "skipping: no key baseline at {} (see tools/README.md)",
            baseline_path.display()
        );
        return;
    }
    let Ok(game) = resolve_game_dir(&manifest_dir.join(CONFIG_PATH), &ProcessEnvironment) else {
        eprintln!("skipping: no local game is configured");
        return;
    };
    let metadata_path = game
        .data_dir()
        .join("il2cpp_data")
        .join("Metadata")
        .join("global-metadata.dat");
    let assembly_path = game.root().join("GameAssembly.dll");
    if !metadata_path.is_file() || !assembly_path.is_file() {
        eprintln!("skipping: the key inputs are not present in the installation");
        return;
    }

    let baseline = fs::read_to_string(&baseline_path).expect("read the key baseline");
    let fingerprint = baseline
        .lines()
        .find_map(|line| line.strip_prefix("printed_key_sha256:"))
        .map(str::trim)
        .filter(|value| value.len() == 64)
        .expect("the baseline records a key fingerprint");

    let metadata = fs::read(&metadata_path).expect("read global-metadata.dat");
    let assembly = fs::read(&assembly_path).expect("read GameAssembly.dll");
    let key = derive_key(&metadata, &assembly).expect("derive the UnityCN key");

    assert_eq!(
        key.fingerprint(),
        fingerprint,
        "the derived key does not match the baseline"
    );
    assert_eq!(format!("{key:?}"), "UnityKey(<redacted>)");
}
