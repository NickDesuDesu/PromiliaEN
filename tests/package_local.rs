//! Optional checks against a locally installed game.
//!
//! The game is not part of the repository, so these checks report a visible
//! skip and pass when it is absent. When it is present they are the only
//! routine coverage of the real manifest layout; a failure here means the
//! supported game revision changed.

use std::path::PathBuf;

use promiliaen::config::{CONFIG_PATH, ProcessEnvironment, resolve_game_dir};
use promiliaen::package::Package;

const PACKAGES: [&str; 3] = [
    "raw_base_package",
    "raw_streaming_package",
    "default_package",
];

#[test]
fn installed_package_manifests_parse() {
    let config = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(CONFIG_PATH);
    let game = match resolve_game_dir(&config, &ProcessEnvironment) {
        Ok(game) => game,
        Err(error) => {
            eprintln!("skipping: no local game is configured ({error})");
            return;
        }
    };
    let data = game.data_dir();
    if !data.is_dir() {
        eprintln!("skipping: {} was not found", data.display());
        return;
    }

    let mut parsed = 0;
    for name in PACKAGES {
        let package = match Package::open(&data, name) {
            Ok(package) => package,
            Err(error) => {
                eprintln!("skipping {name}: {error}");
                continue;
            }
        };
        let manifest = package
            .manifest()
            .unwrap_or_else(|error| panic!("{}: {error}", package.manifest_path().display()));
        assert_eq!(manifest.package(), name, "manifest package name");
        assert!(!manifest.revision().is_empty(), "{name} has a revision");
        assert!(!manifest.packs().is_empty(), "{name} lists packs");
        assert!(!manifest.bundles().is_empty(), "{name} lists bundles");
        parsed += 1;
        eprintln!(
            "checked {name} from the {} (revision {}, {} packs, {} bundles)",
            package.layer(),
            manifest.revision(),
            manifest.packs().len(),
            manifest.bundles().len()
        );
    }

    if parsed == 0 {
        eprintln!(
            "skipping: no package manifests were found under {}",
            data.display()
        );
    }
}
