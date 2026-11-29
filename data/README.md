# data/ — translation catalogs

## Combined catalog format

`data/*.csv`, UTF-8 BOM + CRLF, header is exact (8 columns):

    kind,table,id,field,key,source,source_sha256,translation

- Kinds and their constraints:
  - `table` — `key` is `<table>:<id>`, `field` is blank.
  - `shared` — `key` is `shared:<table>:<id>[:<occurrence>]:<field>:<column>`
    (occurrence only when the table repeats an id).
  - `startup` — `table` must be `builtInLangString`, `field` must be `jp`,
    `key` must be `startup:<id>`.
  - `static_ui` — `table` must be `ast_staticTextKeyConfig`, `field` must be
    `value`, `id` non-blank, `key` must be `static_ui:<id>`.
- `source_sha256` = sha256 of the `source` string encoded as UTF-8
  (hex, lowercase). Editors may rewrite CRLF inside a cell; the remap
  engine tolerates that via the hash, the writer does not — never hand-edit
  the hash column.
- A row is "translated" when `translation` is non-blank AND differs from
  `source`.
- Treat keys as opaque identifiers when editing a catalog. On update, export each current key once. Use the remap rules below when the game moves an entry to a different key.

## Locale format (game-facing)

3 columns, header `key,source,translation` — the subset actually written
into the game's startup patch.

## Remap semantics

When re-exporting after a game update: `key` match first, but only when the
old row's source is verified by its `source_sha256` and matches the current source; otherwise a
`(kind, table, field, source)` match, but only when unambiguous — two old
rows with the same source and different translations block the remap.
Counts reported: rows, carried (remapped), changed, missing.

## Files

- `strings.sample.csv` — test sample: first rows are real rows from a
  PromiliaEN export (`table` kind), the rest are synthetic rows for the
  other kinds. Regenerate with `python tools/make_sample.py`.
- `glossary.txt` — `source<TAB>target` term pairs, one per line, enforced
  by translation tooling (T-016).
- `golden/` (git-ignored) — golden outputs captured from the reference
  workers; never commit (contains game text).
- Full catalogs exported from the game also stay local — the public repo is
  tools-only.
