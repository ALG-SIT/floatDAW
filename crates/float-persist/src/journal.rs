//! v3 §8.1 refine_journal.jsonl: append-only sequential refinement audit log with per-line CRC32.
//!
//! local-first: records stay strictly within the project directory.
//! Corruption in the journal truncates the corrupted suffix; the valid prefix is returned
//! and project load continues (local-first resilience).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use float_core::{Batch, CreativeIntentId, PreferenceAction, RefineRouting};
use float_dsp::AnalysisSummary;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::SaveError;

/// Project-root refinement journal log file name.
pub const REFINE_JOURNAL: &str = "refine_journal.jsonl";
/// Current per-record schema version for `refine_journal.jsonl`.
pub const REFINE_JOURNAL_SCHEMA_VERSION: u32 = 1;

/// One persisted journal entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JournalRecord {
    /// Schema version, starts at 1.
    pub schema_version: u32,
    /// Unique draft identifier.
    pub draft_id: Uuid,
    /// Refinement parent draft identifier.
    pub parent_draft_id: Option<Uuid>,
    /// Refinement routing type applied.
    pub routing: Option<RefineRouting>,
    /// Proposal command batch.
    pub batch: Batch,
    /// Project audio analysis before proposal.
    pub analysis_before: Option<AnalysisSummary>,
    /// Project audio analysis after proposal.
    pub analysis_after: Option<AnalysisSummary>,
    /// Preference outcome (Adopted / Rejected / Refined / Abandoned).
    pub preference: PreferenceAction,
    /// Stable creative intent identifier.
    pub intent_ref: Option<CreativeIntentId>,
    /// AI session that generated the proposal.
    pub session_id: String,
    /// Unix millisecond timestamp.
    pub timestamp_ms: i64,
}

/// Result of reading the journal: valid prefix records plus truncation flag.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadJournalLog {
    /// Records from the valid prefix, in append order.
    pub records: Vec<JournalRecord>,
    /// Byte length of the valid prefix.
    pub valid_len: u64,
    /// True when a corrupted line (CRC or parse failure) cut the log short.
    pub truncated: bool,
}

/// Appends one record as `crc32_hex<space>compact_json\n`.
pub fn append_journal_record(
    project_dir: impl AsRef<Path>,
    record: &JournalRecord,
) -> Result<(), SaveError> {
    let path = log_path(project_dir.as_ref());
    if record.schema_version != REFINE_JOURNAL_SCHEMA_VERSION {
        return Err(SaveError::Io {
            operation: "validate refinement journal schema version",
            path,
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "unsupported refine journal schema version {}",
                    record.schema_version
                ),
            ),
        });
    }
    let json = serde_json::to_string(record).map_err(crate::SchemaError::from)?;
    let line = format!("{:08x} {json}\n", crc32(json.as_bytes()));
    crate::truncate_torn_tail(&path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|source| SaveError::Io {
            operation: "open refinement journal",
            path: path.clone(),
            source,
        })?;
    file.write_all(line.as_bytes())
        .map_err(|source| SaveError::Io {
            operation: "append journal record",
            path: path.clone(),
            source,
        })?;
    file.sync_all().map_err(|source| SaveError::Io {
        operation: "fsync journal",
        path,
        source,
    })
}

/// Reads the journal log, stopping at the first CRC mismatch or unparsable line.
pub fn read_journal_log(project_dir: impl AsRef<Path>) -> ReadJournalLog {
    let path = log_path(project_dir.as_ref());
    let Ok(bytes) = fs::read(&path) else {
        return ReadJournalLog {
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

    ReadJournalLog {
        records,
        valid_len,
        truncated,
    }
}

/// Truncates the on-disk journal to its valid prefix; returns the retained records.
pub fn repair_journal_log(project_dir: impl AsRef<Path>) -> Result<ReadJournalLog, SaveError> {
    let project_dir = project_dir.as_ref();
    let outcome = read_journal_log(project_dir);
    if outcome.truncated {
        let path = log_path(project_dir);
        let file = OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(|source| SaveError::Io {
                operation: "open journal for repair",
                path: path.clone(),
                source,
            })?;
        file.set_len(outcome.valid_len)
            .map_err(|source| SaveError::Io {
                operation: "truncate corrupted journal suffix",
                path: path.clone(),
                source,
            })?;
        file.sync_all().map_err(|source| SaveError::Io {
            operation: "fsync repaired journal log",
            path,
            source,
        })?;
    }
    Ok(outcome)
}

fn parse_line(line: &[u8]) -> Option<JournalRecord> {
    let text = std::str::from_utf8(line).ok()?;
    let (crc_text, json) = text.split_once(' ')?;
    let expected = u32::from_str_radix(crc_text, 16).ok()?;
    if crc32(json.as_bytes()) != expected {
        return None;
    }
    let record: JournalRecord = serde_json::from_str(json).ok()?;
    (record.schema_version == REFINE_JOURNAL_SCHEMA_VERSION).then_some(record)
}

fn log_path(project_dir: &Path) -> PathBuf {
    project_dir.join(REFINE_JOURNAL)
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
    use super::*;
    use float_core::{Batch, CreativeIntentId, PreferenceAction, RefineRouting};
    use tempfile::tempdir;
    use uuid::Uuid;

    #[test]
    fn refine_journal_records_schema_version_and_derives_metrics() {
        let dir = tempdir().unwrap();
        let session = "session-test-01".to_owned();
        let intent_1 = CreativeIntentId::from_uuid(Uuid::new_v4());
        let intent_2 = CreativeIntentId::from_uuid(Uuid::new_v4());

        // 1. Propose draft 1
        let d1 = Uuid::new_v4();
        let r1 = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
            draft_id: d1,
            parent_draft_id: None,
            routing: None,
            batch: Batch {
                label: "initial".to_owned(),
                commands: vec![],
            },
            analysis_before: None,
            analysis_after: None,
            preference: PreferenceAction::Refined(RefineRouting::Extend), // refined later
            intent_ref: Some(intent_1),
            session_id: session.clone(),
            timestamp_ms: 1000,
        };
        append_journal_record(dir.path(), &r1).unwrap();

        // 2. Refine draft 2 (Extend)
        let d2 = Uuid::new_v4();
        let r2 = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
            draft_id: d2,
            parent_draft_id: Some(d1),
            routing: Some(RefineRouting::Extend),
            batch: Batch {
                label: "extended".to_owned(),
                commands: vec![],
            },
            analysis_before: None,
            analysis_after: None,
            preference: PreferenceAction::Refined(RefineRouting::Adjust), // refined again
            intent_ref: Some(intent_1),
            session_id: session.clone(),
            timestamp_ms: 2000,
        };
        append_journal_record(dir.path(), &r2).unwrap();

        // 3. Refine draft 3 (Adjust) -> Adopted
        let d3 = Uuid::new_v4();
        let r3 = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
            draft_id: d3,
            parent_draft_id: Some(d2),
            routing: Some(RefineRouting::Adjust),
            batch: Batch {
                label: "adjusted".to_owned(),
                commands: vec![],
            },
            analysis_before: None,
            analysis_after: None,
            preference: PreferenceAction::Adopted,
            intent_ref: Some(intent_1),
            session_id: session.clone(),
            timestamp_ms: 3000,
        };
        append_journal_record(dir.path(), &r3).unwrap();

        // 4. Intent 2: proposal -> Rejected
        let d4 = Uuid::new_v4();
        let r4 = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
            draft_id: d4,
            parent_draft_id: None,
            routing: None,
            batch: Batch {
                label: "intent2 init".to_owned(),
                commands: vec![],
            },
            analysis_before: None,
            analysis_after: None,
            preference: PreferenceAction::Rejected,
            intent_ref: Some(intent_2),
            session_id: session.clone(),
            timestamp_ms: 4000,
        };
        append_journal_record(dir.path(), &r4).unwrap();

        // 5. Intent 2: retry proposal -> Adopted
        let d5 = Uuid::new_v4();
        let r5 = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
            draft_id: d5,
            parent_draft_id: None,
            routing: None,
            batch: Batch {
                label: "intent2 retry".to_owned(),
                commands: vec![],
            },
            analysis_before: None,
            analysis_after: None,
            preference: PreferenceAction::Adopted,
            intent_ref: Some(intent_2),
            session_id: session.clone(),
            timestamp_ms: 5000,
        };
        append_journal_record(dir.path(), &r5).unwrap();

        // Read log
        let loaded = read_journal_log(dir.path());
        assert!(!loaded.truncated);
        assert_eq!(loaded.records.len(), 5);

        // Derive Metrics:
        // A. Refine 収束長 (Refine count until Adopted)
        let mut refine_lengths = std::collections::HashMap::new();
        for record in &loaded.records {
            if record.preference == PreferenceAction::Adopted
                && let Some(intent) = record.intent_ref
            {
                let mut length = 0;
                let mut current_parent = record.parent_draft_id;
                while let Some(parent_id) = current_parent {
                    if let Some(parent_record) =
                        loaded.records.iter().find(|r| r.draft_id == parent_id)
                    {
                        length += 1;
                        current_parent = parent_record.parent_draft_id;
                    } else {
                        break;
                    }
                }
                refine_lengths.insert(intent, length);
            }
        }
        assert_eq!(refine_lengths.get(&intent_1), Some(&2)); // d1 -> d2 -> d3 (2 refines)
        assert_eq!(refine_lengths.get(&intent_2), Some(&0)); // d5 (0 refines)

        // B. Routing 分布 (Routing distribution)
        let mut routing_counts = std::collections::HashMap::new();
        for record in &loaded.records {
            if let Some(routing) = record.routing {
                *routing_counts.entry(routing).or_insert(0) += 1;
            }
            if let PreferenceAction::Refined(routing) = record.preference {
                *routing_counts.entry(routing).or_insert(0) += 1;
            }
        }
        assert_eq!(routing_counts.get(&RefineRouting::Extend), Some(&2));
        assert_eq!(routing_counts.get(&RefineRouting::Adjust), Some(&2));

        // C. 言い直し頻度 (Rephrase frequency)
        let mut proposal_counts = std::collections::HashMap::new();
        let mut rephrase_count = 0;
        for record in &loaded.records {
            if record.parent_draft_id.is_none()
                && let Some(intent) = record.intent_ref
            {
                let entry = proposal_counts.entry(intent).or_insert(0);
                if *entry > 0 {
                    rephrase_count += 1;
                }
                *entry += 1;
            }
        }
        assert_eq!(rephrase_count, 1); // intent_2 had d4 then d5.
    }

    #[test]
    fn refine_journal_corruption_truncates_suffix_and_repairs() {
        let dir = tempdir().unwrap();
        let d = Uuid::new_v4();
        let r = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
            draft_id: d,
            parent_draft_id: None,
            routing: None,
            batch: Batch {
                label: "valid".to_owned(),
                commands: vec![],
            },
            analysis_before: None,
            analysis_after: None,
            preference: PreferenceAction::Adopted,
            intent_ref: None,
            session_id: "session".to_owned(),
            timestamp_ms: 1000,
        };
        append_journal_record(dir.path(), &r).unwrap();

        // Corrupt file by appending garbage
        let path = dir.path().join(REFINE_JOURNAL);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        use std::io::Write;
        file.write_all(b"12345678 corrupt_garbage_without_newline\n")
            .unwrap();
        file.sync_all().unwrap();

        // Read should truncate and return only valid record
        let loaded = read_journal_log(dir.path());
        assert!(loaded.truncated);
        assert_eq!(loaded.records.len(), 1);

        // Repair should set file length to valid length
        repair_journal_log(dir.path()).unwrap();
        let re_loaded = read_journal_log(dir.path());
        assert!(!re_loaded.truncated);
        assert_eq!(re_loaded.records.len(), 1);
    }

    #[test]
    fn refine_journal_rejects_unsupported_schema_version() {
        let dir = tempdir().unwrap();
        let d = Uuid::new_v4();
        let unsupported = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION + 1,
            draft_id: d,
            parent_draft_id: None,
            routing: None,
            batch: Batch {
                label: "future".to_owned(),
                commands: vec![],
            },
            analysis_before: None,
            analysis_after: None,
            preference: PreferenceAction::Adopted,
            intent_ref: None,
            session_id: "session".to_owned(),
            timestamp_ms: 1000,
        };
        assert!(append_journal_record(dir.path(), &unsupported).is_err());

        let valid = JournalRecord {
            schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
            ..unsupported
        };
        append_journal_record(dir.path(), &valid).unwrap();

        let mut future = valid.clone();
        future.schema_version = REFINE_JOURNAL_SCHEMA_VERSION + 1;
        let json = serde_json::to_string(&future).unwrap();
        let line = format!("{:08x} {json}\n", crc32(json.as_bytes()));
        let path = dir.path().join(REFINE_JOURNAL);
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(line.as_bytes()).unwrap();
        file.sync_all().unwrap();

        let loaded = read_journal_log(dir.path());
        assert!(loaded.truncated);
        assert_eq!(loaded.records, vec![valid]);
    }
}
