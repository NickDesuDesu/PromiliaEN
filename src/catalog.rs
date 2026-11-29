//! Combined catalog rows and the eight-column CSV they serialize to.
//!
//! The writer reproduces the reference extractor's encoding exactly: UTF-8
//! BOM, an unquoted header, CRLF line endings, and every data cell quoted with
//! doubled quotes. A row's source hash is always SHA-256 of the source text as
//! stored.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
