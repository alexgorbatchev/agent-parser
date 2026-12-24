//! Identities of stored records. Live observation and archive reading share them, so a record seen
//! both ways is recognized as one.
use crate::{Harness, ParsedEvent, RecordId};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct NativeRecord {
    uuid: Option<Value>,
    id: Option<Value>,
    ordinal: Option<u64>,
}

/// Identify a transcript line by its content without the line ending, and by the offset just past
/// that ending. Native record IDs survive rewrites that move a record. Other records use their
/// position and content, so different records at one position stay distinct.
pub fn transcript_record_id(harness: Harness, line: &[u8], end_offset: u64) -> String {
    let text = |value: Option<Value>| match value {
        Some(Value::String(id)) if !id.is_empty() => Some(id),
        _ => None,
    };
    let native = matches!(harness, Harness::ClaudeCode | Harness::Pi | Harness::Codex)
        .then(|| serde_json::from_slice::<NativeRecord>(line).ok())
        .flatten()
        .and_then(|record| match harness {
            Harness::ClaudeCode => text(record.uuid).map(|id| format!("uuid:{id}")),
            Harness::Pi => text(record.id).map(|id| format!("id:{id}")),
            // Two copies that both continue reuse the same numbers for different records.
            _ => record
                .ordinal
                .map(|ordinal| format!("ordinal:{ordinal}:{}", digest(line))),
        });
    native.unwrap_or_else(|| format!("at:{end_offset}:{}", digest(line)))
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A record its harness can rewrite under the same ID.
pub(crate) fn editable(id: String, content: &Value, updated_at: Option<i64>) -> RecordId {
    RecordId {
        id,
        revision: Some(digest(content.to_string().as_bytes())),
        updated_at,
    }
}

pub(crate) fn attach(mut event: ParsedEvent, record: &RecordId) -> ParsedEvent {
    event.record = Some(record.clone());
    event
}
