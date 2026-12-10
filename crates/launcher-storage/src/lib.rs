//! Shared storage engine for the Tauri launcher and verification tools.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(not(feature = "sqlite-backend"))]
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};
#[cfg(not(feature = "sqlite-backend"))]
use surrealdb::Surreal;
#[cfg(not(feature = "sqlite-backend"))]
use surrealdb::engine::any::{Any, connect};
#[cfg(not(feature = "sqlite-backend"))]
use surrealdb::types::{Bytes, RecordId, SurrealValue};
#[cfg(not(feature = "sqlite-backend"))]
use tokio::sync::Mutex;

#[cfg(feature = "sqlite-backend")]
mod sqlite;
#[cfg(feature = "sqlite-backend")]
pub use sqlite::Store;

pub fn engine_name() -> String {
    #[cfg(feature = "sqlite-backend")]
    {
        format!("rusqlite 0.40.2 / SQLite {}", rusqlite::version())
    }
    #[cfg(not(feature = "sqlite-backend"))]
    {
        "SurrealDB 3.3.4 / SurrealKV".into()
    }
}
pub const DATABASE_DIRECTORY: &str = if cfg!(feature = "sqlite-backend") {
    "rust-sqlite"
} else {
    "surreal"
};
pub const DURABILITY: &str = if cfg!(feature = "sqlite-backend") {
    "SQLite WAL/NORMAL"
} else {
    "SurrealKV sync=every"
};

pub type Result<T> = std::result::Result<T, String>;
pub const MAX_VALUE: usize = 64 * 1024 * 1024;
pub const MAX_BATCH: usize = 4 * 1024 * 1024;
pub const MAX_CHUNK: usize = 512 * 1024;
const SESSION_LIFETIME: Duration = Duration::from_secs(120);

pub fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn db_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(not(feature = "sqlite-backend"), derive(SurrealValue))]
pub struct Chunk {
    pub hash: String,
    pub bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(not(feature = "sqlite-backend"), derive(SurrealValue))]
pub struct Manifest {
    pub encoding: String,
    pub chars: usize,
    pub bytes: usize,
    pub chunks: Vec<Chunk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline: Option<String>,
    pub root: String,
}

impl Manifest {
    pub fn canonical(&self) -> String {
        let mut text = format!("22\n{}\n{}\n{}\n", self.encoding, self.chars, self.bytes);
        for part in &self.chunks {
            text.push_str(&format!("{}:{}\n", part.hash, part.bytes));
        }
        text
    }
    pub fn expected_root(&self) -> String {
        match &self.inline {
            Some(text) => hash(format!("22\ninline\n{text}").as_bytes()),
            None => hash(self.canonical().as_bytes()),
        }
    }
    pub fn validate(&self, mode: &str) -> Result<()> {
        if !matches!(mode, "chunks" | "whole")
            || !matches!(self.encoding.as_str(), "utf8" | "utf16le")
        {
            return Err("Unsupported storage mode or encoding".into());
        }
        if self.bytes > MAX_VALUE
            || self.chars > MAX_VALUE
            || self.chunks.len() > 4096
            || !valid_hash(&self.root)
            || self.expected_root() != self.root
        {
            return Err("Invalid value manifest".into());
        }
        if let Some(text) = &self.inline {
            if self.encoding != "utf8"
                || text.len() > 65536
                || text.len() != self.bytes
                || utf16_len(text) != self.chars
                || !self.chunks.is_empty()
            {
                return Err("Invalid inline manifest".into());
            }
        } else {
            let maximum = if mode == "whole" {
                MAX_VALUE
            } else {
                MAX_CHUNK
            };
            if self
                .chunks
                .iter()
                .any(|c| c.bytes == 0 || c.bytes > maximum || !valid_hash(&c.hash))
                || self.chunks.iter().map(|c| c.bytes).sum::<usize>() != self.bytes
            {
                return Err("Invalid chunk references".into());
            }
            if self.bytes > 0 && self.chunks.is_empty() {
                return Err("Missing chunk references".into());
            }
            if mode == "whole" && self.chunks.len() > 1 {
                return Err("Whole mode takes one blob".into());
            }
            if self.encoding == "utf16le" && (self.bytes % 2 != 0 || self.chars != self.bytes / 2) {
                return Err("Invalid UTF-16 length".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(not(feature = "sqlite-backend"), derive(SurrealValue))]
pub struct SaveRequest {
    pub id: String,
    pub base_id: String,
    pub key: String,
    pub mode: String,
    pub revision: u64,
    pub manifest: Manifest,
}
impl SaveRequest {
    fn validate(&self) -> Result<()> {
        if uuid::Uuid::parse_str(&self.id).is_err()
            || (!self.base_id.is_empty() && uuid::Uuid::parse_str(&self.base_id).is_err())
            || self.key.is_empty()
            || self.key.len() > 256
            || self.revision > i64::MAX as u64
        {
            return Err("Invalid save identity".into());
        }
        self.manifest.validate(&self.mode)
    }
    fn head_key(&self) -> String {
        format!("{}_{}", self.mode, hash(self.key.as_bytes()))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(not(feature = "sqlite-backend"), derive(SurrealValue))]
pub struct Commit {
    pub request: SaveRequest,
    pub verified: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct Prepared {
    pub missing: Vec<String>,
    pub already_committed: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct CommitResult {
    pub commit: Commit,
    pub uploaded_bytes: usize,
    pub new_chunks: usize,
    pub verify_ms: f64,
    pub write_ms: f64,
    pub commit_ms: f64,
    pub total_ms: f64,
}
#[cfg(not(feature = "sqlite-backend"))]
#[derive(Clone, Debug, SurrealValue)]
struct Blob {
    hash: String,
    data: Bytes,
}
#[cfg(not(feature = "sqlite-backend"))]
#[derive(Clone)]
struct Session {
    request: SaveRequest,
    missing: HashSet<String>,
    data: HashMap<String, Bytes>,
    started: Instant,
}
#[cfg(not(feature = "sqlite-backend"))]
struct Inner {
    db: Surreal<Any>,
    sessions: HashMap<String, Session>,
    checked: HashMap<String, usize>,
}
#[cfg(not(feature = "sqlite-backend"))]
pub struct Store {
    inner: Mutex<Inner>,
}

#[cfg(not(feature = "sqlite-backend"))]
impl Store {
    pub async fn open(path: &Path) -> Result<Self> {
        std::fs::create_dir_all(path).map_err(db_error)?;
        // Explicit sync=every; cache/memtable bounds avoid machine-RAM-dependent defaults.
        let path_text = path.to_string_lossy();
        let path_text = path_text
            .strip_prefix(r"\\?\")
            .unwrap_or(&path_text)
            .replace('\\', "/");
        let url = format!(
            "surrealkv://{path_text}?sync=every&surrealkv_block_cache_capacity=67108864&surrealkv_max_memtable_size=134217728"
        );
        let db = connect(url).await.map_err(db_error)?;
        db.query("DEFINE NAMESPACE IF NOT EXISTS launcher_prototype;")
            .await
            .map_err(db_error)?
            .check()
            .map_err(db_error)?;
        db.use_ns("launcher_prototype").await.map_err(db_error)?;
        db.query("DEFINE DATABASE IF NOT EXISTS storage_v1;")
            .await
            .map_err(db_error)?
            .check()
            .map_err(db_error)?;
        db.use_db("storage_v1").await.map_err(db_error)?;
        db.query("DEFINE TABLE IF NOT EXISTS proto_blob SCHEMALESS; DEFINE TABLE IF NOT EXISTS proto_commit SCHEMALESS; DEFINE TABLE IF NOT EXISTS proto_head SCHEMALESS;").await.map_err(db_error)?.check().map_err(db_error)?;
        Ok(Self {
            inner: Mutex::new(Inner {
                db,
                sessions: HashMap::new(),
                checked: HashMap::new(),
            }),
        })
    }

    pub async fn head(&self, mode: &str, key: &str) -> Result<Option<Commit>> {
        let inner = self.inner.lock().await;
        let id = format!("{mode}_{}", hash(key.as_bytes()));
        inner.db.select(("proto_head", id)).await.map_err(db_error)
    }

    pub async fn prepare(&self, request: SaveRequest) -> Result<Prepared> {
        request.validate()?;
        let mut inner = self.inner.lock().await;
        inner
            .sessions
            .retain(|_, session| session.started.elapsed() < SESSION_LIFETIME);
        let committed: Option<Commit> = inner
            .db
            .select(("proto_commit", request.id.clone()))
            .await
            .map_err(db_error)?;
        if let Some(commit) = committed {
            if commit.request != request {
                return Err("Commit id reused for different data".into());
            }
            return Ok(Prepared {
                missing: vec![],
                already_committed: true,
            });
        }
        if let Some(session) = inner.sessions.get(&request.id) {
            if session.request != request {
                return Err("Upload id reused for different data".into());
            }
            return Ok(Prepared {
                missing: session
                    .missing
                    .iter()
                    .filter(|h| !session.data.contains_key(*h))
                    .cloned()
                    .collect(),
                already_committed: false,
            });
        }
        if inner.sessions.len() >= 2 {
            return Err("Too many pending uploads".into());
        }
        let head: Option<Commit> = inner
            .db
            .select(("proto_head", request.head_key()))
            .await
            .map_err(db_error)?;
        if head.as_ref().map(|c| c.request.id.as_str()).unwrap_or("") != request.base_id
            || head
                .as_ref()
                .is_some_and(|c| request.revision <= c.request.revision)
        {
            return Err("Save conflict: stale base or revision".into());
        }
        let ids: Vec<RecordId> = request
            .manifest
            .chunks
            .iter()
            .map(|c| RecordId::new("proto_blob", c.hash.as_str()))
            .collect();
        let existing: Vec<String> = if ids.is_empty() {
            vec![]
        } else {
            inner
                .db
                .query("SELECT VALUE hash FROM proto_blob WHERE id IN $ids")
                .bind(("ids", ids))
                .await
                .map_err(db_error)?
                .take(0)
                .map_err(db_error)?
        };
        let existing: HashSet<String> = existing.into_iter().collect();
        let missing: HashSet<String> = request
            .manifest
            .chunks
            .iter()
            .filter(|c| !existing.contains(&c.hash))
            .map(|c| c.hash.clone())
            .collect();
        inner.sessions.insert(
            request.id.clone(),
            Session {
                request,
                missing: missing.clone(),
                data: HashMap::new(),
                started: Instant::now(),
            },
        );
        Ok(Prepared {
            missing: missing.into_iter().collect(),
            already_committed: false,
        })
    }

    pub async fn upload(&self, id: &str, bytes: &[u8]) -> Result<usize> {
        if bytes.len() < 4 || bytes.len() > MAX_BATCH {
            return Err("Invalid batch size".into());
        }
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
            parts.push((digest, Bytes::from(data.to_vec())));
        }
        if offset != bytes.len() {
            return Err("Trailing batch bytes".into());
        }
        let mut inner = self.inner.lock().await;
        let session = inner.sessions.get_mut(id).ok_or("Upload not found")?;
        if session.started.elapsed() >= SESSION_LIFETIME {
            return Err("Upload expired".into());
        }
        for (digest, data) in &parts {
            if !session.missing.contains(digest)
                || !session
                    .request
                    .manifest
                    .chunks
                    .iter()
                    .any(|c| c.hash == *digest && c.bytes == data.len())
            {
                return Err("Unexpected chunk".into());
            }
        }
        for (digest, data) in parts {
            session.data.insert(digest, data);
        }
        Ok(bytes.len())
    }

    pub async fn save_whole(
        &self,
        request: SaveRequest,
        bytes: Vec<u8>,
        fail: bool,
    ) -> Result<CommitResult> {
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
        let prepared = self.prepare(request.clone()).await?;
        if !prepared.already_committed {
            let mut inner = self.inner.lock().await;
            let session = inner
                .sessions
                .get_mut(&request.id)
                .ok_or("Upload not found")?;
            if !prepared.missing.is_empty() {
                session
                    .data
                    .insert(request.manifest.chunks[0].hash.clone(), Bytes::from(bytes));
            }
        }
        self.commit(&request.id, fail).await
    }

    pub async fn abort(&self, id: &str) {
        self.inner.lock().await.sessions.remove(id);
    }

    pub async fn commit(&self, id: &str, fail_before_commit: bool) -> Result<CommitResult> {
        let started = Instant::now();
        let mut inner = self.inner.lock().await;
        let previous: Option<Commit> = inner
            .db
            .select(("proto_commit", id.to_owned()))
            .await
            .map_err(db_error)?;
        if let Some(commit) = previous {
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
        let session = inner.sessions.get(id).cloned().ok_or("Upload not found")?;
        if session.started.elapsed() >= SESSION_LIFETIME {
            return Err("Upload expired".into());
        }
        if session
            .missing
            .iter()
            .any(|h| !session.data.contains_key(h))
        {
            return Err("Upload is incomplete".into());
        }
        let request = &session.request;
        let tx = inner.db.clone().begin().await.map_err(db_error)?;
        let commit = Commit {
            request: request.clone(),
            verified: true,
        };
        let mut verify_ms = 0.0;
        let mut write_ms = 0.0;
        let mut checked = Vec::new();
        let write_result: Result<()> = async {
            let head: Option<Commit> = tx
                .select(("proto_head", request.head_key()))
                .await
                .map_err(db_error)?;
            if head.as_ref().map(|c| c.request.id.as_str()).unwrap_or("") != request.base_id {
                return Err("Save conflict: stale base".into());
            }
            for (digest, data) in &session.data {
                let step = Instant::now();
                tx.query("UPSERT $id CONTENT $content RETURN NONE")
                    .bind(("id", RecordId::new("proto_blob", digest.as_str())))
                    .bind((
                        "content",
                        Blob {
                            hash: digest.clone(),
                            data: data.clone(),
                        },
                    ))
                    .await
                    .map_err(db_error)?
                    .check()
                    .map_err(db_error)?;
                write_ms += step.elapsed().as_secs_f64() * 1000.0;
            }
            let step = Instant::now();
            for part in &request.manifest.chunks {
                if let Some(length) = inner.checked.get(&part.hash) {
                    if *length != part.bytes {
                        return Err("Cached chunk length mismatch".into());
                    }
                    continue;
                }
                let blob: Option<Blob> = tx
                    .select(("proto_blob", part.hash.clone()))
                    .await
                    .map_err(db_error)?;
                let blob = blob.ok_or("Stored chunk missing")?;
                if blob.data.len() != part.bytes || hash(&blob.data) != part.hash {
                    return Err("Stored chunk SHA-256 mismatch".into());
                }
                checked.push((part.hash.clone(), part.bytes));
            }
            verify_ms += step.elapsed().as_secs_f64() * 1000.0;
            let step = Instant::now();
            let _: Option<Commit> = tx
                .create(("proto_commit", request.id.clone()))
                .content(commit.clone())
                .await
                .map_err(db_error)?;
            let _: Option<Commit> = tx
                .upsert(("proto_head", request.head_key()))
                .content(commit.clone())
                .await
                .map_err(db_error)?;
            let read_back: Option<Commit> = tx
                .select(("proto_head", request.head_key()))
                .await
                .map_err(db_error)?;
            if read_back.as_ref().map(|c| &c.request) != Some(request) {
                return Err("Snapshot readback mismatch".into());
            }
            write_ms += step.elapsed().as_secs_f64() * 1000.0;
            if fail_before_commit {
                return Err("Injected failure after head write".into());
            }
            Ok(())
        }
        .await;
        if let Err(error) = write_result {
            tx.cancel().await.map_err(db_error)?;
            return Err(error);
        }
        let commit_started = Instant::now();
        tx.commit().await.map_err(db_error)?;
        let commit_ms = commit_started.elapsed().as_secs_f64() * 1000.0;
        inner.checked.extend(checked);
        inner.sessions.remove(id);
        Ok(CommitResult {
            commit,
            uploaded_bytes: session.data.values().map(|v| v.len()).sum(),
            new_chunks: session.data.len(),
            verify_ms,
            write_ms,
            commit_ms,
            total_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    pub async fn read(&self, mode: &str, key: &str) -> Result<(Commit, Vec<u8>)> {
        let mut inner = self.inner.lock().await;
        let id = format!("{mode}_{}", hash(key.as_bytes()));
        let commit: Option<Commit> = inner
            .db
            .select(("proto_head", id))
            .await
            .map_err(db_error)?;
        let commit = commit.ok_or("Save not found")?;
        let manifest = &commit.request.manifest;
        manifest.validate(mode)?;
        let mut bytes = Vec::with_capacity(manifest.bytes);
        if let Some(text) = &manifest.inline {
            bytes.extend_from_slice(text.as_bytes());
        } else {
            for part in &manifest.chunks {
                let blob: Option<Blob> = inner
                    .db
                    .select(("proto_blob", part.hash.clone()))
                    .await
                    .map_err(db_error)?;
                let blob = blob.ok_or("Stored chunk missing")?;
                if blob.data.len() != part.bytes || hash(&blob.data) != part.hash {
                    return Err("Stored chunk SHA-256 mismatch".into());
                }
                inner.checked.insert(part.hash.clone(), part.bytes);
                bytes.extend_from_slice(&blob.data);
            }
        }
        validate_text(&bytes, manifest)?;
        Ok((commit, bytes))
    }
}

pub(crate) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    let mut units = 0usize;
    for &b in text.as_bytes() {
        units += usize::from((b & 0xC0) != 0x80) + usize::from(b >= 0xF0);
    }
    units
}

fn validate_text(bytes: &[u8], manifest: &Manifest) -> Result<()> {
    if bytes.len() != manifest.bytes {
        return Err("Value byte length mismatch".into());
    }
    let chars = if manifest.encoding == "utf16le" {
        if bytes.len() % 2 != 0 {
            return Err("Odd UTF-16 byte length".into());
        }
        bytes.len() / 2
    } else {
        utf16_len(std::str::from_utf8(bytes).map_err(db_error)?)
    };
    if chars != manifest.chars {
        return Err("Value character length mismatch".into());
    }
    Ok(())
}

#[derive(Serialize, Default)]
pub struct MemoryUsage {
    pub rust_working_set: Option<usize>,
    pub rust_peak_working_set: Option<usize>,
}
pub fn memory_usage() -> MemoryUsage {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Counters {
            size: u32,
            faults: u32,
            peak: usize,
            current: usize,
            quota: [usize; 4],
            pagefile: usize,
            peak_pagefile: usize,
        }
        #[link(name = "psapi")]
        unsafe extern "system" {
            fn GetProcessMemoryInfo(
                process: *mut std::ffi::c_void,
                counters: *mut Counters,
                size: u32,
            ) -> i32;
        }
        let mut counters = Counters {
            size: std::mem::size_of::<Counters>() as u32,
            faults: 0,
            peak: 0,
            current: 0,
            quota: [0; 4],
            pagefile: 0,
            peak_pagefile: 0,
        };
        let ok = unsafe {
            GetProcessMemoryInfo(
                (-1isize) as *mut std::ffi::c_void,
                &mut counters,
                std::mem::size_of::<Counters>() as u32,
            )
        };
        if ok != 0 {
            return MemoryUsage {
                rust_working_set: Some(counters.current),
                rust_peak_working_set: Some(counters.peak),
            };
        }
    }
    MemoryUsage::default()
}
