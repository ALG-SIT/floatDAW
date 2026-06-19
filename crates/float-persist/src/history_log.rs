//! v3 §8.1 history.jsonl: append-only audit log with per-line CRC32.
//!
//! history.jsonl is an audit/explanation aid, never a required recovery path. A
//! corrupted line invalidates that line and everything after it (v3 §8.1: 行単位CRC・
//! 破損行以降切り捨て); the valid prefix stays usable.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::SaveError;

/// Project-root history log file name.
pub const HISTORY_LOG: &str = "history.jsonl";

/// Persisted actor: human and AI operations share one shape (v3 §3.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HistoryActorLog {
    /// Human-originated UI operation.
    User,
    /// AI-originated operation for one external session.
    #[serde(rename = "ai")]
    Ai {
        /// Stable session identifier.
        session_id: String,
    },
}

/// One persisted history line. This mirrors the in-memory `HistoryEntry` summary
/// without embedding full snapshots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryLogRecord {
    /// Monotonic in-memory history entry id.
    pub entry_id: u64,
    /// Project revision after the commit.
    pub revision: u64,
    /// Operation actor.
    pub actor: HistoryActorLog,
    /// User-visible batch label.
    pub label: String,
    /// Stable command kinds committed by the batch.
    pub command_kinds: Vec<String>,
    /// Caller-supplied timestamp.
    pub timestamp: i64,
}

/// Result of reading the log: the valid prefix plus corruption information.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadHistoryLog {
    /// Records from the valid prefix, in append order.
    pub records: Vec<HistoryLogRecord>,
    /// Byte length of the valid prefix.
    pub valid_len: u64,
    /// True when a corrupted line (CRC or parse failure) cut the log short.
    pub truncated: bool,
}

/// Appends one record as `crc32_hex<space>compact_json\n`.
pub fn append_history_record(
    project_dir: impl AsRef<Path>,
    record: &HistoryLogRecord,
) -> Result<(), SaveError> {
    let path = log_path(project_dir.as_ref());
    let json = serde_json::to_string(record).map_err(crate::SchemaError::from)?;
    let line = format!("{:08x} {json}\n", crc32(json.as_bytes()));
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|source| SaveError::Io {
            operation: "open history log",
            path: path.clone(),
            source,
        })?;
    file.write_all(line.as_bytes())
        .map_err(|source| SaveError::Io {
            operation: "append history record",
            path: path.clone(),
            source,
        })?;
    file.sync_all().map_err(|source| SaveError::Io {
        operation: "fsync history log",
        path,
        source,
    })
}

/// Reads the log, stopping at the first CRC mismatch or unparsable line.
pub fn read_history_log(project_dir: impl AsRef<Path>) -> ReadHistoryLog {
    let path = log_path(project_dir.as_ref());
    let Ok(bytes) = fs::read(&path) else {
        return ReadHistoryLog {
            records: Vec::new(),
            valid_len: 0,
            truncated: false,
        };
    };

    let mut records = Vec::new();
    let mut valid_len = 0u64;
    let mut cursor = 0usize;
    let mut truncated = false;
    while cursor < bytes.len() {
        let line_end = bytes[cursor..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|offset| cursor + offset);
        let Some(line_end) = line_end else {
            // Unterminated trailing line: treat as torn write, cut here.
            truncated = true;
            break;
        };
        let line = &bytes[cursor..line_end];
        match parse_line(line) {
            Some(record) => {
                records.push(record);
                valid_len = (line_end + 1) as u64;
                cursor = line_end + 1;
            }
            None => {
                truncated = true;
                break;
            }
        }
    }

    ReadHistoryLog {
        records,
        valid_len,
        truncated,
    }
}

/// Truncates the on-disk log to its valid prefix; returns the retained records.
pub fn repair_history_log(project_dir: impl AsRef<Path>) -> Result<ReadHistoryLog, SaveError> {
    let project_dir = project_dir.as_ref();
    let outcome = read_history_log(project_dir);
    if outcome.truncated {
        let path = log_path(project_dir);
        let file = OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(|source| SaveError::Io {
                operation: "open history log for repair",
                path: path.clone(),
                source,
            })?;
        file.set_len(outcome.valid_len)
            .map_err(|source| SaveError::Io {
                operation: "truncate corrupted history suffix",
                path: path.clone(),
                source,
            })?;
        file.sync_all().map_err(|source| SaveError::Io {
            operation: "fsync repaired history log",
            path,
            source,
        })?;
    }
    Ok(outcome)
}

fn parse_line(line: &[u8]) -> Option<HistoryLogRecord> {
    let text = std::str::from_utf8(line).ok()?;
    let (crc_text, json) = text.split_once(' ')?;
    let expected = u32::from_str_radix(crc_text, 16).ok()?;
    if crc32(json.as_bytes()) != expected {
        return None;
    }
    serde_json::from_str(json).ok()
}

fn log_path(project_dir: &Path) -> PathBuf {
    project_dir.join(HISTORY_LOG)
}

/// CRC-32 (IEEE 802.3, reflected) without external dependencies.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::crc32;

    #[test]
    fn crc32_matches_known_vector() {
        // IEEE CRC-32 of "123456789" is 0xCBF43926.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
