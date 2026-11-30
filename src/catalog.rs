//! Combined catalog rows and the eight-column CSV they serialize to.
//!
//! The writer reproduces the reference extractor's encoding exactly: UTF-8
//! BOM, an unquoted header, CRLF line endings, and every data cell quoted with
//! doubled quotes. A row's source hash is always SHA-256 of the source text as
//! stored.
//!
//! The readers accept both the combined catalog and the three-column locale
//! file, strip an optional BOM, and validate headers, row kinds, key grammar,
//! blank or duplicate keys, and hash format.

use std::collections::HashSet;
use std::error;
use std::fmt;

use sha2::{Digest, Sha256};

/// UTF-8 byte-order mark written before the header.
pub const BOM: &[u8; 3] = b"\xef\xbb\xbf";
/// Exact combined catalog header.
pub const CATALOG_HEADER: [&str; 8] = [
    "kind",
    "table",
    "id",
    "field",
    "key",
    "source",
    "source_sha256",
    "translation",
];
/// Exact three-column locale header.
pub const LOCALE_HEADER: [&str; 3] = ["key", "source", "translation"];

/// The four row kinds in the combined catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowKind {
    /// A Japanese per-language table row.
    Table,
    /// A string column in a base (shared) table.
    Shared,
    /// A startup locale row.
    Startup,
    /// A Japanese static UI label.
    StaticUi,
}

impl RowKind {
    /// The value stored in the `kind` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Shared => "shared",
            Self::Startup => "startup",
            Self::StaticUi => "static_ui",
        }
    }
}

/// One combined catalog row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Row kind.
    pub kind: RowKind,
    /// Table name.
    pub table: String,
    /// Row identifier inside the table.
    pub id: String,
    /// Field (column) name; blank for `table` rows.
    pub field: String,
    /// Opaque catalog key.
    pub key: String,
    /// Japanese source text.
    pub source: String,
    /// SHA-256 of `source` as lowercase hex.
    pub source_sha256: String,
    /// English translation; blank when a row is freshly extracted.
    pub translation: String,
}

impl Row {
    /// Build an extracted row and compute its source hash.
    pub fn new(
        kind: RowKind,
        table: impl Into<String>,
        id: impl Into<String>,
        field: impl Into<String>,
        key: impl Into<String>,
        source: impl Into<String>,
    ) -> Self {
        let source = source.into();
        Self {
            kind,
            table: table.into(),
            id: id.into(),
            field: field.into(),
            key: key.into(),
            source_sha256: source_hash(&source),
            source,
            translation: String::new(),
        }
    }

    /// Cells in column order.
    pub fn cells(&self) -> [&str; 8] {
        [
            self.kind.as_str(),
            &self.table,
            &self.id,
            &self.field,
            &self.key,
            &self.source,
            &self.source_sha256,
            &self.translation,
        ]
    }
}

/// SHA-256 of a source string, as the catalog stores it.
pub fn source_hash(source: &str) -> String {
    format!("{:x}", Sha256::digest(source.as_bytes()))
}

/// Serialize rows as the combined catalog.
pub fn render(rows: &[Row]) -> Vec<u8> {
    let mut output = Vec::with_capacity(BOM.len() + 64 + rows.len() * 96);
    output.extend_from_slice(BOM);
    output.extend_from_slice(b"kind,table,id,field,key,source,source_sha256,translation\r\n");
    for row in rows {
        for (index, cell) in row.cells().into_iter().enumerate() {
            if index > 0 {
                output.push(b',');
            }
            push_quoted(&mut output, cell);
        }
        output.extend_from_slice(b"\r\n");
    }
    output
}

fn push_quoted(output: &mut Vec<u8>, value: &str) {
    output.push(b'"');
    for byte in value.as_bytes() {
        if *byte == b'"' {
            output.push(b'"');
        }
        output.push(*byte);
    }
    output.push(b'"');
}

/// A parsed combined catalog and its translated-row count.
#[derive(Debug)]
pub struct Catalog {
    /// Rows in file order.
    pub rows: Vec<Row>,
    /// Rows whose translation is nonblank and differs from the source.
    pub translated: usize,
}

impl fmt::Display for Catalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} rows, {} translated",
            self.rows.len(),
            self.translated
        )
    }
}

/// One row from the three-column locale file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocaleRow {
    /// Opaque key.
    pub key: String,
    /// Japanese source text.
    pub source: String,
    /// Translation; blank keeps the source.
    pub translation: String,
}

/// A parsed locale file and its translated-row count.
#[derive(Debug)]
pub struct LocaleCatalog {
    /// Rows in file order.
    pub rows: Vec<LocaleRow>,
    /// Rows whose translation is nonblank and differs from the source.
    pub translated: usize,
}

impl fmt::Display for LocaleCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} locale rows, {} translated",
            self.rows.len(),
            self.translated
        )
    }
}

/// Read and validate the eight-column combined catalog.
pub fn read_combined(bytes: &[u8]) -> Result<Catalog, CatalogError> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(strip_bom(bytes));
    let headers = reader.headers().map_err(csv_error)?.clone();
    if headers.len() != CATALOG_HEADER.len() || !headers.iter().eq(CATALOG_HEADER) {
        return Err(CatalogError::CombinedHeader {
            found: headers.iter().collect::<Vec<_>>().join(","),
        });
    }

    let mut rows = Vec::new();
    let mut keys = HashSet::new();
    let mut translated = 0;
    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(csv_error)?;
        let line = record_line(&record, index);
        if record.len() != CATALOG_HEADER.len() {
            return Err(CatalogError::RowWidth {
                line,
                expected: CATALOG_HEADER.len(),
                found: record.len(),
            });
        }
        if record[4].trim().is_empty() {
            return Err(CatalogError::BlankKey { line });
        }
        let row = combined_row(&record, line)?;
        if !keys.insert(row.key.clone()) {
            return Err(CatalogError::DuplicateKey {
                line,
                key: row.key.clone(),
            });
        }
        if is_translated(&row.source, &row.translation) {
            translated += 1;
        }
        rows.push(row);
    }
    Ok(Catalog { rows, translated })
}

/// Read and validate the three-column locale file.
pub fn read_locale(bytes: &[u8]) -> Result<LocaleCatalog, CatalogError> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(strip_bom(bytes));
    let headers = reader.headers().map_err(csv_error)?.clone();
    if headers.len() != LOCALE_HEADER.len() || !headers.iter().eq(LOCALE_HEADER) {
        return Err(CatalogError::LocaleHeader {
            found: headers.iter().collect::<Vec<_>>().join(","),
        });
    }

    let mut rows = Vec::new();
    let mut keys = HashSet::new();
    let mut translated = 0;
    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(csv_error)?;
        let line = record_line(&record, index);
        if record.len() != LOCALE_HEADER.len() {
            return Err(CatalogError::RowWidth {
                line,
                expected: LOCALE_HEADER.len(),
                found: record.len(),
            });
        }
        let key = record[0].to_owned();
        if key.trim().is_empty() {
            return Err(CatalogError::BlankKey { line });
        }
        if !keys.insert(key.clone()) {
            return Err(CatalogError::DuplicateKey { line, key });
        }
        let source = record[1].to_owned();
        let translation = record[2].to_owned();
        if is_translated(&source, &translation) {
            translated += 1;
        }
        rows.push(LocaleRow {
            key,
            source,
            translation,
        });
    }
    Ok(LocaleCatalog { rows, translated })
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(BOM).unwrap_or(bytes)
}

fn csv_error(error: csv::Error) -> CatalogError {
    CatalogError::Csv {
        detail: error.to_string(),
    }
}

fn record_line(_record: &csv::StringRecord, index: usize) -> usize {
    index + 2
}

/// Whether a translation counts as translated work.
///
/// A blank or whitespace-only cell is a placeholder, and a cell equal to the
/// source is a copy, so neither counts. The GUI and the apply path share this
/// rule so a catalog can never show translated rows that produce no patch.
pub fn is_translated(source: &str, translation: &str) -> bool {
    !translation.trim().is_empty() && translation != source
}

fn combined_row(record: &csv::StringRecord, line: usize) -> Result<Row, CatalogError> {
    let kind = match &record[0] {
        "table" => RowKind::Table,
        "shared" => RowKind::Shared,
        "startup" => RowKind::Startup,
        "static_ui" => RowKind::StaticUi,
        other => {
            return Err(CatalogError::UnknownKind {
                line,
                kind: other.to_owned(),
            });
        }
    };
    let table = record[1].to_owned();
    let id = record[2].to_owned();
    let field = record[3].to_owned();
    let key = record[4].to_owned();
    validate_key(kind, &table, &id, &field, &key)
        .map_err(|detail| CatalogError::InvalidKey { line, detail })?;
    let source_sha256 = record[6].to_owned();
    if source_sha256.len() != 64
        || !source_sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(CatalogError::InvalidHash {
            line,
            value: source_sha256,
        });
    }
    Ok(Row {
        kind,
        table,
        id,
        field,
        key,
        source: record[5].to_owned(),
        source_sha256,
        translation: record[7].to_owned(),
    })
}

fn validate_key(
    kind: RowKind,
    table: &str,
    id: &str,
    field: &str,
    key: &str,
) -> Result<(), String> {
    let table_blank = table.trim().is_empty();
    let id_blank = id.trim().is_empty();
    match kind {
        RowKind::Table => {
            if !field.trim().is_empty() {
                return Err("table rows must leave the field column blank".to_owned());
            }
            if table_blank || id_blank {
                return Err("table rows need a table and an id".to_owned());
            }
            let expected = format!("{table}:{id}");
            if key != expected {
                return Err(format!("table key {key:?} does not match {expected:?}"));
            }
        }
        RowKind::Shared => {
            if table_blank || id_blank || field.trim().is_empty() {
                return Err("shared rows need a table, id, and field".to_owned());
            }
            let parts = key.split(':').collect::<Vec<_>>();
            if parts.len() != 5 && parts.len() != 6 {
                return Err(format!(
                    "shared key {key:?} must have five or six colon-separated parts"
                ));
            }
            if parts[0] != "shared" || parts[1] != table || parts[2] != id {
                return Err(format!(
                    "shared key {key:?} does not match table {table:?} and id {id:?}"
                ));
            }
            let column = parts[parts.len() - 1];
            if parts[parts.len() - 2] != field {
                return Err(format!("shared key {key:?} does not match field {field:?}"));
            }
            if column.is_empty() || !column.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(format!("shared key {key:?} needs a numeric column"));
            }
            if parts.len() == 6
                && (parts[3].is_empty() || !parts[3].bytes().all(|byte| byte.is_ascii_digit()))
            {
                return Err(format!("shared key {key:?} has an invalid occurrence"));
            }
        }
        RowKind::Startup => {
            if table != "builtInLangString" || field != "jp" {
                return Err(
                    "startup rows must use the builtInLangString table and the jp field".to_owned(),
                );
            }
            if id_blank {
                return Err("startup rows need an id".to_owned());
            }
            let expected = format!("startup:{id}");
            if key != expected {
                return Err(format!("startup key {key:?} does not match {expected:?}"));
            }
        }
        RowKind::StaticUi => {
            if table != "ast_staticTextKeyConfig" || field != "value" {
                return Err(
                    "static UI rows must use the ast_staticTextKeyConfig table and value field"
                        .to_owned(),
                );
            }
            if id_blank {
                return Err("static UI rows need an id".to_owned());
            }
            let expected = format!("static_ui:{id}");
            if key != expected {
                return Err(format!("static UI key {key:?} does not match {expected:?}"));
            }
        }
    }
    Ok(())
}

/// A catalog file that is not in the supported format.
#[derive(Debug)]
pub enum CatalogError {
    /// The CSV could not be read as UTF-8 records.
    Csv { detail: String },
    /// The combined header is missing or has different columns.
    CombinedHeader { found: String },
    /// The locale header is missing or has different columns.
    LocaleHeader { found: String },
    /// A record has a different number of columns than its header.
    RowWidth {
        line: usize,
        expected: usize,
        found: usize,
    },
    /// A `kind` cell is not one of the four row kinds.
    UnknownKind { line: usize, kind: String },
    /// A key is blank.
    BlankKey { line: usize },
    /// A key appears more than once.
    DuplicateKey { line: usize, key: String },
    /// A key does not follow the grammar for its kind.
    InvalidKey { line: usize, detail: String },
    /// `source_sha256` is not 64 lowercase hexadecimal characters.
    InvalidHash { line: usize, value: String },
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Csv { detail } => write!(formatter, "invalid catalog CSV: {detail}"),
            Self::CombinedHeader { found } => write!(
                formatter,
                "the combined catalog must start with kind,table,id,field,key,source,\
                 source_sha256,translation; found {found:?}"
            ),
            Self::LocaleHeader { found } => write!(
                formatter,
                "the locale file must start with key,source,translation; found {found:?}"
            ),
            Self::RowWidth {
                line,
                expected,
                found,
            } => write!(
                formatter,
                "catalog line {line} has {found} columns; expected {expected}"
            ),
            Self::UnknownKind { line, kind } => {
                write!(formatter, "catalog line {line} has unknown kind {kind:?}")
            }
            Self::BlankKey { line } => write!(formatter, "catalog line {line} has a blank key"),
            Self::DuplicateKey { line, key } => {
                write!(formatter, "catalog line {line} repeats key {key:?}")
            }
            Self::InvalidKey { line, detail } => {
                write!(formatter, "catalog line {line}: {detail}")
            }
            Self::InvalidHash { line, value } => write!(
                formatter,
                "catalog line {line} has an invalid source_sha256 {value:?}"
            ),
        }
    }
}

impl error::Error for CatalogError {}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn row(
        kind: &str,
        table: &str,
        id: &str,
        field: &str,
        key: &str,
        source: &str,
        translation: &str,
    ) -> String {
        format!(
            "\"{kind}\",\"{table}\",\"{id}\",\"{field}\",\"{key}\",\"{source}\",\"{}\",\"{translation}\"\r\n",
            source_hash(source)
        )
    }

    fn combined(rows: &[String]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(BOM);
        bytes.extend_from_slice(b"kind,table,id,field,key,source,source_sha256,translation\r\n");
        for row in rows {
            bytes.extend_from_slice(row.as_bytes());
        }
        bytes
    }

    #[test]
    fn hashes_the_source_as_utf8() {
        assert_eq!(
            source_hash("設定"),
            "0d8619aae051ae343ea983e969d29b7bd7a618eb1b25a6c87c133c5e3ee25264"
        );
    }

    #[test]
    fn renders_the_exact_encoding() {
        let rows = [Row::new(
            RowKind::Table,
            "guide",
            "1001",
            "",
            "guide:1001",
            "クエストを開始します。",
        )];

        let bytes = render(&rows);

        let mut expected = Vec::new();
        expected.extend_from_slice(BOM);
        expected.extend_from_slice(b"kind,table,id,field,key,source,source_sha256,translation\r\n");
        expected.extend_from_slice(
            format!(
                "\"table\",\"guide\",\"1001\",\"\",\"guide:1001\",\
                 \"クエストを開始します。\",\"{}\",\"\"\r\n",
                source_hash("クエストを開始します。")
            )
            .as_bytes(),
        );
        assert_eq!(bytes, expected);
    }

    #[test]
    fn quotes_commas_quotes_and_newlines() {
        let row = Row::new(
            RowKind::Shared,
            "item",
            "7",
            "name",
            "shared:item:7:name:jp",
            "一行目\r\n二行目 \"引用\", 終わり",
        );

        let bytes = render(&[row]);
        let text = String::from_utf8(bytes).expect("UTF-8");

        assert!(
            text.contains("\"一行目\r\n二行目 \"\"引用\"\", 終わり\""),
            "{text}"
        );
    }

    #[test]
    fn reads_the_shipped_sample_catalog() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/strings.sample.csv");
        let bytes = std::fs::read(&path).expect("read the sample catalog");

        let catalog = read_combined(&bytes).expect("parse the sample catalog");

        assert_eq!(catalog.rows.len(), 10);
        assert_eq!(catalog.translated, 7);
        let kinds = catalog
            .rows
            .iter()
            .map(|row| row.kind)
            .collect::<HashSet<_>>();
        assert_eq!(
            kinds,
            HashSet::from([
                RowKind::Table,
                RowKind::Shared,
                RowKind::Startup,
                RowKind::StaticUi
            ])
        );
        assert_eq!(catalog.rows[0].key, "guide:1001");
        for row in &catalog.rows {
            assert_eq!(
                row.source_sha256,
                source_hash(&row.source),
                "sample hash for {:?}",
                row.key
            );
        }
        assert_eq!(catalog.to_string(), "10 rows, 7 translated");
    }

    #[test]
    fn reads_every_row_kind_and_counts_translations() {
        let bytes = combined(&[
            row("table", "guide", "1", "", "guide:1", "設定", "Settings"),
            row(
                "shared",
                "item",
                "7",
                "name",
                "shared:item:7:name:1",
                "回復薬",
                "",
            ),
            row(
                "startup",
                "builtInLangString",
                "start",
                "jp",
                "startup:start",
                "開始",
                "開始",
            ),
            row(
                "static_ui",
                "ast_staticTextKeyConfig",
                "news",
                "value",
                "static_ui:news",
                "お知らせ",
                "News",
            ),
        ]);

        let catalog = read_combined(&bytes).expect("parse combined catalog");

        assert_eq!(catalog.rows.len(), 4);
        assert_eq!(catalog.translated, 2);
        assert_eq!(catalog.rows[2].translation, "開始");
    }

    #[test]
    fn blank_whitespace_and_source_copies_are_not_translations() {
        assert!(!is_translated("設定", ""));
        assert!(!is_translated("設定", " \t\r\n"));
        assert!(!is_translated("設定", "設定"));
        assert!(is_translated("設定", "設定 "));
        assert!(is_translated("設定", "Settings"));
    }

    #[test]
    fn reads_a_locale_file() {
        let bytes = "\u{feff}key,source,translation\r\n\
            confirm,\"確認 {0}\",\r\n\
            quit,終了,Quit\r\n\
            multi,\"一\r\n二\",\"One\r\nTwo\"\r\n"
            .as_bytes();

        let locale = read_locale(bytes).expect("parse locale");

        assert_eq!(locale.rows.len(), 3);
        assert_eq!(locale.translated, 2);
        assert_eq!(locale.rows[0].key, "confirm");
        assert_eq!(locale.rows[2].source, "一\r\n二");
        assert_eq!(locale.rows[2].translation, "One\r\nTwo");
        assert_eq!(locale.to_string(), "3 locale rows, 2 translated");
    }

    #[test]
    fn accepts_line_feed_only_locale_files() {
        let bytes = b"key,source,translation\nquit,\xe7\xb5\x82\xe4\xba\x86,Quit\n";

        let locale = read_locale(bytes).expect("parse locale");

        assert_eq!(locale.rows.len(), 1);
        assert_eq!(locale.translated, 1);
    }

    #[test]
    fn accepts_a_header_only_catalog() {
        let catalog = read_combined(&combined(&[])).expect("header only");
        assert!(catalog.rows.is_empty());
        assert_eq!(catalog.translated, 0);
    }

    #[test]
    fn rejects_blank_and_duplicate_keys() {
        let blank = combined(&[row("table", "guide", "1", "", "", "設定", "")]);
        let error = read_combined(&blank).expect_err("blank key");
        assert!(matches!(error, CatalogError::BlankKey { .. }));

        let duplicate = combined(&[
            row("table", "guide", "1", "", "guide:1", "設定", ""),
            row("table", "guide", "1", "", "guide:1", "設定", ""),
        ]);
        let error = read_combined(&duplicate).expect_err("duplicate key");
        assert!(matches!(error, CatalogError::DuplicateKey { .. }));
        assert!(error.to_string().contains("guide:1"), "{error}");

        let locale = b"key,source,translation\r\n,text,x\r\n";
        let error = read_locale(locale).expect_err("blank locale key");
        assert!(matches!(error, CatalogError::BlankKey { .. }));

        let locale = b"key,source,translation\r\na,text,x\r\na,text,y\r\n";
        let error = read_locale(locale).expect_err("duplicate locale key");
        assert!(matches!(error, CatalogError::DuplicateKey { .. }));
    }

    #[test]
    fn rejects_malformed_headers() {
        let error = read_combined(b"key,source,translation\r\n").expect_err("wrong header");
        assert!(matches!(error, CatalogError::CombinedHeader { .. }));
        assert!(error.to_string().contains("kind,table,id,field,key"));

        let error = read_locale(b"kind,table,id,field,key,source,source_sha256,translation\r\n")
            .expect_err("wrong locale header");
        assert!(matches!(error, CatalogError::LocaleHeader { .. }));
        assert!(error.to_string().contains("key,source,translation"));
    }

    #[test]
    fn rejects_unknown_kinds_and_mismatched_keys() {
        let rows = [
            row("weird", "guide", "1", "", "guide:1", "設定", ""),
            row("table", "guide", "1", "field", "guide:1", "設定", ""),
            row("table", "guide", "1", "", "guide:2", "設定", ""),
            row(
                "shared",
                "item",
                "7",
                "name",
                "shared:item:7:desc:1",
                "回復薬",
                "",
            ),
            row(
                "shared",
                "item",
                "7",
                "name",
                "shared:item:7:name:x",
                "回復薬",
                "",
            ),
            row("startup", "other", "1", "jp", "startup:1", "開始", ""),
            row(
                "static_ui",
                "ast_staticTextKeyConfig",
                "news",
                "value",
                "static_ui:other",
                "お知らせ",
                "",
            ),
        ];
        for (index, row) in rows.iter().enumerate() {
            let error = match read_combined(&combined(&[row.clone()])) {
                Ok(_) => panic!("row {index} should fail"),
                Err(error) => error,
            };
            if index == 0 {
                assert!(matches!(error, CatalogError::UnknownKind { .. }));
            } else {
                assert!(matches!(error, CatalogError::InvalidKey { .. }), "{error}");
            }
        }
    }

    #[test]
    fn rejects_a_malformed_source_hash() {
        let mut bytes = combined(&[row("table", "guide", "1", "", "guide:1", "設定", "")]);
        let text = String::from_utf8(bytes.clone()).expect("UTF-8");
        let hash = source_hash("設定");
        bytes = text.replace(&hash, "not-a-hash").into_bytes();

        let error = read_combined(&bytes).expect_err("hash is invalid");

        assert!(matches!(error, CatalogError::InvalidHash { .. }));
        assert!(error.to_string().contains("source_sha256"), "{error}");
    }

    #[test]
    fn rejects_a_record_with_the_wrong_width() {
        let mut bytes = combined(&[]);
        bytes.extend_from_slice(b"\"table\",\"guide\",\"1\"\r\n");

        let error = read_combined(&bytes).expect_err("record is short");

        assert!(matches!(error, CatalogError::RowWidth { .. }));
        assert!(error.to_string().contains("line 2"), "{error}");
    }
}
