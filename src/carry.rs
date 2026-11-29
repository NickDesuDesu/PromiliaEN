//! Carry translations from a previous catalog into a fresh extraction.
//!
//! A translation moves only when the previous row proves it belongs to the
//! current source: its `source_sha256` must still verify (allowing CRLF/LF
//! rewrites by editors), and for a key that moved the source must match in the
//! same context (kind, table, field) with exactly one agreed translation.
//! Same-key matches win over source matches; a same-key row whose text changed
//! is reported as changed and left blank for review.

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::catalog::{Row, RowKind, source_hash};

/// Counts reported after carrying translations.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CarryStats {
    /// Rows in the new catalog.
    pub rows: usize,
    /// Translations matched to a current row, by key or by source.
    pub carried: usize,
    /// Carried translations whose key changed.
    pub remapped: usize,
    /// Same-key rows whose source changed or whose hash no longer verifies.
    pub changed: usize,
    /// Previously translated keys with no current counterpart.
    pub missing: usize,
}

impl fmt::Display for CarryStats {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} rows, {} carried ({} remapped), {} changed, {} missing",
            self.rows, self.carried, self.remapped, self.changed, self.missing
        )
    }
}

/// Copy `current` and fill in translations from `previous`.
pub fn carry(current: &[Row], previous: &[Row]) -> (Vec<Row>, CarryStats) {
    // Keep file order for deterministic remap choices and counts.
    let translated = previous
        .iter()
        .filter(|row| !row.translation.trim().is_empty())
        .collect::<Vec<&Row>>();
    let previous_by_key: HashMap<&str, &Row> = translated
        .iter()
        .map(|row| (row.key.as_str(), *row))
        .collect();

    // Only rows whose hash verifies may remap, and two different translations
    // for one source make the remap ambiguous.
    let mut previous_by_source: HashMap<SourceKey, Option<&Row>> = HashMap::new();
    for row in &translated {
        if !hash_verifies(row) {
            continue;
        }
        let key = SourceKey::of(row);
        match previous_by_source.entry(key) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Some(row));
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if entry.get().is_some_and(|old| {
                    old.translation != row.translation
                        && !(old.translation == old.source && row.translation == row.source)
                }) {
                    entry.insert(None);
                }
            }
        }
    }

    let mut stats = CarryStats {
        rows: current.len(),
        ..CarryStats::default()
    };
    let mut matched_previous: HashSet<&str> = HashSet::new();
    let mut rows = Vec::with_capacity(current.len());
    for row in current {
        let mut output = row.clone();
        output.translation.clear();

        let previous = previous_by_key.get(row.key.as_str()).copied();
        if let Some(old) = previous {
            matched_previous.insert(old.key.as_str());
        }
        let same_key = previous.filter(|old| {
            SourceKey::of(old) == SourceKey::of(row)
                && (old.source_sha256 == row.source_sha256 || hash_verifies(old))
        });
        let matched = same_key.or_else(|| {
            previous_by_source
                .get(&SourceKey::of(row))
                .copied()
                .flatten()
        });

        if let Some(old) = matched {
            stats.carried += 1;
            if old.key != row.key {
                stats.remapped += 1;
                matched_previous.insert(old.key.as_str());
            }
            output.translation = if old.translation == old.source {
                row.source.clone()
            } else {
                old.translation.clone()
            };
        } else if previous.is_some() {
            stats.changed += 1;
        }
        rows.push(output);
    }
    stats.missing = previous_by_key
        .values()
        .filter(|old| !matched_previous.contains(old.key.as_str()))
        .count();
    (rows, stats)
}

/// The remap context: the same kind, table, field, and source text.
#[derive(Clone, Hash, PartialEq, Eq)]
struct SourceKey {
    kind: RowKind,
    table: String,
    field: String,
    source: String,
}

impl SourceKey {
    fn of(row: &Row) -> Self {
        Self {
            kind: row.kind,
            table: row.table.clone(),
            field: row.field.clone(),
            source: normalize_source(&row.source),
        }
    }
}

/// Editors may rewrite CRLF as LF inside a cell; compare the text as LF.
fn normalize_source(source: &str) -> String {
    source.replace("\r\n", "\n")
}

/// Whether the recorded hash still verifies the source, allowing either line
/// ending inside the cell.
fn hash_verifies(row: &Row) -> bool {
    let normalized = normalize_source(&row.source);
    if source_hash(&row.source) == row.source_sha256
        || (normalized != row.source && source_hash(&normalized) == row.source_sha256)
    {
        return true;
    }
    normalized.contains('\n')
        && !normalized.contains('\r')
        && source_hash(&normalized.replace('\n', "\r\n")) == row.source_sha256
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        kind: RowKind,
        table: &str,
        id: &str,
        field: &str,
        key: &str,
        source: &str,
        translation: &str,
    ) -> Row {
        let mut row = Row::new(kind, table, id, field, key, source);
        row.translation = translation.to_owned();
        row
    }

    fn catalog(rows: &[Row]) -> Vec<Row> {
        rows.to_vec()
    }

    #[test]
    fn carries_a_verified_same_key_translation() {
        let previous = catalog(&[row(
            RowKind::Table,
            "guide",
            "1",
            "",
            "guide:1",
            "設定",
            "Settings",
        )]);
        let current = catalog(&[row(RowKind::Table, "guide", "1", "", "guide:1", "設定", "")]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].key, "guide:1");
        assert_eq!(rows[0].translation, "Settings");
        assert_eq!(
            stats,
            CarryStats {
                rows: 1,
                carried: 1,
                ..CarryStats::default()
            }
        );
    }

    #[test]
    fn remaps_a_moved_id_in_the_same_context() {
        let previous = catalog(&[row(
            RowKind::Table,
            "guide",
            "1001",
            "",
            "guide:1001",
            "設定",
            "Settings",
        )]);
        let current = catalog(&[row(
            RowKind::Table,
            "guide",
            "2001",
            "",
            "guide:2001",
            "設定",
            "",
        )]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].key, "guide:2001");
        assert_eq!(rows[0].translation, "Settings");
        assert_eq!(
            stats,
            CarryStats {
                rows: 1,
                carried: 1,
                remapped: 1,
                ..CarryStats::default()
            }
        );
    }

    #[test]
    fn does_not_remap_across_contexts() {
        let previous = catalog(&[row(
            RowKind::Table,
            "guide",
            "1",
            "",
            "guide:1",
            "設定",
            "Settings",
        )]);

        for (kind, table, field, key) in [
            (RowKind::Table, "system", "", "system:9"),
            (RowKind::Shared, "guide", "name", "shared:guide:9:name:1"),
        ] {
            let current = catalog(&[row(kind, table, "9", field, key, "設定", "")]);
            let (rows, stats) = carry(&current, &previous);
            assert_eq!(rows[0].translation, "");
            assert_eq!(stats.carried, 0);
            assert_eq!(stats.missing, 1);
        }
    }

    #[test]
    fn blocks_ambiguous_remaps_but_keeps_same_key_matches() {
        let previous = catalog(&[
            row(
                RowKind::Table,
                "guide",
                "1",
                "",
                "guide:1",
                "設定",
                "Settings",
            ),
            row(
                RowKind::Table,
                "guide",
                "2",
                "",
                "guide:2",
                "設定",
                "Config",
            ),
        ]);
        let current = catalog(&[
            row(RowKind::Table, "guide", "1", "", "guide:1", "設定", ""),
            row(RowKind::Table, "guide", "3", "", "guide:3", "設定", ""),
        ]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].translation, "Settings");
        assert_eq!(rows[1].translation, "");
        assert_eq!(stats.carried, 1);
        assert_eq!(stats.remapped, 0);
        assert_eq!(stats.missing, 1);
    }

    #[test]
    fn allows_a_remap_when_previous_translations_agree() {
        let previous = catalog(&[
            row(
                RowKind::Table,
                "guide",
                "1",
                "",
                "guide:1",
                "設定",
                "Settings",
            ),
            row(
                RowKind::Table,
                "guide",
                "2",
                "",
                "guide:2",
                "設定",
                "Settings",
            ),
        ]);
        let current = catalog(&[row(RowKind::Table, "guide", "3", "", "guide:3", "設定", "")]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].translation, "Settings");
        assert_eq!(stats.carried, 1);
        assert_eq!(stats.remapped, 1);
        // The remap used one of the two previous rows; the other key is gone.
        assert_eq!(stats.missing, 1);
    }

    #[test]
    fn treats_a_stale_hash_as_changed() {
        let mut stale = row(
            RowKind::Table,
            "guide",
            "4",
            "",
            "guide:4",
            "設定",
            "Settings",
        );
        stale.source_sha256 = "0".repeat(64);
        let current = catalog(&[row(RowKind::Table, "guide", "4", "", "guide:4", "設定", "")]);

        let (rows, stats) = carry(&current, &[stale]);

        assert_eq!(rows[0].translation, "");
        assert_eq!(
            stats,
            CarryStats {
                rows: 1,
                changed: 1,
                ..CarryStats::default()
            }
        );
    }

    #[test]
    fn reports_changed_text_under_the_same_key() {
        let previous = catalog(&[row(
            RowKind::Table,
            "guide",
            "5",
            "",
            "guide:5",
            "古い",
            "Old",
        )]);
        let current = catalog(&[row(
            RowKind::Table,
            "guide",
            "5",
            "",
            "guide:5",
            "新しい",
            "",
        )]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].translation, "");
        assert_eq!(
            stats,
            CarryStats {
                rows: 1,
                changed: 1,
                ..CarryStats::default()
            }
        );
    }

    #[test]
    fn leaves_distinct_new_rows_blank() {
        let previous = catalog(&[row(
            RowKind::Table,
            "guide",
            "1",
            "",
            "guide:1",
            "設定",
            "Settings",
        )]);
        let current = catalog(&[row(RowKind::Table, "guide", "6", "", "guide:6", "保存", "")]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].translation, "");
        assert_eq!(
            stats,
            CarryStats {
                rows: 1,
                missing: 1,
                ..CarryStats::default()
            }
        );
    }

    #[test]
    fn accepts_crlf_and_lf_source_variants() {
        // The old cell says CRLF; the new extraction says LF.
        let previous = catalog(&[row(
            RowKind::Table,
            "guide",
            "7",
            "",
            "guide:7",
            "一行目\r\n二行目",
            "Line one",
        )]);
        let current = catalog(&[row(
            RowKind::Table,
            "guide",
            "7",
            "",
            "guide:7",
            "一行目\n二行目",
            "",
        )]);
        let (rows, stats) = carry(&current, &previous);
        assert_eq!(rows[0].translation, "Line one");
        assert_eq!(stats.carried, 1);

        // The editor rewrote the old cell from CRLF to LF while the hash still
        // covers the original CRLF text, and the key moved.
        let mut previous = row(
            RowKind::Table,
            "guide",
            "8",
            "",
            "guide:8",
            "一行目\r\n二行目",
            "Line two",
        );
        previous.source = "一行目\n二行目".to_owned();
        let current = catalog(&[row(
            RowKind::Table,
            "guide",
            "9",
            "",
            "guide:9",
            "一行目\n二行目",
            "",
        )]);
        let (rows, stats) = carry(&current, &[previous]);
        assert_eq!(rows[0].translation, "Line two");
        assert_eq!(stats.remapped, 1);
    }

    #[test]
    fn reports_missing_translations_for_absent_keys() {
        let previous = catalog(&[
            row(
                RowKind::Table,
                "guide",
                "1",
                "",
                "guide:1",
                "設定",
                "Settings",
            ),
            row(RowKind::Table, "guide", "2", "", "guide:2", "保存", "Save"),
            row(RowKind::Table, "guide", "3", "", "guide:3", "終了", "Quit"),
        ]);
        let current = catalog(&[
            row(RowKind::Table, "guide", "1", "", "guide:1", "設定", ""),
            row(RowKind::Table, "guide", "20", "", "guide:20", "保存", ""),
        ]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].translation, "Settings");
        assert_eq!(rows[1].translation, "Save");
        assert_eq!(
            stats,
            CarryStats {
                rows: 2,
                carried: 2,
                remapped: 1,
                changed: 0,
                missing: 1,
            }
        );
    }

    #[test]
    fn unverifiable_sources_never_remap() {
        let mut stale = row(
            RowKind::Table,
            "guide",
            "30",
            "",
            "guide:30",
            "設定",
            "Settings",
        );
        stale.source_sha256 = "f".repeat(64);
        let current = catalog(&[row(
            RowKind::Table,
            "guide",
            "31",
            "",
            "guide:31",
            "設定",
            "",
        )]);

        let (rows, stats) = carry(&current, &[stale]);

        assert_eq!(rows[0].translation, "");
        assert_eq!(stats.carried, 0);
        assert_eq!(stats.missing, 1);
    }

    #[test]
    fn ignores_previous_rows_without_translations() {
        let previous = catalog(&[row(RowKind::Table, "guide", "1", "", "guide:1", "設定", "")]);
        let current = catalog(&[row(RowKind::Table, "guide", "1", "", "guide:1", "設定", "")]);

        let (rows, stats) = carry(&current, &previous);

        assert_eq!(rows[0].translation, "");
        assert_eq!(
            stats,
            CarryStats {
                rows: 1,
                ..CarryStats::default()
            }
        );
    }
}
