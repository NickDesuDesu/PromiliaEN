# PromiliaEN project instructions

Build the PromiliaEN (Azur Promilia JP translation) patcher from scratch in Rust. The patcher extracts Japanese text, carries translations across game updates, builds patched game files, and restores originals. Write product code in the new root Cargo package. Every shipped patcher operation must run independently of the old app, Node.js, and Python.

## How to use the reference

Treat `reference/` as read-only research material. Consult it to understand file formats, existing CSVs, user workflows, and failure cases. You may run the old workers separately to collect comparison data. Design the Rust implementation from those requirements. Do not copy modules, translate functions line by line, link the old crate, or invoke its workers from the new product.

Compare results where users depend on them, including CSV headers, key formats, source hashes, carryover decisions, and restored bytes. Investigate differences. When the old output is wrong, capture the smallest example that demonstrates the problem, test the intended result, and record the reason for the change under the task in `TASKS.md`. Keep the original capture intact for comparison. Use the same approach to improve error handling or simplify a fragile workflow.

## Working through the queue

1. Read `TASKS.md`. Move the first available **To do** task to **In progress**. Skip tasks tagged `[human]` and tasks with blocked dependencies.
2. Implement the behavior and test it through the entry point its caller uses. Make routine design decisions locally and record consequential ones under the task.
3. Run the full checks. Move the task to **Done** with a short outcome and include that update in the commit. Keep each commit focused on a change a reviewer can understand on its own.
4. If three different approaches fail, record the blocker and continue with the next independent task. Append a summary to the **Session log** when the queue is exhausted.

## Commit messages

Write a short subject in the imperative. Name the concrete change in words you would use with another maintainer. For example, `Keep translations when a game update moves a row` or `Show which backup file failed verification`. Task IDs belong in the queue. A body is optional when the reason, trade-off, or compatibility impact deserves explanation. Leave out routine status updates and boilerplate.

## Catalog compatibility

Write the eight-column combined CSV as UTF-8 with BOM and CRLF. The exact header is:

    kind,table,id,field,key,source,source_sha256,translation

Preserve the three-column startup locale format (`key,source,translation`). See [the catalog guide](data/README.md) for the four row kinds, key grammar, and hash rules. Count a translation when it is nonblank and differs from the source. Preserve formatting placeholders and markup.

On update, emit one row per current key. Carry a translation when the source is verified and still matches. For moved keys, require an unambiguous verified source match in the same context. Leave new or changed text available for review. Never renumber keys by hand.

## Local data and game files

- Resolve the game directory from a per-invocation `--game-dir <folder>` option, then `PROMILIAEN_GAME_DIR`, then `config/game.local.json` (`game_dir`). If none is configured, explain how to set it. The kit includes this machine's path in the local config.
- Reading the install is allowed. Use synthetic fixtures for routine tests. Optional integration tests should report a visible skip when the game or local comparison data is absent.
- Write staging outputs and backups under the per-user state folder (`%LOCALAPPDATA%\PromiliaEN`, overridden by `PROMILIAEN_STATE_DIR`), keyed by the selected installation, and local captures under `data/golden/`. Exercise write and restore tests on staging copies. Live writes require a passing full suite and the backup-first apply pipeline from T-014/T-015.
- Keep the reference, game assets, full exports, local captures, encryption keys, and API credentials out of Git. `PROMILIAEN_UNITY_KEY` is an optional local override.

## Development commands

T-001 creates the root Cargo package and converts `scripts/check.ps1` to run the Rust checks. Until then the script runs the starter kit's Python sample checks only. After T-001, use `powershell -File scripts/check.ps1` for the full check and `cargo test --locked` for the Rust suite. Declare Rust dependencies in `Cargo.toml` and commit the application's `Cargo.lock`. Update the setup guide when commands change.
