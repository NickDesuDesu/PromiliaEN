//! Optional comparison of the CLI extraction with the captured baselines.
//!
//! When the static-UI capture and a local key are available, the check runs
//! with static UI included. Otherwise it compares the original capture without
//! static UI. Both captures and the game are local and git-ignored, so the
//! check reports a visible skip elsewhere.

use std::fs;
use std::path::Path;
use std::process::Command;

use promiliaen::config::{CONFIG_PATH, ProcessEnvironment, resolve_game_dir};
use promiliaen::unitycn::resolve_key;
use tempfile::TempDir;

fn run(cwd: &Path, game_root: &Path, key: Option<&str>, output: &Path) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_promiliaen"));
    command
        .current_dir(cwd)
        .env("PROMILIAEN_STATE_DIR", cwd.join("state"))
        .env_remove("PROMILIAEN_GAME_DIR")
        .env_remove("PROMILIAEN_UNITY_KEY")
        .env("PROMILIAEN_GAME_DIR", game_root)
        .args(["extract", output.to_str().expect("output path")]);
    if let Some(key) = key {
        command.env("PROMILIAEN_UNITY_KEY", key);
    }
    command.output().expect("run the promiliaen binary")
}

#[test]
fn extract_matches_the_local_baseline() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let game_root = manifest_dir.join("tmp/baseline-game");
    if !game_root
        .join("AzurPromiliaJP_Data/resources.assets")
        .is_file()
    {
        eprintln!(
            "skipping: no staged baseline under {} (see tools/README.md)",
            game_root.display()
        );
        return;
    }

    let with_static = manifest_dir.join("data/golden/japanese_local_with_static_ui.csv");
    let without_static = manifest_dir.join("data/golden/japanese_local.csv");
    let (baseline, key) = if with_static.is_file() {
        let Ok(real) = resolve_game_dir(&manifest_dir.join(CONFIG_PATH), &ProcessEnvironment)
        else {
            eprintln!("skipping: static UI needs a local key, but no game is configured");
            return;
        };
        let Ok(key) = resolve_key(real.root(), &ProcessEnvironment) else {
            eprintln!("skipping: the UnityCN key is unavailable");
            return;
        };
        let key = String::from_utf8(key.as_bytes().to_vec()).expect("the key is text");
        (with_static, Some(key))
    } else if without_static.is_file() {
        (without_static, None)
    } else {
        eprintln!("skipping: no captured baseline is present (see tools/README.md)");
        return;
    };

    let temp = TempDir::new().expect("temp directory");
    let output = temp.path().join("japanese_local.csv");
    let result = run(temp.path(), &game_root, key.as_deref(), &output);
    assert!(
        result.status.success(),
        "extract failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );

    let produced = fs::read(&output).expect("read produced catalog");
    let expected = fs::read(&baseline).expect("read baseline");
    assert_eq!(
        produced,
        expected,
        "the CLI extraction differs from {}",
        baseline.display()
    );
}
