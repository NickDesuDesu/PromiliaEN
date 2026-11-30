//! Turn decoded pool and table payloads into combined catalog rows.
//!
//! Row rules follow the reference extractor:
//!
//! - Japanese table rows use `table:<id>` keys and are skipped when their
//!   source string is empty.
//! - Shared rows use string columns of base tables and are emitted only when
//!   the source contains kana; repeated ids gain an occurrence component.
//! - Startup rows use `startup:<id>` from the `key`/`jp` columns of the
//!   TextAsset CSV.
//!
//! Rows are emitted in table, shared, then startup order so the output can be
//! compared with the reference baseline.

use std::collections::HashSet;
use std::error;
use std::fmt;

use unicode_script::{Script, UnicodeScript};

use crate::catalog::{Row, RowKind};
use crate::diag;
use crate::pool::{Pool, PoolError};
use crate::tables::{LanguageTables, Table, TableEntry, TableError};

/// Counts reported after an extraction.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExtractionStats {
    /// Japanese table rows.
    pub table: usize,
    /// Shared string rows.
    pub shared: usize,
    /// Startup rows.
    pub startup: usize,
    /// Japanese static UI rows.
    pub static_ui: usize,
    /// Base tables skipped because their layout is unsupported.
    pub skipped_shared: usize,
}

impl fmt::Display for ExtractionStats {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} table rows, {} shared strings, {} startup strings, \
             {} static UI rows, {} shared tables skipped",
            self.table, self.shared, self.startup, self.static_ui, self.skipped_shared
        )
    }
}

/// Extract table, shared, and startup rows.
pub fn extract_rows(
    tables: &LanguageTables<'_>,
    pool: &Pool<'_>,
    startup_csv: &[u8],
) -> Result<(Vec<Row>, ExtractionStats), ExtractError> {
    let mut stats = ExtractionStats::default();
    let mut rows = table_rows(tables, pool)?;
    stats.table = rows.len();
    let (shared, skipped) = shared_rows(tables, pool)?;
    stats.shared = shared.len();
    stats.skipped_shared = skipped;
    rows.extend(shared);
    let startup = startup_rows(startup_csv)?;
    stats.startup = startup.len();
    rows.extend(startup);
    Ok((rows, stats))
}

/// Extract Japanese per-language table rows.
pub fn table_rows(tables: &LanguageTables<'_>, pool: &Pool<'_>) -> Result<Vec<Row>, ExtractError> {
    let language = tables.japanese().map_err(ExtractError::Table)?;
    let mut rows = Vec::new();
    let total = language.tables().len();
    for (index, entry) in language.tables().iter().enumerate() {
        if index > 0 && index % 200 == 0 {
            diag::info(
                "extract",
                "tables",
                &format!(
                    "{index}/{total} Japanese tables, {} rows so far",
                    rows.len()
                ),
            );
        }
        let table = tables
            .table_at(entry.offset())
            .map_err(ExtractError::Table)?;
        if table.columns() != 2 || (table.stride() != 12 && table.rows() != 0) {
            return Err(ExtractError::UnsupportedJapaneseTable {
                name: entry.name().to_owned(),
                columns: table.columns(),
                stride: table.stride(),
                rows: table.rows(),
            });
        }
        for index in 0..table.rows() {
            let record = table.record(index).expect("row is inside the table");
            let id = i64::from_le_bytes(record[0..8].try_into().expect("eight bytes")).to_string();
            let key = u32::from_le_bytes(record[8..12].try_into().expect("four bytes"));
            let source = pool.text(key).map_err(ExtractError::Pool)?;
            if source.is_empty() {
                continue;
            }
            rows.push(Row::new(
                RowKind::Table,
                entry.name(),
                &id,
                "",
                format!("{}:{id}", entry.name()),
                source,
            ));
        }
    }
    Ok(rows)
}

/// Extract shared string rows and the number of base tables that were skipped.
pub fn shared_rows(
    tables: &LanguageTables<'_>,
    pool: &Pool<'_>,
) -> Result<(Vec<Row>, usize), ExtractError> {
    let mut rows = Vec::new();
    let mut skipped = 0;
    let total = tables.base().len();
    for (index, entry) in tables.base().iter().enumerate() {
        if index > 0 && index % 200 == 0 {
            diag::info(
                "extract",
                "shared",
                &format!(
                    "{index}/{total} base tables, {} shared rows so far",
                    rows.len()
                ),
            );
        }
        let layout = match shared_layout(tables, entry) {
            Ok(layout) => layout,
            Err(_) => {
                // Shared tables with other layouts are reported, not fatal.
                skipped += 1;
                continue;
            }
        };
        let mut identifiers = HashSet::new();
        for index in 0..layout.table.rows() {
            let record = layout.table.record(index).expect("row is inside the table");
            let id = i32::from_le_bytes(record[0..4].try_into().expect("four bytes")).to_string();
            let occurrence = if identifiers.contains(&id) {
                format!(":{index}")
            } else {
                String::new()
            };
            identifiers.insert(id.clone());
            for &column in &layout.string_columns {
                let at = column * 4;
                let key = u32::from_le_bytes(record[at..at + 4].try_into().expect("four bytes"));
                if key as usize >= pool.count() {
                    continue;
                }
                let source = pool.text(key).map_err(ExtractError::Pool)?;
                if !contains_kana(source) {
                    continue;
                }
                let field = layout.fields[column];
                rows.push(Row::new(
                    RowKind::Shared,
                    entry.name(),
                    &id,
                    field,
                    format!("shared:{}:{id}{occurrence}:{field}:{column}", entry.name()),
                    source,
                ));
            }
        }
    }
    Ok((rows, skipped))
}

struct SharedLayout<'a> {
    table: Table<'a>,
    string_columns: Vec<usize>,
    fields: Vec<&'a str>,
}

fn shared_layout<'a>(
    tables: &LanguageTables<'a>,
    entry: &TableEntry,
) -> Result<SharedLayout<'a>, ExtractError> {
    let table = tables
        .table_at(entry.offset())
        .map_err(ExtractError::Table)?;
    let ends = table.ends();
    let bytes = table.bytes();
    let types = schema_strings(&bytes[ends[2]..ends[3]])?;
    let fields = schema_strings(&bytes[ends[3]..ends[4]])?;
    if types.len() != table.columns()
        || fields.len() != table.columns()
        || table.stride() != table.columns() * 4
    {
        return Err(ExtractError::UnsupportedSharedTable {
            name: entry.name().to_owned(),
        });
    }
    let string_columns = types
        .iter()
        .enumerate()
        .filter(|(_, kind)| **kind == "string")
        .map(|(column, _)| column)
        .collect();
    Ok(SharedLayout {
        table,
        string_columns,
        fields,
    })
}

fn schema_strings(bytes: &[u8]) -> Result<Vec<&str>, ExtractError> {
    let mut at = 0;
    let mut names = Vec::new();
    while at < bytes.len() {
        if bytes[at] != 22 {
            return Err(ExtractError::UnsupportedSchema { offset: at });
        }
        at += 1;
        let Some(&length) = bytes.get(at) else {
            return Err(ExtractError::UnsupportedSchema { offset: at });
        };
        at += 1;
        let end = at + length as usize;
        let Some(text) = bytes.get(at..end) else {
            return Err(ExtractError::UnsupportedSchema { offset: at });
        };
        let name = std::str::from_utf8(text)
            .map_err(|_| ExtractError::InvalidSchemaText { offset: at })?;
        names.push(name);
        at = end;
    }
    Ok(names)
}

/// Extract startup rows from the `builtInLangString` CSV.
pub fn startup_rows(csv_bytes: &[u8]) -> Result<Vec<Row>, ExtractError> {
    let bytes = csv_bytes
        .strip_prefix(crate::catalog::BOM)
        .unwrap_or(csv_bytes);
    let mut reader = csv::Reader::from_reader(bytes);
    let headers = reader
        .headers()
        .map_err(|error| ExtractError::StartupCsv {
            detail: error.to_string(),
        })?
        .clone();
    let key_column = headers
        .iter()
        .position(|name| name == "key")
        .ok_or(ExtractError::StartupMissingColumn { name: "key" })?;
    let jp_column = headers
        .iter()
        .position(|name| name == "jp")
        .ok_or(ExtractError::StartupMissingColumn { name: "jp" })?;
    let mut rows = Vec::new();
    for (index, record) in reader.records().enumerate() {
        let record = record.map_err(|error| ExtractError::StartupCsv {
            detail: error.to_string(),
        })?;
        if record.len() != headers.len() {
            return Err(ExtractError::StartupColumnCount {
                record: index + 2,
                expected: headers.len(),
                found: record.len(),
            });
        }
        let id = &record[key_column];
        if id.is_empty() {
            return Err(ExtractError::StartupEmptyKey { record: index + 2 });
        }
        let source = &record[jp_column];
        if source.is_empty() {
            continue;
        }
        rows.push(Row::new(
            RowKind::Startup,
            "builtInLangString",
            id,
            "jp",
            format!("startup:{id}"),
            source,
        ));
    }
    Ok(rows)
}

/// Whether text contains a hiragana or katakana character. Shared tables are
/// emitted only for Japanese-looking strings.
pub fn contains_kana(text: &str) -> bool {
    text.chars()
        .any(|character| matches!(character.script(), Script::Hiragana | Script::Katakana))
}

/// A decoded archive that cannot be turned into catalog rows.
#[derive(Debug)]
pub enum ExtractError {
    /// A table archive was malformed.
    Table(TableError),
    /// A string lookup failed.
    Pool(PoolError),
    /// A Japanese table is not the two-column, twelve-byte layout.
    UnsupportedJapaneseTable {
        name: String,
        columns: usize,
        stride: usize,
        rows: usize,
    },
    /// A base table does not have the shared-row layout.
    UnsupportedSharedTable { name: String },
    /// A schema section is not a sequence of tagged strings.
    UnsupportedSchema { offset: usize },
    /// A schema string is not valid UTF-8.
    InvalidSchemaText { offset: usize },
    /// The startup CSV lacks a required column.
    StartupMissingColumn { name: &'static str },
    /// A startup record has a different width than its header.
    StartupColumnCount {
        record: usize,
        expected: usize,
        found: usize,
    },
    /// A startup record has a blank key.
    StartupEmptyKey { record: usize },
    /// The startup CSV could not be parsed.
    StartupCsv { detail: String },
}

impl fmt::Display for ExtractError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Table(error) => write!(formatter, "{error}"),
            Self::Pool(error) => write!(formatter, "{error}"),
            Self::UnsupportedJapaneseTable {
                name,
                columns,
                stride,
                rows,
            } => write!(
                formatter,
                "unsupported Japanese table {name:?}: {columns} columns, \
                 {stride}-byte rows, {rows} records"
            ),
            Self::UnsupportedSharedTable { name } => {
                write!(formatter, "unsupported shared table {name:?}")
            }
            Self::UnsupportedSchema { offset } => write!(
                formatter,
                "unsupported table schema at offset {offset}: expected tagged strings"
            ),
            Self::InvalidSchemaText { offset } => {
                write!(
                    formatter,
                    "table schema text at offset {offset} is not UTF-8"
                )
            }
            Self::StartupMissingColumn { name } => {
                write!(formatter, "the startup CSV has no {name:?} column")
            }
            Self::StartupColumnCount {
                record,
                expected,
                found,
            } => write!(
                formatter,
                "startup record {record} has {found} columns; expected {expected}"
            ),
            Self::StartupEmptyKey { record } => {
                write!(formatter, "startup record {record} has a blank key")
            }
            Self::StartupCsv { detail } => write!(formatter, "invalid startup CSV: {detail}"),
        }
    }
}

impl error::Error for ExtractError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Table(error) => Some(error),
            Self::Pool(error) => Some(error),
            _ => None,
        }
    }
}

impl From<TableError> for ExtractError {
    fn from(error: TableError) -> Self {
        Self::Table(error)
    }
}

impl From<PoolError> for ExtractError {
    fn from(error: PoolError) -> Self {
        Self::Pool(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::WRAPPED_HEADER_SIZE;
    use crate::pool::Pool;

    const IDENTITY: &str = "Assets/ResourcesAssets/Config/VString/vstring.bytes";

    fn push_u32(output: &mut Vec<u8>, value: u32) {
        output.extend_from_slice(&value.to_le_bytes());
    }

    fn push_name(output: &mut Vec<u8>, value: &str) {
        push_u32(output, value.len() as u32);
        output.extend_from_slice(value.as_bytes());
    }

    fn pool_payload(strings: &[&str]) -> Vec<u8> {
        let hash_size = 8;
        let string_bytes = strings.iter().map(|text| 4 + text.len()).sum::<usize>();
        let payload_length = hash_size + 20 + strings.len() * 4 + string_bytes;
        let mut payload = vec![0_u8; payload_length];
        payload[0..4].copy_from_slice(&(hash_size as u32).to_le_bytes());

        let start = WRAPPED_HEADER_SIZE + hash_size;
        let offsets = start + 20;
        let strings_at = offsets + strings.len() * 4;
        payload[hash_size..hash_size + 4]
            .copy_from_slice(&((payload_length - hash_size) as u32).to_le_bytes());
        payload[hash_size + 4..hash_size + 8].copy_from_slice(&(start as u32).to_le_bytes());
        payload[hash_size + 8..hash_size + 12].copy_from_slice(&(offsets as u32).to_le_bytes());
        payload[hash_size + 12..hash_size + 16].copy_from_slice(&(strings_at as u32).to_le_bytes());
        payload[hash_size + 16..hash_size + 20]
            .copy_from_slice(&(strings.len() as u32).to_le_bytes());

        let mut cursor = hash_size + 20 + strings.len() * 4;
        for (index, text) in strings.iter().enumerate() {
            let table = hash_size + 20 + index * 4;
            payload[table..table + 4]
                .copy_from_slice(&((WRAPPED_HEADER_SIZE + cursor) as u32).to_le_bytes());
            payload[cursor..cursor + 4].copy_from_slice(&(text.len() as i32).to_le_bytes());
            payload[cursor + 4..cursor + 4 + text.len()].copy_from_slice(text.as_bytes());
            cursor += 4 + text.len();
        }
        payload
    }

    fn schema(names: &[&str]) -> Vec<u8> {
        let mut output = Vec::new();
        for name in names {
            output.push(22);
            output.push(name.len() as u8);
            output.extend_from_slice(name.as_bytes());
        }
        output
    }

    fn table_blob(
        columns: usize,
        rows: usize,
        stride: usize,
        types: &[&str],
        fields: &[&str],
        body: &[u8],
    ) -> Vec<u8> {
        assert_eq!(body.len(), rows * stride);
        let sections = [Vec::new(), Vec::new(), schema(types), schema(fields)];
        let mut content = Vec::new();
        content.extend_from_slice(b"LRGB1001");
        content.extend_from_slice(&(columns as u32).to_be_bytes());
        content.extend_from_slice(&((rows as u32) + 3).to_be_bytes());
        for section in &sections {
            content.extend_from_slice(&(section.len() as u32).to_be_bytes());
        }
        content.extend_from_slice(&0_u32.to_be_bytes()); // reserved
        for section in &sections {
            content.extend_from_slice(section);
        }
        push_u32(&mut content, stride as u32);
        push_u32(&mut content, 0); // id table length
        content.extend_from_slice(body);
        let mut blob = Vec::new();
        push_u32(&mut blob, content.len() as u32);
        blob.extend_from_slice(&content);
        blob
    }

    fn table_payload(
        base: &[(&str, Vec<u8>)],
        languages: &[(&str, Vec<(&str, Vec<u8>)>)],
    ) -> Vec<u8> {
        let index_length = 4
            + base
                .iter()
                .map(|(name, _)| 4 + name.len() + 4)
                .sum::<usize>()
            + 4
            + languages
                .iter()
                .map(|(code, tables)| {
                    4 + code.len()
                        + 4
                        + tables
                            .iter()
                            .map(|(name, _)| 4 + name.len() + 4)
                            .sum::<usize>()
                })
                .sum::<usize>();
        let mut next = WRAPPED_HEADER_SIZE + index_length;
        let base_offsets = base
            .iter()
            .map(|(_, blob)| {
                let offset = next;
                next += blob.len();
                offset
            })
            .collect::<Vec<_>>();
        let language_offsets = languages
            .iter()
            .map(|(_, tables)| {
                tables
                    .iter()
                    .map(|(_, blob)| {
                        let offset = next;
                        next += blob.len();
                        offset
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();

        let mut payload = Vec::new();
        push_u32(&mut payload, base.len() as u32);
        for ((name, _), offset) in base.iter().zip(&base_offsets) {
            push_name(&mut payload, name);
            push_u32(&mut payload, *offset as u32);
        }
        push_u32(&mut payload, languages.len() as u32);
        for ((code, tables), offsets) in languages.iter().zip(&language_offsets) {
            push_name(&mut payload, code);
            push_u32(&mut payload, tables.len() as u32);
            for ((name, _), offset) in tables.iter().zip(offsets) {
                push_name(&mut payload, name);
                push_u32(&mut payload, *offset as u32);
            }
        }
        assert_eq!(payload.len(), index_length);
        for (_, blob) in base {
            payload.extend_from_slice(blob);
        }
        for (_, tables) in languages {
            for (_, blob) in tables {
                payload.extend_from_slice(blob);
            }
        }
        payload
    }

    fn guide_table() -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&1001_i64.to_le_bytes());
        push_u32(&mut body, 2);
        body.extend_from_slice(&1002_i64.to_le_bytes());
        push_u32(&mut body, 3);
        body.extend_from_slice(&1003_i64.to_le_bytes());
        push_u32(&mut body, 0);
        table_blob(2, 3, 12, &[], &[], &body)
    }

    fn shared_table() -> Vec<u8> {
        let mut body = Vec::new();
        for (id, name, description) in [(7_i32, 2_u32, 4_u32), (7, 3, 0), (8, 99, 5)] {
            body.extend_from_slice(&id.to_le_bytes());
            push_u32(&mut body, name);
            push_u32(&mut body, description);
        }
        table_blob(
            3,
            3,
            12,
            &["int", "string", "string"],
            &["id", "name", "desc"],
            &body,
        )
    }

    const STARTUP: &[u8] = "\u{feff}key,jp,en\r\n\
        start,ゲームを開始,Start\r\n\
        progress,\"進捗 {0}%\",\"Progress {0}%\"\r\n\
        blank,,ignored\r\n\
        \"quoted,id\",\"引用, テスト\",\"Quoted, test\"\r\n"
        .as_bytes();

    fn fixture() -> (LanguageTables<'static>, Pool<'static>) {
        // Leak the payloads so the returned readers can borrow for the rest of
        // the test binary.
        let table_payload: &'static [u8] = Box::leak(
            table_payload(
                &[("item", shared_table())],
                &[("jp", vec![("guide", guide_table())])],
            )
            .into_boxed_slice(),
        );
        let pool_payload: &'static [u8] = Box::leak(
            pool_payload(&[
                "",
                IDENTITY,
                "クエスト開始 {0}",
                "せってい",
                "Hello",
                "おわり",
            ])
            .into_boxed_slice(),
        );
        (
            LanguageTables::parse(table_payload).expect("parse tables"),
            Pool::parse(pool_payload).expect("parse pool"),
        )
    }

    #[test]
    fn extracts_table_shared_and_startup_rows_in_order() {
        let (tables, pool) = fixture();

        let (rows, stats) = extract_rows(&tables, &pool, STARTUP).expect("extract");

        assert_eq!(
            stats,
            ExtractionStats {
                table: 2,
                shared: 3,
                startup: 3,
                static_ui: 0,
                skipped_shared: 0,
            }
        );
        let keys = rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "guide:1001",
                "guide:1002",
                "shared:item:7:name:1",
                "shared:item:7:1:name:1",
                "shared:item:8:desc:2",
                "startup:start",
                "startup:progress",
                "startup:quoted,id",
            ]
        );

        assert_eq!(rows[0].kind, RowKind::Table);
        assert_eq!(rows[0].table, "guide");
        assert_eq!(rows[0].id, "1001");
        assert_eq!(rows[0].field, "");
        assert_eq!(rows[0].source, "クエスト開始 {0}");
        assert_eq!(
            rows[0].source_sha256,
            crate::catalog::source_hash("クエスト開始 {0}")
        );
        assert_eq!(rows[0].translation, "");

        assert_eq!(rows[2].kind, RowKind::Shared);
        assert_eq!(rows[2].id, "7");
        assert_eq!(rows[2].field, "name");
        assert_eq!(rows[2].source, "クエスト開始 {0}");
        assert_eq!(rows[3].field, "name");
        assert_eq!(rows[3].source, "せってい");
        assert_eq!(rows[4].field, "desc");
        assert_eq!(rows[4].source, "おわり");

        assert_eq!(rows[5].kind, RowKind::Startup);
        assert_eq!(rows[5].table, "builtInLangString");
        assert_eq!(rows[5].field, "jp");
        assert_eq!(rows[5].source, "ゲームを開始");
        assert_eq!(rows[7].source, "引用, テスト");
    }

    #[test]
    fn renders_the_extracted_rows_as_the_combined_catalog() {
        let (tables, pool) = fixture();
        let (rows, _) = extract_rows(&tables, &pool, STARTUP).expect("extract");

        let bytes = crate::catalog::render(&rows);

        assert!(bytes.starts_with(
            b"\xef\xbb\xbfkind,table,id,field,key,source,source_sha256,translation\r\n"
        ));
        assert!(bytes.ends_with(b"\r\n"));
        for (index, byte) in bytes.iter().enumerate() {
            match byte {
                b'\r' if bytes.get(index + 1) != Some(&b'\n') => panic!("bare CR at {index}"),
                b'\n' if index == 0 || bytes[index - 1] != b'\r' => panic!("bare LF at {index}"),
                _ => {}
            }
        }
        let text = String::from_utf8(bytes).expect("UTF-8");
        let lines = text.split("\r\n").collect::<Vec<_>>();
        assert_eq!(lines.len(), rows.len() + 2); // header, rows, trailing empty
        for line in &lines[1..lines.len() - 1] {
            assert!(line.starts_with('"'), "unquoted row: {line}");
            assert!(line.ends_with('"'), "unquoted row: {line}");
        }
        assert!(
            text.contains("\"startup:progress\",\"進捗 {0}%\""),
            "{text}"
        );
        assert!(
            text.contains("\"shared:item:7:1:name:1\",\"せってい\""),
            "{text}"
        );
    }

    #[test]
    fn reports_an_unsupported_japanese_table() {
        let blob = table_blob(3, 0, 0, &[], &[], &[]);
        let table_payload: &'static [u8] =
            Box::leak(table_payload(&[], &[("jp", vec![("guide", blob)])]).into_boxed_slice());
        let pool_payload: &'static [u8] = Box::leak(pool_payload(&[""]).into_boxed_slice());
        let tables = LanguageTables::parse(table_payload).expect("parse tables");
        let pool = Pool::parse(pool_payload).expect("parse pool");

        let error = extract_rows(&tables, &pool, STARTUP).expect_err("table layout is unsupported");

        assert!(matches!(
            error,
            ExtractError::UnsupportedJapaneseTable { .. }
        ));
        let message = error.to_string();
        assert!(message.contains("guide"), "{message}");
        assert!(message.contains("3 columns"), "{message}");
    }

    #[test]
    fn skips_shared_tables_with_other_layouts() {
        let shared = table_blob(
            3,
            1,
            16,
            &["int", "string", "string"],
            &["id", "a", "b"],
            &[0; 16],
        );
        let japanese = table_blob(2, 0, 0, &[], &[], &[]);
        let table_payload: &'static [u8] = Box::leak(
            table_payload(&[("other", shared)], &[("jp", vec![("guide", japanese)])])
                .into_boxed_slice(),
        );
        let pool_payload: &'static [u8] = Box::leak(pool_payload(&[""]).into_boxed_slice());
        let tables = LanguageTables::parse(table_payload).expect("parse tables");
        let pool = Pool::parse(pool_payload).expect("parse pool");

        let (rows, stats) = extract_rows(&tables, &pool, b"key,jp\r\n").expect("extract");

        assert!(rows.is_empty());
        assert_eq!(stats.skipped_shared, 1);
    }

    #[test]
    fn startup_rows_skip_blank_sources_and_reject_bad_headers() {
        let rows = startup_rows(b"key,jp\r\na,text\r\nb,\r\n").expect("parse startup");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, "startup:a");

        let error = startup_rows(b"key,en\r\na,text\r\n").expect_err("jp is missing");
        assert!(matches!(
            error,
            ExtractError::StartupMissingColumn { name: "jp" }
        ));

        let error = startup_rows(b"key,jp\r\n,text\r\n").expect_err("key is blank");
        assert!(matches!(error, ExtractError::StartupEmptyKey { .. }));
    }

    #[test]
    fn detects_kana_but_not_latin_text() {
        assert!(contains_kana("せってい"));
        assert!(contains_kana("ｶﾀｶﾅ"));
        assert!(contains_kana("ひらがな"));
        assert!(!contains_kana("Hello"));
        assert!(!contains_kana("設定"));
        assert!(!contains_kana("漢字"));
    }
}
