# tests/fixtures/ — local game file copies (git-ignored)

Use synthetic fixtures for routine Rust tests. Optional integration tests may read an installed game or a small private fixture. Keep local game data out of Git.

## Preparing a local fixture

1. Copy the smallest archive or bundle that exercises the case into this directory.
2. Record its name, size, and SHA-256 below. Use `Get-FileHash <file>` to calculate the hash.
3. For tests that modify files, copy the fixture into a temporary staging directory first. Use ordinary files for staging so writes cannot reach the live install through a junction.

## Fixture inventory (fill this in)

| File | Size | SHA-256 | Notes |
|---|---|---|---|
| (add one row per fixture) | | | |
