use super::*;
use rusqlite::OpenFlags;
use serde_json::{Value, json};

impl Store {
    pub async fn barrier(&self) -> Result<()> {
        self.run(|_| Ok(())).await
    }
    pub async fn checkpoint(&self) -> Result<()> {
        self.run(|inner| {
            inner
                .connection
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;")
                .map_err(db_error)
        })
        .await
    }
    pub async fn collect(&self) -> Result<Value> {
        self.run(|inner| {
            let tx = inner
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_error)?;
            let all: Vec<(String, Commit)> = {
                let mut statement = tx
                    .prepare("SELECT id,metadata FROM prototype_commits ORDER BY rowid DESC")
                    .map_err(db_error)?;
                statement
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(db_error)?
                    .map(|row| {
                        let (id, text) = row.map_err(db_error)?;
                        Ok((id, serde_json::from_str(&text).map_err(db_error)?))
                    })
                    .collect::<Result<_>>()?
            };
            let mut keep: HashSet<String> = {
                let mut statement = tx
                    .prepare("SELECT id FROM prototype_heads")
                    .map_err(db_error)?;
                statement
                    .query_map([], |r| r.get(0))
                    .map_err(db_error)?
                    .collect::<std::result::Result<_, _>>()
                    .map_err(db_error)?
            };
            let active: HashSet<_> = all
                .iter()
                .filter(|(id, _)| keep.contains(id))
                .map(|(_, c)| c.request.head_key())
                .collect();
            let mut previous = HashSet::new();
            for (id, c) in &all {
                let key = c.request.head_key();
                if !c.request.key.starts_with("__import_")
                    && active.contains(&key)
                    && !keep.contains(id)
                    && previous.insert(key)
                {
                    keep.insert(id.clone());
                }
            }
            let mut roots = HashSet::new();
            let mut blobs = HashSet::new();
            for (id, c) in &all {
                if keep.contains(id) {
                    roots.insert(c.request.manifest.root.clone());
                    for p in &c.request.manifest.chunks {
                        blobs.insert(p.hash.clone());
                    }
                }
            }
            for session in inner.sessions.values() {
                roots.insert(session.request.manifest.root.clone());
                for p in &session.request.manifest.chunks {
                    blobs.insert(p.hash.clone());
                }
            }
            {
                let mut delete_commit = tx
                    .prepare_cached("DELETE FROM prototype_commits WHERE id=?1")
                    .map_err(db_error)?;
                for (id, _) in all {
                    if !keep.contains(&id) {
                        delete_commit.execute([id]).map_err(db_error)?;
                    }
                }
            }
            let mut removed_blobs = 0;
            let mut removed_values = 0;
            for (table, column, retained, count) in [
                ("chunk_values", "root", &roots, &mut removed_values),
                ("chunk_blobs", "hash", &blobs, &mut removed_blobs),
            ] {
                let values: Vec<String> = {
                    let mut statement = tx
                        .prepare(&format!("SELECT {column} FROM {table}"))
                        .map_err(db_error)?;
                    statement
                        .query_map([], |r| r.get(0))
                        .map_err(db_error)?
                        .collect::<std::result::Result<_, _>>()
                        .map_err(db_error)?
                };
                let mut delete_stmt = tx
                    .prepare_cached(&format!("DELETE FROM {table} WHERE {column}=?1"))
                    .map_err(db_error)?;
                for value in values {
                    if !retained.contains(&value) {
                        *count += delete_stmt.execute([value]).map_err(db_error)?;
                    }
                }
            }
            tx.commit().map_err(db_error)?;
            if removed_blobs > 0 || removed_values > 0 {
                let _ = inner
                    .connection
                    .execute_batch("PRAGMA incremental_vacuum(200); PRAGMA optimize;");
            }
            inner.checked.retain(|key, _| blobs.contains(key));
            Ok(json!({"removedBlobs":removed_blobs,"removedValues":removed_values}))
        })
        .await
    }
    pub fn read_blocking(&self, mode: &str, key: &str) -> Result<(Commit, Vec<u8>)> {
        self.inner.lock().map_err(db_error)?.read(mode, key)
    }
    pub async fn list(&self) -> Result<Vec<Commit>> {
        self.run(|inner| {
            let mut query = inner.connection.prepare("SELECT c.metadata FROM prototype_heads h JOIN prototype_commits c ON c.id=h.id ORDER BY h.key").map_err(db_error)?;
            query.query_map([], |row| row.get::<_, String>(0)).map_err(db_error)?.map(|row| serde_json::from_str(&row.map_err(db_error)?).map_err(db_error)).collect()
        }).await
    }

    pub async fn remove_many(&self, entries: Vec<(String, String)>) -> Result<()> {
        self.run(move |inner| {
            let tx = inner
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(db_error)?;
            for (key, base) in &entries {
                let head = head_at(&tx, "chunks", key)?;
                if head.as_ref().is_some_and(|head| &head.request.id != base) {
                    return Err("Save conflict: stale delete".into());
                }
                tx.execute(
                    "DELETE FROM prototype_heads WHERE key=?1",
                    [format!("chunks_{}", hash(key.as_bytes()))],
                )
                .map_err(db_error)?;
            }
            tx.commit().map_err(db_error)
        })
        .await
    }

    /// Atomically expose verified staging commits under their actual save keys.
    pub async fn activate_import(
        &self,
        prefix: String,
        entries: Vec<(String, String)>,
        replace: bool,
    ) -> Result<()> {
        if !prefix.starts_with("__import_") || prefix.len() != 46 {
            return Err("Invalid import identity".into());
        }
        self.run(move |inner| {
            let tx = inner.connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db_error)?;
            let mut replacements = Vec::new();
            let mut seen = HashSet::new();
            for (key, id) in &entries {
                if !seen.insert(key.clone()) { return Err("Duplicate import key".into()); }
                let mut commit = commit_at(&tx, id)?.ok_or("Staged save missing")?;
                if commit.request.key != format!("{prefix}{key}") || commit.request.mode != "chunks" { return Err("Staged save identity mismatch".into()); }
                let previous = head_at(&tx, "chunks", key)?;
                commit.request.key = key.clone();
                commit.request.id = uuid::Uuid::new_v4().to_string();
                commit.request.base_id = previous.as_ref().map(|v| v.request.id.clone()).unwrap_or_default();
                commit.request.revision = previous.map(|v| v.request.revision + 1).unwrap_or(1);
                commit.request.validate()?;
                replacements.push(commit);
            }
            if replace { tx.execute("DELETE FROM prototype_heads WHERE key LIKE 'chunks_%'", []).map_err(db_error)?; }
            for commit in replacements {
                tx.execute("INSERT INTO prototype_commits(id,metadata,created_at) VALUES(?1,?2,?3)", params![commit.request.id,serde_json::to_string(&commit).map_err(db_error)?,now_ms()]).map_err(db_error)?;
                tx.execute("INSERT INTO prototype_heads(key,id) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET id=excluded.id", params![commit.request.head_key(),commit.request.id]).map_err(db_error)?;
            }
            for (key, _) in entries { tx.execute("DELETE FROM prototype_heads WHERE key=?1", [format!("chunks_{}",hash(format!("{prefix}{key}").as_bytes()))]).map_err(db_error)?; }
            tx.commit().map_err(db_error)
        }).await
    }

    /// Read a consistent legacy chunk snapshot or previous single-store Tauri DB; never open source writable.
    pub async fn import_legacy(&self, path: &Path) -> Result<Value> {
        let path = path.to_owned();
        self.run(move |inner| {
            let mut source = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db_error)?;
            let source_tx = source.transaction().map_err(db_error)?;
            let has_table = |name: &str| -> Result<bool> {
                let count: i64 = source_tx
                    .query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
                        [name],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                Ok(count > 0)
            };

            // 1) Neutralino v22 snapshot format
            let active_v22 = if has_table("storage_meta")? && has_table("chunk_saves")? {
                source_tx
                    .query_row(
                        "SELECT meta_value FROM storage_meta WHERE meta_key='chunk_active'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .ok()
            } else {
                None
            };

            if let Some(active) = active_v22 {
                let metadata: String = source_tx.query_row("SELECT metadata FROM chunk_saves WHERE id=?1", [&active], |r| r.get(0)).map_err(db_error)?;
                let metadata: Value = serde_json::from_str(&metadata).map_err(db_error)?;
                let entries = metadata["hashes"].as_object().ok_or("Legacy save entries missing")?;
                if metadata["verified"] != true || metadata["id"] != active { return Err("Legacy commit is not verified".into()); }
                let mut keys: Vec<_> = entries.keys().collect(); keys.sort_by(|a,b| a.encode_utf16().cmp(b.encode_utf16()));
                let mut canonical = format!("22-save\n{}\n{}\n{}\n{}\n{}\n",active,metadata["baseId"].as_str().unwrap_or(""),metadata["revision"],metadata["updatedAt"],metadata["legacyUpdatedAt"]);
                for key in keys { canonical.push_str(&format!("{}:{}:{}\n",key.encode_utf16().count(),key,entries[key].as_str().ok_or("Invalid legacy root")?)); }
                if Some(hash(canonical.as_bytes()).as_str()) != metadata["rootHash"].as_str() { return Err("Legacy snapshot SHA-256 mismatch".into()); }
                let tx = inner.connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db_error)?;
                let mut imported = 0;
                let mut skipped = 0;
                for (key, root) in entries {
                    if head_at(&tx,"chunks",key)?.is_some() { skipped += 1; continue; }
                    let text: String = source_tx.query_row("SELECT manifest FROM chunk_values WHERE root=?1", [root.as_str().ok_or("Invalid legacy root")?], |r| r.get(0)).map_err(db_error)?;
                    let manifest: Manifest = serde_json::from_str(&text).map_err(db_error)?;
                    manifest.validate("chunks")?;
                    if root.as_str() != Some(manifest.root.as_str()) { return Err("Legacy manifest root mismatch".into()); }
                    let mut bytes = Vec::with_capacity(manifest.bytes);
                    if let Some(text) = &manifest.inline { bytes.extend_from_slice(text.as_bytes()); }
                    for part in &manifest.chunks {
                        let data: Vec<u8> = source_tx.query_row("SELECT data FROM chunk_blobs WHERE hash=?1", [&part.hash], |r| r.get(0)).map_err(db_error)?;
                        if data.len()!=part.bytes || hash(&data)!=part.hash { return Err("Legacy chunk SHA-256 mismatch".into()); }
                        bytes.extend_from_slice(&data);
                        let (stored, codec) = encode_blob(&data);
                        tx.execute("INSERT INTO chunk_blobs(hash,data,created_at,codec) VALUES(?1,?2,?3,?4) ON CONFLICT(hash) DO UPDATE SET data=excluded.data,codec=excluded.codec",params![part.hash,stored.as_ref(),now_ms(),codec]).map_err(db_error)?;
                    }
                    validate_text(&bytes,&manifest)?;
                    let request = SaveRequest { id:uuid::Uuid::new_v4().to_string(),base_id:String::new(),key:key.clone(),mode:"chunks".into(),revision:1,manifest };
                    request.validate()?;
                    tx.execute("INSERT OR IGNORE INTO chunk_values(root,manifest) VALUES(?1,?2)",params![request.manifest.root,text]).map_err(db_error)?;
                    let commit = Commit { request, verified:true };
                    tx.execute("INSERT INTO prototype_commits(id,metadata,created_at) VALUES(?1,?2,?3)",params![commit.request.id,serde_json::to_string(&commit).map_err(db_error)?,now_ms()]).map_err(db_error)?;
                    tx.execute("INSERT INTO prototype_heads(key,id) VALUES(?1,?2)",params![commit.request.head_key(),commit.request.id]).map_err(db_error)?;
                    imported += 1;
                }
                tx.commit().map_err(db_error)?;
                inner.checked.clear();
                return Ok(json!({"imported":imported,"skipped":skipped,"sourceCommit":active,"sourceFormat":"neutralino-v22"}));
            }

            // 2) Previous single-store Tauri DB format (prototype_heads + prototype_commits)
            if has_table("prototype_heads")? && has_table("prototype_commits")? && has_table("chunk_values")? && has_table("chunk_blobs")? {
                let has_codec = has_column(&source_tx, "chunk_blobs", "codec")?;
                let commits: Vec<Commit> = {
                    let mut stmt = source_tx
                        .prepare("SELECT c.metadata FROM prototype_heads h JOIN prototype_commits c ON c.id=h.id ORDER BY h.key")
                        .map_err(db_error)?;
                    stmt.query_map([], |r| r.get::<_, String>(0))
                        .map_err(db_error)?
                        .map(|row| serde_json::from_str::<Commit>(&row.map_err(db_error)?).map_err(db_error))
                        .collect::<Result<Vec<_>>>()?
                };
                let tx = inner.connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(db_error)?;
                let mut imported = 0;
                let mut skipped = 0;
                for source_commit in commits {
                    if !source_commit.verified || source_commit.request.mode != "chunks" || source_commit.request.key.starts_with("__import_") {
                        continue;
                    }
                    let key = &source_commit.request.key;
                    if head_at(&tx, "chunks", key)?.is_some() {
                        skipped += 1;
                        continue;
                    }
                    source_commit.request.validate()?;
                    let manifest_text: String = source_tx
                        .query_row("SELECT manifest FROM chunk_values WHERE root=?1", [&source_commit.request.manifest.root], |r| r.get(0))
                        .map_err(db_error)?;
                    let manifest: Manifest = serde_json::from_str(&manifest_text).map_err(db_error)?;
                    manifest.validate("chunks")?;
                    if manifest.root != source_commit.request.manifest.root {
                        return Err("Source manifest root mismatch".into());
                    }
                    let mut bytes = Vec::with_capacity(manifest.bytes);
                    if let Some(inline) = &manifest.inline {
                        bytes.extend_from_slice(inline.as_bytes());
                    }
                    for part in &manifest.chunks {
                        let data: Vec<u8> = if has_codec {
                            let (stored, codec): (Vec<u8>, i64) = source_tx
                                .query_row("SELECT data,codec FROM chunk_blobs WHERE hash=?1", [&part.hash], |r| Ok((r.get(0)?, r.get(1)?)))
                                .map_err(db_error)?;
                            decode_blob(&stored, codec, part.bytes)?
                        } else {
                            source_tx
                                .query_row("SELECT data FROM chunk_blobs WHERE hash=?1", [&part.hash], |r| r.get(0))
                                .map_err(db_error)?
                        };
                        if data.len() != part.bytes || hash(&data) != part.hash {
                            return Err("Source chunk SHA-256 mismatch".into());
                        }
                        bytes.extend_from_slice(&data);
                        let (stored, codec) = encode_blob(&data);
                        tx.execute(
                            "INSERT INTO chunk_blobs(hash,data,created_at,codec) VALUES(?1,?2,?3,?4) ON CONFLICT(hash) DO UPDATE SET data=excluded.data,codec=excluded.codec",
                            params![part.hash, stored.as_ref(), now_ms(), codec],
                        ).map_err(db_error)?;
                    }
                    validate_text(&bytes, &manifest)?;
                    let request = SaveRequest {
                        id: uuid::Uuid::new_v4().to_string(),
                        base_id: String::new(),
                        key: key.clone(),
                        mode: "chunks".into(),
                        revision: 1,
                        manifest,
                    };
                    request.validate()?;
                    tx.execute(
                        "INSERT OR IGNORE INTO chunk_values(root,manifest) VALUES(?1,?2)",
                        params![request.manifest.root, manifest_text],
                    ).map_err(db_error)?;
                    let commit = Commit { request, verified: true };
                    tx.execute(
                        "INSERT INTO prototype_commits(id,metadata,created_at) VALUES(?1,?2,?3)",
                        params![commit.request.id, serde_json::to_string(&commit).map_err(db_error)?, now_ms()],
                    ).map_err(db_error)?;
                    tx.execute(
                        "INSERT INTO prototype_heads(key,id) VALUES(?1,?2)",
                        params![commit.request.head_key(), commit.request.id],
                    ).map_err(db_error)?;
                    imported += 1;
                }
                tx.commit().map_err(db_error)?;
                inner.checked.clear();
                return Ok(json!({"imported":imported,"skipped":skipped,"sourceFormat":"tauri-v1"}));
            }

            Err("기존 실행기에서 JSON 백업을 내보낸 뒤 불러와 주세요. 호환되는 SQLite 세이브를 찾지 못했습니다.".into())
        }).await
    }

    /// Lightweight read-only summary for launcher listings without keeping idle DBs open in memory.
    pub async fn summarize_path(
        path: &Path,
        session_key_prefix: &str,
    ) -> Result<(usize, usize, usize)> {
        let db_path = path.join("storage.sqlite");
        let prefix = session_key_prefix.to_owned();
        tokio::task::spawn_blocking(move || -> Result<(usize, usize, usize)> {
            if !db_path.is_file() {
                return Ok((0, 0, 0));
            }
            let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(db_error)?;
            conn.execute_batch(
                "PRAGMA busy_timeout=5000; PRAGMA cache_size=-1000; PRAGMA query_only=ON;",
            )
            .map_err(db_error)?;
            let mut stmt = conn
                .prepare("SELECT c.metadata FROM prototype_heads h JOIN prototype_commits c ON c.id=h.id")
                .map_err(db_error)?;
            let mut rows = stmt.query([]).map_err(db_error)?;
            let mut count = 0usize;
            let mut session_count = 0usize;
            let mut bytes = 0usize;
            while let Some(row) = rows.next().map_err(db_error)? {
                let raw: String = row.get(0).map_err(db_error)?;
                let commit: Commit = serde_json::from_str(&raw).map_err(db_error)?;
                if commit.request.mode == "chunks" && !commit.request.key.starts_with("__import_") {
                    if commit.request.key.starts_with(&prefix) {
                        session_count += 1;
                    } else {
                        count += 1;
                    }
                    bytes += commit.request.manifest.bytes;
                }
            }
            Ok((count, session_count, bytes))
        })
        .await
        .map_err(db_error)?
    }
}
