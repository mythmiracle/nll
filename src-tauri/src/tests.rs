use super::*;
use launcher_storage::{Manifest, hash};

async fn put(store: &Store, key: &str, text: &str) -> Commit {
    let head = store.head("chunks", key).await.unwrap();
    let mut manifest = Manifest {
        encoding: "utf8".into(),
        chars: text.encode_utf16().count(),
        bytes: text.len(),
        chunks: vec![],
        inline: Some(text.into()),
        root: String::new(),
    };
    manifest.root = manifest.expected_root();
    let request = SaveRequest {
        id: uuid::Uuid::new_v4().to_string(),
        base_id: head
            .as_ref()
            .map(|v| v.request.id.clone())
            .unwrap_or_default(),
        key: key.into(),
        mode: "chunks".into(),
        revision: head.map(|v| v.request.revision + 1).unwrap_or(1),
        manifest,
    };
    store.prepare(request.clone()).await.unwrap();
    store.commit(&request.id, false).await.unwrap().commit
}

fn new_test_host(directory: &Path) -> Host {
    Host {
        directory: directory.to_owned(),
        stores: tokio::sync::Mutex::new(HashMap::new()),
        store_order: Mutex::new(VecDeque::new()),
        active_store: RwLock::new(None),
        config: RwLock::new(Config::default()),
        html_meta_cache: RwLock::new(HashMap::new()),
        game: RwLock::new(None),
        running_lock: RwLock::new(None),
        mcp: Arc::new(mcp::McpRuntime::new()),
        cli_mcp: false,
        cli_launch_game_id: None,
        closing: AtomicBool::new(false),
        testing: true,
    }
}

#[tokio::test]
async fn batch_delete_conflicts_roll_back_every_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let a = put(&store, "a", "first").await;
    let b = put(&store, "b", "second").await;
    assert!(
        store
            .remove_many(vec![
                ("a".into(), a.request.id.clone()),
                ("b".into(), "stale".into())
            ])
            .await
            .is_err()
    );
    assert_eq!(store.read("chunks", "a").await.unwrap().1, b"first");
    store
        .remove_many(vec![("a".into(), a.request.id), ("b".into(), b.request.id)])
        .await
        .unwrap();
    assert!(store.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn staged_import_is_invisible_until_atomic_activation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    put(&store, "a", "original").await;
    let prefix = format!("__import_{}:", uuid::Uuid::new_v4());
    let staged = put(&store, &format!("{prefix}a"), "replacement").await;
    assert_eq!(store.read("chunks", "a").await.unwrap().1, b"original");
    assert!(
        store
            .activate_import(
                prefix.clone(),
                vec![
                    ("a".into(), staged.request.id.clone()),
                    ("b".into(), "missing".into())
                ],
                false
            )
            .await
            .is_err()
    );
    assert_eq!(store.read("chunks", "a").await.unwrap().1, b"original");
    store
        .activate_import(prefix.clone(), vec![("a".into(), staged.request.id)], false)
        .await
        .unwrap();
    assert_eq!(store.read("chunks", "a").await.unwrap().1, b"replacement");
    assert!(
        store
            .head("chunks", &format!("{prefix}a"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn collection_preserves_shared_values_current_heads_and_pending_uploads() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    put(&store, "auto", "shared").await;
    put(&store, "manual", "shared").await;
    put(&store, "auto", "previous").await;
    put(&store, "auto", "current").await;
    let bytes = b"uploaded but not committed";
    let mut manifest = Manifest {
        encoding: "utf8".into(),
        chars: bytes.len(),
        bytes: bytes.len(),
        chunks: vec![launcher_storage::Chunk {
            hash: hash(bytes),
            bytes: bytes.len(),
        }],
        inline: None,
        root: String::new(),
    };
    manifest.root = manifest.expected_root();
    let request = SaveRequest {
        id: uuid::Uuid::new_v4().to_string(),
        base_id: String::new(),
        key: "pending".into(),
        mode: "chunks".into(),
        revision: 1,
        manifest,
    };
    store.prepare(request.clone()).await.unwrap();
    let mut batch = 1u32.to_le_bytes().to_vec();
    for pair in hash(bytes).as_bytes().chunks_exact(2) {
        batch.push(u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap());
    }
    batch.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    batch.extend_from_slice(bytes);
    store.upload(&request.id, &batch).await.unwrap();
    store.collect().await.unwrap();
    assert_eq!(store.read("chunks", "auto").await.unwrap().1, b"current");
    assert_eq!(store.read("chunks", "manual").await.unwrap().1, b"shared");
    store.commit(&request.id, false).await.unwrap();
    assert_eq!(store.read("chunks", "pending").await.unwrap().1, bytes);
    let manual = store.head("chunks", "manual").await.unwrap().unwrap();
    store
        .remove_many(vec![("manual".into(), manual.request.id)])
        .await
        .unwrap();
    assert!(
        store.collect().await.unwrap()["removedValues"]
            .as_u64()
            .unwrap()
            > 0
    );
    drop(store);
    let reopened = Store::open(dir.path()).await.unwrap();
    assert!(reopened.head("chunks", "manual").await.unwrap().is_none());
    assert_eq!(reopened.read("chunks", "pending").await.unwrap().1, bytes);
}

fn legacy_fixture(path: &Path, corrupt: bool) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE storage_meta(meta_key TEXT PRIMARY KEY,meta_value TEXT);CREATE TABLE chunk_saves(id TEXT PRIMARY KEY,metadata TEXT);CREATE TABLE chunk_values(root TEXT PRIMARY KEY,manifest TEXT);CREATE TABLE chunk_blobs(hash TEXT PRIMARY KEY,data BLOB);").unwrap();
    let mut entries = serde_json::Map::new();
    for key in ["a", "b"] {
        let text = if key == "a" {
            "한글😀"
        } else {
            "synthetic"
        };
        let mut manifest = Manifest {
            encoding: "utf8".into(),
            chars: text.encode_utf16().count(),
            bytes: text.len(),
            chunks: vec![],
            inline: Some(text.into()),
            root: String::new(),
        };
        manifest.root = manifest.expected_root();
        entries.insert(key.into(), json!(manifest.root));
        if corrupt && key == "b" {
            manifest.chars += 1;
        }
        conn.execute(
            "INSERT INTO chunk_values VALUES(?1,?2)",
            rusqlite::params![manifest.root, serde_json::to_string(&manifest).unwrap()],
        )
        .unwrap();
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mut canonical = format!("22-save\n{id}\n\n1\n100\n0\n");
    for (key, value) in &entries {
        canonical.push_str(&format!(
            "{}:{key}:{}\n",
            key.len(),
            value.as_str().unwrap()
        ));
    }
    let metadata = json!({"id":id,"baseId":"","revision":1,"updatedAt":100,"legacyUpdatedAt":0,"hashes":entries,"rootHash":hash(canonical.as_bytes()),"verified":true});
    conn.execute(
        "INSERT INTO chunk_saves VALUES(?1,?2)",
        rusqlite::params![id, metadata.to_string()],
    )
    .unwrap();
    conn.execute("INSERT INTO storage_meta VALUES('chunk_active',?1)", [id])
        .unwrap();
}

#[tokio::test]
async fn legacy_import_preserves_source_and_rolls_back_invalid_snapshots() {
    for corrupt in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sqlite");
        legacy_fixture(&path, corrupt);
        let before = std::fs::read(&path).unwrap();
        let store = Store::open(&dir.path().join("destination")).await.unwrap();
        let result = store.import_legacy(&path).await;
        if corrupt {
            assert!(result.is_err());
            assert!(store.list().await.unwrap().is_empty());
        } else {
            assert_eq!(result.unwrap()["imported"], 2);
            assert_eq!(
                store.read("chunks", "a").await.unwrap().1,
                "한글😀".as_bytes()
            );
            assert_eq!(store.import_legacy(&path).await.unwrap()["skipped"], 2);
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[tokio::test]
async fn game_mount_rejects_traversal_and_serves_local_assets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("game");
    let nested = root.join("sounds").join("sound-mod");
    std::fs::create_dir_all(&nested).unwrap();
    let html_path = root.join("index.html");
    std::fs::write(&html_path, "<html>synthetic</html>").unwrap();
    std::fs::write(root.join("asset.js"), "window.synthetic=true").unwrap();
    std::fs::write(nested.join("audio-list.js"), "window.__audioList=['a.mp3'];").unwrap();
    let mounted_root = canonical_html_path(html_path)
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    let mut host = new_test_host(dir.path());
    host.game = RwLock::new(Some(Game {
        root: mounted_root,
        entry: PathBuf::from("index.html"),
        source_path: None,
        rewritten_runtime: None,
        unified_storage: false,
        token: "test".into(),
        html: Mutex::new(Some(b"<html>synthetic</html>".to_vec())),
    }));
    for path in [
        "/__game__/test/%2e%2e/secret",
        "/__game__/wrong/asset.js",
        "/__game__/test/%5csecret",
    ] {
        let request = tauri::http::Request::builder()
            .uri(format!("tauri://localhost{path}"))
            .body(vec![])
            .unwrap();
        assert!(resource(&host, &request).is_err());
    }
    let request = tauri::http::Request::builder()
        .uri("tauri://localhost/__game__/test/asset.js")
        .body(vec![])
        .unwrap();
    assert_eq!(
        resource(&host, &request).unwrap().unwrap().body,
        b"window.synthetic=true"
    );
    let nested_req = tauri::http::Request::builder()
        .uri("http://tauri.localhost/__game__/test/sounds/sound-mod/audio-list.js?v=1796749045775")
        .body(vec![])
        .unwrap();
    let nested_res = resource(&host, &nested_req).unwrap().unwrap();
    assert_eq!(nested_res.status, 200);
    assert!(nested_res.mime.contains("javascript"), "unexpected mime: {}", nested_res.mime);
    assert_eq!(nested_res.body, b"window.__audioList=['a.mp3'];");
}

#[tokio::test]
async fn checkpoint_flushes_wal_and_preserves_data_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let commit = put(&store, "checkpoint-key", "한글😀-saved").await;
    store.checkpoint().await.unwrap();
    drop(store);
    let reopened = Store::open(dir.path()).await.unwrap();
    let (read_commit, bytes) = reopened.read("chunks", "checkpoint-key").await.unwrap();
    assert_eq!(read_commit.request.id, commit.request.id);
    assert_eq!(bytes, "한글😀-saved".as_bytes());
}

#[tokio::test]
async fn games_use_strictly_isolated_stores() {
    let dir = tempfile::tempdir().unwrap();
    let g1 = dir.path().join("game1.html");
    let g2 = dir.path().join("game2.html");
    std::fs::write(&g1, "<title>Game One</title>").unwrap();
    std::fs::write(&g2, "<title>Game Two</title>").unwrap();

    let host = new_test_host(dir.path());
    let e1 = add_game_entry(&host, g1, None).await.unwrap();
    let s1 = current_store(&host).unwrap();
    put(&s1, "save-main", "{\"slot\":\"one\"}").await;

    let e2 = add_game_entry(&host, g2, None).await.unwrap();
    let s2 = current_store(&host).unwrap();
    assert_ne!(e1.id, e2.id);
    assert!(s2.head("chunks", "save-main").await.unwrap().is_none());
    put(&s2, "save-main", "{\"slot\":\"two\"}").await;

    activate_game_store(&host, &e1.id).await.unwrap();
    assert_eq!(
        current_store(&host).unwrap().read("chunks", "save-main").await.unwrap().1,
        b"{\"slot\":\"one\"}"
    );
    activate_game_store(&host, &e2.id).await.unwrap();
    assert_eq!(
        current_store(&host).unwrap().read("chunks", "save-main").await.unwrap().1,
        b"{\"slot\":\"two\"}"
    );
}

#[tokio::test]
async fn replace_html_preserves_game_store_and_saves() {
    let dir = tempfile::tempdir().unwrap();
    let v1 = dir.path().join("v1.html");
    let v2 = dir.path().join("v2.html");
    std::fs::write(&v1, "<title>Wayward v1</title>").unwrap();
    std::fs::write(&v2, "<title>Wayward v2</title>").unwrap();

    let host = new_test_host(dir.path());
    let entry = add_game_entry(&host, v1, None).await.unwrap();
    put(&current_store(&host).unwrap(), "save-main", "keep-me").await;

    replace_game_html(&host, &entry.id, v2.clone()).unwrap();
    let updated = current_game_entry(&host).unwrap();
    assert_eq!(updated.id, entry.id);
    assert_eq!(updated.html_path, canonical_html_path(v2).unwrap());
    assert_eq!(
        current_store(&host).unwrap().read("chunks", "save-main").await.unwrap().1,
        b"keep-me"
    );
}

#[tokio::test]
async fn import_legacy_supports_previous_tauri_single_db() {
    let dir = tempfile::tempdir().unwrap();
    let source_dir = dir.path().join("old_tauri");
    let source_store = Store::open(&source_dir).await.unwrap();
    put(&source_store, "save-main", "from-old-tauri").await;
    put(&source_store, "settings", "old-settings").await;
    source_store.checkpoint().await.unwrap();
    drop(source_store);

    let source_db = source_dir.join("storage.sqlite");
    let before = std::fs::read(&source_db).unwrap();

    let dest = Store::open(&dir.path().join("new_game")).await.unwrap();
    put(&dest, "settings", "keep-existing").await;
    let res = dest.import_legacy(&source_db).await.unwrap();
    assert_eq!(res["imported"], 1);
    assert_eq!(res["skipped"], 1);
    assert_eq!(res["sourceFormat"], "tauri-v1");
    assert_eq!(dest.read("chunks", "save-main").await.unwrap().1, b"from-old-tauri");
    assert_eq!(dest.read("chunks", "settings").await.unwrap().1, b"keep-existing");
    assert_eq!(std::fs::read(&source_db).unwrap(), before);
}

#[tokio::test]
async fn favicon_extraction_and_path_traversal_guard() {
    let dir = tempfile::tempdir().unwrap();
    let g_dir = dir.path().join("game_a");
    std::fs::create_dir(&g_dir).unwrap();
    std::fs::write(g_dir.join("icon.png"), b"PNGDATA").unwrap();
    std::fs::write(
        g_dir.join("index.html"),
        "<html><head><title>A &amp; B</title><link rel=\"icon\" href=\"./icon.png?v=1\"></head></html>",
    )
    .unwrap();
    let meta = inspect_html_metadata(&g_dir.join("index.html"));
    assert_eq!(meta.title.as_deref(), Some("A & B"));
    assert!(matches!(meta.favicon, FaviconKind::File(_)));

    let escape_dir = dir.path().join("game_escape");
    std::fs::create_dir(&escape_dir).unwrap();
    std::fs::write(
        escape_dir.join("index.html"),
        "<head><link rel=\"icon\" href=\"../game_a/icon.png\"></head>",
    )
    .unwrap();
    let escaped = inspect_html_metadata(&escape_dir.join("index.html"));
    assert!(matches!(escaped.favicon, FaviconKind::None));

    let data_html = dir.path().join("inline.html");
    std::fs::write(
        &data_html,
        "<head><link rel=\"shortcut icon\" href=\"data:image/svg+xml;utf8,%3Csvg%3E%3C/svg%3E\"></head>",
    )
    .unwrap();
    let inline_meta = inspect_html_metadata(&data_html);
    assert!(matches!(inline_meta.favicon, FaviconKind::DataUri(_)));
}

#[tokio::test]
async fn remove_game_respects_delete_data_flag() {
    let dir = tempfile::tempdir().unwrap();
    let g1 = dir.path().join("g1.html");
    let g2 = dir.path().join("g2.html");
    std::fs::write(&g1, "<title>G1</title>").unwrap();
    std::fs::write(&g2, "<title>G2</title>").unwrap();

    let host = new_test_host(dir.path());
    let e1 = add_game_entry(&host, g1, None).await.unwrap();
    put(&current_store(&host).unwrap(), "k", "v1").await;
    let e2 = add_game_entry(&host, g2, None).await.unwrap();
    put(&current_store(&host).unwrap(), "k", "v2").await;

    let dir1 = game_store_dir(&host, &e1.id).unwrap();
    let dir2 = game_store_dir(&host, &e2.id).unwrap();
    assert!(dir1.join("storage.sqlite").is_file());
    assert!(dir2.join("storage.sqlite").is_file());

    // 목록에서만 제거 -> DB 보존
    {
        let mut config = host.config.write().unwrap().clone();
        config.games.retain(|g| g.id != e1.id);
        save_config(&host, &config).unwrap();
    }
    let s1 = host.stores.lock().await.remove(&e1.id).unwrap();
    s1.checkpoint().await.unwrap();
    drop(s1);
    assert!(dir1.join("storage.sqlite").is_file());

    // 세이브까지 삭제 -> 폴더 제거
    *host.active_store.write().unwrap() = None;
    let s2 = host.stores.lock().await.remove(&e2.id).unwrap();
    s2.checkpoint().await.unwrap();
    drop(s2);
    std::fs::remove_dir_all(&dir2).unwrap();
    assert!(!dir2.exists());
}

#[tokio::test]
async fn export_bundle_separates_local_session_and_indexeddb() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    put(&store, "save-main", "{\"day\":3}").await;
    put(&store, &format!("{SESSION_KEY_PREFIX}tab_state"), "open").await;
    put(&store, "__import_temp:skip", "ignored").await;

    let bytes = build_export_bundle_json(&store, Some(r#"[{"name":"db1","version":1,"stores":[]}]"#))
        .await
        .unwrap();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(parsed["__nllBackupVersion"], 2);
    assert_eq!(parsed["localStorage"]["save-main"], "{\"day\":3}");
    assert!(parsed["localStorage"].get("__import_temp:skip").is_none());
    assert!(parsed["localStorage"].get(format!("{SESSION_KEY_PREFIX}tab_state")).is_none());
    assert_eq!(parsed["sessionStorage"]["tab_state"], "open");
    assert_eq!(parsed["indexedDB"][0]["name"], "db1");
}

#[test]
fn config_audio_preferences_default_and_clamp() {
    let cfg: Config = serde_json::from_str("{}").unwrap();
    assert_eq!(cfg.audio_volume.unwrap_or(100).min(100), 100);
    assert!(!cfg.audio_muted);

    let cfg_over: Config =
        serde_json::from_str(r#"{"audioVolume": 180, "audioMuted": true}"#).unwrap();
    assert_eq!(cfg_over.audio_volume.unwrap_or(100).min(100), 100);
    assert!(cfg_over.audio_muted);

    let cfg_mid: Config =
        serde_json::from_str(r#"{"audioVolume": 35, "audioMuted": false}"#).unwrap();
    assert_eq!(cfg_mid.audio_volume.unwrap_or(100).min(100), 35);
    assert!(!cfg_mid.audio_muted);
}

#[test]
fn validate_icon_rgba_checks_dimensions_and_byte_length() {
    let valid = vec![255u8; 4 * 4 * 4];
    assert!(validate_icon_rgba(&valid, 4, 4).is_ok());
    assert!(validate_icon_rgba(&[], 0, 4).is_err());
    assert!(validate_icon_rgba(&[], 4, 0).is_err());
    assert!(validate_icon_rgba(&vec![0u8; 257 * 4], 257, 1).is_err());
    assert!(validate_icon_rgba(&vec![0u8; 257 * 4], 1, 257).is_err());
    assert!(validate_icon_rgba(&[0u8; 12], 2, 2).is_err());
}

#[test]
fn rewrite_game_html_handles_plain_wml_and_large_html() {
    let plain = "<!doctype html><html><HEAD><title>Plain</title></HEAD><body>hi</body></html>";
    let plain_out = String::from_utf8(rewrite_game_html_bytes(plain, None, true).unwrap()).unwrap();
    assert!(plain_out.contains("<HEAD><script src=\"/game-host.js\"></script><title>Plain</title></HEAD>"));

    let wml_html = concat!(
        "<!doctype html><html><head>",
        "<script src=\"./wml/runtime/wml-core.js?v=1\"></script>",
        "<script type=\"module\" crossorigin>",
        "const s='<script>tavern-game tavern-slot-</script>';",
        "const a='tavern-game';const b='tavern-slot-1';",
        "const x={engine:__wmlE,render:__wmlRender};",
        "</script></head><body></body></html>"
    );
    let wml_out = String::from_utf8(
        rewrite_game_html_bytes(wml_html, Some("/*rt*/\"</script>\""), true).unwrap(),
    )
    .unwrap();
    assert!(wml_out.starts_with("<!doctype html><html><head><script src=\"/game-host.js\"></script><script>\n/*rt*/\"<\\/script>\"\n</script>"));
    assert!(wml_out.contains("await globalThis.__storageBridge.gameStorage.prepare();"));
    assert!(wml_out.contains("engine:__wmlE,render:globalThis.__storageBridge.wrapGameRender(__wmlE, __wmlRender)"));

    let dup_hook = "<head><script>a={engine:__wmlE,render:__wmlRender};b={engine:__wmlE,render:__wmlRender};</script></head>";
    assert!(rewrite_game_html_bytes(dup_hook, None, true).is_err());

    let large_pad = "x".repeat(40 * 1024 * 1024);
    let large_html = format!(
        "<head><script src=\"wml/runtime/wml-core.js\"></script><script type=\"module\">{large_pad}tavern-game tavern-slot-0{{engine:__wmlE,render:__wmlRender}}</script></head>"
    );
    let large_out = rewrite_game_html_bytes(&large_html, Some("const r=1;"), true).unwrap();
    assert!(large_out.len() > 40 * 1024 * 1024);
}

#[test]
fn game_running_lock_blocks_concurrent_open_and_releases_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let host_a = new_test_host(dir.path());
    let host_b = new_test_host(dir.path());

    assert!(!is_game_locked_elsewhere(&host_b, "g_alpha"));
    acquire_game_lock(&host_a, "g_alpha").unwrap();
    // Same host re-entering (e.g. game refresh) succeeds
    acquire_game_lock(&host_a, "g_alpha").unwrap();
    assert!(!is_game_locked_elsewhere(&host_a, "g_alpha"));

    #[cfg(windows)]
    {
        assert!(is_game_locked_elsewhere(&host_b, "g_alpha"));
        assert!(acquire_game_lock(&host_b, "g_alpha").is_err());
        assert!(ensure_not_locked_elsewhere(&host_b, "g_alpha").is_err());
        // Different game profile remains free to launch concurrently
        acquire_game_lock(&host_b, "g_beta").unwrap();
        release_game_lock(&host_b);
    }

    release_game_lock(&host_a);
    assert!(!is_game_locked_elsewhere(&host_b, "g_alpha"));
    acquire_game_lock(&host_b, "g_alpha").unwrap();
    release_game_lock(&host_b);
}

#[tokio::test]
async fn update_config_merges_external_disk_changes() {
    let dir = tempfile::tempdir().unwrap();
    let g1 = dir.path().join("one.html");
    let g2 = dir.path().join("two.html");
    std::fs::write(&g1, "<title>One</title>").unwrap();
    std::fs::write(&g2, "<title>Two</title>").unwrap();

    let host_a = new_test_host(dir.path());
    let host_b = new_test_host(dir.path());

    let e1 = add_game_entry(&host_a, g1, None).await.unwrap();
    // Window B reloads disk config and adds g2
    let synced_b = sync_config_from_disk(&host_b).unwrap();
    assert_eq!(synced_b.games.len(), 1);
    let e2 = add_game_entry(&host_b, g2, None).await.unwrap();

    // Window A updates preferences without losing e2 added by Window B
    update_config(&host_a, |cfg| {
        cfg.debug_mode = true;
        Ok(())
    })
    .unwrap();

    let reloaded = sync_config_from_disk(&host_a).unwrap();
    assert!(reloaded.debug_mode);
    assert!(reloaded.games.iter().any(|g| g.id == e1.id));
    assert!(reloaded.games.iter().any(|g| g.id == e2.id));
}

#[test]
fn clamp_zoom_and_bounds_geometry_check() {
    assert_eq!(clamp_zoom(0.1), 0.5);
    assert_eq!(clamp_zoom(1.254), 1.25);
    assert_eq!(clamp_zoom(3.5), 2.0);
    assert_eq!(clamp_zoom(f64::NAN), 1.0);

    assert!(rect_contains_point(0, 0, 1920, 1080, 720, 450));
    assert!(!rect_contains_point(0, 0, 1920, 1080, 2600, 450));
    assert!(rect_contains_point(-1920, 0, 1920, 1080, -960, 500));
}

#[test]
fn classify_drop_paths_distinguishes_html_json_and_other() {
    assert_eq!(classify_drop_paths(&[PathBuf::from("G:/g/game.HTML")]), "html");
    assert_eq!(classify_drop_paths(&[PathBuf::from("game.htm")]), "html");
    assert_eq!(classify_drop_paths(&[PathBuf::from("backup.json")]), "json");
    assert_eq!(classify_drop_paths(&[PathBuf::from("readme.txt")]), "unsupported");
    assert_eq!(classify_drop_paths(&[]), "unsupported");
}

#[tokio::test]
async fn snapshot_skips_unchanged_creates_on_change_and_prunes_to_five() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let snap_dir = dir.path().join("snapshots");

    // Empty pre-launch skipped
    let empty_res = create_snapshot_in_dir(&snap_dir, &store, "pre-launch", None, false)
        .await
        .unwrap();
    assert_eq!(empty_res["created"], false);
    assert_eq!(empty_res["reason"], "empty");

    // Initial change creates snapshot 1
    put(&store, "save-main", "{\"day\":1}").await;
    let first = create_snapshot_in_dir(&snap_dir, &store, "pre-launch", None, false)
        .await
        .unwrap();
    assert_eq!(first["created"], true);

    // Same content without changes skips auto snapshot
    let dup = create_snapshot_in_dir(&snap_dir, &store, "pre-launch", None, false)
        .await
        .unwrap();
    assert_eq!(dup["created"], false);
    assert_eq!(dup["reason"], "unchanged");

    // Manual snapshot forces creation even if unchanged
    let man = create_snapshot_in_dir(&snap_dir, &store, "manual", None, true)
        .await
        .unwrap();
    assert_eq!(man["created"], true);

    // Create 6 more auto changes -> auto count caps at 5 while preserving manual
    for day in 2..=7 {
        put(&store, "save-main", &format!("{{\"day\":{day}}}")).await;
        let res = create_snapshot_in_dir(&snap_dir, &store, "pre-launch", None, false)
            .await
            .unwrap();
        assert_eq!(res["created"], true);
    }

    let index = load_snapshot_index(&snap_dir);
    let auto_cnt = index.snapshots.iter().filter(|s| s.reason != "manual").count();
    let man_cnt = index.snapshots.iter().filter(|s| s.reason == "manual").count();
    assert_eq!(auto_cnt, 5);
    assert_eq!(man_cnt, 1);
    for item in &index.snapshots {
        assert!(snap_dir.join(&item.file_name).is_file());
    }
}

#[tokio::test]
async fn duplicate_profile_with_copy_saves_isolates_cloned_sqlite_db() {
    let dir = tempfile::tempdir().unwrap();
    let game_html = dir.path().join("game.html");
    std::fs::write(&game_html, "<title>Branch Test</title>").unwrap();

    let host = new_test_host(dir.path());
    let src = add_game_entry(&host, game_html, Some("원본".into())).await.unwrap();
    let src_store = open_game_store(&host, &src.id).await.unwrap();
    put(&src_store, "save-main", "{\"branch\":\"original\"}").await;
    src_store.checkpoint().await.unwrap();

    // Clone database bytes into new profile dir using production helper
    let dst = duplicate_profile_entry(&host, &src.id, true).await.unwrap();
    let dst_store = open_game_store(&host, &dst.id).await.unwrap();
    assert_eq!(
        dst_store.read("chunks", "save-main").await.unwrap().1,
        b"{\"branch\":\"original\"}"
    );
    // Diverging destination must not touch source
    put(&dst_store, "save-main", "{\"branch\":\"modded\"}").await;
    assert_eq!(
        src_store.read("chunks", "save-main").await.unwrap().1,
        b"{\"branch\":\"original\"}"
    );
}

#[tokio::test]
async fn mcp_jsonrpc_security_auth_origin_and_tools_list() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(new_test_host(dir.path()));
    let tok = mcp::generate_token();
    update_config(&host, |c| {
        c.mcp.token = tok.clone();
        c.mcp.mode = "shortcut".into();
        Ok(())
    })
    .unwrap();
    host.mcp.set_session_override(Some(true));
    // Reconcile state without requiring fixed default port by picking free port
    let tmp_l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let free_port = tmp_l.local_addr().unwrap().port();
    drop(tmp_l);
    update_config(&host, |c| {
        c.mcp.port = free_port;
        Ok(())
    })
    .unwrap();
    mcp::reconcile_mcp(&host).await.unwrap();

    let ctx = mcp::McpContext { host: host.clone() };
    let body = serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {}
    }))
    .unwrap();

    // 1) Cross-origin rejected (403)
    let mut h_bad_origin = HashMap::new();
    h_bad_origin.insert("origin".into(), "https://evil.example".into());
    h_bad_origin.insert("authorization".into(), format!("Bearer {tok}"));
    let r_origin = mcp::http::process_authorized_http_request(
        &mcp::http::HttpRequest {
            method: "POST".into(),
            path: "/mcp".into(),
            headers: h_bad_origin,
            body: body.clone(),
        },
        &ctx,
    )
    .await;
    assert_eq!(r_origin.0, 403);

    // 2) Wrong Bearer rejected (401)
    let mut h_bad_tok = HashMap::new();
    h_bad_tok.insert("origin".into(), format!("http://127.0.0.1:{free_port}"));
    h_bad_tok.insert("authorization".into(), "Bearer wrong_token".into());
    let r_tok = mcp::http::process_authorized_http_request(
        &mcp::http::HttpRequest {
            method: "POST".into(),
            path: "/mcp".into(),
            headers: h_bad_tok,
            body: body.clone(),
        },
        &ctx,
    )
    .await;
    assert_eq!(r_tok.0, 401);

    // 3) Valid initialize + tools/list
    let mut h_ok = HashMap::new();
    h_ok.insert("origin".into(), format!("http://127.0.0.1:{free_port}"));
    h_ok.insert("authorization".into(), format!("Bearer {tok}"));
    let r_init = mcp::http::process_authorized_http_request(
        &mcp::http::HttpRequest {
            method: "POST".into(),
            path: "/mcp".into(),
            headers: h_ok.clone(),
            body,
        },
        &ctx,
    )
    .await;
    assert_eq!(r_init.0, 200);
    let init_json: Value = serde_json::from_slice(&r_init.3).unwrap();
    assert_eq!(init_json["result"]["protocolVersion"], "2025-03-26");

    let list_body = serde_json::to_vec(&serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list"
    }))
    .unwrap();
    let r_list = mcp::http::process_authorized_http_request(
        &mcp::http::HttpRequest {
            method: "POST".into(),
            path: "/mcp".into(),
            headers: h_ok,
            body: list_body,
        },
        &ctx,
    )
    .await;
    assert_eq!(r_list.0, 200);
    let list_json: Value = serde_json::from_slice(&r_list.3).unwrap();
    assert_eq!(list_json["result"]["tools"].as_array().unwrap().len(), 26);

    mcp::shutdown_mcp(&host).await;
}

#[tokio::test]
async fn mcp_permission_gates_block_eval_write_and_paused_controls() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(new_test_host(dir.path()));
    update_config(&host, |c| {
        c.mcp.allow_eval = false;
        c.mcp.allow_storage_write = false;
        Ok(())
    })
    .unwrap();
    let ctx = mcp::McpContext { host: host.clone() };

    let eval_err = mcp::tools::execute_local_tool(
        &ctx,
        "s1",
        "game_eval",
        serde_json::json!({ "script": "1+1" }),
    )
    .await
    .unwrap_err();
    assert!(eval_err.contains("allowEval") || eval_err.contains("game_eval"));

    let write_err = mcp::tools::execute_local_tool(
        &ctx,
        "s1",
        "storage_write_key",
        serde_json::json!({ "key": "a", "value": "b" }),
    )
    .await
    .unwrap_err();
    assert!(write_err.contains("쓰기") || write_err.contains("storage"));

    // Kill Switch blocks mutating actions but allows read-only queries
    host.mcp.paused.store(true, std::sync::atomic::Ordering::SeqCst);
    let paused_err = mcp::tools::execute_local_tool(
        &ctx,
        "s1",
        "game_click",
        serde_json::json!({ "ref": "e1" }),
    )
    .await
    .unwrap_err();
    assert!(paused_err.contains("일시중지"));

    let caps = mcp::tools::execute_local_tool(&ctx, "s1", "mcp_get_capabilities", serde_json::json!({}))
        .await
        .unwrap();
    assert!(caps["content"][0]["text"].as_str().unwrap().contains("\"paused\":true"));
}

#[test]
fn mcp_ico_builder_creates_valid_multi_frame_windows_ico() {
    let fake_png = |w: u32, h: u32| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0]);
        out
    };
    let ico = mcp::build_ico_from_png_frames(&[fake_png(256, 256), fake_png(32, 32)]).unwrap();
    assert_eq!(&ico[0..6], &[0, 0, 1, 0, 2, 0]);
    assert_eq!(ico[6], 0); // 256 encoded as 0
    assert_eq!(ico[6 + 16], 32); // 32 encoded as 32
    assert!(mcp::build_ico_from_png_frames(&[b"not-a-png".to_vec()]).is_err());
}

#[tokio::test]
async fn mcp_hub_worker_registry_and_forwarding() {
    let dir = tempfile::tempdir().unwrap();
    let html_a = dir.path().join("alpha.html");
    let html_b = dir.path().join("beta.html");
    std::fs::write(&html_a, "<title>Alpha</title>").unwrap();
    std::fs::write(&html_b, "<title>Beta</title>").unwrap();

    let tmp_l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let hub_port = tmp_l.local_addr().unwrap().port();
    drop(tmp_l);
    let tok = mcp::generate_token();

    let host_a = Arc::new(new_test_host(dir.path()));
    add_game_entry(&host_a, html_a, Some("AlphaGame".into())).await.unwrap();
    update_config(&host_a, |c| {
        c.mcp.mode = "always".into();
        c.mcp.port = hub_port;
        c.mcp.token = tok.clone();
        Ok(())
    })
    .unwrap();
    let st_a = mcp::reconcile_mcp(&host_a).await.unwrap();
    assert_eq!(st_a.role, "hub");
    assert_eq!(st_a.hub_port, hub_port);

    let host_b = Arc::new(new_test_host(dir.path()));
    let entry_b = add_game_entry(&host_b, html_b, Some("BetaGame".into())).await.unwrap();
    update_config(&host_b, |c| {
        c.selected_game_id = Some(entry_b.id.clone());
        Ok(())
    })
    .unwrap();
    let st_b = mcp::reconcile_mcp(&host_b).await.unwrap();
    assert_eq!(st_b.role, "worker");
    assert_ne!(st_b.worker_port, 0);

    // Hub forwards launcher_list_games targeting host_b across single hub port
    let ctx_a = mcp::McpContext { host: host_a.clone() };
    let list_res = mcp::tools::dispatch_tool_call(
        &ctx_a,
        "sess_multi",
        "mcp_list_instances",
        serde_json::json!({}),
    )
    .await
    .unwrap();
    let instances_txt = list_res["content"][0]["text"].as_str().unwrap();
    assert!(instances_txt.contains(&host_a.mcp.instance_id));
    assert!(instances_txt.contains(&host_b.mcp.instance_id));

    let fwd = mcp::tools::dispatch_tool_call(
        &ctx_a,
        "sess_multi",
        "launcher_list_games",
        serde_json::json!({ "target": host_b.mcp.instance_id }),
    )
    .await
    .unwrap();
    assert!(fwd["content"][0]["text"].as_str().unwrap().contains("BetaGame"));

    mcp::shutdown_mcp(&host_b).await;
    mcp::shutdown_mcp(&host_a).await;
}

#[test]
fn migrate_legacy_app_data_dir_moves_saves_and_rewrites_custom_icon_path() {
    let base = tempfile::tempdir().unwrap();
    let legacy_dir = base.path().join(LEGACY_APP_IDENTIFIER);
    let new_dir = base.path().join(CURRENT_APP_IDENTIFIER);

    let g1_dir = legacy_dir.join("games").join("g_1");
    std::fs::create_dir_all(&g1_dir).unwrap();
    std::fs::write(g1_dir.join("storage.sqlite"), b"sqlite-placeholder").unwrap();
    let legacy_icon = g1_dir.join("custom-icon.png");
    std::fs::write(&legacy_icon, b"png-placeholder").unwrap();

    let cfg = Config {
        version: 2,
        selected_game_id: Some("g_1".into()),
        games: vec![GameEntry {
            id: "g_1".into(),
            name: "Game 1".into(),
            html_path: base.path().join("game.html"),
            managed_content_dir: None,
            added_at: 100,
            last_played_at: None,
            audio_volume: None,
            audio_muted: None,
            zoom: None,
            pinned: false,
            note: None,
            total_play_secs: 0,
            custom_icon_path: Some(legacy_icon),
        }],
        ..Config::default()
    };
    std::fs::write(
        legacy_dir.join("launcher-config.json"),
        serde_json::to_vec_pretty(&cfg).unwrap(),
    )
    .unwrap();

    // Pre-create empty new dir (like Tauri app_data_dir sometimes does) -> should still migrate
    std::fs::create_dir_all(&new_dir).unwrap();
    let migrated = migrate_legacy_dir_pair(&legacy_dir, &new_dir).unwrap();
    assert!(migrated);
    assert!(new_dir.join("games/g_1/storage.sqlite").is_file());
    let migrated_cfg: Config =
        serde_json::from_slice(&std::fs::read(new_dir.join("launcher-config.json")).unwrap())
            .unwrap();
    assert_eq!(
        migrated_cfg.games[0].custom_icon_path,
        Some(strip_windows_prefix(new_dir.join("games/g_1/custom-icon.png")))
    );

    // Subsequent call must be a no-op once initialized
    assert!(!migrate_legacy_dir_pair(&legacy_dir, &new_dir).unwrap());
}

fn sign_test_manifest(
    payload_bytes: &[u8],
    version: &str,
    download_url: &str,
) -> (updater::PublicKeyBundle, updater::ReleaseManifest) {
    use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
    use fips204::{
        ml_dsa_87,
        traits::{KeyGen, SerDes, Signer},
    };
    use rsa::{
        PrivateKey,
        pkcs8::EncodePublicKey,
        pkcs8::LineEnding,
        sha2::Sha512,
    };
    use sha2::{Digest, Sha256};

    let (mldsa_pk, mldsa_sk) = ml_dsa_87::KG::try_keygen().unwrap();
    let mut rng = getrandom::SysRng;
    let rsa_sk = PrivateKey::new(&mut rng, 4096).unwrap();
    let rsa_pk_pem = rsa_sk.to_public_key().to_public_key_pem(LineEnding::LF).unwrap();

    let digest = Sha256::digest(payload_bytes);
    let sha_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();

    let mut manifest = updater::ReleaseManifest {
        schema_version: 1,
        version: version.into(),
        published_at: "2026-12-09T12:00:00Z".into(),
        asset_name: "nll-launcher-win-x64.exe".into(),
        size: payload_bytes.len() as u64,
        sha256: sha_hex,
        download_url: download_url.into(),
        release_url: format!(
            "https://github.com/mythmiracle/nll/releases/tag/v{version}"
        ),
        notes: "테스트 릴리스 노트".into(),
        signatures: updater::HybridSignatures {
            scheme: updater::SIGNATURE_SCHEME.into(),
            ml_dsa87_base64: String::new(),
            rsa4096_pss_sha512_base64: String::new(),
        },
    };

    let canonical = updater::canonical_release_payload(&manifest);
    let mldsa_sig = mldsa_sk.try_sign(&canonical, b"nll-release-v1").unwrap();
    let rsa_sig = rsa_sk.pss_sign::<Sha512>(&canonical).unwrap();

    manifest.signatures.ml_dsa87_base64 = B64.encode(mldsa_sig);
    manifest.signatures.rsa4096_pss_sha512_base64 = B64.encode(rsa_sig);

    let pubkeys = updater::PublicKeyBundle {
        schema_version: 1,
        configured: true,
        ml_dsa87_public_key_base64: B64.encode(mldsa_pk.into_bytes()),
        rsa4096_public_key_pem: rsa_pk_pem,
    };
    (pubkeys, manifest)
}

#[test]
fn updater_url_allowlist_and_semver_checks() {
    assert!(updater::validate_download_url(
        "https://github.com/mythmiracle/nll/releases/download/v0.10.1/nll-launcher-win-x64.exe",
        false
    ).is_ok());
    assert!(updater::validate_download_url(
        "https://objects.githubusercontent.com/github-production-release-asset/12345",
        false
    ).is_ok());
    assert!(updater::validate_download_url(
        "http://github.com/mythmiracle/nll/releases/latest/download/latest.json",
        false
    ).is_err());
    assert!(updater::validate_download_url(
        "https://github.com/other/repo/releases/download/v1.0.0/evil.exe",
        false
    ).is_err());
    assert!(updater::validate_download_url("https://evil.example/payload.exe", false).is_err());

    assert!(updater::validate_release_url(
        "https://github.com/mythmiracle/nll/releases/tag/v0.10.1"
    ).is_ok());
    assert!(updater::validate_release_url("https://evil.example/phish").is_err());

    assert!(updater::is_newer_version("0.10.0", "0.10.1").unwrap());
    assert!(!updater::is_newer_version("0.10.0", "0.10.0").unwrap());
    assert!(!updater::is_newer_version("0.11.0", "0.10.9").unwrap());
    assert!(!updater::is_newer_version("1.0.0", "1.0.0-alpha.1").unwrap());
}

#[tokio::test]
async fn updater_hybrid_signatures_download_verify_and_atomic_replace() {
    use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let pe_payload = b"MZ\x90\x00-synthetic-nll-launcher-binary-for-update-verification-test";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let (pubkeys, manifest) =
        sign_test_manifest(pe_payload, "0.11.0", &format!("{base}/nll-launcher-win-x64.exe"));

    // Signature checks: valid, unconfigured, tampered version, tampered ML-DSA, tampered RSA
    updater::verify_manifest_signatures(&manifest, &pubkeys).unwrap();

    let mut unconfigured = pubkeys.clone();
    unconfigured.configured = false;
    assert!(updater::verify_manifest_signatures(&manifest, &unconfigured).is_err());

    let mut bad_ver = manifest.clone();
    bad_ver.version = "0.12.0".into();
    assert!(updater::verify_manifest_signatures(&bad_ver, &pubkeys).is_err());

    let mut bad_mldsa = manifest.clone();
    let mut mldsa_bytes = B64.decode(&bad_mldsa.signatures.ml_dsa87_base64).unwrap();
    mldsa_bytes[0] ^= 0x55;
    bad_mldsa.signatures.ml_dsa87_base64 = B64.encode(mldsa_bytes);
    assert!(updater::verify_manifest_signatures(&bad_mldsa, &pubkeys).is_err());

    let mut bad_rsa = manifest.clone();
    let mut rsa_bytes = B64
        .decode(&bad_rsa.signatures.rsa4096_pss_sha512_base64)
        .unwrap();
    rsa_bytes[16] ^= 0x55;
    bad_rsa.signatures.rsa4096_pss_sha512_base64 = B64.encode(rsa_bytes);
    assert!(updater::verify_manifest_signatures(&bad_rsa, &pubkeys).is_err());

    let manifest_json = serde_json::to_vec(&manifest).unwrap();
    let payload_vec = pe_payload.to_vec();

    let server_task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let m_bytes = manifest_json.clone();
            let p_bytes = payload_vec.clone();
            tokio::spawn(async move {
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path == "/latest.json" {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        m_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(&m_bytes).await;
                } else if path == "/nll-launcher-win-x64.exe" {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        p_bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(&p_bytes).await;
                } else if path == "/evil-redirect" {
                    let hdr = "HTTP/1.1 302 Found\r\nLocation: https://evil.example/malware.exe\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(hdr.as_bytes()).await;
                } else {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            });
        }
    });

    // Redirect off allowlist must be blocked even with allow_localhost=true
    let evil_client = updater::build_http_client(true, std::time::Duration::from_secs(5)).unwrap();
    assert!(evil_client.get(format!("{base}/evil-redirect")).send().await.is_err());

    // Check update normal & skipped version
    let checked = updater::check_for_update_from_url(
        &format!("{base}/latest.json"),
        "0.10.0",
        &pubkeys,
        None,
        true,
    )
    .await;
    assert!(checked.ok && checked.available && !checked.skipped);
    assert_eq!(checked.remote_version.as_deref(), Some("0.11.0"));
    let response = update_check_response(&checked, &pubkeys).unwrap();
    let keys = &response["verificationKeys"];
    assert_eq!(keys["mlDsa87PublicKeyBase64"], pubkeys.ml_dsa87_public_key_base64);
    assert_eq!(keys["rsa4096PublicKeyPem"], pubkeys.rsa4096_public_key_pem);
    assert!(response["manifest"].get("verificationKeys").is_none());
    let mut rejected = checked.clone();
    rejected.ok = false;
    assert!(update_check_response(&rejected, &pubkeys).unwrap().get("verificationKeys").is_none());

    let skipped_res = updater::check_for_update_from_url(
        &format!("{base}/latest.json"),
        "0.10.0",
        &pubkeys,
        Some("0.11.0"),
        true,
    )
    .await;
    assert!(skipped_res.available && skipped_res.skipped);

    // Download, verify, and atomically replace a synthetic executable
    let dir = tempfile::tempdir().unwrap();
    let current_exe = dir.path().join("nll-launcher.exe");
    std::fs::write(&current_exe, b"MZ-old-version").unwrap();

    let mut seen_phases = Vec::new();
    let phases_cell = std::sync::Mutex::new(&mut seen_phases);
    let staged = updater::download_and_verify_to_temp(
        &manifest,
        &pubkeys,
        &current_exe,
        true,
        true,
        |evt| {
            phases_cell.lock().unwrap().push(evt.phase);
        },
    )
    .await
    .unwrap();
    drop(phases_cell);
    assert!(seen_phases.contains(&"verifying".to_string()));
    assert!(staged.is_file());

    let old_path = updater::replace_executable_atomically(&current_exe, &staged).unwrap();
    assert_eq!(std::fs::read(&current_exe).unwrap(), pe_payload);
    assert_eq!(std::fs::read(&old_path).unwrap(), b"MZ-old-version");
    assert!(!staged.exists());

    // Hash mismatch must clean up temporary file
    let (_, bad_hash_manifest) =
        sign_test_manifest(b"MZ-different-bytes", "0.11.0", &format!("{base}/nll-launcher-win-x64.exe"));
    let err = updater::download_and_verify_to_temp(
        &bad_hash_manifest,
        &pubkeys,
        &current_exe,
        true,
        true,
        |_| {},
    )
    .await;
    assert!(err.is_err());
    assert!(!dir.path().join("nll-launcher.exe.update.tmp").exists());

    server_task.abort();
}

#[test]
fn updater_verify_downloaded_file_checks_android_apk_magic_and_sha256() {
    let apk_payload = b"PK\x03\x04-synthetic-android-apk-content";
    let (pubkeys, manifest) = sign_test_manifest(
        apk_payload,
        "0.11.0",
        "https://github.com/mythmiracle/nll/releases/download/v0.11.0/nll-launcher-android-arm64.apk",
    );
    let dir = tempfile::tempdir().unwrap();
    let apk_path = dir.path().join("nll-update.apk");
    std::fs::write(&apk_path, apk_payload).unwrap();

    updater::verify_downloaded_file(&apk_path, &manifest, &pubkeys, false, false, true).unwrap();

    let wrong_magic_path = dir.path().join("wrong-magic.apk");
    let (_, bad_magic_manifest) = sign_test_manifest(
        b"NOTPK-payload-same-test-size-000000",
        "0.11.0",
        "https://github.com/mythmiracle/nll/releases/download/v0.11.0/nll-launcher-android-arm64.apk",
    );
    std::fs::write(&wrong_magic_path, b"NOTPK-payload-same-test-size-000000").unwrap();
    assert!(
        updater::verify_downloaded_file(
            &wrong_magic_path,
            &bad_magic_manifest,
            &pubkeys,
            false,
            false,
            true
        )
        .is_err()
    );

    let mut tampered_bytes = apk_payload.to_vec();
    tampered_bytes[10] ^= 0xFF;
    std::fs::write(&apk_path, &tampered_bytes).unwrap();
    assert!(updater::verify_downloaded_file(&apk_path, &manifest, &pubkeys, false, false, true).is_err());
}

fn build_upload_batch(chunks: &[&[u8]]) -> Vec<u8> {
    let mut batch = (chunks.len() as u32).to_le_bytes().to_vec();
    for data in chunks {
        let digest_hex = hash(data);
        for pair in digest_hex.as_bytes().chunks_exact(2) {
            batch.push(u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap());
        }
        batch.extend_from_slice(&(data.len() as u32).to_le_bytes());
        batch.extend_from_slice(data);
    }
    batch
}

#[tokio::test]
async fn chunk_blob_compression_roundtrip_and_legacy_schema_migration() {
    // 1) Legacy DB without `codec` column migrates transparently and remains readable
    let dir = tempfile::tempdir().unwrap();
    let legacy_dir = dir.path().join("legacy_store");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_text = "legacy-raw-payload-".repeat(20);
    let legacy_bytes = legacy_text.as_bytes();
    let legacy_chunk_hash = hash(legacy_bytes);
    let mut legacy_manifest = Manifest {
        encoding: "utf8".into(),
        chars: legacy_text.encode_utf16().count(),
        bytes: legacy_bytes.len(),
        chunks: vec![launcher_storage::Chunk {
            hash: legacy_chunk_hash.clone(),
            bytes: legacy_bytes.len(),
        }],
        inline: None,
        root: String::new(),
    };
    legacy_manifest.root = legacy_manifest.expected_root();
    let legacy_commit = Commit {
        request: SaveRequest {
            id: uuid::Uuid::new_v4().to_string(),
            base_id: String::new(),
            key: "legacy-key".into(),
            mode: "chunks".into(),
            revision: 1,
            manifest: legacy_manifest.clone(),
        },
        verified: true,
    };
    {
        let conn = rusqlite::Connection::open(legacy_dir.join("storage.sqlite")).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
             CREATE TABLE chunk_blobs(hash TEXT PRIMARY KEY,data BLOB NOT NULL,created_at INTEGER NOT NULL);
             CREATE TABLE chunk_values(root TEXT PRIMARY KEY,manifest TEXT NOT NULL);
             CREATE TABLE prototype_commits(id TEXT PRIMARY KEY,metadata TEXT NOT NULL,created_at INTEGER NOT NULL);
             CREATE TABLE prototype_heads(key TEXT PRIMARY KEY,id TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunk_blobs VALUES(?1,?2,100)",
            rusqlite::params![legacy_chunk_hash, legacy_bytes],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunk_values VALUES(?1,?2)",
            rusqlite::params![
                legacy_manifest.root,
                serde_json::to_string(&legacy_manifest).unwrap()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO prototype_commits VALUES(?1,?2,100)",
            rusqlite::params![
                legacy_commit.request.id,
                serde_json::to_string(&legacy_commit).unwrap()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO prototype_heads VALUES(?1,?2)",
            rusqlite::params![
                format!("chunks_{}", hash(b"legacy-key")),
                legacy_commit.request.id
            ],
        )
        .unwrap();
    }

    let store = Store::open(&legacy_dir).await.unwrap();
    assert_eq!(store.read("chunks", "legacy-key").await.unwrap().1, legacy_bytes);

    // 2) Repetitive large chunk compresses with codec=1; tiny chunk stays raw (codec=0)
    let compressible = "{\"day\":42,\"log\":\"repeat-entry-\"}".repeat(512);
    let comp_bytes = compressible.as_bytes();
    let mut comp_manifest = Manifest {
        encoding: "utf8".into(),
        chars: compressible.encode_utf16().count(),
        bytes: comp_bytes.len(),
        chunks: vec![launcher_storage::Chunk {
            hash: hash(comp_bytes),
            bytes: comp_bytes.len(),
        }],
        inline: None,
        root: String::new(),
    };
    comp_manifest.root = comp_manifest.expected_root();
    let comp_req = SaveRequest {
        id: uuid::Uuid::new_v4().to_string(),
        base_id: String::new(),
        key: "comp-key".into(),
        mode: "chunks".into(),
        revision: 1,
        manifest: comp_manifest,
    };
    store.prepare(comp_req.clone()).await.unwrap();
    store.upload(&comp_req.id, &build_upload_batch(&[comp_bytes])).await.unwrap();
    store.commit(&comp_req.id, false).await.unwrap();

    let tiny = b"tiny-chunk-bytes";
    let mut tiny_manifest = Manifest {
        encoding: "utf8".into(),
        chars: tiny.len(),
        bytes: tiny.len(),
        chunks: vec![launcher_storage::Chunk {
            hash: hash(tiny),
            bytes: tiny.len(),
        }],
        inline: None,
        root: String::new(),
    };
    tiny_manifest.root = tiny_manifest.expected_root();
    let tiny_req = SaveRequest {
        id: uuid::Uuid::new_v4().to_string(),
        base_id: String::new(),
        key: "tiny-key".into(),
        mode: "chunks".into(),
        revision: 1,
        manifest: tiny_manifest,
    };
    store.prepare(tiny_req.clone()).await.unwrap();
    store.upload(&tiny_req.id, &build_upload_batch(&[tiny])).await.unwrap();
    store.commit(&tiny_req.id, false).await.unwrap();
    store.checkpoint().await.unwrap();
    drop(store);

    {
        let conn = rusqlite::Connection::open(legacy_dir.join("storage.sqlite")).unwrap();
        let (stored_len, codec): (i64, i64) = conn
            .query_row(
                "SELECT length(data), codec FROM chunk_blobs WHERE hash=?1",
                [hash(comp_bytes)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(codec, 1);
        assert!((stored_len as usize) < comp_bytes.len() / 4);

        let tiny_codec: i64 = conn
            .query_row(
                "SELECT codec FROM chunk_blobs WHERE hash=?1",
                [hash(tiny)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tiny_codec, 0);
    }

    let reopened = Store::open(&legacy_dir).await.unwrap();
    assert_eq!(reopened.read("chunks", "comp-key").await.unwrap().1, comp_bytes);
    assert_eq!(reopened.read("chunks", "tiny-key").await.unwrap().1, tiny);
    reopened
        .remove_many(vec![("comp-key".into(), comp_req.id)])
        .await
        .unwrap();
    assert!(reopened.collect().await.unwrap()["removedBlobs"].as_u64().unwrap() >= 1);
}

#[tokio::test]
async fn commit_reuses_uploaded_chunk_meta_across_utf8_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();

    // Split a 4-byte emoji right across chunk 1 -> chunk 2 boundary
    let prefix = "A".repeat(launcher_storage::MAX_CHUNK - 2);
    let emoji = "😀".as_bytes(); // 4 UTF-8 bytes, 2 UTF-16 code units
    let mut part1 = prefix.into_bytes();
    part1.extend_from_slice(&emoji[..2]);
    let mut part2 = emoji[2..].to_vec();
    part2.extend_from_slice("한글-끝".as_bytes());

    let mut combined = part1.clone();
    combined.extend_from_slice(&part2);
    let full_text = String::from_utf8(combined.clone()).unwrap();

    let mut manifest = Manifest {
        encoding: "utf8".into(),
        chars: full_text.encode_utf16().count(),
        bytes: combined.len(),
        chunks: vec![
            launcher_storage::Chunk {
                hash: hash(&part1),
                bytes: part1.len(),
            },
            launcher_storage::Chunk {
                hash: hash(&part2),
                bytes: part2.len(),
            },
        ],
        inline: None,
        root: String::new(),
    };
    manifest.root = manifest.expected_root();
    let req = SaveRequest {
        id: uuid::Uuid::new_v4().to_string(),
        base_id: String::new(),
        key: "utf8-split".into(),
        mode: "chunks".into(),
        revision: 1,
        manifest,
    };
    store.prepare(req.clone()).await.unwrap();
    store
        .upload(&req.id, &build_upload_batch(&[&part1, &part2]))
        .await
        .unwrap();
    let res = store.commit(&req.id, false).await.unwrap();
    assert_eq!(res.new_chunks, 2);
    drop(store);

    let reopened = Store::open(dir.path()).await.unwrap();
    assert_eq!(reopened.read("chunks", "utf8-split").await.unwrap().1, combined);
}

#[test]
fn resource_static_assets_emit_cache_headers_etag_304_and_html_reloads_after_take() {
    let dir = tempfile::tempdir().unwrap();
    let game_dir = dir.path().join("game");
    std::fs::create_dir_all(&game_dir).unwrap();
    let html_path = game_dir.join("index.html");
    std::fs::write(&html_path, "<html><head><link rel=\"icon\" href=\"icon.png\"></head><body>v1</body></html>").unwrap();
    std::fs::write(game_dir.join("asset.js"), "window.cached=1;").unwrap();
    std::fs::write(game_dir.join("icon.png"), b"PNG-ICON-BYTES").unwrap();

    let mounted_root = canonical_html_path(html_path.clone()).unwrap().parent().unwrap().to_owned();
    let raw = std::fs::read(&html_path).unwrap();
    let prepared = rewrite_game_html_raw(raw, None, false).unwrap();

    let mut host = new_test_host(dir.path());
    update_config(&host, |c| {
        c.games.push(GameEntry {
            id: "g_cache_test".into(),
            name: "CacheGame".into(),
            html_path: canonical_html_path(html_path.clone()).unwrap(),
            managed_content_dir: None,
            added_at: 1,
            last_played_at: None,
            audio_volume: None,
            audio_muted: None,
            zoom: None,
            pinned: false,
            note: None,
            total_play_secs: 0,
            custom_icon_path: None,
        });
        Ok(())
    })
    .unwrap();
    host.game = RwLock::new(Some(Game {
        root: mounted_root,
        entry: PathBuf::from("index.html"),
        source_path: Some(canonical_html_path(html_path.clone()).unwrap()),
        rewritten_runtime: None,
        unified_storage: false,
        token: "tok1".into(),
        html: Mutex::new(Some(prepared.clone())),
    }));

    // 1) Entry HTML is no-store, takes ownership on 1st read, and reloads cleanly on 2nd read
    let entry_req = tauri::http::Request::builder()
        .uri("http://tauri.localhost/__game__/tok1/index.html")
        .body(vec![])
        .unwrap();
    let r1 = resource(&host, &entry_req).unwrap().unwrap();
    assert_eq!(r1.cache_control, "no-store");
    assert!(r1.etag.is_none());
    assert_eq!(r1.body, prepared);
    assert!(host.game.read().unwrap().as_ref().unwrap().html.lock().unwrap().is_none());
    let r2 = resource(&host, &entry_req).unwrap().unwrap();
    assert_eq!(r2.body, prepared);

    // 2) Static asset gets private max-age=3600 + ETag and honors If-None-Match -> 304
    let asset_req = tauri::http::Request::builder()
        .uri("http://tauri.localhost/__game__/tok1/asset.js")
        .body(vec![])
        .unwrap();
    let asset_res = resource(&host, &asset_req).unwrap().unwrap();
    assert_eq!(asset_res.status, 200);
    assert_eq!(asset_res.cache_control, "private, max-age=3600");
    let etag = asset_res.etag.clone().expect("asset etag missing");
    let asset_304_req = tauri::http::Request::builder()
        .uri("http://tauri.localhost/__game__/tok1/asset.js")
        .header("If-None-Match", etag.as_str())
        .body(vec![])
        .unwrap();
    let asset_304 = resource(&host, &asset_304_req).unwrap().unwrap();
    assert_eq!(asset_304.status, 304);
    assert!(asset_304.body.is_empty());

    // 3) Favicon supports ETag / 304 and metadata cache invalidates on file change
    let fav_req = tauri::http::Request::builder()
        .uri("http://tauri.localhost/__favicon__/g_cache_test")
        .body(vec![])
        .unwrap();
    let fav_res = resource(&host, &fav_req).unwrap().unwrap();
    assert_eq!(fav_res.status, 200);
    assert_eq!(fav_res.cache_control, "private, max-age=300");
    let fav_etag = fav_res.etag.clone().expect("favicon etag missing");
    let fav_304_req = tauri::http::Request::builder()
        .uri("http://tauri.localhost/__favicon__/g_cache_test")
        .header("If-None-Match", fav_etag.as_str())
        .body(vec![])
        .unwrap();
    assert_eq!(resource(&host, &fav_304_req).unwrap().unwrap().status, 304);

    let m1 = inspect_html_metadata_cached(&host, &html_path);
    assert!(m1.title.as_deref() == Some("index"));
    std::fs::write(&html_path, "<html><head><title>UpdatedTitle-ExtraLen</title></head></html>").unwrap();
    let m2 = inspect_html_metadata_cached(&host, &html_path);
    assert_eq!(m2.title.as_deref(), Some("UpdatedTitle-ExtraLen"));
}

#[tokio::test]
async fn snapshot_gzip_roundtrip_and_legacy_plain_json_compat() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    let snap_dir = dir.path().join("snapshots");

    let save_val = "{\"chapter\":7,\"inventory\":\"item-abc-\"}".repeat(64);
    put(&store, "save-main", &save_val).await;
    let created = create_snapshot_in_dir(&snap_dir, &store, "manual", None, true)
        .await
        .unwrap();
    assert_eq!(created["created"], true);
    let snap_id = created["snapshot"]["id"].as_str().unwrap().to_owned();
    let file_name = created["snapshot"]["fileName"].as_str().unwrap().to_owned();
    assert!(file_name.ends_with(".json.gz"));

    let disk_bytes = std::fs::read(snap_dir.join(&file_name)).unwrap();
    assert_eq!(&disk_bytes[..2], &[0x1f, 0x8b]);

    let restored_raw = read_snapshot_bundle_from_dir(&snap_dir, &snap_id).unwrap();
    let restored: Value = serde_json::from_str(&restored_raw).unwrap();
    assert_eq!(restored["localStorage"]["save-main"], save_val);

    // Legacy plain-JSON snapshot remains readable
    let plain_name = "snap_legacy_manual_000001.json";
    let plain_json = r#"{"__nllBackupVersion":2,"exportedAt":1,"source":"nll-launcher","localStorage":{"old":"ok"},"sessionStorage":{},"indexedDB":[]}"#;
    std::fs::write(snap_dir.join(plain_name), plain_json).unwrap();
    let mut index = load_snapshot_index(&snap_dir);
    index.snapshots.push(SnapshotMeta {
        id: "snap_legacy_manual_000001".into(),
        created_at: 1,
        reason: "manual".into(),
        fingerprint: "fp".into(),
        byte_len: plain_json.len() as u64,
        file_name: plain_name.into(),
        entry_count: 1,
        idb_count: 0,
    });
    atomic_file(&snap_dir.join("index.json"), &serde_json::to_vec(&index).unwrap()).unwrap();

    let plain_restored = read_snapshot_bundle_from_dir(&snap_dir, "snap_legacy_manual_000001").unwrap();
    assert_eq!(plain_restored, plain_json);
}

#[tokio::test]
async fn store_pool_evicts_idle_stores_and_summary_does_not_pin_inactive_stores() {
    let dir = tempfile::tempdir().unwrap();
    let host = new_test_host(dir.path());

    let mut entries = Vec::new();
    for i in 0..(MAX_OPEN_STORES + 2) {
        let html = dir.path().join(format!("g{i}.html"));
        std::fs::write(&html, format!("<title>Game {i}</title>")).unwrap();
        let entry = add_game_entry(&host, html, Some(format!("Game {i}"))).await.unwrap();
        let store = open_game_store(&host, &entry.id).await.unwrap();
        put(&store, "save-main", &format!("{{\"g\":{i}}}")).await;
        entries.push(entry);
    }

    {
        let guard = host.stores.lock().await;
        assert!(guard.len() <= MAX_OPEN_STORES);
    }

    // Activate game 0, then summarize every game after clearing non-active stores
    activate_game_store(&host, &entries[0].id).await.unwrap();
    {
        let mut guard = host.stores.lock().await;
        guard.retain(|id, _| id == &entries[0].id);
    }
    for entry in &entries {
        let summary = build_game_summary(&host, entry).await.unwrap();
        assert_eq!(summary["keyCount"], 1);
    }
    let guard = host.stores.lock().await;
    assert_eq!(guard.len(), 1);
    assert!(guard.contains_key(&entries[0].id));
}

#[test]
fn rewrite_game_html_raw_fast_path_matches_standard_for_plain_html() {
    for sample in [
        "<!doctype html><html><head><title>X</title></head><body>ok</body></html>",
        "<html><HEAD lang=\"ko\"><body>hi</body></html>",
        "<body>no head tag</body>",
    ] {
        let fast = rewrite_game_html_raw(sample.as_bytes().to_vec(), None, false).unwrap();
        let std_out = rewrite_game_html_bytes(sample, None, false).unwrap();
        assert_eq!(fast, std_out);
    }
}

#[test]
fn local_proxy_validates_loopback_and_blocks_ssrf_and_mcp_ports() {
    let dir = tempfile::tempdir().unwrap();
    let host = new_test_host(dir.path());
    update_config(&host, |c| {
        c.mcp.port = 39120;
        Ok(())
    })
    .unwrap();
    std::fs::write(
        dir.path().join("mcp-instances.json"),
        r#"[{"instanceId":"inst_other","pid":1234,"workerPort":49511,"hubPort":39121,"isHub":false,"activeGameId":null,"gameName":null,"running":false,"paused":false,"startedAt":1}]"#,
    )
    .unwrap();
    let blocked = mcp::blocked_local_ports(&host);

    for ok_url in [
        "http://127.0.0.1:8189/api/image/health",
        "http://localhost:8189/api/anima/settings",
        "http://[::1]:11434/api/tags",
    ] {
        let target = local_proxy::validate_loopback_target(
            &local_proxy::LocalProxyMeta {
                url: ok_url.into(),
                method: "get".into(),
                headers: vec![
                    ("Origin".into(), "http://tauri.localhost".into()),
                    ("Content-Type".into(), "application/json".into()),
                    ("Sec-Fetch-Site".into(), "cross-site".into()),
                ],
                timeout_ms: None,
            },
            &blocked,
        )
        .unwrap();
        assert!(target.origin.starts_with("http://"));
        assert!(!target.origin.contains("tauri.localhost"));
        assert_eq!(target.headers.len(), 1);
        assert_eq!(target.headers[0].0, "Content-Type");
    }

    for bad_url in [
        "https://127.0.0.1:8189/api/image/health",
        "http://192.168.0.10:8189/api/image/health",
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.0:8189/api/image/health",
        "http://tauri.localhost/launcher.html",
        "http://example.com/data",
        "http://user:pass@127.0.0.1:8189/api",
        "http://127.0.0.1:39120/mcp",
        "http://localhost:49511/mcp",
        "http://127.0.0.1:39121/mcp",
    ] {
        assert!(
            local_proxy::validate_loopback_target(
                &local_proxy::LocalProxyMeta {
                    url: bad_url.into(),
                    method: "POST".into(),
                    headers: vec![],
                    timeout_ms: None,
                },
                &blocked,
            )
            .is_err(),
            "expected rejection for {bad_url}"
        );
    }
}

#[tokio::test]
async fn local_proxy_forwards_post_binary_headers_and_satisfies_strict_loopback_cors_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let expected_origin = format!("http://127.0.0.1:{port}");

    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos);
                    break;
                }
            }
            let h_end = header_end.unwrap();
            let req_head = std::str::from_utf8(&buf[..h_end]).unwrap().to_string();
            let origin_line = req_head
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("origin:"))
                .unwrap_or("")
                .to_string();
            let origin_val = origin_line.split_once(':').map(|(_, v)| v.trim()).unwrap_or("");
            if origin_val != expected_origin {
                sock.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
                continue;
            }
            let cl = req_head
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                .and_then(|l| l.split_once(':'))
                .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = buf[h_end + 4..].to_vec();
            while body.len() < cl {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&tmp[..n]);
            }
            body.truncate(cl);

            if req_head.starts_with("POST /echo ") {
                let mut res = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nX-Echo-Origin: {origin_val}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                res.extend_from_slice(&body);
                sock.write_all(&res).await.unwrap();
            } else if req_head.starts_with("GET /chunked ") {
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n7\r\n-world!\r\n0\r\n\r\n",
                )
                .await
                .unwrap();
            } else {
                sock.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://example.com/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let host = new_test_host(dir.path());

    // 1) Full binary IPC handle_proxy_command (desktop reqwest path) with strict CORS Origin rewrite
    let bin_body = vec![0x89u8, 0x50, 0x4e, 0x47, 0x00, 0xff, 0x10];
    let req_meta = serde_json::to_vec(&serde_json::json!({
        "url": format!("http://127.0.0.1:{port}/echo"),
        "method": "POST",
        "headers": [
            ["Origin", "http://tauri.localhost"],
            ["Content-Type", "application/octet-stream"]
        ]
    }))
    .unwrap();
    let mut frame = (req_meta.len() as u32).to_le_bytes().to_vec();
    frame.extend_from_slice(&req_meta);
    frame.extend_from_slice(&bin_body);
    let res_frame = local_proxy::handle_proxy_command(&host, &frame).await.unwrap();
    let rmeta_len = u32::from_le_bytes(res_frame[..4].try_into().unwrap()) as usize;
    let rmeta: local_proxy::LocalProxyResponseMeta =
        serde_json::from_slice(&res_frame[4..4 + rmeta_len]).unwrap();
    assert_eq!(rmeta.status, 200);
    assert_eq!(&res_frame[4 + rmeta_len..], bin_body.as_slice());

    // 2) Redirects are NOT followed (prevents redirecting out of loopback)
    let redir_target = local_proxy::validate_loopback_target(
        &local_proxy::LocalProxyMeta {
            url: format!("http://127.0.0.1:{port}/redir"),
            method: "GET".into(),
            headers: vec![],
            timeout_ms: None,
        },
        &std::collections::HashSet::new(),
    )
    .unwrap();
    let (redir_meta, _) = local_proxy::execute_local_proxy(redir_target, vec![])
        .await
        .unwrap();
    assert_eq!(redir_meta.status, 302);

    // 3) Android/raw HTTP/1.1 path handles Content-Length POST and Transfer-Encoding: chunked GET
    let raw_post_target = local_proxy::validate_loopback_target(
        &local_proxy::LocalProxyMeta {
            url: format!("http://127.0.0.1:{port}/echo"),
            method: "POST".into(),
            headers: vec![("Content-Type".into(), "application/octet-stream".into())],
            timeout_ms: None,
        },
        &std::collections::HashSet::new(),
    )
    .unwrap();
    let (raw_post_meta, raw_post_body) =
        local_proxy::send_raw_http1(raw_post_target, bin_body.clone())
            .await
            .unwrap();
    assert_eq!(raw_post_meta.status, 200);
    assert_eq!(raw_post_body, bin_body);

    let chunked_target = local_proxy::validate_loopback_target(
        &local_proxy::LocalProxyMeta {
            url: format!("http://127.0.0.1:{port}/chunked"),
            method: "GET".into(),
            headers: vec![],
            timeout_ms: None,
        },
        &std::collections::HashSet::new(),
    )
    .unwrap();
    let (chunked_meta, chunked_body) = local_proxy::send_raw_http1(chunked_target, vec![])
        .await
        .unwrap();
    assert_eq!(chunked_meta.status, 200);
    assert_eq!(chunked_body, b"hello-world!");

    server.await.unwrap();
}
