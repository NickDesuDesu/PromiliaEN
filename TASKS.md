# PromiliaEN work queue

Follow [the project instructions](AGENTS.md). Pick the first available task, move it to **In progress**, and record the outcome and important decisions before committing. Keep the IDs here for tracking. Give the commit a subject that describes what changed, such as `Reject duplicate keys before updating a catalog`.

Build each capability in Rust. The acceptance criteria describe observable behavior. Use local reference captures for comparison and document intentional differences with a focused regression test.

## To do

- [ ] **T-006 — Extract catalog rows.** Export table, shared, and startup rows using the documented keys, occurrence handling, and CSV encoding.
      **Done when** synthetic inputs produce the expected keys, quoted cells, placeholders, and exact header.
- [ ] **T-007 — Verify extraction through the CLI.** Provide a Rust `extract` command. Compare the output for the same revision and feature set against the local baseline. Include static UI in the comparison once T-013 lands.
      **Done when** a fixture exercises the CLI on every run, the optional baseline check explains any skip, and each intentional difference has a regression case.
- [ ] **T-008 — Validate translation catalogs.** Read both the eight-column combined catalog and the three-column locale file. Validate kinds and keys and report translated counts.
      **Done when** tests exercise the production reader with the sample, all row kinds, blank and duplicate keys, and malformed headers.
- [ ] **T-009 — Carry translations across updates.** Prefer a verified same-key match. For a moved key, require a verified source match in the same context with one agreed translation. Accept equivalent CRLF/LF source text.
      **Done when** tests cover a moved ID, conflicting translations, stale hashes, changed text, and distinct new rows. Assert the output keys and the carried, remapped, changed, and missing counts.
- [ ] **T-010 — Update a CSV from a fresh extraction.** Expose an `update` command that accepts a previous catalog and writes a new one with the T-009 decisions.
      **Done when** a CLI test checks output and hand-calculated counts. Repeating an update preserves the translations and produces no duplicate keys.
- [ ] **T-011 — Resolve the local UnityCN key.** Support the existing local key workflow and the optional `PROMILIAEN_UNITY_KEY` override in Rust. Keep key material out of logs.
      **Done when** synthetic cases cover invalid inputs and the optional local self-test checks the result against the private baseline.
- [ ] **T-012 — Read and rebuild supported Unity bundles.** Preserve the bundle format and codec settings used by the supported game revision.
      **Done when** synthetic codec round trips run on every checkout and an optional local bundle can be rebuilt and reopened with its contents intact.
- [ ] **T-013 — Extract and stage static UI text.** Read the Japanese static UI table, apply verified translations to a staging copy, and update its manifest and hash.
      **Done when** reopening the staged bundle returns the expected translated values, unaffected entries still resolve, and static UI participates in the extraction comparison.
- [ ] **T-014 — Back up and restore originals.** Store original bytes under `tmp/backup/` with paths, sizes, and SHA-256 hashes. Verify all affected files before restoring.
      **Done when** staging tests demonstrate byte-exact recovery and a failed preflight preserves the backup and every destination.
- [ ] **T-015 — Apply translations through staging.** Build patched outputs under `build/`, verify them, and use the backup-first workflow for installation.
      **Done when** an end-to-end test installs into a staging copy, exercises recovery from an interrupted install, and restores every original byte.
- [ ] **T-016 — Prepare a release.** Add `scripts/release.ps1` to run the full checks, tag the tested version, and push the tag.
      **Done when** dry-run mode works from a clean checkout without creating or pushing a tag.

## In progress

(none)

## Done

- [x] **T-001 — Set up the Rust project.** Root Cargo package `promiliaen` with a library and CLI. `src/config.rs` resolves the game folder from `PROMILIAEN_GAME_DIR`, then `game_dir` in `config/game.local.json`, and reports an actionable error naming both sources. `promiliaen doctor` prints the resolved folder, its source, and the `AzurPromiliaJP_Data` path, and fails before any work when the layout is wrong. `scripts/check.ps1` now runs `cargo fmt --all -- --check` then `cargo test --locked`; `requirements.txt` and the Python runner are retired.
      **Decisions:** The checkout had no `data/strings.sample.csv` or `tests/test_csv_catalog.py`, so the sample and its assertions were rebuilt in Rust (`tests/sample_catalog.rs`) from `data/README.md`; its rows are synthetic so no game text enters Git, and the test verifies BOM + CRLF, the exact header, key grammar, hashes, quoting, and the translated count. `AGENTS.md`, `README-SETUP.md`, and `TASKS.md` were listed in `.gitignore`, which would have kept this queue update out of commits; those rules were removed and the files are now tracked. The CLI is hand-written instead of adding an argument-parser dependency. The config file is read relative to the working directory; environment lookup is injected through the `Environment` trait so tests never mutate process-wide state.
      **Verified:** `check.ps1` passes in a copy of the tracked tree with no `config/`, `reference/`, game folder, Node.js, or Python. `doctor` resolves this machine's configured install. Config precedence, missing configuration, malformed config, and a folder without `AzurPromiliaJP_Data` are covered by tests.
- [x] **T-002 — Capture a local baseline.** Captured `data/golden/japanese_local.csv` (package revision 3283940: 176,513 table rows, 0 shared strings, 113 startup rows), `japanese_local.log`, and a redacted `key_selftest.txt` under the git-ignored `data/golden/`. `tools/README.md` records the revision, options, staged inputs, and reproducible commands.
      **Decisions:** The live install still carries the old app's translation patch (every file in the backup plan matches its patched hash), and live writes are not allowed before T-014/T-015, so the baseline is extracted from the backup originals staged under `tmp/baseline-game`; the live install was not modified. Static UI was left out of the baseline (`--require-static-ui` and `PROMILIAEN_UNITY_KEY` are not used) so the capture does not depend on key material; T-013 adds it to the extraction comparison. The key helper's printed key is never stored: `key_selftest.txt` keeps only its SHA-256 fingerprint for T-011's optional local self-test. The starter kit's retired Python sample generator is no longer referenced.
      **Verified:** Re-running the documented extraction reproduced the CSV SHA-256 exactly. `check.ps1` passes with the captures present; the suite also passes in a clean clone without them.
- [x] **T-003 — Read packages and manifests.** `src/package.rs` parses the 2.3.1 `OOY` manifest shared by `raw_*` and `default_package`, resolves a package's newest manifest and its pack folders, and reads a bundle's declared byte range while checking the pack size and bundle CRC-32.
      **Decisions:** One reader handles both pipelines: the record layout (assets 24 bytes, bundles 56, packs 48, pack names as two base-38 numbers) is identical, so the pipeline string only labels the package. A new manifest in `.res/<package>/ManifestFiles` beats `StreamingAssets/.res/<package>` at the same revision, and packs are searched in the update `BundleFiles` first and then the installed build. Every bundle range is validated at parse time, and a slice read re-checks the file size and CRC before returning bytes so a changed installation fails before any text is touched. Package names are restricted to letters, digits, and underscores to keep path joins inside the data folder.
      **Verified:** 28 synthetic tests cover a valid slice, multi-bundle packs, newest-manifest selection, base-layer fallback, out-of-range bundles, missing packs, truncated manifests and packs, checksum mismatches, unknown versions, and trailing bytes. The optional local test parses this machine's manifests (revision 3283940: `raw_base_package` 26 packs, `raw_streaming_package` 26,757, `default_package` 9,347 packs/402,779 bundles) and reports a skip when no game is configured.
- [x] **T-004 — Decode wrapped package data.** `src/codec.rs` recovers the one-mebibyte XOR mask from a group of wrapped `.r` archives and decodes whole archives or absolute slices. Recovery reproduces the reference algorithm: per-slice peak histograms, unique sample alignment, a voted base block, and a single valid rotation schedule.
      **Decisions:** Mask slices are recovered in chunks of eight, so histograms stay near 32 MB while every payload byte is visited once; the reference's 256 passes are mathematically identical but much slower. Tie-breaking (first maximum for the anchor and peaks, first-best shift) follows the reference so both tools decode the same bytes. No mask or key is stored: it is derived per wrapper group, and `decode_slice` rejects ranges inside the 4120-byte header.
      **Verified:** A synthetic 4 MiB fixture with a self-describing rotation schedule recovers exactly the constructed mask and decodes to the expected plaintext and sub-slices, with error cases for empty samples, short or unwrapped files, and out-of-range slices. The optional local test reads the real 134 MB pool pack (staged baseline first, installed cache second), recovers the codec, and validates the pool header and its `vstring.bytes` identity string; it reports a skip when neither copy exists.
- [x] **T-005 — Read pools and language tables.** `src/pool.rs` parses VString pools (20-byte header at `hash_size`, absolute offset table, negative-length empty strings, UTF-8 validation). `src/tables.rs` parses the base and per-language LRGB1001 indexes, validates names, codes, duplicates, marker placement, and table ranges, selects Japanese (`jp`, then `ja`, then `ja-JP`), and reads a table's header, schema sections, stride/id footer, and records.
      **Decisions:** Index entries keep archive order in vectors rather than maps, because the reference extractor's row order follows the index and T-006's baseline comparison depends on it. Absolute stored table/string offsets are converted to payload offsets after bounds checks, so callers never add the wrapper header themselves. The table header keeps the reference's 36-byte base before the schema sections (four reserved bytes follow the section sizes); record extents must fill the blob exactly. Japanese selection mirrors the reference fallback order.
      **Verified:** Synthetic fixtures cover pool lookups, empty entries, bad keys/offsets/UTF-8, index offsets, duplicate names and languages, Japanese fallback and absence, missing markers, truncated indexes, and bad record extents. An optional local test recovers and decodes the real pool (identity `Assets/.../vstring.bytes`) and the real table archive (`jp` selected, first Japanese table reports two columns, stride 12, and records), skipping visibly when the game is not present.

## Blocked

(none)

## Session log

(none yet)
