//! Checks the shipped catalog sample against the documented format.
//!
//! The sample is the fixture translators and the catalog tests rely on, so its
//! encoding, headers, keys, and hashes must stay truthful. The hashes are
//! verified here instead of being maintained by a generator script.

use std::collections::HashSet;
use std::path::PathBuf;

use sha2::{Digest, Sha256};

const HEADER: [&str; 8] = [
    "kind",
    "table",
    "id",
    "field",
    "key",
    "source",
    "source_sha256",
    "translation",
];
const TRANSLATED_ROWS: usize = 7;

fn sample_bytes() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/strings.sample.csv");
    std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn source_hash(source: &str) -> String {
    format!("{:x}", Sha256::digest(source.as_bytes()))
}

/// The combined catalog is UTF-8 with BOM and uses CRLF everywhere, including
/// inside quoted cells.
#[test]
fn sample_is_utf8_bom_and_crlf_throughout() {
    let bytes = sample_bytes();
    assert!(
        bytes.starts_with(b"\xef\xbb\xbf"),
        "the sample must start with a UTF-8 BOM"
    );
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'\r' if bytes.get(index + 1) != Some(&b'\n') => {
                panic!("bare CR at byte {index}")
            }
            b'\n' if index == 0 || bytes[index - 1] != b'\r' => {
                panic!("bare LF at byte {index}")
            }
            _ => {}
        }
    }
}

#[test]
fn sample_starts_with_the_exact_header() {
    let bytes = sample_bytes();
    let body = &bytes[3..];
    let line_end = body
        .windows(2)
        .position(|window| window == b"\r\n")
        .expect("the header line ends with CRLF");
    assert_eq!(
        &body[..line_end],
        b"kind,table,id,field,key,source,source_sha256,translation"
    );
}

#[test]
fn sample_rows_follow_the_key_and_hash_rules() {
    let bytes = sample_bytes();
    let body = &bytes[3..];
    let mut reader = csv::Reader::from_reader(body);
    assert!(reader.headers().expect("headers").iter().eq(HEADER));

    let mut kinds = HashSet::new();
    let mut translated = 0;
    let mut blank_translations = 0;
    let mut translations_equal_to_source = 0;
    let mut shared_occurrences = 0;
    let mut shared_without_occurrence = 0;

    for (index, record) in reader.records().enumerate() {
        let line = index + 2; // Header is line 1.
        let record = record.unwrap_or_else(|error| panic!("record at line {line}: {error}"));
        assert_eq!(record.len(), 8, "record at line {line} has eight columns");

        let kind = &record[0];
        let table = &record[1];
        let id = &record[2];
        let field = &record[3];
        let key = &record[4];
        let source = &record[5];
        let digest = &record[6];
        let translation = &record[7];

        kinds.insert(kind.to_owned());
        match kind {
            "table" => {
                assert!(
                    field.is_empty(),
                    "table rows leave field blank (line {line})"
                );
                assert!(!table.is_empty(), "table row needs a table (line {line})");
                assert!(!id.is_empty(), "table row needs an id (line {line})");
                assert_eq!(key, format!("{table}:{id}"), "line {line}");
            }
            "shared" => {
                let parts = key.split(':').collect::<Vec<_>>();
                assert_eq!(parts[0], "shared", "line {line}");
                let (occurrence, shared_field, column) = match parts.len() {
                    6 => {
                        shared_occurrences += 1;
                        (Some(parts[3]), parts[4], parts[5])
                    }
                    5 => {
                        shared_without_occurrence += 1;
                        (None, parts[3], parts[4])
                    }
                    other => panic!("line {line}: shared key has {other} segments"),
                };
                assert_eq!(table, parts[1], "line {line}");
                assert_eq!(id, parts[2], "line {line}");
                assert_eq!(field, shared_field, "line {line}");
                assert!(
                    !column.is_empty() && column.bytes().all(|byte| byte.is_ascii_digit()),
                    "line {line}: column must be a numeric index"
                );
                if let Some(occurrence) = occurrence {
                    assert!(
                        !occurrence.is_empty()
                            && occurrence.bytes().all(|byte| byte.is_ascii_digit()),
                        "line {line}: occurrence must be a number"
                    );
                }
            }
            "startup" => {
                assert_eq!(table, "builtInLangString", "line {line}");
                assert_eq!(field, "jp", "line {line}");
                assert!(!id.is_empty(), "line {line}");
                assert_eq!(key, format!("startup:{id}"), "line {line}");
            }
            "static_ui" => {
                assert_eq!(table, "ast_staticTextKeyConfig", "line {line}");
                assert_eq!(field, "value", "line {line}");
                assert!(!id.is_empty(), "line {line}");
                assert_eq!(key, format!("static_ui:{id}"), "line {line}");
            }
            other => panic!("line {line}: unknown kind {other:?}"),
        }

        assert_eq!(
            digest,
            &source_hash(source),
            "line {line}: source_sha256 must hash the source text"
        );
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "line {line}: source_sha256 is lowercase hex"
        );

        if translation.trim().is_empty() {
            blank_translations += 1;
        } else if translation == source {
            translations_equal_to_source += 1;
        } else {
            translated += 1;
        }
    }

    assert_eq!(
        kinds,
        HashSet::from([
            "table".to_owned(),
            "shared".to_owned(),
            "startup".to_owned(),
            "static_ui".to_owned(),
        ]),
        "the sample covers every row kind"
    );
    assert_eq!(shared_occurrences, 1, "the sample covers a repeated id");
    assert_eq!(
        shared_without_occurrence, 1,
        "the sample covers a unique id"
    );
    assert_eq!(translated, TRANSLATED_ROWS, "translated row count");
    assert!(
        blank_translations > 0,
        "the sample covers an untranslated row"
    );
    assert!(
        translations_equal_to_source > 0,
        "the sample covers a translation identical to its source"
    );
}

#[test]
fn sample_preserves_quoted_commas_quotes_and_newlines() {
    let bytes = sample_bytes();
    let mut reader = csv::Reader::from_reader(&bytes[3..]);
    let rows = reader
        .records()
        .map(|record| record.expect("record"))
        .collect::<Vec<_>>();

    let comma_row = rows
        .iter()
        .find(|record| &record[4] == "guide:1002")
        .expect("guide:1002");
    assert_eq!(&comma_row[5], "備考:「緊急」任务, 開始");
    assert_eq!(&comma_row[7], r#"Note: "urgent" quest, start"#);

    let markup_row = rows
        .iter()
        .find(|record| &record[4] == "guide:1005")
        .expect("guide:1005");
    assert!(
        markup_row[5].contains("\r\n"),
        "the multi-line cell keeps its CRLF"
    );
    assert_eq!(&markup_row[5], "1行目\r\n2行目 <color=#ff0000>注意</color>");
    assert_eq!(
        &markup_row[7],
        "Line 1\r\nLine 2 <color=#ff0000>Warning</color>"
    );

    let placeholder_row = rows
        .iter()
        .find(|record| &record[4] == "guide:1006")
        .expect("guide:1006");
    assert_eq!(&placeholder_row[5], "進捗 {0}%");
    assert_eq!(&placeholder_row[7], "Progress {0}%");
}
