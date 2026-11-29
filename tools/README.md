# tools/ — standalone scripts and reference-worker commands

Use the read-only snapshot in `reference/` to collect comparison data. The new Rust implementation lives in the root Cargo package. Its build, tests on synthetic fixtures, and release run independently of the reference workers.

## Reference worker commands (used for golden captures)

Requires Node.js 24+ on PATH (`node:zlib.crc32`; the old app was tested on
Node 26). The game directory resolves from `PROMILIAEN_GAME_DIR`, else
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

## make_sample.py

Regenerates `data/strings.sample.csv` (BOM + CRLF, correct
`source_sha256` values). Run it after changing the sample rows so the
hashes stay truthful.

## Batch translation (planned in T-016)

The Rust batch translation command will process blank translations, apply the glossary, validate placeholders, and read credentials from `GLM_API_KEY`.

## CSV formats

See `data/README.md` for the full schema and key-format rules.
