//! v3 §8.1 history.jsonl: append-only audit log with per-line CRC32.
//!
//! history.jsonl is an audit/explanation aid, never a required recovery path. A
//! corrupted line invalidates that line and everything after it (v3 §8.1: 行単位CRC・
//! 破損行以降切り捨て); the valid prefix stays usable.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::SaveError;

/// Longest the background writer leaves appended lines unflushed to stable storage.
///
/// `history.jsonl` is an audit aid rather than a recovery path, so trading a bounded
/// window of durability for a non-blocking append is the intended balance: an
/// `fsync` costs milliseconds on this platform and used to run on the caller's
/// thread once per committed command.
const SYNC_INTERVAL: Duration = Duration::from_secs(1);

/// Queue depth before appends are dropped rather than allowed to block a caller.
const QUEUE_CAPACITY: usize = 4096;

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

/// Agent-run Undo group recorded with a history line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryUndoGroupLog {
    /// Stable run identifier (UUID text).
    pub id: String,
    /// Label shown by Undo for the whole group.
    pub label: String,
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
    /// Undo group of the committing agent run. Absent on lines written before groups existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_group: Option<HistoryUndoGroupLog>,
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

enum WriterMessage {
    Append(String),
    Flush(mpsc::SyncSender<()>),
}

/// Non-blocking `history.jsonl` appender backed by one background thread.
///
/// Appending from an audio-service or UI thread must not stall on file I/O. This
/// writer keeps the log file open, moves the write off the caller's thread, and
/// coalesces `fsync` to at most one per [`SYNC_INTERVAL`] plus one per explicit
/// [`HistoryLogWriter::flush`] and one at shutdown.
pub struct HistoryLogWriter {
    sender: Option<mpsc::SyncSender<WriterMessage>>,
    join: Option<JoinHandle<()>>,
    dropped: AtomicU64,
}

impl HistoryLogWriter {
    /// Opens the project's log for appending and starts its writer thread.
    pub fn open(project_dir: impl AsRef<Path>) -> Result<Self, SaveError> {
        let path = log_path(project_dir.as_ref());
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| SaveError::Io {
                operation: "open history log",
                path: path.clone(),
                source,
            })?;
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let dropped = AtomicU64::new(0);
        let join = thread::Builder::new()
            .name("float-history-log".to_owned())
            .spawn(move || writer_loop(file, path, &receiver))
            .map_err(|source| SaveError::Io {
                operation: "spawn history log writer",
                path: log_path(project_dir.as_ref()),
                source,
            })?;
        Ok(Self {
            sender: Some(sender),
            join: Some(join),
            dropped,
        })
    }

    /// Queues one record without blocking on file I/O.
    ///
    /// Returns `false` when the record could not be serialized or the queue is
    /// full. A dropped record loses one audit line; it never blocks the caller and
    /// never affects `project.json`, which remains the state of record.
    pub fn append(&self, record: &HistoryLogRecord) -> bool {
        let Ok(json) = serde_json::to_string(record) else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        let line = format!("{:08x} {json}\n", crc32(json.as_bytes()));
        let Some(sender) = &self.sender else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        if sender.try_send(WriterMessage::Append(line)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// Blocks until every queued record is written and synced to stable storage.
    ///
    /// Call this where durability is expected anyway, such as an explicit project
    /// save or an orderly shutdown.
    pub fn flush(&self) -> bool {
        let Some(sender) = &self.sender else {
            return false;
        };
        let (done, wait) = mpsc::sync_channel(1);
        sender.send(WriterMessage::Flush(done)).is_ok() && wait.recv().is_ok()
    }

    /// Returns how many records were dropped because the queue was full.
    pub fn dropped_records(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl Drop for HistoryLogWriter {
    fn drop(&mut self) {
        self.sender = None;
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn writer_loop(mut file: File, path: PathBuf, receiver: &mpsc::Receiver<WriterMessage>) {
    let mut unsynced = false;
    let mut last_sync = Instant::now();
    loop {
        let message = if unsynced {
            match receiver.recv_timeout(SYNC_INTERVAL) {
                Ok(message) => Some(message),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match receiver.recv() {
                Ok(message) => Some(message),
                Err(_) => break,
            }
        };
        match message {
            Some(WriterMessage::Append(line)) => {
                if let Err(error) = file.write_all(line.as_bytes()) {
                    eprintln!("float-persist: history.jsonl append failed at {path:?}: {error}");
                    continue;
                }
                unsynced = true;
                if last_sync.elapsed() >= SYNC_INTERVAL {
                    sync(&file, &path);
                    unsynced = false;
                    last_sync = Instant::now();
                }
            }
            Some(WriterMessage::Flush(done)) => {
                if unsynced {
                    sync(&file, &path);
                    unsynced = false;
                    last_sync = Instant::now();
                }
                let _ = done.send(());
            }
            None => {
                sync(&file, &path);
                unsynced = false;
                last_sync = Instant::now();
            }
        }
    }
    if unsynced {
        sync(&file, &path);
    }
}

fn sync(file: &File, path: &Path) {
    if let Err(error) = file.sync_all() {
        eprintln!("float-persist: history.jsonl fsync failed at {path:?}: {error}");
    }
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
    use super::{
        HistoryActorLog, HistoryLogRecord, HistoryLogWriter, HistoryUndoGroupLog, crc32,
        read_history_log,
    };

    #[test]
    fn crc32_matches_known_vector() {
        // IEEE CRC-32 of "123456789" is 0xCBF43926.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    fn record(entry_id: u64) -> HistoryLogRecord {
        HistoryLogRecord {
            entry_id,
            revision: entry_id + 1,
            actor: HistoryActorLog::User,
            label: format!("Space: {entry_id}%"),
            command_kinds: vec!["set_effect_param".to_owned()],
            timestamp: entry_id as i64,
            undo_group: None,
        }
    }

    #[test]
    fn writer_appends_every_queued_record_in_order() {
        let dir = tempfile::tempdir().expect("temp dir");
        {
            let writer = HistoryLogWriter::open(dir.path()).expect("open writer");
            for entry_id in 0..64 {
                assert!(writer.append(&record(entry_id)));
            }
            assert!(writer.flush());
            assert_eq!(writer.dropped_records(), 0);
        }
        let read = read_history_log(dir.path());
        assert!(!read.truncated);
        assert_eq!(read.records.len(), 64);
        assert_eq!(
            read.records.iter().map(|r| r.entry_id).collect::<Vec<_>>(),
            (0..64).collect::<Vec<_>>()
        );
    }

    #[test]
    fn writer_keeps_lines_readable_after_drop_without_an_explicit_flush() {
        let dir = tempfile::tempdir().expect("temp dir");
        {
            let writer = HistoryLogWriter::open(dir.path()).expect("open writer");
            assert!(writer.append(&record(7)));
        }
        let read = read_history_log(dir.path());
        assert_eq!(read.records.len(), 1);
        assert_eq!(read.records[0].entry_id, 7);
        assert!(!read.truncated);
    }

    #[test]
    fn writer_appends_after_records_written_by_the_blocking_helper() {
        let dir = tempfile::tempdir().expect("temp dir");
        super::append_history_record(dir.path(), &record(1)).expect("blocking append");
        {
            let writer = HistoryLogWriter::open(dir.path()).expect("open writer");
            assert!(writer.append(&record(2)));
            assert!(writer.flush());
        }
        let read = read_history_log(dir.path());
        assert_eq!(
            read.records.iter().map(|r| r.entry_id).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn lines_without_an_undo_group_still_read_and_groups_roundtrip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let legacy = r#"{"entry_id":3,"revision":4,"actor":{"type":"user"},"label":"old","command_kinds":["set_track_param"],"timestamp":9}"#;
        let line = format!("{:08x} {legacy}\n", crc32(legacy.as_bytes()));
        std::fs::write(dir.path().join(super::HISTORY_LOG), line).expect("write legacy line");
        let mut grouped = record(4);
        grouped.undo_group = Some(HistoryUndoGroupLog {
            id: "00000000-0000-0000-0000-000000000007".to_owned(),
            label: "AI: lower the lead".to_owned(),
        });
        super::append_history_record(dir.path(), &grouped).expect("append grouped");
        let read = read_history_log(dir.path());
        assert!(!read.truncated);
        assert_eq!(read.records.len(), 2);
        assert_eq!(read.records[0].entry_id, 3);
        assert_eq!(read.records[0].undo_group, None);
        assert_eq!(read.records[1], grouped);
        let plain = serde_json::to_string(&record(1)).unwrap();
        assert!(!plain.contains("undo_group"));
    }
}
