# Starter kit for the PromiliaEN Rust rewrite

Use this kit to start a fresh implementation of the Windows translation patcher in Rust. The first task creates the Cargo project. The old Rust and Node.js patcher in `reference/` helps contributors check file formats and compare results. Build and ship the new app independently.

## What this kit contains

| File | Role |
|---|---|
| `AGENTS.md` | Rust implementation, game-file safeguards, testing, and commit conventions |
| `TASKS.md` | Ordered backlog with acceptance criteria for T-001 through T-021 |
| `reference/` | Read-only snapshot of the old patcher, excluded from Git |
| `config/game.local.json` | Local game path, excluded from Git |
| `tools/README.md` | How to capture reference outputs and run the historical workers |
| `data/README.md` | Combined and locale CSV formats and carryover rules |
| `data/strings.sample.csv`, `tests/sample_catalog.rs` | Sample catalog and the Rust checks that keep its encoding and hashes truthful |
| `scripts/check.ps1` | One-command Rust check: formatting, then the test suite |
| `.gitignore` | Excludes local inputs, exports, and secrets |

## Day 0 — one-time setup (about an hour)

### 1. Install the toolchain

- **DeepSeek Harness** (desktop app): download the Windows 64-bit build from
  <https://www.deepseek.com/en/harness>. Configure the model under
  **Settings → Models** with your DeepSeek API key
  (from <https://platform.deepseek.com>).
- Install stable Rust with Cargo and rustfmt using the Windows MSVC toolchain. Install Visual Studio C++ Build Tools with the Windows SDK for linking.
- Node.js 24+ is needed only to run the historical workers for local comparisons.
- Python and the reference app are not needed to build, test, or run the new patcher.

### 2. Fill the empty repo

1. Copy everything in this kit into your empty folder (the git repo). The kit
   already contains `reference/` — the complete old Rust + Node.js patcher,
   git-ignored — and `config/game.local.json` pointing at your game install,
   so there is nothing else to copy or configure.
2. From inside the repo:
   ```powershell
   git config core.autocrlf true
   git add -A
   git commit -m "Set up the PromiliaEN rewrite"
   ```
3. If the empty repo lives on GitHub, connect and push it:
   ```powershell
   git remote add origin <your-repo-url>
   git push -u origin main
   ```

### 3. Game install (already configured)

The kit ships `config/game.local.json` with the game root already set:

```json
{ "game_dir": "\\\\vmware-host\\Shared Folders\\YostarGames\\AZUPRO_JP" }
```

That folder contains `AzurPromiliaJP_Data/`, and agents resolve it
automatically — nothing to type. If you ever move the game, edit that file,
set `PROMILIAEN_GAME_DIR` in the environment, or pass `--game-dir "<folder>"`
to one command; the earlier source in that list wins.

Read game files for testing. Live writes require a passing full suite and the backup-first apply pipeline. T-011 covers local key resolution and the optional `PROMILIAEN_UNITY_KEY` override.

### 4. Point the harness at the repo

Open DeepSeek Harness → **Choose workspace** → add this project folder →
select it. The session composer stays disabled until a workspace is
selected, so if you cannot type into a session, this step is the reason.

### 5. Autonomy settings

The Web UI asks before operations that require approval "under the active
permission policy". Look for the permission/approval settings in the session
or workspace settings and allow **file edits and command execution inside
the workspace** without asking. Keep anything that reaches outside the
workspace (network, git push, installs) behind approval — you want the agent
writing code freely, not publishing freely. The plugins panel also ships
experimental **Auto approval review**, **Subagents**, and **Agent teams**
options if you want to go further later.

This is a public-preview product that iterates quickly, so exact menu wording
may differ. The kit is deliberately harness-agnostic: `AGENTS.md` +
`TASKS.md` work with any agentic harness (Claude Code, Codex CLI, OpenCode,
…), so you can switch later without touching the repo.

### 6. First session — kickoff prompt (copy verbatim)

```
Read AGENTS.md, then TASKS.md. Follow the task protocol: take the top
"To do" task, mark it "In progress", and work autonomously until its
Definition of Done — tests green, committed, task moved to "Done" with
decisions logged. Do not ask me questions; record decisions in TASKS.md
instead. Continue with the next task until none remain or you are blocked.
```

Review completed work with `git log -p`. After T-001, run `powershell -File scripts/check.ps1` from the project root to check formatting and run the Rust tests.

## Command line

Run the built binary with `cargo run --locked -- <command>`:

- `--game-dir "<folder>"` (before or after the command) uses that installation for this run, for example `promiliaen --game-dir "D:\Games\Azur Promilia JP" doctor`. It wins over the environment and the config file, and an invalid explicit path is an error instead of falling back.
- `doctor` shows the resolved game folder, where that setting came from, and checks that `AzurPromiliaJP_Data` exists.
- `extract <output.csv>` writes the combined Japanese catalog for the configured installation, including static UI rows when the UnityCN key can be resolved. Choose a new file outside the game folder; the command refuses to overwrite an existing catalog or write inside the installation.
- `update <previous.csv> <output.csv>` extracts the current text, carries verified translations from the previous catalog, and writes the result with carried/remapped/changed/missing counts. It uses the same output protections as `extract`.
- `apply <catalog.csv>` builds patched files in the installation's state folder, backs up every destination there, and installs the result. Leave translations blank to keep the Japanese text. Close the game first.
- `restore` verifies the backup and every destination, restores the originals byte-for-byte, and removes the backup. It refuses and changes nothing if any file was altered by another tool.

Backups and staging live under `%LOCALAPPDATA%\PromiliaEN\installations\<game folder>-<hash>\`, keyed by the selected installation, so an apply started from Explorer can be restored from a different terminal. Set `PROMILIAEN_STATE_DIR` to move that folder. A `tmp/backup` left by an older build is still restored, but only when its manifest records files inside the selected installation; another installation's backup is left alone.

Every command and window run also writes a timestamped session log to `%LOCALAPPDATA%\PromiliaEN\logs\` (moved with `PROMILIAEN_STATE_DIR`). A log records the operation and phase, package and table names, counts, elapsed time, skip reasons, and the full error chain, but never game text, translations, or key material; the 20 newest sessions are kept and one session stops after a size cap. If the log folder or file cannot be written, the patcher still runs and reports the log problem on stderr or in the window without replacing the operation's own result. Set `PROMILIAEN_STATE_DIR` to a writable folder if the default is not available.

The game folder resolves from `--game-dir`, else `PROMILIAEN_GAME_DIR`, else `config/game.local.json`. The patcher derives the UnityCN bundle key from the installed game when an operation needs it; set `PROMILIAEN_UNITY_KEY` to the 16-byte key to override derivation.

Extract and Update recover the wrapped-archive codec with a bounded worker pool. The count comes from the CPUs available to the process and the pending work, and `PROMILIAEN_JOBS=<n>` forces a count while `PROMILIAEN_MEMORY_MB=<n>` caps the parallel buffer budget (default 512 MiB). A single or unknown CPU, a job too small to split, or a budget that cannot hold two jobs falls back to one worker. Archive reads stay sequential; only the in-memory histogram chunks run in parallel, so a slower shared folder is never hit by several readers at once.

## Desktop window

Run the Windows app with `cargo run --locked --bin PromiliaEN-GUI`; the release build produces `PromiliaEN-GUI.exe` and keeps `promiliaen.exe` as the console binary. The window has a fixed size, validates the selected game folder (`AzurPromiliaJP_Data` is required, `AzurPromiliaJP.exe` is checked for launching) and translation CSV, and shows a short correction beside a field that is wrong.

**Extract CSV** creates a new catalog from the game alone. **Update CSV** needs the selected catalog and carries its translations into a new file. Both open a Save dialog, never overwrite an existing file, and select and remember the new catalog only after it was written. **Translation status** in Step 3 reports whether the remembered game folder already carries a PromiliaEN patch, an interrupted install, or files changed by another tool; it is checked in the background on startup and after the game folder, install, or restore changes, and Install stays disabled while that check runs. **Install Translation** is enabled when the game and catalog are valid, the catalog has translated rows, and no patch or unresolved recovery is recorded; close the game and launcher first. **Restore Original Files** is offered whenever the selected installation has a verified backup that can be restored, even if the catalog is missing. Below the status, a read-only log view follows the current session; it keeps a bounded tail, follows new events until you scroll up, and **Copy Logs** copies the complete saved session while **Open Logs Folder** opens the folder in File Explorer. **Launch Game** at the bottom starts `AzurPromiliaJP.exe` from the selected folder, with that folder as its working directory and `-start=azurpromilia_launcher` as its only argument; it is enabled once the executable exists and no patcher operation is running. Long operations run in the background, the actions are disabled while one is running, and the status area reports counts, skipped rows, or a concrete failure.

## Test build

Build both Windows executables in release mode and stage them together:

```powershell
powershell -File scripts/stage.ps1
```

The staged folder is `dist/PromiliaEN-Windows-x64/` (a build artifact, not committed) with `PromiliaEN-GUI.exe` for double-clicking and `promiliaen.exe` for the console. `README.txt` in that folder repeats the short usage notes. The release-mode smoke checks are `cargo test --release --locked --test apply_cli` for a staging-only apply/restore through the console and `cargo test --release --locked --test gui_workflow` for the desktop workflow; the GUI also accepts `--self-check [--scale 1.5]`.

Checking the game actually starts with the expected argument and displays the translation is a manual step on the user's installation: run the staged GUI, choose the game folder and catalog, install, click **Launch Game**, and confirm the launcher opens and the translated text appears in game.

Both selections are saved in `%LOCALAPPDATA%\PromiliaEN\settings.json` as they change and revalidated on the next launch, so the app behaves the same when opened from Explorer or a terminal. Set `PROMILIAEN_SETTINGS_PATH` to use a different file. A missing or unreadable settings file starts with empty fields and a note instead of failing; cancelling a folder or file picker keeps the previous selection.

`PromiliaEN-GUI.exe --self-check [--scale 1.5]` builds the window without showing it and prints the versioned title, icon size, tab order, and control rectangles. The smoke tests check layout at 100%, 125%, and 150%; a desktop too small for the requested scale shrinks the window to fit instead of clipping it. For a paced scrolling check, set `PROMILIAEN_GUI_LOG_BURST=2400` and `PROMILIAEN_GUI_LOG_BATCH_DELAY_MS=100` to emit 64 numbered events per batch. `PROMILIAEN_GUI_SCALE` requests a scale for manual screenshots (the window still shrinks to fit the desktop), `PROMILIAEN_GUI_SAVE_DIR` lets the automated workflow choose output files without the Windows shell save dialog, `PROMILIAEN_GUI_OPEN_PATH` selects a translation CSV without the open dialog, and `PROMILIAEN_GUI_FOLDER_PATH` switches game folders without the folder dialog; `PROMILIAEN_GUI_CHECK_DELAY_MS` delays the background patch check so a test can race a folder switch against it. None is needed for normal use.

## Reviewing changes

- Each finished task should include its tests and queue update. Write the commit subject as a short description of the change, such as `Keep translations when a game update moves a row`. Add a body if a reviewer needs to know why.
- If a reference comparison fails, inspect the affected rows or bytes. Correct accidental differences. For an intentional fix, document the old failure and cover the expected result with a regression test.
- Record blockers in the queue. Split a task if it repeatedly stalls. Once apply and restore are implemented, group manual in-game checks into a single pass.

## Where GLM translations fit

T-016 adds a Rust batch translation command. It processes blank translations, applies the glossary, and checks placeholders. Contributors can rerun it against their own catalogs.

## Credits / sources

- DeepSeek Harness product page (downloads, plugins, automation):
  <https://www.deepseek.com/en/harness>
- Harness repo (open source, AGENTS.md-based):
  <https://github.com/deepseek-ai/deepseek-harness>
- Quickstart (workspace setup, model config):
  <https://deepseek-harness.github.io/deepseek-harness/en/guide/quickstart>

## Release

Every release is built on GitHub's Windows runner from a version tag, so the zip on the Releases page always comes from a clean checkout of a tested commit. The workflows live in `.github/workflows/`.

### What runs on a push

`ci.yml` runs on every push to `main`, on every pull request, and on demand from the Actions tab. On `windows-latest` it runs the same checks as `scripts/check.ps1`: `cargo fmt --all -- --check`, then `cargo test --locked`. A red run means the push would not build the app, so fix it before tagging. A newer push to the same branch cancels a run that is still going, and the Cargo registry and `target/` are cached between runs.

Clippy is not part of the gate yet because the codebase still reports warnings; `cargo clippy --locked --all-targets` should pass clean before `-D warnings` is added to `ci.yml`.

### Cutting a release

1. Bump `version` in `Cargo.toml`. The tag has to match it. Optionally add `docs/release-notes/vX.Y.Z.md`; when it exists, the workflow publishes it as the release description instead of generating notes from commits.
2. Run the full checks, tag the tested version, and push the tag:

   ```powershell
   powershell -File scripts/release.ps1 -DryRun   # checks only; prints the tag commands
   powershell -File scripts/release.ps1           # checks, tag, and push
   ```

   A real release requires a clean working tree and does not reuse an existing tag. The dry run never creates or pushes a tag, so it is safe from a clean checkout.

3. Watch **Actions → Release**. `release.yml` stops when the tag does not match `Cargo.toml`, runs `scripts/check.ps1` again on a fresh machine, builds both executables with `scripts/stage.ps1`, zips `dist/PromiliaEN-Windows-x64/` with a SHA-256 file, and creates the release `PromiliaEN vX.Y.Z` with those two files. The release description comes from `docs/release-notes/vX.Y.Z.md` when that file exists, otherwise from notes generated from the commits since the last tag. The zip is also kept as a workflow artifact for 90 days.

No secret is needed: the workflow uses the built-in `GITHUB_TOKEN` and asks for `contents: write`, which is all it takes to create a release in this repository.

### If a release build fails

The tag is already pushed, so fix the problem on `main`, then delete the failed tag and release before tagging again:

```powershell
gh release delete v0.1.0 --yes
git push origin :v0.1.0
git tag -d v0.1.0
```

Re-running a failed job is safe: the publish step uploads over an existing release instead of failing. You can also start **Release** from the Actions tab, choose a tag, and rebuild it without changing the tag.

### Checking a download

The release includes `PromiliaEN-vX.Y.Z-Windows-x64.zip.sha256`. Compare it with the downloaded zip:

```powershell
(Get-FileHash .\PromiliaEN-v0.1.0-Windows-x64.zip -Algorithm SHA256).Hash.ToLower()
Get-Content .\PromiliaEN-v0.1.0-Windows-x64.zip.sha256
```
