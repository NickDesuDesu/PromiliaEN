//! Read the LRGB1001 table index and the language tables it points to.
//!
//! A decoded table archive starts with an index: base (shared) tables, then
//! one index per language. Each entry names a table and stores the absolute
//! offset of its `LRGB1001` blob. Tables are laid out as a small header, four
//! schema sections, a stride/id footer, and `rows * stride` bytes of records.
//! Catalog extraction only needs the Japanese tables, but the index keeps
//! every language so selection can be tested and reported.

use std::collections::HashSet;
use std::error;
use std::fmt;

use crate::codec::WRAPPED_HEADER_SIZE;

/// Marker at the start of every table blob.
pub const TABLE_MARKER: &[u8; 8] = b"LRGB1001";
/// Language codes checked, in order, for Japanese text.
const JAPANESE_CODES: [&str; 3] = ["jp", "ja", "ja-JP"];
/// Blob header before the schema sections: marker, columns, row count.
const TABLE_HEADER_SIZE: usize = 36;

/// One table referenced by a language or the base index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableEntry {
    name: String,
    offset: usize,
}

impl TableEntry {
    /// Table name as stored in the index.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Offset of the `LRGB1001` blob inside the decoded payload.
    pub fn offset(&self) -> usize {
        self.offset
    }
}

/// A language's table index.
#[derive(Debug)]
pub struct LanguageIndex {
    code: String,
    tables: Vec<TableEntry>,
}

impl LanguageIndex {
    /// Language code, such as `jp` or `en`.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Tables in index order.
    pub fn tables(&self) -> &[TableEntry] {
        &self.tables
    }

    /// Look up a table by name.
    pub fn table(&self, name: &str) -> Option<&TableEntry> {
        self.tables.iter().find(|entry| entry.name == name)
    }
}

/// The parsed index of a decoded table archive.
#[derive(Debug)]
pub struct LanguageTables<'a> {
    payload: &'a [u8],
    base: Vec<TableEntry>,
    languages: Vec<LanguageIndex>,
}

impl<'a> LanguageTables<'a> {
    /// Parse the base and per-language indexes and validate every table entry.
    pub fn parse(payload: &'a [u8]) -> Result<Self, TableError> {
        let mut cursor = Cursor::new(payload);
        let base = read_index(&mut cursor)?;

        let language_count = cursor.u32()? as usize;
        if language_count > cursor.remaining() / 6 {
            return Err(TableError::Truncated {
                offset: cursor.at,
                needed: language_count.saturating_mul(6),
                available: cursor.remaining(),
            });
        }
        let mut languages = Vec::with_capacity(language_count);
        let mut codes = HashSet::new();
        for _ in 0..language_count {
            let code = cursor.string()?.to_owned();
            if code.len() < 2
                || code.len() > 12
                || !code
                    .bytes()
                    .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
            {
                return Err(TableError::InvalidLanguageCode { code });
            }
            if !codes.insert(code.clone()) {
                return Err(TableError::DuplicateLanguage { code });
            }
            let tables = read_index(&mut cursor)?;
            languages.push(LanguageIndex { code, tables });
        }

        let index_end = cursor.at;
        for entry in base
            .iter()
            .chain(languages.iter().flat_map(|language| language.tables.iter()))
        {
            if entry.offset < index_end {
                return Err(TableError::TableOverlapsIndex {
                    name: entry.name.clone(),
                    offset: entry.offset,
                });
            }
            let marker_end =
                entry
                    .offset
                    .checked_add(12)
                    .ok_or_else(|| TableError::TableOutOfRange {
                        name: entry.name.clone(),
                        offset: entry.offset,
                    })?;
            if marker_end > payload.len() {
                return Err(TableError::TableOutOfRange {
                    name: entry.name.clone(),
                    offset: entry.offset,
                });
            }
            if &payload[entry.offset + 4..entry.offset + 12] != TABLE_MARKER {
                return Err(TableError::MissingMarker {
                    name: entry.name.clone(),
                    offset: entry.offset,
                });
            }
        }

        Ok(Self {
            payload,
            base,
            languages,
        })
    }

    /// Base (shared) tables in index order.
    pub fn base(&self) -> &[TableEntry] {
        &self.base
    }

    /// Every language index in archive order.
    pub fn languages(&self) -> &[LanguageIndex] {
        &self.languages
    }

    /// Look up a language by code.
    pub fn language(&self, code: &str) -> Option<&LanguageIndex> {
        self.languages.iter().find(|language| language.code == code)
    }

    /// The Japanese language index, preferring `jp`, then `ja`, then `ja-JP`.
    pub fn japanese(&self) -> Result<&LanguageIndex, TableError> {
        JAPANESE_CODES
            .iter()
            .find_map(|code| self.language(code))
            .ok_or(TableError::JapaneseMissing)
    }

    /// Code of the selected Japanese language.
    pub fn japanese_code(&self) -> Result<&str, TableError> {
        self.japanese().map(|language| language.code.as_str())
    }

    /// Parse the table blob at a payload offset.
    pub fn table_at(&self, offset: usize) -> Result<Table<'a>, TableError> {
        Table::at(self.payload, offset)
    }

    /// Parse one of the Japanese tables by name.
    pub fn japanese_table(&self, name: &str) -> Result<Table<'a>, TableError> {
        let language = self.japanese()?;
        let entry = language
            .table(name)
            .ok_or_else(|| TableError::MissingTable {
                name: name.to_owned(),
            })?;
        self.table_at(entry.offset)
    }
}

fn read_index(cursor: &mut Cursor<'_>) -> Result<Vec<TableEntry>, TableError> {
    let count = cursor.u32()? as usize;
    if count > cursor.remaining() / 8 {
        return Err(TableError::Truncated {
            offset: cursor.at,
            needed: count.saturating_mul(8),
            available: cursor.remaining(),
        });
    }
    let mut entries = Vec::with_capacity(count);
    let mut names = HashSet::new();
    for _ in 0..count {
        let name = cursor.string()?.to_owned();
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(TableError::InvalidName { name });
        }
        if !names.insert(name.clone()) {
            return Err(TableError::DuplicateTable { name });
        }
        let absolute = cursor.u32()?;
        let offset =
            absolute
                .checked_sub(WRAPPED_HEADER_SIZE as u32)
                .ok_or(TableError::TableOutOfRange {
                    name: name.clone(),
                    offset: absolute as usize,
                })? as usize;
        entries.push(TableEntry { name, offset });
    }
    Ok(entries)
}

/// A parsed `LRGB1001` table blob.
#[derive(Debug)]
pub struct Table<'a> {
    bytes: &'a [u8],
    columns: usize,
    rows: usize,
    stride: usize,
    body: usize,
    ends: [usize; 5],
}

impl<'a> Table<'a> {
    /// Parse the table blob at `offset` in a decoded payload.
    pub fn at(payload: &'a [u8], offset: usize) -> Result<Self, TableError> {
        let length = read_u32_at(payload, offset)? as usize;
        if length < 44 {
            return Err(TableError::BadTable {
                offset,
                detail: format!("length {length} is shorter than the 44-byte header"),
            });
        }
        // The length field counts the blob from its marker, not the field.
        let start = offset.checked_add(4).ok_or(TableError::TableOutOfRange {
            name: "<table>".to_owned(),
            offset,
        })?;
        let end = start
            .checked_add(length)
            .ok_or(TableError::TableOutOfRange {
                name: "<table>".to_owned(),
                offset,
            })?;
        if end > payload.len() {
            return Err(TableError::Truncated {
                offset,
                needed: length,
                available: payload.len().saturating_sub(offset),
            });
        }
        let bytes = &payload[start..end];
        if &bytes[0..8] != TABLE_MARKER {
            return Err(TableError::BadTable {
                offset,
                detail: "the LRGB1001 marker is missing".to_owned(),
            });
        }
        let columns = be_u32(bytes, 8) as usize;
        let row_word = be_u32(bytes, 12) as usize;
        if columns == 0 {
            return Err(TableError::BadTable {
                offset,
                detail: "the table has no columns".to_owned(),
            });
        }
        if row_word < 3 {
            return Err(TableError::BadTable {
                offset,
                detail: format!("row count {row_word} is smaller than its header"),
            });
        }
        let rows = row_word - 3;

        let mut ends = [TABLE_HEADER_SIZE; 5];
        for section in 0..4 {
            let size = be_u32(bytes, 16 + section * 4) as usize;
            ends[section + 1] =
                ends[section]
                    .checked_add(size)
                    .ok_or_else(|| TableError::BadTable {
                        offset,
                        detail: "schema sections overflow".to_owned(),
                    })?;
            if ends[section + 1] > bytes.len() {
                return Err(TableError::BadTable {
                    offset,
                    detail: "schema sections extend past the table".to_owned(),
                });
            }
        }

        let footer = ends[4];
        let footer_end = footer.checked_add(8).ok_or_else(|| TableError::BadTable {
            offset,
            detail: "record footer is too large".to_owned(),
        })?;
        if footer_end > bytes.len() {
            return Err(TableError::BadTable {
                offset,
                detail: "record footer is missing".to_owned(),
            });
        }
        let stride = read_u32_at(bytes, footer)? as usize;
        let ids = read_u32_at(bytes, footer + 4)? as usize;
        let body = footer_end
            .checked_add(ids)
            .ok_or_else(|| TableError::BadTable {
                offset,
                detail: "id table is too large".to_owned(),
            })?;
        if body > bytes.len() {
            return Err(TableError::BadTable {
                offset,
                detail: "id table extends past the table".to_owned(),
            });
        }
        let records_end = stride
            .checked_mul(rows)
            .and_then(|size| body.checked_add(size));
        if records_end != Some(bytes.len()) {
            return Err(TableError::BadTable {
                offset,
                detail: format!(
                    "{rows} records of {stride} bytes do not fill the {}-byte table",
                    bytes.len()
                ),
            });
        }

        Ok(Self {
            bytes,
            columns,
            rows,
            stride,
            body,
            ends,
        })
    }

    /// Number of columns declared by the header.
    pub fn columns(&self) -> usize {
        self.columns
    }

    /// Number of records in the table.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Byte width of one record.
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// First byte of the record data inside the blob.
    pub fn body(&self) -> usize {
        self.body
    }

    /// Offsets of the four schema sections (`ends[0..=4]`).
    pub fn ends(&self) -> [usize; 5] {
        self.ends
    }

    /// The raw bytes of one record.
    pub fn record(&self, row: usize) -> Option<&'a [u8]> {
        if row >= self.rows {
            return None;
        }
        let start = self.body + row * self.stride;
        Some(&self.bytes[start..start + self.stride])
    }

    /// The whole table blob.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

fn read_u32_at(bytes: &[u8], offset: usize) -> Result<u32, TableError> {
    let end = offset.checked_add(4).ok_or(TableError::Truncated {
        offset,
        needed: 4,
        available: 0,
    })?;
    if end > bytes.len() {
        return Err(TableError::Truncated {
            offset,
            needed: 4,
            available: bytes.len().saturating_sub(offset),
        });
    }
    Ok(u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]))
}

fn be_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], TableError> {
        let available = self.remaining();
        if count > available {
            return Err(TableError::Truncated {
                offset: self.at,
                needed: count,
                available,
            });
        }
        let start = self.at;
        self.at += count;
        Ok(&self.bytes[start..self.at])
    }

    fn u32(&mut self) -> Result<u32, TableError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn string(&mut self) -> Result<&'a str, TableError> {
        let length = self.u32()? as usize;
        let offset = self.at;
        let bytes = self.take(length)?;
        std::str::from_utf8(bytes).map_err(|_| TableError::InvalidText { offset })
    }
}

/// A table index or table blob with an unsupported or damaged layout.
#[derive(Debug)]
pub enum TableError {
    /// The payload ended before an index entry, string, or table.
    Truncated {
        offset: usize,
        needed: usize,
        available: usize,
    },
    /// A name or language code is not valid UTF-8.
    InvalidText { offset: usize },
    /// A table name is blank or has unsupported characters.
    InvalidName { name: String },
    /// The same table name appears twice in one index.
    DuplicateTable { name: String },
    /// A language code has an unsupported form.
    InvalidLanguageCode { code: String },
    /// The same language code appears twice.
    DuplicateLanguage { code: String },
    /// A table offset points inside the index.
    TableOverlapsIndex { name: String, offset: usize },
    /// A table offset points outside the payload.
    TableOutOfRange { name: String, offset: usize },
    /// A table blob's `LRGB1001` marker is missing.
    MissingMarker { name: String, offset: usize },
    /// No `jp`, `ja`, or `ja-JP` language index exists.
    JapaneseMissing,
    /// The requested Japanese table is not in the index.
    MissingTable { name: String },
    /// A table blob has an invalid header, footer, or record extent.
    BadTable { offset: usize, detail: String },
}

impl fmt::Display for TableError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated {
                offset,
                needed,
                available,
            } => write!(
                formatter,
                "truncated table data: needed {needed} bytes at offset {offset}, \
                 but only {available} remain"
            ),
            Self::InvalidText { offset } => {
                write!(
                    formatter,
                    "table text at offset {offset} is not valid UTF-8"
                )
            }
            Self::InvalidName { name } => {
                write!(formatter, "invalid table name {name:?}")
            }
            Self::DuplicateTable { name } => {
                write!(formatter, "duplicate table name {name:?} in one index")
            }
            Self::InvalidLanguageCode { code } => {
                write!(formatter, "invalid language code {code:?}")
            }
            Self::DuplicateLanguage { code } => {
                write!(formatter, "duplicate language code {code:?}")
            }
            Self::TableOverlapsIndex { name, offset } => write!(
                formatter,
                "table {name:?} starts at offset {offset}, inside the index"
            ),
            Self::TableOutOfRange { name, offset } => write!(
                formatter,
                "table {name:?} points to offset {offset}, outside the payload"
            ),
            Self::MissingMarker { name, offset } => write!(
                formatter,
                "table {name:?} at offset {offset} has no LRGB1001 marker"
            ),
            Self::JapaneseMissing => {
                formatter.write_str("the table archive has no Japanese language (jp, ja, or ja-JP)")
            }
            Self::MissingTable { name } => {
                write!(formatter, "the Japanese index has no table {name:?}")
            }
            Self::BadTable { offset, detail } => {
                write!(formatter, "invalid table at offset {offset}: {detail}")
            }
        }
    }
}

impl error::Error for TableError {}

#[cfg(test)]
mod tests {
    use super::*;

    struct TableSpec {
        name: &'static str,
        blob: Vec<u8>,
    }

    struct LanguageSpec {
        code: &'static str,
        tables: Vec<TableSpec>,
    }

    fn push_u32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_string(out: &mut Vec<u8>, value: &str) {
        push_u32(out, value.len() as u32);
        out.extend_from_slice(value.as_bytes());
    }

    /// Build one LRGB1001 blob with empty schema sections.
    fn table_blob(columns: u32, rows: usize, stride: usize, body: &[u8]) -> Vec<u8> {
        assert_eq!(body.len(), rows * stride);
        let mut content = Vec::new();
        content.extend_from_slice(TABLE_MARKER);
        content.extend_from_slice(&columns.to_be_bytes());
        content.extend_from_slice(&((rows as u32) + 3).to_be_bytes());
        for _ in 0..4 {
            content.extend_from_slice(&0_u32.to_be_bytes());
        }
        // The reference layout starts the sections at byte 36, so four bytes
        // follow the section sizes before the record footer.
        content.extend_from_slice(&0_u32.to_be_bytes());
        push_u32(&mut content, stride as u32);
        push_u32(&mut content, 0); // id table length
        content.extend_from_slice(body);
        let mut blob = Vec::new();
        push_u32(&mut blob, content.len() as u32);
        blob.extend_from_slice(&content);
        blob
    }

    fn index_size(tables: &[TableSpec]) -> usize {
        4 + tables
            .iter()
            .map(|table| 4 + table.name.len() + 4)
            .sum::<usize>()
    }

    fn build_payload(base: &[TableSpec], languages: &[LanguageSpec]) -> Vec<u8> {
        let index_length = index_size(base)
            + 4
            + languages
                .iter()
                .map(|language| 4 + language.code.len() + index_size(&language.tables))
                .sum::<usize>();

        let mut next = WRAPPED_HEADER_SIZE + index_length;
        let mut base_offsets = Vec::with_capacity(base.len());
        let mut language_offsets = Vec::with_capacity(languages.len());
        for table in base {
            base_offsets.push(next);
            next += table.blob.len();
        }
        for language in languages {
            let mut offsets = Vec::with_capacity(language.tables.len());
            for table in &language.tables {
                offsets.push(next);
                next += table.blob.len();
            }
            language_offsets.push(offsets);
        }

        let mut payload = Vec::with_capacity(next - WRAPPED_HEADER_SIZE);
        push_u32(&mut payload, base.len() as u32);
        for (table, offset) in base.iter().zip(&base_offsets) {
            push_string(&mut payload, table.name);
            push_u32(&mut payload, *offset as u32);
        }
        push_u32(&mut payload, languages.len() as u32);
        for (language, offsets) in languages.iter().zip(&language_offsets) {
            push_string(&mut payload, language.code);
            push_u32(&mut payload, language.tables.len() as u32);
            for (table, offset) in language.tables.iter().zip(offsets) {
                push_string(&mut payload, table.name);
                push_u32(&mut payload, *offset as u32);
            }
        }
        assert_eq!(payload.len(), index_length);

        for table in base {
            payload.extend_from_slice(&table.blob);
        }
        for language in languages {
            for table in &language.tables {
                payload.extend_from_slice(&table.blob);
            }
        }
        assert_eq!(payload.len(), next - WRAPPED_HEADER_SIZE);
        payload
    }

    fn sample_payload() -> Vec<u8> {
        build_payload(
            &[TableSpec {
                name: "shared_items",
                blob: table_blob(2, 1, 8, b"sh-jp-01"),
            }],
            &[
                LanguageSpec {
                    code: "en",
                    tables: vec![TableSpec {
                        name: "guide",
                        blob: table_blob(2, 2, 12, b"en-record-01en-record-02"),
                    }],
                },
                LanguageSpec {
                    code: "jp",
                    tables: vec![TableSpec {
                        name: "guide",
                        blob: table_blob(2, 2, 12, b"jp-record-01jp-record-02"),
                    }],
                },
            ],
        )
    }

    #[test]
    fn selects_the_japanese_index_and_reads_its_offsets() {
        let payload = sample_payload();

        let tables = LanguageTables::parse(&payload).expect("parse index");

        assert_eq!(tables.base().len(), 1);
        assert_eq!(tables.base()[0].name(), "shared_items");
        // The base blob follows the 74-byte index in this fixture.
        assert_eq!(tables.base()[0].offset(), 74);
        assert_eq!(tables.languages().len(), 2);
        assert_eq!(tables.japanese_code().expect("Japanese code"), "jp");
        let japanese = tables.japanese().expect("Japanese index");
        assert_eq!(japanese.code(), "jp");
        assert_eq!(japanese.tables().len(), 1);
        assert_eq!(japanese.tables()[0].name(), "guide");
    }

    #[test]
    fn parses_the_japanese_table_layout_and_records() {
        let payload = sample_payload();
        let tables = LanguageTables::parse(&payload).expect("parse index");

        let table = tables.japanese_table("guide").expect("parse table");

        assert_eq!(table.columns(), 2);
        assert_eq!(table.rows(), 2);
        assert_eq!(table.stride(), 12);
        assert_eq!(table.ends(), [36, 36, 36, 36, 36]);
        assert_eq!(table.record(0).expect("first record"), b"jp-record-01");
        assert_eq!(table.record(1).expect("second record"), b"jp-record-02");
        assert!(table.record(2).is_none());
        assert_eq!(table.bytes()[0..8], *TABLE_MARKER);
    }

    #[test]
    fn falls_back_from_jp_to_ja_and_ja_jp() {
        let cases: [(&str, &str); 2] = [("ja", "ja"), ("ja-JP", "ja-JP")];
        for (code, expected) in cases {
            let payload = build_payload(
                &[],
                &[LanguageSpec {
                    code,
                    tables: vec![TableSpec {
                        name: "guide",
                        blob: table_blob(2, 1, 12, b"ja-record-01"),
                    }],
                }],
            );
            let tables = LanguageTables::parse(&payload).expect("parse index");
            assert_eq!(tables.japanese_code().expect("Japanese code"), expected);
        }
    }

    #[test]
    fn reports_a_missing_japanese_language() {
        let payload = build_payload(
            &[],
            &[LanguageSpec {
                code: "en",
                tables: vec![TableSpec {
                    name: "guide",
                    blob: table_blob(2, 1, 12, b"en-record-01"),
                }],
            }],
        );
        let tables = LanguageTables::parse(&payload).expect("parse index");

        let error = tables.japanese().expect_err("no Japanese index");

        assert!(matches!(error, TableError::JapaneseMissing));
        assert!(error.to_string().contains("no Japanese language"));
    }

    #[test]
    fn reports_a_missing_japanese_table() {
        let payload = sample_payload();
        let tables = LanguageTables::parse(&payload).expect("parse index");

        let error = tables
            .japanese_table("absent")
            .expect_err("table is absent");

        assert!(matches!(error, TableError::MissingTable { .. }));
        assert!(error.to_string().contains("absent"));
    }

    #[test]
    fn rejects_a_table_without_its_marker() {
        let mut payload = sample_payload();
        let tables = LanguageTables::parse(&payload).expect("parse index");
        let offset = tables.japanese().expect("Japanese index").tables()[0].offset();
        payload[offset + 4..offset + 12].copy_from_slice(b"XXXXXXXX");

        let error = LanguageTables::parse(&payload).expect_err("marker is missing");

        assert!(matches!(error, TableError::MissingMarker { .. }));
        assert!(error.to_string().contains("LRGB1001"));
    }

    #[test]
    fn rejects_a_duplicate_table_name() {
        let payload = build_payload(
            &[
                TableSpec {
                    name: "guide",
                    blob: table_blob(2, 1, 8, b"first-01"),
                },
                TableSpec {
                    name: "guide",
                    blob: table_blob(2, 1, 8, b"second01"),
                },
            ],
            &[],
        );

        let error = LanguageTables::parse(&payload).expect_err("duplicate name");

        assert!(matches!(error, TableError::DuplicateTable { .. }));
        assert!(error.to_string().contains("duplicate table name"));
    }

    #[test]
    fn rejects_an_invalid_language_code() {
        let payload = build_payload(
            &[],
            &[LanguageSpec {
                code: "j",
                tables: vec![TableSpec {
                    name: "guide",
                    blob: table_blob(2, 1, 12, b"jp-record-01"),
                }],
            }],
        );

        let error = LanguageTables::parse(&payload).expect_err("invalid code");

        assert!(matches!(error, TableError::InvalidLanguageCode { .. }));
        assert!(error.to_string().contains("\"j\""));
    }

    #[test]
    fn rejects_a_table_offset_inside_the_index() {
        let mut payload = sample_payload();
        let index_end = WRAPPED_HEADER_SIZE + 4 + 4 + 12 + 4;
        payload[4 + 4 + 12..4 + 4 + 16]
            .copy_from_slice(&((WRAPPED_HEADER_SIZE + 4) as u32).to_le_bytes());
        assert!(index_end > WRAPPED_HEADER_SIZE + 4);

        let error = LanguageTables::parse(&payload).expect_err("offset overlaps the index");

        assert!(matches!(
            error,
            TableError::TableOverlapsIndex { ref name, .. } if name == "shared_items"
        ));
    }

    #[test]
    fn rejects_a_table_offset_past_the_payload() {
        let mut payload = sample_payload();
        let absolute = (WRAPPED_HEADER_SIZE + payload.len() + 512) as u32;
        payload[4 + 4 + 12..4 + 4 + 16].copy_from_slice(&absolute.to_le_bytes());

        let error = LanguageTables::parse(&payload).expect_err("offset is outside the payload");

        assert!(matches!(error, TableError::TableOutOfRange { .. }));
    }

    #[test]
    fn rejects_a_truncated_index() {
        let mut payload = sample_payload();
        payload.truncate(10);

        let error = LanguageTables::parse(&payload).expect_err("index is truncated");

        assert!(matches!(error, TableError::Truncated { .. }));
    }

    #[test]
    fn rejects_a_table_whose_records_do_not_fill_the_blob() {
        let payload = sample_payload();
        let tables = LanguageTables::parse(&payload).expect("parse index");
        let offset = tables.japanese().expect("Japanese index").tables()[0].offset();
        let mut broken = payload.clone();
        // The footer holds stride and id-table length; one byte too many in the
        // declared stride leaves a gap before the end of the blob.
        let footer = offset + 4 + 36;
        broken[footer..footer + 4].copy_from_slice(&13_u32.to_le_bytes());

        let error = Table::at(&broken, offset).expect_err("record extent is wrong");

        assert!(matches!(error, TableError::BadTable { .. }));
        assert!(error.to_string().contains("do not fill"), "{error}");
    }
}
