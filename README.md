<h1 align="center">
  <img src="assets/PromiliaEN_header.png" alt="PromiliaEN" width="460">
</h1>

<h3 align="center">An English translation patcher for Azur Promilia JP</h3>

<p align="center">
  <a href="https://github.com/NickDesuDesu/PromiliaEN/releases/latest">
    <img src="https://img.shields.io/github/downloads/NickDesuDesu/PromiliaEN/total.svg?color=brightgreen&label=download&style=flat" alt="Downloads">
  </a>
  <img src="https://img.shields.io/badge/platform-Windows%2011-0078D6?logo=windows&style=flat" alt="Windows 11">
  <img src="https://img.shields.io/badge/rust-1.89%2B-orange?logo=rust&logoColor=white&style=flat" alt="Rust 1.89+">
  <a href="https://opensource.org/licenses/MIT">
    <img src="https://img.shields.io/badge/license-MIT-yellow.svg" alt="MIT License">
  </a>
</p>

---

> ⚠️ **Use at your own risk.** PromiliaEN modifies local game files. Modifying a game can violate its terms of service and may put your account at risk. The authors are not responsible for account actions, lost progress, or damaged installations. Keep the patcher's backup until you have restored the original files.

PromiliaEN is an unofficial, offline translation patcher for **Azur Promilia JP** on Windows. It extracts the game's Japanese text into a translation CSV, carries existing translations across game updates, builds patched game files, and restores the originals byte-for-byte.

The patcher is written in Rust and ships as a native Windows app. It does **not** require Node.js, Python, or the old translation tooling.

**PromiliaEN is the patcher, not a translation package.** A release contains the tool; the translation catalog is the CSV you create or receive separately. No game text or game files are bundled.

---

## Table of contents

- [Features](#features)
- [Requirements](#requirements)
- [Installation](#installation)
- [First patch](#first-patch)
- [Updating after a game update](#updating-after-a-game-update)
- [Restoring and uninstalling](#restoring-and-uninstalling)
- [Command line usage](#command-line-usage)
- [Translation catalog rules](#translation-catalog-rules)
- [Where PromiliaEN stores its files](#where-promiliaen-stores-its-files)
- [Troubleshooting](#troubleshooting)
- [Safety precautions](#safety-precautions)
- [Building from source](#building-from-source)
- [Credits](#credits)
- [License](#license)

---

## Features

- **Native Windows GUI and CLI.** Both interfaces call the same patcher operations.
- **Extract Japanese text.** Gameplay tables, startup strings, and static UI text are written to one combined CSV.
- **Safe update carryover.** Translations are kept when the key, source text, and source hash still match. Moved rows can be remapped when the match is unambiguous.
- **Backup-first installation.** Original files are copied and verified before any patched file is written.
- **Byte-for-byte restore.** Every original file is checked and restored from the backup.
- **Patch detection.** The window reports whether the selected game is already patched, interrupted, changed by another tool, or has no PromiliaEN record.
- **Session logs.** Every operation writes a timestamped log with phases, counts, timings, and errors. Use **Copy Logs** when reporting a problem.
- **No runtime dependencies.** The release executables are self-contained.

---

## Requirements

- **Windows 11, 64-bit.**
- **Azur Promilia JP** installed through its official launcher.
- The game **and the official launcher** must be closed while installing or restoring.
- A translation CSV. Use the one provided by your translation project, or create your own with **Extract CSV**.

The game folder is the folder that contains `AzurPromiliaJP.exe` and `AzurPromiliaJP_Data`. Select the folder itself, not the data folder.

---

## Installation

1. Download the latest release from the [Releases page](https://github.com/NickDesuDesu/PromiliaEN/releases/latest).
2. Extract the release to any folder outside the game installation, for example:
   ```
   C:\Tools\PromiliaEN\
   ```
3. Run `PromiliaEN-GUI.exe`.

The release folder should contain:

```
PromiliaEN-GUI.exe
promiliaen.exe
README.txt
```

`PromiliaEN-GUI.exe` is the desktop app. `promiliaen.exe` is the optional command-line front end.

> Windows SmartScreen may warn that the executable is unsigned. Only run a release downloaded from this repository's Releases page. If you built the app yourself, the warning is expected as well.

---

## First patch

### 1. Select the game folder

Open `PromiliaEN-GUI.exe` and use **Browse…** in **Step 1**. Choose the folder containing `AzurPromiliaJP.exe`, not the folder inside `AzurPromiliaJP_Data`.

The status under the field should say the game folder is ready. If `AzurPromiliaJP.exe` is missing, extracting and installing can still work, but **Launch Game** will be unavailable.

### 2. Extract a catalog

In **Step 2**:

1. Select **Extract CSV**.
2. Choose where to save the catalog.
3. The app writes a UTF-8 CSV with this header:

   ```
   kind,table,id,field,key,source,source_sha256,translation
   ```

4. Open the CSV in a text editor or a CSV editor and fill in the `translation` column. Leave a row blank to keep the Japanese text.

> Do not use a spreadsheet program that may reformat `id`, `key`, `source`, or `source_sha256`. Numeric-looking IDs can lose leading zeros or become scientific notation. A plain text editor or a dedicated CSV editor is safer.

### 3. Select the translated CSV

Use **Browse…** in **Step 2** to select your edited catalog. The app validates the header, row width, keys, hashes, and row count.

The field note shows how many rows are loaded and how many count as translated. A translation counts only when it is nonblank and different from the source.

### 4. Close the game and the official launcher

Close **Azur Promilia** and the **official game launcher** completely. Do not patch while either is running.

PromiliaEN must be the only program touching the game files during installation.

### 5. Install the translation

In **Step 3**:

1. Check that **Translation status** is not **Already patched**.
2. Confirm the catalog has translated rows.
3. Select **Install Translation**.

PromiliaEN:

1. Rechecks the catalog from disk.
2. Verifies the game and the patch state under an exclusive lock.
3. Copies and verifies the original files in its backup folder.
4. Writes the patched files.
5. Verifies the installed files.

If anything fails, the original files remain restorable. The app never installs over an existing patch; restore first.

### 6. Launch the game through PromiliaEN

With a patch installed, **launch the game only through PromiliaEN's Launch Game button**. Do not start the game from the official launcher while the patch is installed.

The official launcher is used for game updates and repairs. Before using it, restore the original files as described below.

---

## Updating after a game update

> **Always remove the patch before updating the game.** Keep this order: **restore the patch → update the game → update the CSV → install the patch again.**

A game update can replace the game files that PromiliaEN patched. The safe procedure is:

1. **Uninstall the patch.** Open PromiliaEN and select **Restore Original Files**.
2. **Close PromiliaEN, the game, and the official launcher.**
3. **Update the game through the official launcher.**
4. **Reopen PromiliaEN** and select the updated game folder if needed.
5. **Update the CSV.** Run **Update CSV** with your previous translation CSV. Use **Extract CSV** instead if you do not have a previous catalog.
6. **Translate the new or changed rows.** Rows whose source text changed are left blank for review.
7. **Install the patch again.** Select the updated CSV and choose **Install Translation**.
8. **Launch the game through PromiliaEN**, not the official launcher.

**Update CSV** keeps a translation when:

- the row key still exists,
- the source text is unchanged, and
- the recorded source hash matches.

For moved rows, PromiliaEN requires an unambiguous source match in the same context. It never guesses between multiple candidates.

If a game update changes an archive format, the patcher may need an update before it can read the new build.

---

## Restoring and uninstalling

### Restore the original game files

1. Close the game and the official launcher.
2. Open PromiliaEN.
3. Select **Restore Original Files**.

The app verifies every backup copy and every game file before replacing anything. If a file was changed outside PromiliaEN, restore stops and leaves the backup in place so the problem can be investigated.

### Uninstall PromiliaEN

1. **Restore the original files first.** Do not delete the patcher or its state folder while the game is patched.
2. Close PromiliaEN, the game, and the official launcher.
3. Delete the PromiliaEN program folder.
4. Optionally, after a successful restore, delete `%LOCALAPPDATA%\PromiliaEN`.

If you no longer have the backup, use the game's official repair/verify function to download clean files.

---

## Command line usage

The command line is optional but useful for automation or troubleshooting. Run it from a terminal:

```powershell
.\promiliaen.exe doctor
.\promiliaen.exe extract .\catalogs\translation.csv
.\promiliaen.exe update .\catalogs\old.csv .\catalogs\new.csv
.\promiliaen.exe apply .\catalogs\new.csv
.\promiliaen.exe restore
```

Use `--game-dir` to select an installation for one command:

```powershell
.\promiliaen.exe --game-dir "D:\Games\Azur Promilia JP" doctor
```

The game folder is resolved from:

1. `--game-dir <folder>`
2. the `PROMILIAEN_GAME_DIR` environment variable
3. `config/game.local.json` (`game_dir`)

`doctor` reports the resolved folder, whether the installation layout is usable, and the current patch status. `apply` refuses to install over an existing patch or an empty catalog. `restore` uses the same verified backup as the GUI.

---

## Translation catalog rules

The combined catalog has exactly eight columns:

| Column | Meaning |
| --- | --- |
| `kind` | `table`, `shared`, `startup`, or `static_ui` |
| `table` | Table or asset name |
| `id` | Row ID inside the table |
| `field` | Field name; blank for `table` rows |
| `key` | Stable catalog key |
| `source` | Japanese source text |
| `source_sha256` | SHA-256 of the source text |
| `translation` | Your translation |

Rules:

- Edit only the `translation` column.
- Keep the header and column order exactly as provided.
- Keep the file UTF-8. PromiliaEN writes a UTF-8 BOM and CRLF line endings.
- Leave `source` and `source_sha256` untouched. A changed source is treated as a new row.
- Never renumber or rewrite keys by hand.
- Keep every placeholder, such as `{0}`, `{1}`, named braces, `<color=...>` tags, and line breaks.
- A blank or whitespace-only translation, or one identical to the source, does not count as translated.
- After an update, newly added or changed rows have blank translations so they can be reviewed.

More catalog details are in [`data/README.md`](data/README.md).

### Static UI rows

Static UI text lives in a Unity bundle and requires the game's UnityCN key. PromiliaEN derives the key from the installed game when the required files are present. If static UI rows are missing from an extraction, the key could not be derived. Do not post the key publicly; it is local game data.

---

## Where PromiliaEN stores its files

By default:

| Data | Location |
| --- | --- |
| Settings | `%LOCALAPPDATA%\PromiliaEN\settings.json` |
| Backups and staging | `%LOCALAPPDATA%\PromiliaEN\installations\<game folder>-<hash>\` |
| Session logs | `%LOCALAPPDATA%\PromiliaEN\logs\` |

Set `PROMILIAEN_STATE_DIR` to move backups, staging, and logs to another folder. Set `PROMILIAEN_SETTINGS_PATH` to use a different settings file.

The installation backup is deliberately kept outside the game folder. Keep it until you restore. Deleting the state folder while the game is patched removes your automatic recovery path.

A legacy `tmp\backup` from an older command-line build is still recognized when its manifest points inside the selected installation.

---

## Troubleshooting

| Problem | What to do |
| --- | --- |
| **Install Translation is disabled** | The game folder or CSV is invalid, the catalog has no translated rows, a patch is already installed, or the patch check is still running. Check the note under Step 3 and the log. |
| **"0 translated rows"** | Fill the `translation` column and re-select or reopen the CSV. Blank, whitespace-only, and source-identical cells do not count. |
| **"Already patched"** | Restore the original files before installing another translation. |
| **"A backup already exists"** | Run **Restore Original Files** first. If the backup is from another installation, select the correct game folder. |
| **"Source no longer matches"** | The game was updated or the CSV is stale. Restore the patch, update the game, then run **Update CSV** or **Extract CSV**. |
| **"A recorded file changed outside PromiliaEN"** | Use the game's repair/verify function, keep the backup, and inspect the log. Do not force-delete the backup. |
| **Install or Restore fails while the game is open** | Close the game and the official launcher completely, then retry. |
| **The official launcher was opened while patched** | Restore the original files first, then update or repair the game through the official launcher. Launch patched games through PromiliaEN only. |
| **No static UI text** | The UnityCN key was unavailable. Make sure the game's `GameAssembly.dll` and `il2cpp_data/Metadata/global-metadata.dat` are intact, or use the game's repair option. |
| **SmartScreen or antivirus warning** | The executables are unsigned. Verify that the download came from this repository's Releases page. |
| **Something else** | Use **Copy Logs**, then open a GitHub Issue with the log and the steps that produced the problem. Remove personal paths if you prefer. |

There is no Discord server or donation link for this project. Support happens through GitHub Issues.

---

## Safety precautions

- **Read this before installing.** PromiliaEN changes local game files. Use it at your own risk.
- **Close the game and the official launcher** before installing or restoring. The official launcher must not be running while PromiliaEN patches files.
- **When the patch is installed, launch the game only through PromiliaEN.** Do not use the official launcher while patched.
- **Before every game update, remove the patch first.** Restore the original files, update the game, update your CSV, then install the patch again.
- **Keep the backup.** Do not delete `%LOCALAPPDATA%\PromiliaEN\installations\...` until the original files are restored.
- **Do not combine patchers.** Restore before switching to another tool.
- **Only download from this repository.** Do not run a patcher bundled with an unofficial translation from an unknown source.
- **No game files are included.** PromiliaEN is a tool. Game assets and text remain the property of their respective owners.
- **Account risk.** Modifying a game client may violate the game's terms of service. The authors accept no responsibility for account actions.
- **Back up important data.** Keep a copy of your translation CSV outside the game folder and outside the state folder.
- **This project is unofficial.** It is not affiliated with or endorsed by the game's developers, publishers, or platform.

---

## Building from source

Requirements:

- Rust 1.89 or newer with the MSVC toolchain
- Visual Studio Build Tools with the Windows SDK
- Windows 11, 64-bit

```powershell
git clone https://github.com/NickDesuDesu/PromiliaEN.git
cd PromiliaEN
cargo build --release --locked
```

Binaries are written to:

```
target\release\PromiliaEN-GUI.exe
target\release\promiliaen.exe
```

Run the full test suite:

```powershell
powershell -File scripts\check.ps1
```

Stage both release executables into `dist\PromiliaEN-Windows-x64\`:

```powershell
powershell -File scripts\stage.ps1
```

Developer setup and CLI details are in [`README-SETUP.md`](README-SETUP.md). The project follows the instructions in [`AGENTS.md`](AGENTS.md).

---

## Credits

- Built in **Rust** with a native Win32 interface via `windows-sys`.
- Uses `csv`, `serde`, `sha2`, `aes`, `crc32fast`, and `md-5` from the Rust ecosystem.
- Thanks to the translation and reverse-engineering communities whose format research makes projects like this possible.

---

## License

PromiliaEN is released under the **MIT License**. See [the MIT license](https://opensource.org/licenses/MIT) for the full text.