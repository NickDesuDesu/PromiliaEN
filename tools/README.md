# tools/ — standalone scripts and reference-worker commands

Use the read-only snapshot in `reference/` to collect comparison data. The new Rust implementation lives in the root Cargo package. Its build, tests on synthetic fixtures, and release run independently of the reference workers.

## Reference worker commands (used for golden captures)

Requires Node.js 24+ on PATH (`node:zlib.crc32`; this machine was tested with
Node v26.13.1). The game directory resolves from `PROMILIAEN_GAME_DIR`, else
`config/game.local.json` (`game_dir`) — on this machine
`\\vmware-host\Shared Folders\YostarGames\AZUPRO_JP`.

- Full extraction (golden baseline, task T-002):
  `node reference/workers/extract_japanese.cjs <game-dir> --output data/golden/japanese_local.csv`
  `<game-dir>` is the folder containing `AzurPromiliaJP_Data/`. Add
  `--require-static-ui` to fail when the UnityCN key is unavailable, and
  `PROMILIAEN_UNITY_KEY=<16-byte key>` to include the static UI table.
- UnityCN key selftest:
  `node reference/workers/extract_key.cjs <game-dir>\AzurPromiliaJP_Data\il2cpp_data\Metadata\global-metadata.dat --selftest`
  It locates `GameAssembly.dll` next to the metadata, runs the game's own
  decoding routine on a mini x86-64 interpreter, and prints the 16-byte key
  as the first console line.
- The extractor refuses to write inside the game folder, refuses to
  overwrite an existing output, and exits non-zero with a message on any
  validation failure — cover those output protections in the Rust CLI tests.

## Captured baseline (T-002, revision 3283940)

Captures live in `data/golden/` and are git-ignored: they contain game text and
a key fingerprint. The ordinary Rust suite never reads them.

The live install currently has the old app's translation patch applied, so the
baseline is extracted from the original bytes that the old app saved in
`AzurPromiliaJP_Data/azur-promilia-gameplay.backup/`. Stage those originals
under `tmp/baseline-game` (the exact file list and hashes are in
`data/golden/README.md`), then:

```powershell
# Gameplay tables and startup text from the staged originals. Static UI is
# deferred to T-013, so no UnityCN key is passed here.
node reference/workers/extract_japanese.cjs tmp/baseline-game --output data/golden/japanese_local.csv

# Locate the game's decoder and verify the built-in block test. The printed
# key is redacted in the capture; only its SHA-256 fingerprint is kept.
node reference/workers/extract_key.cjs "<game-dir>\AzurPromiliaJP_Data\il2cpp_data\Metadata\global-metadata.dat" --selftest
```

The captured run reported package revision `3283940`: 176,513 table rows, 0
shared strings (503 shared tables with unsupported layouts skipped), 113
startup rows, and 0 static UI rows. The combined CSV is 38,209,765 bytes with
SHA-256
`caff136a543c1e0f4ded53b6afc818fbe5efa79193a8bbf250467beb3235f4cb`;
A second capture includes static UI text (T-013). It uses the same staged
originals plus the original `default_package` manifest, pack, and hash, and
runs with `--require-static-ui` and the derived key:

```powershell
node reference/workers/extract_japanese.cjs tmp/baseline-game --output data/golden/japanese_local_with_static_ui.csv --require-static-ui
```

It reports 176,513 table rows, 0 shared strings, 113 startup rows, and 3,573
static UI rows. The CSV is 38,851,548 bytes with SHA-256
`cd76db8eb124d04434c63b54db43944ce6588d0c92204e13fe81d009c368b1bc`.
The CLI baseline test prefers this capture when a local key is available and
falls back to the static-UI-free capture otherwise.

re-running the extraction reproduced that hash. `data/golden/key_selftest.txt`
records the redacted self-test (exit 0, `[+] selftest PASS`) and the printed
key's SHA-256. The Rust patcher derives the same key natively (`src/unitycn`):
it locates the game's decoder by signature and runs only the instructions that
routine uses. An optional local test compares the derived key's fingerprint
with this baseline; set `PROMILIAEN_UNITY_KEY` (exactly 16 bytes) to override
the derivation. The key is never written to disk.

The optional bundle check parses, rebuilds, and reopens the real static UI
bundle from `default_package` pack `l6id5lhgpsnucovamff5a.r`, bundle 369183,
and falls back to `data/golden/static_ui_bundle.bin` when that pack is absent.
The reference hint pack used by `static_ui.cjs` is not present in this build,
so the capture was located with `static_ui.findTable`; see
`data/golden/README.md` for its hashes.

## Performance measurement (T-026)

The measured workload is the staged original revision 3283940 in
`tmp/baseline-game` (275,980,721 bytes on the local C: drive), with static UI
included and `data/golden/japanese_local_with_static_ui.csv` as the prior
catalog. Build both release tools (copy `reference/` somewhere writable and run
`cargo build --release --locked` there). Set `PROMILIAEN_GAME_DIR`,
`PROMILIAEN_STATE_DIR`, and `PROMILIAEN_UNITY_KEY` (derive it transiently with
`extract_key.cjs --selftest`; never print or commit it), then run three warm
repetitions of each:

```powershell
target/release/promiliaen.exe extract out.csv
target/release/promiliaen.exe update data/golden/japanese_local_with_static_ui.csv out-updated.csv
<reference>/azur-promilia-locale.exe export-all tmp/baseline-game ref.csv
<reference>/azur-promilia-locale.exe export-all tmp/baseline-game ref-updated.csv --carry-from data/golden/japanese_local_with_static_ui.csv
```

Warm medians on a 6-CPU i5-11400H / 8 GiB / Windows 10 machine: Rust Extract
4.216 s, reference Extract 5.368 s; Rust Update 4.999 s, reference Update
5.448 s. Rust peak working sets were 466 MiB (Extract) and 583 MiB (Update);
the reference figures include its Node child. Both tools produce the same
180,199 rows (176,513 table, 113 startup, 3,573 static UI); the old CLI uses
minimal CSV quoting and a different static UI/startup order, so compare parsed
rows rather than bytes. The phase log from a run splits Rust Extract into
codec recovery 1.63 s, row generation about 1.0 s, candidate scanning 0.85 s,
CSV render/write 0.27 s, decode 0.20 s, and archive reads 0.13 s. Codec
recovery is the first bottleneck shared by Extract and Update.

After T-027, the same workload measures Rust Extract 2.399 s and Update
3.238 s (warm medians) with the same peak working sets; serial
(`PROMILIAEN_JOBS=1`) and automatic runs produce the same SHA-256. The codec
histogram chunks now run on a bounded pool (0.63 s at six workers) and pack
existence is listed once per package (scan 0.03 s). Row generation (about
1.0 s) is the largest phase that remains serial. The measurement script and
raw results from the session are under the git-ignored `tmp/measure/`.

## Sample catalog

`data/strings.sample.csv` is maintained by hand. `tests/sample_catalog.rs`
checks its BOM, CRLF bytes, exact header, key grammar, and SHA-256 values.
Update a hash whenever you edit a source cell. The starter kit's Python
`tools/make_sample.py` is retired.

## Batch translation (planned in T-016)

The Rust batch translation command will process blank translations, apply the glossary, validate placeholders, and read credentials from `GLM_API_KEY`.

## CSV formats

See `data/README.md` for the full schema and key-format rules.
