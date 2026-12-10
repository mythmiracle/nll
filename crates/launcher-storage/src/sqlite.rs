//! SQLite storage shared by the launcher and isolated test applications.
mod launcher;
use super::*;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

const BLOB_CODEC_RAW: i64 = 0;
const BLOB_CODEC_ZLIB: i64 = 1;
const MIN_COMPRESS_BYTES: usize = 256;

#[cfg(any(target_os = "android", target_os = "ios"))]
const SQLITE_TUNING_PRAGMAS: &str = "PRAGMA busy_timeout=5000; PRAGMA page_size=8192; PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-12000; PRAGMA mmap_size=33554432; PRAGMA wal_autocheckpoint=2000; PRAGMA journal_size_limit=33554432;";
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const SQLITE_TUNING_PRAGMAS: &str = "PRAGMA busy_timeout=5000; PRAGMA page_size=8192; PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-64000; PRAGMA mmap_size=268435456; PRAGMA wal_autocheckpoint=4000; PRAGMA journal_size_limit=67108864;";

fn encode_blob(raw: &[u8]) -> (Cow<'_, [u8]>, i64) {
    if raw.len() < MIN_COMPRESS_BYTES {
        return (Cow::Borrowed(raw), BLOB_CODEC_RAW);
    }
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::fast());
    if encoder.write_all(raw).is_ok()
        && let Ok(compressed) = encoder.finish()
        && compressed.len() + 16 < raw.len()
    {
        return (Cow::Owned(compressed), BLOB_CODEC_ZLIB);
    }
    (Cow::Borrowed(raw), BLOB_CODEC_RAW)
}

fn decode_blob(stored: &[u8], codec: i64, expected_len: usize) -> Result<Vec<u8>> {
    match codec {
        BLOB_CODEC_RAW => Ok(stored.to_vec()),
        BLOB_CODEC_ZLIB => {
            let mut decoder = ZlibDecoder::new(stored).take((expected_len as u64).saturating_add(1));
            let mut out = Vec::with_capacity(expected_len.min(MAX_CHUNK));
            decoder.read_to_end(&mut out).map_err(db_error)?;
            if out.len() != expected_len {
                return Err("Decompressed chunk length mismatch".into());
            }
            Ok(out)
        }
        _ => Err("Unsupported chunk blob codec".into()),
    }
}

fn has_column(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(db_error)?;
    let mut rows = stmt.query([]).map_err(db_error)?;
    while let Some(row) = rows.next().map_err(db_error)? {
        let name: String = row.get(1).map_err(db_error)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy)]
struct ChunkUtf8Summary {
    valid_internal: bool,
    only_cont: bool,
    lead_len: u8,
    lead: [u8; 3],
    trail_len: u8,
    trail: [u8; 3],
    middle_utf16: usize,
}

impl ChunkUtf8Summary {
    fn invalid() -> Self {
        Self {
            valid_internal: false,
            only_cont: false,
            lead_len: 0,
            lead: [0; 3],
            trail_len: 0,
            trail: [0; 3],
            middle_utf16: 0,
        }
    }

    fn analyze(data: &[u8]) -> Self {
        let mut lead_len = 0usize;
        while lead_len < data.len() && (data[lead_len] & 0xC0) == 0x80 {
            lead_len += 1;
            if lead_len > 3 {
                return Self::invalid();
            }
        }
        let mut lead = [0u8; 3];
        lead[..lead_len].copy_from_slice(&data[..lead_len]);
        if lead_len == data.len() {
            return Self {
                valid_internal: true,
                only_cont: true,
                lead_len: lead_len as u8,
                lead,
                trail_len: 0,
                trail: [0; 3],
                middle_utf16: 0,
            };
        }
        let rest = &data[lead_len..];
        match std::str::from_utf8(rest) {
            Ok(s) => Self {
                valid_internal: true,
                only_cont: false,
                lead_len: lead_len as u8,
                lead,
                trail_len: 0,
                trail: [0; 3],
                middle_utf16: utf16_len(s),
            },
            Err(e) => {
                if e.error_len().is_some() {
                    return Self::invalid();
                }
                let valid_up_to = e.valid_up_to();
                let tail = &rest[valid_up_to..];
                if tail.is_empty() || tail.len() > 3 {
                    return Self::invalid();
                }
                let mut trail = [0u8; 3];
                trail[..tail.len()].copy_from_slice(tail);
                let middle = std::str::from_utf8(&rest[..valid_up_to]).unwrap();
                Self {
                    valid_internal: true,
                    only_cont: false,
                    lead_len: lead_len as u8,
                    lead,
                    trail_len: tail.len() as u8,
                    trail,
                    middle_utf16: utf16_len(middle),
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct ChunkMeta {
    bytes: usize,
    utf8: ChunkUtf8Summary,
}

struct Utf8ChunkValidator {
    pending: [u8; 4],
    pending_len: usize,
    utf16_units: usize,
}

impl Utf8ChunkValidator {
    fn new() -> Self {
        Self {
            pending: [0; 4],
            pending_len: 0,
            utf16_units: 0,
        }
    }

    fn push(&mut self, summary: &ChunkUtf8Summary) -> Result<()> {
        if !summary.valid_internal {
            return Err("Invalid utf-8 sequence in stored chunk".into());
        }
        let lead_len = summary.lead_len as usize;
        if lead_len > 0 {
            if self.pending_len == 0 || self.pending_len + lead_len > 4 {
                return Err("Invalid utf-8 continuation across chunk boundary".into());
            }
            self.pending[self.pending_len..self.pending_len + lead_len]
                .copy_from_slice(&summary.lead[..lead_len]);
            self.pending_len += lead_len;
        }
        if summary.only_cont {
            return Ok(());
        }
        if self.pending_len > 0 {
            let boundary = std::str::from_utf8(&self.pending[..self.pending_len]).map_err(db_error)?;
            self.utf16_units += utf16_len(boundary);
            self.pending_len = 0;
        }
        self.utf16_units += summary.middle_utf16;
        let trail_len = summary.trail_len as usize;
        if trail_len > 0 {
            self.pending[..trail_len].copy_from_slice(&summary.trail[..trail_len]);
            self.pending_len = trail_len;
        }
        Ok(())
    }

    fn finish(self, expected_chars: usize) -> Result<()> {
        if self.pending_len > 0 {
            let boundary = std::str::from_utf8(&self.pending[..self.pending_len]).map_err(db_error)?;
            let total = self.utf16_units + utf16_len(boundary);
            if total != expected_chars {
                return Err("Value character length mismatch".into());
            }
        } else if self.utf16_units != expected_chars {
            return Err("Value character length mismatch".into());
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Session {
    request: SaveRequest,
    missing: HashMap<String, usize>,
    data: HashMap<String, (Arc<[u8]>, ChunkMeta)>,
    started: Instant,
}
struct Inner {
    connection: Connection,
    sessions: HashMap<String, Session>,
    checked: HashMap<String, ChunkMeta>,
}
pub struct Store {
    inner: Arc<Mutex<Inner>>,
}

fn commit_at(connection: &Connection, id: &str) -> Result<Option<Commit>> {
    let mut statement = connection
        .prepare_cached("SELECT metadata FROM prototype_commits WHERE id=?1")
        .map_err(db_error)?;
    let text: Option<String> = statement
        .query_row([id], |r| r.get(0))
        .optional()
        .map_err(db_error)?;
    text.map(|v| serde_json::from_str(&v).map_err(db_error))
        .transpose()
}
fn head_at(connection: &Connection, mode: &str, key: &str) -> Result<Option<Commit>> {
    let head_key = format!("{mode}_{}", hash(key.as_bytes()));
    let mut statement = connection
        .prepare_cached("SELECT c.metadata FROM prototype_heads h JOIN prototype_commits c ON c.id=h.id WHERE h.key=?1")
        .map_err(db_error)?;
    let text: Option<String> = statement
        .query_row([head_key], |r| r.get(0))
        .optional()
        .map_err(db_error)?;
    text.map(|v| serde_json::from_str(&v).map_err(db_error))
        .transpose()
}
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl Store {
    pub async fn open(path: &Path) -> Result<Self> {
        let path = path.to_owned();
        let inner = tokio::task::spawn_blocking(move || -> Result<Inner> {
            std::fs::create_dir_all(&path).map_err(db_error)?;
            let connection = Connection::open(path.join("storage.sqlite")).map_err(db_error)?;
            connection
                .execute_batch(&format!(
                    "{SQLITE_TUNING_PRAGMAS}
                CREATE TABLE IF NOT EXISTS chunk_blobs(hash TEXT PRIMARY KEY,data BLOB NOT NULL,created_at INTEGER NOT NULL,codec INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE IF NOT EXISTS chunk_values(root TEXT PRIMARY KEY,manifest TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS prototype_commits(id TEXT PRIMARY KEY,metadata TEXT NOT NULL,created_at INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS prototype_heads(key TEXT PRIMARY KEY,id TEXT NOT NULL);"
                ))
                .map_err(db_error)?;
            if !has_column(&connection, "chunk_blobs", "codec")? {
                connection
                    .execute_batch("ALTER TABLE chunk_blobs ADD COLUMN codec INTEGER NOT NULL DEFAULT 0;")
                    .map_err(db_error)?;
            }
            let journal: String = connection.query_row("PRAGMA journal_mode", [], |r| r.get(0)).map_err(db_error)?;
            let synchronous: i64 = connection.query_row("PRAGMA synchronous", [], |r| r.get(0)).map_err(db_error)?;
            if journal != "wal" || synchronous != 1 { return Err("SQLite WAL/NORMAL was not applied".into()); }
            Ok(Inner { connection, sessions: HashMap::new(), checked: HashMap::new() })
        }).await.map_err(db_error)??;
        Ok(Self {
            inner: Arc::new(Mutex::new(inner)),
        })
    }

    // SQLite work runs outside Tauri's event loop and Tokio's async worker pool.
    // One connection and writer mutex retain ordering across commands.
    async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Inner) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = inner.lock().map_err(db_error)?;
            operation(&mut guard)
        })
        .await
        .map_err(db_error)?
    }
    pub async fn head(&self, mode: &str, key: &str) -> Result<Option<Commit>> {
        let (mode, key) = (mode.to_owned(), key.to_owned());
        self.run(move |i| head_at(&i.connection, &mode, &key)).await
    }
    pub async fn prepare(&self, request: SaveRequest) -> Result<Prepared> {
        self.run(move |i| i.prepare(request)).await
    }
    pub async fn upload(&self, id: &str, bytes: &[u8]) -> Result<usize> {
        if bytes.len() < 4 || bytes.len() > MAX_BATCH {
            return Err("Invalid batch size".into());
        }
        let (id, bytes) = (id.to_owned(), bytes.to_vec());
        self.run(move |i| i.upload(&id, &bytes)).await
    }
    pub async fn commit(&self, id: &str, fail: bool) -> Result<CommitResult> {
        let id = id.to_owned();
        self.run(move |i| i.commit(&id, fail)).await
    }
    pub async fn abort(&self, id: &str) {
        let id = id.to_owned();
        let _ = self
            .run(move |i| {
                i.sessions.remove(&id);
                Ok(())
            })
            .await;
    }
    pub async fn read(&self, mode: &str, key: &str) -> Result<(Commit, Vec<u8>)> {
        let (mode, key) = (mode.to_owned(), key.to_owned());
        self.run(move |i| i.read(&mode, &key)).await
    }
    pub async fn save_whole(
        &self,
        request: SaveRequest,
        bytes: Vec<u8>,
        fail: bool,
    ) -> Result<CommitResult> {
        self.run(move |i| {
            if request.mode != "whole" || bytes.len() != request.manifest.bytes {
                return Err("Invalid whole-value request".into());
            }
            validate_text(&bytes, &request.manifest)?;
            let empty = bytes.is_empty()
                && request.manifest.inline.as_deref() == Some("")
                && request.manifest.chunks.is_empty();
            if !empty
                && (request.manifest.chunks.len() != 1
                    || hash(&bytes) != request.manifest.chunks[0].hash)
            {
                return Err("Whole-value SHA-256 mismatch".into());
            }
            let prepared = i.prepare(request.clone())?;
            if !prepared.already_committed && !prepared.missing.is_empty() {
                let meta = ChunkMeta {
                    bytes: bytes.len(),
                    utf8: ChunkUtf8Summary::analyze(&bytes),
                };
                i.sessions
                    .get_mut(&request.id)
                    .ok_or("Upload not found")?
                    .data
                    .insert(request.manifest.chunks[0].hash.clone(), (bytes.into(), meta));
            }
            i.commit(&request.id, fail)
        })
        .await
    }
}

impl Inner {
    fn prepare(&mut self, request: SaveRequest) -> Result<Prepared> {
        request.validate()?;
        self.sessions
            .retain(|_, s| s.started.elapsed() < SESSION_LIFETIME);
        if let Some(commit) = commit_at(&self.connection, &request.id)? {
            if commit.request != request {
                return Err("Commit id reused for different data".into());
            }
            return Ok(Prepared {
                missing: vec![],
                already_committed: true,
            });
        }
        if let Some(session) = self.sessions.get(&request.id) {
            if session.request != request {
                return Err("Upload id reused for different data".into());
            }
            return Ok(Prepared {
                missing: session
                    .missing
                    .keys()
                    .filter(|h| !session.data.contains_key(*h))
                    .cloned()
                    .collect(),
                already_committed: false,
            });
        }
        if self.sessions.len() >= 2 {
            return Err("Too many pending uploads".into());
        }
        let head = head_at(&self.connection, &request.mode, &request.key)?;
        if head.as_ref().map(|c| c.request.id.as_str()).unwrap_or("") != request.base_id
            || head
                .as_ref()
                .is_some_and(|c| request.revision <= c.request.revision)
        {
            return Err("Save conflict: stale base or revision".into());
        }
        let mut missing: HashMap<String, usize> = HashMap::new();
        let mut statement = self
            .connection
            .prepare_cached("SELECT 1 FROM chunk_blobs WHERE hash=?1")
            .map_err(db_error)?;
        for part in &request.manifest.chunks {
            if let Some(&prev_bytes) = missing.get(&part.hash) {
                if prev_bytes != part.bytes {
                    return Err("Conflicting chunk length".into());
                }
                continue;
            }
            if self
                .checked
                .get(&part.hash)
                .is_some_and(|m| m.bytes == part.bytes)
            {
                continue;
            }
            if statement
                .query_row([&part.hash], |_| Ok(()))
                .optional()
                .map_err(db_error)?
                .is_none()
            {
                missing.insert(part.hash.clone(), part.bytes);
            }
        }
        let missing_keys: Vec<String> = missing.keys().cloned().collect();
        self.sessions.insert(
            request.id.clone(),
            Session {
                request,
                missing,
                data: HashMap::new(),
                started: Instant::now(),
            },
        );
        Ok(Prepared {
            missing: missing_keys,
            already_committed: false,
        })
    }

    fn upload(&mut self, id: &str, bytes: &[u8]) -> Result<usize> {
        let count = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        if count == 0 || count > 128 {
            return Err("Invalid batch count".into());
        }
        let mut offset = 4;
        let mut parts = Vec::new();
        for _ in 0..count {
            if bytes.len() - offset < 36 {
                return Err("Truncated batch header".into());
            }
            let digest = hex::encode(&bytes[offset..offset + 32]);
            let size =
                u32::from_le_bytes(bytes[offset + 32..offset + 36].try_into().unwrap()) as usize;
            offset += 36;
            if size == 0 || size > MAX_CHUNK || size > bytes.len() - offset {
                return Err("Invalid batch chunk size".into());
            }
            let data = &bytes[offset..offset + size];
            offset += size;
            if hash(data) != digest {
                return Err("Chunk SHA-256 mismatch".into());
            }
            let meta = ChunkMeta {
                bytes: data.len(),
                utf8: ChunkUtf8Summary::analyze(data),
            };
            parts.push((digest, (Arc::<[u8]>::from(data), meta)));
        }
        if offset != bytes.len() {
            return Err("Trailing batch bytes".into());
        }
        let session = self.sessions.get_mut(id).ok_or("Upload not found")?;
        if session.started.elapsed() >= SESSION_LIFETIME {
            return Err("Upload expired".into());
        }
        for (digest, (data, _)) in &parts {
            if session.missing.get(digest).copied() != Some(data.len()) {
                return Err("Unexpected chunk".into());
            }
        }
        session.data.extend(parts);
        Ok(bytes.len())
    }

    fn commit(&mut self, id: &str, fail: bool) -> Result<CommitResult> {
        let started = Instant::now();
        if let Some(commit) = commit_at(&self.connection, id)? {
            return Ok(CommitResult {
                commit,
                uploaded_bytes: 0,
                new_chunks: 0,
                verify_ms: 0.0,
                write_ms: 0.0,
                commit_ms: 0.0,
                total_ms: started.elapsed().as_secs_f64() * 1000.0,
            });
        }
        let session = self.sessions.get(id).cloned().ok_or("Upload not found")?;
        if session.started.elapsed() >= SESSION_LIFETIME {
            return Err("Upload expired".into());
        }
        if session
            .missing
            .keys()
            .any(|h| !session.data.contains_key(h))
        {
            return Err("Upload is incomplete".into());
        }
        let request = &session.request;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let head = head_at(&tx, &request.mode, &request.key)?;
        if head.as_ref().map(|c| c.request.id.as_str()).unwrap_or("") != request.base_id {
            return Err("Save conflict: stale base".into());
        }
        let step = Instant::now();
        {
            let mut statement = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO chunk_blobs(hash,data,created_at,codec) VALUES(?1,?2,?3,?4)",
                )
                .map_err(db_error)?;
            for (digest, (data, _)) in &session.data {
                let (stored, codec) = encode_blob(data.as_ref());
                statement
                    .execute(params![digest, stored.as_ref(), now_ms(), codec])
                    .map_err(db_error)?;
            }
        }
        let mut write_ms = step.elapsed().as_secs_f64() * 1000.0;
        let step = Instant::now();
        let mut checked: HashMap<String, ChunkMeta> = HashMap::new();
        // Match the existing C# path: validate the complete UTF-8 character
        // length before acknowledging a new snapshot, including split codepoints.
        let check_text = request.manifest.inline.is_none() && request.manifest.encoding == "utf8";
        let mut validator = check_text.then(Utf8ChunkValidator::new);
        {
            let mut statement = tx
                .prepare_cached("SELECT data,codec FROM chunk_blobs WHERE hash=?1")
                .map_err(db_error)?;
            for part in &request.manifest.chunks {
                if let Some(meta) = self
                    .checked
                    .get(&part.hash)
                    .or_else(|| checked.get(&part.hash))
                {
                    if meta.bytes != part.bytes {
                        return Err("Cached chunk length mismatch".into());
                    }
                    if let Some(v) = validator.as_mut() {
                        v.push(&meta.utf8)?;
                    }
                    continue;
                }
                if let Some((_, meta)) = session.data.get(&part.hash) {
                    if meta.bytes != part.bytes {
                        return Err("Uploaded chunk length mismatch".into());
                    }
                    if let Some(v) = validator.as_mut() {
                        v.push(&meta.utf8)?;
                    }
                    checked.insert(part.hash.clone(), *meta);
                    continue;
                }
                let (stored, codec): (Vec<u8>, i64) = statement
                    .query_row([&part.hash], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(db_error)?;
                let data = decode_blob(&stored, codec, part.bytes)?;
                if data.len() != part.bytes || hash(&data) != part.hash {
                    return Err("Stored chunk SHA-256 mismatch".into());
                }
                let meta = ChunkMeta {
                    bytes: part.bytes,
                    utf8: ChunkUtf8Summary::analyze(&data),
                };
                if let Some(v) = validator.as_mut() {
                    v.push(&meta.utf8)?;
                }
                checked.insert(part.hash.clone(), meta);
            }
        }
        if let Some(v) = validator {
            v.finish(request.manifest.chars)?;
        }
        let verify_ms = step.elapsed().as_secs_f64() * 1000.0;
        let step = Instant::now();
        let commit = Commit {
            request: request.clone(),
            verified: true,
        };
        let metadata = serde_json::to_string(&commit).map_err(db_error)?;
        let manifest_json = serde_json::to_string(&request.manifest).map_err(db_error)?;
        tx.prepare_cached("INSERT OR IGNORE INTO chunk_values(root,manifest) VALUES(?1,?2)")
            .map_err(db_error)?
            .execute(params![request.manifest.root, manifest_json])
            .map_err(db_error)?;
        tx.prepare_cached("INSERT INTO prototype_commits(id,metadata,created_at) VALUES(?1,?2,?3)")
            .map_err(db_error)?
            .execute(params![request.id, metadata, now_ms()])
            .map_err(db_error)?;
        tx.prepare_cached("INSERT INTO prototype_heads(key,id) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET id=excluded.id")
            .map_err(db_error)?
            .execute(params![request.head_key(), request.id])
            .map_err(db_error)?;
        let stored_meta: Option<String> = tx
            .prepare_cached("SELECT c.metadata FROM prototype_heads h JOIN prototype_commits c ON c.id=h.id WHERE h.key=?1")
            .map_err(db_error)?
            .query_row([request.head_key()], |r| r.get(0))
            .optional()
            .map_err(db_error)?;
        if stored_meta.as_deref() != Some(metadata.as_str()) {
            return Err("Snapshot readback mismatch".into());
        }
        write_ms += step.elapsed().as_secs_f64() * 1000.0;
        // Dropping the live transaction on error rolls back the newly written head too.
        if fail {
            return Err("Injected failure after head write".into());
        }
        let step = Instant::now();
        tx.commit().map_err(db_error)?;
        let commit_ms = step.elapsed().as_secs_f64() * 1000.0;
        self.checked.extend(checked);
        self.sessions.remove(id);
        Ok(CommitResult {
            commit,
            uploaded_bytes: session.data.values().map(|(v, _)| v.len()).sum(),
            new_chunks: session.data.len(),
            verify_ms,
            write_ms,
            commit_ms,
            total_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn read(&mut self, mode: &str, key: &str) -> Result<(Commit, Vec<u8>)> {
        let commit = head_at(&self.connection, mode, key)?.ok_or("Save not found")?;
        let manifest = &commit.request.manifest;
        manifest.validate(mode)?;
        let mut bytes = Vec::with_capacity(manifest.bytes);
        if let Some(text) = &manifest.inline {
            bytes.extend_from_slice(text.as_bytes());
            validate_text(&bytes, manifest)?;
        } else {
            let mut validator = (manifest.encoding == "utf8").then(Utf8ChunkValidator::new);
            let mut statement = self
                .connection
                .prepare_cached("SELECT data,codec FROM chunk_blobs WHERE hash=?1")
                .map_err(db_error)?;
            for part in &manifest.chunks {
                let (stored, codec): (Vec<u8>, i64) = statement
                    .query_row([&part.hash], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(db_error)?;
                let data = decode_blob(&stored, codec, part.bytes)?;
                if data.len() != part.bytes || hash(&data) != part.hash {
                    return Err("Stored chunk SHA-256 mismatch".into());
                }
                let meta = match self.checked.get(&part.hash) {
                    Some(&cached) if cached.bytes == data.len() => cached,
                    _ => {
                        let meta = ChunkMeta {
                            bytes: data.len(),
                            utf8: ChunkUtf8Summary::analyze(&data),
                        };
                        self.checked.insert(part.hash.clone(), meta);
                        meta
                    }
                };
                if let Some(v) = validator.as_mut() {
                    v.push(&meta.utf8)?;
                }
                bytes.extend_from_slice(&data);
            }
            if let Some(v) = validator {
                if bytes.len() != manifest.bytes {
                    return Err("Value byte length mismatch".into());
                }
                v.finish(manifest.chars)?;
            } else {
                validate_text(&bytes, manifest)?;
            }
        }
        Ok((commit, bytes))
    }
}
