//! Experimental crash-safe framed append-only journal with CRC-32 integrity.
//!
//! Enforces single-writer lockfile fencing, monotonic sequence IDs, matching
//! `run_id`, strict `version: 1` JSON payloads, `fsync` durability before
//! acknowledgement, `recovery::validate` transition checks, and explicit
//! `IndeterminateTool` (`UNKNOWN`) state on interrupted tool calls.
//!
//! Does NOT provide confidentiality/encryption, tamper resistance against an
//! attacker who can rewrite the file and checksums, or power-loss guarantees
//! beyond POSIX `sync_all`. Not wired into `execute()`. See
//! `docs/PERSISTENCE-DESIGN.md`.
use crate::recovery::{self, Record, Status};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const FRAME_MAGIC: &[u8; 4] = b"AEGJ";
pub const FRAME_VERSION: u16 = 1;
pub const HEADER_BYTES: usize = 18; // 4 magic + 2 version + 8 seq + 4 len
pub const TRAILER_BYTES: usize = 4; // 4 crc32
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024;
pub const MAX_FRAMES: usize = 10_000;

/// Standard IEEE 802.3 CRC-32 (matches Python `zlib.crc32(data) & 0xffffffff`).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_tool_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    s.len() <= 64
        && matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutcomeStatus {
    Ok,
    Error(String),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalPayload {
    pub run_id: String,
    pub record: Record,
    pub intent_id: Option<String>,
    pub tool: Option<String>,
    pub outcome_status: Option<OutcomeStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    pub seq: u64,
    pub payload: JournalPayload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryReport {
    pub run_id: String,
    pub entries: Vec<JournalEntry>,
    pub status: Status,
    pub pending_intent_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JournalError {
    Locked,
    Io(String),
    InvalidInput(&'static str),
    Corrupt(&'static str),
    UnsupportedVersion(u16),
    Truncated,
    InvalidTransition,
    AlreadyTerminal,
    IntentMismatch,
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::Locked => write!(f, "journal lockfile already exists"),
            JournalError::Io(m) => write!(f, "journal I/O error: {m}"),
            JournalError::InvalidInput(m) => write!(f, "invalid journal input: {m}"),
            JournalError::Corrupt(m) => write!(f, "corrupt journal: {m}"),
            JournalError::UnsupportedVersion(v) => write!(f, "unsupported frame version: {v}"),
            JournalError::Truncated => write!(f, "truncated journal frame"),
            JournalError::InvalidTransition => write!(f, "invalid journal state transition"),
            JournalError::AlreadyTerminal => write!(f, "cannot append to terminal run"),
            JournalError::IntentMismatch => write!(f, "tool outcome intent_id mismatch"),
        }
    }
}

impl std::error::Error for JournalError {}

fn validate_payload(p: &JournalPayload) -> Result<(), JournalError> {
    if !valid_id(&p.run_id) {
        return Err(JournalError::InvalidInput("invalid run_id"));
    }
    match p.record {
        Record::ToolIntent { .. } => {
            if !p.intent_id.as_deref().map(valid_id).unwrap_or(false) {
                return Err(JournalError::InvalidInput("tool_intent requires valid intent_id"));
            }
            if !p.tool.as_deref().map(valid_tool_name).unwrap_or(false) {
                return Err(JournalError::InvalidInput("tool_intent requires valid tool name"));
            }
            if p.outcome_status.is_some() {
                return Err(JournalError::InvalidInput("tool_intent must not have outcome_status"));
            }
        }
        Record::ToolOutcome { .. } => {
            if !p.intent_id.as_deref().map(valid_id).unwrap_or(false) {
                return Err(JournalError::InvalidInput("tool_outcome requires valid intent_id"));
            }
            if p.tool.is_some() {
                return Err(JournalError::InvalidInput("tool_outcome must not have tool"));
            }
            match &p.outcome_status {
                Some(OutcomeStatus::Ok) | Some(OutcomeStatus::Unknown) => {}
                Some(OutcomeStatus::Error(code))
                    if matches!(
                        code.as_str(),
                        "unknown_tool" | "invalid_arguments" | "overflow" | "invalid_result"
                    ) => {}
                _ => return Err(JournalError::InvalidInput("invalid outcome_status")),
            }
        }
        _ => {
            if p.intent_id.is_some() || p.tool.is_some() || p.outcome_status.is_some() {
                return Err(JournalError::InvalidInput("unexpected tool metadata"));
            }
        }
    }
    Ok(())
}

fn encode_payload(p: &JournalPayload) -> Result<Vec<u8>, JournalError> {
    validate_payload(p)?;
    let (kind, value) = match p.record {
        Record::Started { max_steps } => ("started", max_steps),
        Record::Continued { step } => ("continued", step),
        Record::ToolIntent { step } => ("tool_intent", step),
        Record::ToolOutcome { step } => ("tool_outcome", step),
        Record::Completed { step } => ("completed", step),
        Record::Failed { step } => ("failed", step),
        Record::LimitReached { step } => ("limit_reached", step),
    };
    let mut map = serde_json::Map::new();
    map.insert("run_id".into(), serde_json::Value::String(p.run_id.clone()));
    map.insert("kind".into(), serde_json::Value::String(kind.into()));
    map.insert("value".into(), serde_json::Value::Number(u64::from(value).into()));
    if let Some(ref id) = p.intent_id {
        map.insert("intent_id".into(), serde_json::Value::String(id.clone()));
    }
    if let Some(ref tool) = p.tool {
        map.insert("tool".into(), serde_json::Value::String(tool.clone()));
    }
    if let Some(ref st) = p.outcome_status {
        match st {
            OutcomeStatus::Ok => {
                map.insert("status".into(), serde_json::Value::String("ok".into()));
            }
            OutcomeStatus::Unknown => {
                map.insert("status".into(), serde_json::Value::String("unknown".into()));
            }
            OutcomeStatus::Error(code) => {
                map.insert("status".into(), serde_json::Value::String("error".into()));
                map.insert("error".into(), serde_json::Value::String(code.clone()));
            }
        }
    }
    let bytes = serde_json::to_vec(&serde_json::Value::Object(map))
        .map_err(|_| JournalError::InvalidInput("payload encode failed"))?;
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err(JournalError::InvalidInput("payload too large"));
    }
    Ok(bytes)
}

struct StrictU32(u32);
impl<'de> Deserialize<'de> for StrictU32 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictU32;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("u32 integer")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                u32::try_from(v).map(StrictU32).map_err(|_| E::custom("u32 range"))
            }
        }
        d.deserialize_any(V)
    }
}

struct PayloadWire(JournalPayload);
impl<'de> Deserialize<'de> for PayloadWire {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = PayloadWire;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("journal payload object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let (mut run_id, mut kind, mut value) = (None, None, None);
                let (mut intent_id, mut tool, mut status, mut error) = (None, None, None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "run_id" if run_id.is_none() => run_id = Some(map.next_value::<String>()?),
                        "kind" if kind.is_none() => kind = Some(map.next_value::<String>()?),
                        "value" if value.is_none() => value = Some(map.next_value::<StrictU32>()?.0),
                        "intent_id" if intent_id.is_none() => intent_id = Some(map.next_value::<String>()?),
                        "tool" if tool.is_none() => tool = Some(map.next_value::<String>()?),
                        "status" if status.is_none() => status = Some(map.next_value::<String>()?),
                        "error" if error.is_none() => error = Some(map.next_value::<String>()?),
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                let run_id = run_id.ok_or_else(|| de::Error::custom("missing run_id"))?;
                let kind = kind.ok_or_else(|| de::Error::custom("missing kind"))?;
                let value = value.ok_or_else(|| de::Error::custom("missing value"))?;
                let record = match kind.as_str() {
                    "started" => Record::Started { max_steps: value },
                    "continued" => Record::Continued { step: value },
                    "tool_intent" => Record::ToolIntent { step: value },
                    "tool_outcome" => Record::ToolOutcome { step: value },
                    "completed" => Record::Completed { step: value },
                    "failed" => Record::Failed { step: value },
                    "limit_reached" => Record::LimitReached { step: value },
                    _ => return Err(de::Error::custom("unknown kind")),
                };
                let outcome_status = match (status.as_deref(), error) {
                    (None, None) => None,
                    (Some("ok"), None) => Some(OutcomeStatus::Ok),
                    (Some("unknown"), None) => Some(OutcomeStatus::Unknown),
                    (Some("error"), Some(code)) => Some(OutcomeStatus::Error(code)),
                    _ => return Err(de::Error::custom("invalid status/error")),
                };
                let payload = JournalPayload {
                    run_id,
                    record,
                    intent_id,
                    tool,
                    outcome_status,
                };
                validate_payload(&payload).map_err(|_| de::Error::custom("invalid payload"))?;
                Ok(PayloadWire(payload))
            }
        }
        d.deserialize_map(V)
    }
}

pub fn encode_frame(seq: u64, payload: &JournalPayload) -> Result<Vec<u8>, JournalError> {
    let body = encode_payload(payload)?;
    let mut frame = Vec::with_capacity(HEADER_BYTES + body.len() + TRAILER_BYTES);
    frame.extend_from_slice(FRAME_MAGIC);
    frame.extend_from_slice(&FRAME_VERSION.to_le_bytes());
    frame.extend_from_slice(&seq.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    let crc = crc32_ieee(&frame);
    frame.extend_from_slice(&crc.to_le_bytes());
    Ok(frame)
}

pub fn decode_frame(data: &[u8]) -> Result<(JournalEntry, usize), JournalError> {
    if data.len() < HEADER_BYTES + TRAILER_BYTES {
        return Err(JournalError::Truncated);
    }
    if &data[0..4] != FRAME_MAGIC {
        return Err(JournalError::Corrupt("bad frame magic"));
    }
    let version = u16::from_le_bytes([data[4], data[5]]);
    if version != FRAME_VERSION {
        return Err(JournalError::UnsupportedVersion(version));
    }
    let seq = u64::from_le_bytes(data[6..14].try_into().unwrap());
    let len = u32::from_le_bytes(data[14..18].try_into().unwrap()) as usize;
    if len > MAX_PAYLOAD_BYTES {
        return Err(JournalError::Corrupt("payload length exceeds bound"));
    }
    let total = HEADER_BYTES + len + TRAILER_BYTES;
    if data.len() < total {
        return Err(JournalError::Truncated);
    }
    let expected_crc = u32::from_le_bytes(data[HEADER_BYTES + len..total].try_into().unwrap());
    let actual_crc = crc32_ieee(&data[..HEADER_BYTES + len]);
    if actual_crc != expected_crc {
        return Err(JournalError::Corrupt("crc32 mismatch"));
    }
    let payload = serde_json::from_slice::<PayloadWire>(&data[HEADER_BYTES..HEADER_BYTES + len])
        .map_err(|_| JournalError::Corrupt("invalid payload json"))?
        .0;
    Ok((JournalEntry { seq, payload }, total))
}

fn validate_entries(entries: &[JournalEntry]) -> Result<RecoveryReport, JournalError> {
    if entries.is_empty() {
        return Err(JournalError::Corrupt("empty journal"));
    }
    let run_id = entries[0].payload.run_id.clone();
    let mut records = Vec::with_capacity(entries.len());
    let mut pending_intent: Option<String> = None;
    for (idx, entry) in entries.iter().enumerate() {
        if entry.seq != idx as u64 {
            return Err(JournalError::Corrupt("non-contiguous sequence id"));
        }
        if entry.payload.run_id != run_id {
            return Err(JournalError::Corrupt("mismatched run_id"));
        }
        match entry.payload.record {
            Record::ToolIntent { .. } => {
                pending_intent = entry.payload.intent_id.clone();
            }
            Record::ToolOutcome { .. } => {
                if pending_intent.as_deref() != entry.payload.intent_id.as_deref() {
                    return Err(JournalError::IntentMismatch);
                }
                pending_intent = None;
            }
            _ => {}
        }
        records.push(entry.payload.record);
    }
    let status = recovery::validate(&records).map_err(|_| JournalError::InvalidTransition)?;
    Ok(RecoveryReport {
        run_id,
        entries: entries.to_vec(),
        status,
        pending_intent_id: pending_intent,
    })
}

/// Reads, verifies checksums, checks sequence/run_id/intent consistency, and
/// validates transitions without modifying the journal or acquiring a writer lock.
pub fn recover_journal(path: &Path) -> Result<RecoveryReport, JournalError> {
    let mut raw = Vec::new();
    File::open(path)
        .map_err(|e| JournalError::Io(e.to_string()))?
        .read_to_end(&mut raw)
        .map_err(|e| JournalError::Io(e.to_string()))?;
    let mut offset = 0usize;
    let mut entries = Vec::new();
    while offset < raw.len() {
        if entries.len() >= MAX_FRAMES {
            return Err(JournalError::Corrupt("too many frames"));
        }
        let (entry, consumed) = decode_frame(&raw[offset..])?;
        entries.push(entry);
        offset += consumed;
    }
    validate_entries(&entries)
}

fn lock_path_for(journal_path: &Path) -> PathBuf {
    let mut os = journal_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        let dir = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(f) = File::open(dir) {
            let _ = f.sync_all();
        }
    }
}

/// Result of inspecting a journal's advisory `.lock` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockStatus {
    Unlocked,
    LockedByLiveProcess { pid: u32 },
    StaleOrUnreadable { pid: Option<u32> },
}

fn parse_lock_pid(raw: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(raw).ok()?.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pid = text.parse::<u32>().ok()?;
    if pid == 0 {
        None
    } else {
        Some(pid)
    }
}

#[cfg(target_os = "linux")]
fn is_pid_alive(pid: u32) -> bool {
    match fs::symlink_metadata(format!("/proc/{pid}")) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

#[cfg(not(target_os = "linux"))]
fn is_pid_alive(_pid: u32) -> bool {
    true
}

/// Inspects `<journal_path>.lock` without modifying it.
///
/// On Linux, a parsed non-zero PID is checked against `/proc/<pid>`. On
/// non-Linux platforms, any valid PID is treated conservatively as live so a
/// live writer's lock is never misclassified as stale.
pub fn inspect_lock(journal_path: &Path) -> Result<LockStatus, JournalError> {
    let lock_path = lock_path_for(journal_path);
    let file = match File::open(&lock_path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LockStatus::Unlocked),
        Err(e) => return Err(JournalError::Io(e.to_string())),
    };
    let mut raw = Vec::new();
    file.take(129)
        .read_to_end(&mut raw)
        .map_err(|e| JournalError::Io(e.to_string()))?;
    if raw.len() > 128 {
        return Ok(LockStatus::StaleOrUnreadable { pid: None });
    }
    match parse_lock_pid(&raw) {
        None => Ok(LockStatus::StaleOrUnreadable { pid: None }),
        Some(pid) if is_pid_alive(pid) => Ok(LockStatus::LockedByLiveProcess { pid }),
        Some(pid) => Ok(LockStatus::StaleOrUnreadable { pid: Some(pid) }),
    }
}

/// Opt-in recovery helper that removes `<journal_path>.lock` **only** when
/// [`inspect_lock`] classifies it as [`LockStatus::StaleOrUnreadable`].
///
/// Does not affect `JournalWriter::create` or `JournalWriter::open_existing`,
/// which remain strictly fail-closed whenever a lockfile exists.
pub fn break_stale_lock(journal_path: &Path) -> Result<(), JournalError> {
    match inspect_lock(journal_path)? {
        LockStatus::Unlocked => Ok(()),
        LockStatus::LockedByLiveProcess { .. } => Err(JournalError::Locked),
        LockStatus::StaleOrUnreadable { .. } => {
            let lock_path = lock_path_for(journal_path);
            match fs::remove_file(&lock_path) {
                Ok(()) => {
                    sync_parent_dir(journal_path);
                    Ok(())
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(JournalError::Io(e.to_string())),
            }
        }
    }
}

/// Single-writer fenced journal handle. Removes its `.lock` file on Drop.
pub struct JournalWriter {
    file: File,
    lock_path: PathBuf,
    run_id: String,
    next_seq: u64,
    write_failed: bool,
    records: Vec<Record>,
    status: Status,
    pending_intent: Option<String>,
}

impl JournalWriter {
    pub fn create(path: &Path, run_id: &str, max_steps: u32) -> Result<Self, JournalError> {
        if !valid_id(run_id) {
            return Err(JournalError::InvalidInput("invalid run_id"));
        }
        let lock_path = lock_path_for(path);
        let mut lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    JournalError::Locked
                } else {
                    JournalError::Io(e.to_string())
                }
            })?;
        let _ = writeln!(lock, "{}", std::process::id());
        let _ = lock.sync_all();
        drop(lock);

        let file_res = OpenOptions::new().write(true).create_new(true).open(path);
        let file = match file_res {
            Ok(f) => f,
            Err(e) => {
                let _ = fs::remove_file(&lock_path);
                return Err(JournalError::Io(e.to_string()));
            }
        };
        let mut writer = Self {
            file,
            lock_path,
            run_id: run_id.into(),
            write_failed: false,
            next_seq: 0,
            records: Vec::new(),
            status: Status::AwaitingDecision { next_step: 1 },
            pending_intent: None,
        };
        let started = JournalPayload {
            run_id: run_id.into(),
            record: Record::Started { max_steps },
            intent_id: None,
            tool: None,
            outcome_status: None,
        };
        writer.append_payload(started)?;
        sync_parent_dir(path);
        Ok(writer)
    }

    pub fn open_existing(path: &Path) -> Result<Self, JournalError> {
        let lock_path = lock_path_for(path);
        let mut lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    JournalError::Locked
                } else {
                    JournalError::Io(e.to_string())
                }
            })?;
        let _ = writeln!(lock, "{}", std::process::id());
        let _ = lock.sync_all();
        drop(lock);

        let report = match recover_journal(path) {
            Ok(r) => r,
            Err(e) => {
                let _ = fs::remove_file(&lock_path);
                return Err(e);
            }
        };
        let file = match OpenOptions::new().append(true).open(path) {
            Ok(f) => f,
            Err(e) => {
                let _ = fs::remove_file(&lock_path);
                return Err(JournalError::Io(e.to_string()));
            }
        };
        let records = report.entries.iter().map(|e| e.payload.record).collect();
        Ok(Self {
            file,
            lock_path,
            run_id: report.run_id,
            write_failed: false,
            next_seq: report.entries.len() as u64,
            records,
            status: report.status,
            pending_intent: report.pending_intent_id,
        })
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn pending_intent_id(&self) -> Option<&str> {
        self.pending_intent.as_deref()
    }

    pub fn append_payload(&mut self, payload: JournalPayload) -> Result<Status, JournalError> {
        if self.write_failed {
            return Err(JournalError::Io("reopen journal after failed append".into()));
        }
        if self.status == Status::Terminal {
            return Err(JournalError::AlreadyTerminal);
        }
        if payload.run_id != self.run_id {
            return Err(JournalError::InvalidInput("mismatched run_id"));
        }
        if self.records.len() >= MAX_FRAMES {
            return Err(JournalError::Corrupt("max frames reached"));
        }
        validate_payload(&payload)?;
        if let Record::ToolOutcome { .. } = payload.record {
            if self.pending_intent.as_deref() != payload.intent_id.as_deref() {
                return Err(JournalError::IntentMismatch);
            }
        }
        let mut candidate = self.records.clone();
        candidate.push(payload.record);
        let next_status =
            recovery::validate(&candidate).map_err(|_| JournalError::InvalidTransition)?;

        let frame = encode_frame(self.next_seq, &payload)?;
        // A failed write or sync can leave part or all of the frame on disk.
        self.write_failed = true;
        self.file
            .write_all(&frame)
            .map_err(|e| JournalError::Io(e.to_string()))?;
        self.file
            .flush()
            .map_err(|e| JournalError::Io(e.to_string()))?;
        self.file
            .sync_all()
            .map_err(|e| JournalError::Io(e.to_string()))?;

        match payload.record {
            Record::ToolIntent { .. } => self.pending_intent = payload.intent_id,
            Record::ToolOutcome { .. } => self.pending_intent = None,
            _ => {}
        }
        self.next_seq += 1;
        self.records.push(payload.record);
        self.status = next_status;
        self.write_failed = false;
        Ok(next_status)
    }

    /// Explicitly resolves an `IndeterminateTool` state as `UNKNOWN`.
    /// Never auto-retries or invokes any tool.
    pub fn reconcile_unknown(&mut self, step: u32, intent_id: &str) -> Result<Status, JournalError> {
        if self.status != (Status::IndeterminateTool { step }) {
            return Err(JournalError::InvalidTransition);
        }
        let payload = JournalPayload {
            run_id: self.run_id.clone(),
            record: Record::ToolOutcome { step },
            intent_id: Some(intent_id.into()),
            tool: None,
            outcome_status: Some(OutcomeStatus::Unknown),
        };
        self.append_payload(payload)
    }
}

impl Drop for JournalWriter {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

#[cfg(test)]
mod append_tests {
    use super::*;

    #[test]
    fn failed_write_requires_recovery_even_if_io_returns() {
        let path = std::env::temp_dir().join(format!("quanta-write-{}.aegj", std::process::id()));
        let mut writer = JournalWriter::create(&path, "run", 3).unwrap();
        let payload = || JournalPayload {
            run_id: "run".into(),
            record: Record::Continued { step: 1 },
            intent_id: None,
            tool: None,
            outcome_status: None,
        };
        let read_only = File::open(&path).unwrap();
        let writable = std::mem::replace(&mut writer.file, read_only);
        assert!(matches!(writer.append_payload(payload()), Err(JournalError::Io(_))));
        writer.file = writable;
        assert!(matches!(writer.append_payload(payload()), Err(JournalError::Io(_))));
        drop(writer);
        let mut recovered = JournalWriter::open_existing(&path).unwrap();
        assert_eq!(recovered.status(), Status::AwaitingDecision { next_step: 1 });
        recovered.append_payload(payload()).unwrap();
        drop(recovered);
        fs::remove_file(path).unwrap();
    }
}
