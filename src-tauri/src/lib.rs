use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use launcher_storage::{Commit, CommitResult, Prepared, Result, SaveRequest, Store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{Emitter, Manager};
#[cfg(desktop)]
use tauri_plugin_dialog::DialogExt;
#[cfg(target_os = "android")]
use tauri_plugin_nll_android::NllAndroidExt;
use tauri_plugin_opener::OpenerExt;

mod local_proxy;
mod mcp;
mod updater;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WindowBounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    #[serde(default)]
    maximized: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GameEntry {
    id: String,
    name: String,
    html_path: PathBuf,
    #[serde(default)]
    managed_content_dir: Option<PathBuf>,
    #[serde(default)]
    added_at: u64,
    #[serde(default)]
    last_played_at: Option<u64>,
    #[serde(default)]
    audio_volume: Option<u8>,
    #[serde(default)]
    audio_muted: Option<bool>,
    #[serde(default)]
    zoom: Option<f64>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    total_play_secs: u64,
    #[serde(default)]
    custom_icon_path: Option<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(default = "default_config_version")]
    version: u32,
    #[serde(default)]
    games: Vec<GameEntry>,
    #[serde(default)]
    selected_game_id: Option<String>,
    #[serde(default)]
    auto_launch_game_id: Option<String>,
    #[serde(default)]
    debug_mode: bool,
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    audio_volume: Option<u8>,
    #[serde(default)]
    audio_muted: bool,
    #[serde(default)]
    window_bounds: Option<WindowBounds>,
    #[serde(default)]
    onboarding_seen: bool,
    #[serde(default)]
    in_game_guide_seen: bool,
    #[serde(default)]
    advanced_mode: bool,
    #[serde(default = "default_true")]
    auto_check_updates: bool,
    #[serde(default)]
    skipped_update_version: Option<String>,
    #[serde(default)]
    mcp: mcp::McpConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: default_config_version(),
            games: Vec::new(),
            selected_game_id: None,
            auto_launch_game_id: None,
            debug_mode: false,
            theme: None,
            audio_volume: None,
            audio_muted: false,
            window_bounds: None,
            onboarding_seen: false,
            in_game_guide_seen: false,
            advanced_mode: false,
            auto_check_updates: true,
            skipped_update_version: None,
            mcp: mcp::McpConfig::default(),
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotMeta {
    id: String,
    created_at: u64,
    reason: String,
    fingerprint: String,
    byte_len: u64,
    file_name: String,
    entry_count: usize,
    idb_count: usize,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotIndex {
    #[serde(default)]
    snapshots: Vec<SnapshotMeta>,
    #[serde(default)]
    last_fingerprint: Option<String>,
}

const SESSION_KEY_PREFIX: &str = "__nll_session__:";
const MAX_GAME_HTML_BYTES: usize = 512 * 1024 * 1024;
const LEGACY_APP_IDENTIFIER: &str = "io.wayward.tavern.launcher";
const CURRENT_APP_IDENTIFIER: &str = "io.nll.launcher";

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(error)?;
    for entry in std::fs::read_dir(src).map_err(error)? {
        let entry = entry.map_err(error)?;
        let ty = entry.file_type().map_err(error)?;
        let src_path = entry.path();
        let name = entry.file_name();
        let dst_path = dst.join(&name);
        if ty.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if ty.is_file() {
            let s_name = name.to_string_lossy();
            if s_name.ends_with(".running.lock") || s_name == "mcp-instances.lock" || s_name == "launcher-config.lock" {
                continue;
            }
            std::fs::copy(&src_path, &dst_path).map_err(error)?;
        }
    }
    Ok(())
}

fn migrate_legacy_dir_pair(legacy_dir: &Path, new_dir: &Path) -> Result<bool> {
    if new_dir.join("launcher-config.json").exists() || new_dir.join("games").is_dir() {
        return Ok(false);
    }
    if !legacy_dir.is_dir()
        || (!legacy_dir.join("launcher-config.json").is_file() && !legacy_dir.join("games").is_dir())
    {
        return Ok(false);
    }

    if let Some(parent) = new_dir.parent() {
        std::fs::create_dir_all(parent).map_err(error)?;
    }
    if new_dir.is_dir() {
        let _ = std::fs::remove_dir(new_dir);
    }
    if std::fs::rename(legacy_dir, new_dir).is_err() {
        copy_dir_recursive(legacy_dir, new_dir)?;
    }

    let cfg_path = new_dir.join("launcher-config.json");
    if cfg_path.is_file() {
        if let Ok(raw) = std::fs::read(&cfg_path)
            && let Ok(mut cfg) = serde_json::from_slice::<Config>(&raw)
        {
            let clean_legacy = strip_windows_prefix(legacy_dir.to_path_buf());
            let clean_new = strip_windows_prefix(new_dir.to_path_buf());
            let mut changed = false;
            for g in &mut cfg.games {
                if let Some(icon_path) = g.custom_icon_path.clone() {
                    let clean_icon = strip_windows_prefix(icon_path);
                    if let Ok(rel) = clean_icon.strip_prefix(&clean_legacy) {
                        g.custom_icon_path = Some(clean_new.join(rel));
                        changed = true;
                    } else if let Ok(rel) = clean_icon.strip_prefix(legacy_dir) {
                        g.custom_icon_path = Some(clean_new.join(rel));
                        changed = true;
                    }
                }
            }
            if changed {
                let bytes = serde_json::to_vec_pretty(&cfg).map_err(error)?;
                atomic_file(&cfg_path, &bytes)?;
            }
        }
    }
    Ok(true)
}

fn default_config_version() -> u32 {
    2
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const MAX_OPEN_STORES: usize = 2;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const MAX_OPEN_STORES: usize = 4;

struct Game {
    root: PathBuf,
    entry: PathBuf,
    source_path: Option<PathBuf>,
    rewritten_runtime: Option<String>,
    unified_storage: bool,
    token: String,
    html: Mutex<Option<Vec<u8>>>,
}

#[derive(Clone)]
struct CachedHtmlMeta {
    len: u64,
    modified_nanos: u128,
    meta: HtmlMeta,
}

struct Host {
    directory: PathBuf,
    stores: tokio::sync::Mutex<HashMap<String, Arc<Store>>>,
    store_order: Mutex<VecDeque<String>>,
    active_store: RwLock<Option<(String, Arc<Store>)>>,
    config: RwLock<Config>,
    html_meta_cache: RwLock<HashMap<PathBuf, CachedHtmlMeta>>,
    game: RwLock<Option<Game>>,
    running_lock: RwLock<Option<(String, std::fs::File)>>,
    mcp: Arc<mcp::McpRuntime>,
    cli_mcp: bool,
    cli_launch_game_id: Option<String>,
    closing: AtomicBool,
    testing: bool,
}

#[derive(Clone)]
enum FaviconKind {
    DataUri(String),
    File(PathBuf),
    None,
}

#[derive(Clone)]
struct HtmlMeta {
    title: Option<String>,
    favicon: FaviconKind,
    favicon_source: String,
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn valid_game_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn new_game_id() -> String {
    format!("g_{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

fn strip_windows_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn canonical_html_path(path: PathBuf) -> Result<PathBuf> {
    let path = strip_windows_prefix(path.canonicalize().map_err(error)?);
    if !path.is_file()
        || !matches!(
            path.extension()
                .and_then(|v| v.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "html" | "htm"
        )
    {
        return Err("HTML 게임 파일을 선택해 주세요.".into());
    }
    Ok(path)
}

fn atomic_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Invalid output path")?)
        .map_err(error)?;
    file.write_all(bytes).map_err(error)?;
    file.as_file().sync_all().map_err(error)?;
    file.persist(path).map_err(error)?;
    Ok(())
}

fn open_exclusive_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    opts.open(path)
}

fn release_game_lock(host: &Host) {
    if let Ok(mut guard) = host.running_lock.write() {
        *guard = None;
    }
}

fn acquire_game_lock(host: &Host, game_id: &str) -> Result<()> {
    if let Ok(guard) = host.running_lock.read()
        && let Some((held_id, _)) = guard.as_ref()
        && held_id == game_id
    {
        return Ok(());
    }
    release_game_lock(host);
    let dir = game_store_dir(host, game_id)?;
    std::fs::create_dir_all(&dir).map_err(error)?;
    let lock_path = dir.join(".running.lock");
    let file = open_exclusive_lock_file(&lock_path)
        .map_err(|_| "이 게임 프로필은 다른 실행기 창에서 이미 실행 중입니다.".to_owned())?;
    let mut guard = host.running_lock.write().map_err(error)?;
    *guard = Some((game_id.to_owned(), file));
    Ok(())
}

fn is_game_locked_elsewhere(host: &Host, game_id: &str) -> bool {
    if let Ok(guard) = host.running_lock.read()
        && let Some((held_id, _)) = guard.as_ref()
        && held_id == game_id
    {
        return false;
    }
    let Ok(lock_path) = game_store_dir(host, game_id).map(|d| d.join(".running.lock")) else {
        return false;
    };
    if !lock_path.exists() {
        return false;
    }
    open_exclusive_lock_file(&lock_path).is_err()
}

fn ensure_not_locked_elsewhere(host: &Host, game_id: &str) -> Result<()> {
    if is_game_locked_elsewhere(host, game_id) {
        return Err("이 게임 프로필은 다른 실행기 창에서 실행 중이라 변경할 수 없습니다.".into());
    }
    Ok(())
}

fn update_config<F, R>(host: &Host, mut f: F) -> Result<R>
where
    F: FnMut(&mut Config) -> Result<R>,
{
    let lock_path = host.directory.join("launcher-config.lock");
    let mut _lock_file = None;
    for attempt in 0..50 {
        match open_exclusive_lock_file(&lock_path) {
            Ok(file) => {
                _lock_file = Some(file);
                break;
            }
            Err(_) if attempt < 49 => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(e) => return Err(format!("설정 파일 잠금 획득 실패: {e}")),
        }
    }
    let cfg_path = host.directory.join("launcher-config.json");
    let mut latest: Config = if cfg_path.is_file() {
        serde_json::from_slice(&std::fs::read(&cfg_path).map_err(error)?).unwrap_or_default()
    } else {
        host.config.read().map_err(error)?.clone()
    };
    if latest.version < 2 {
        latest.version = 2;
    }
    let result = f(&mut latest)?;
    atomic_file(
        &cfg_path,
        &serde_json::to_vec_pretty(&latest).map_err(error)?,
    )?;
    *host.config.write().map_err(error)? = latest;
    Ok(result)
}

fn save_config(host: &Host, config: &Config) -> Result<()> {
    let snapshot = config.clone();
    update_config(host, move |dst| {
        *dst = snapshot.clone();
        Ok(())
    })
}

fn sync_config_from_disk(host: &Host) -> Result<Config> {
    let cfg_path = host.directory.join("launcher-config.json");
    if !cfg_path.is_file() {
        return Ok(host.config.read().map_err(error)?.clone());
    }
    let current_selected = host
        .config
        .read()
        .map_err(error)?
        .selected_game_id
        .clone();
    let mut disk: Config =
        serde_json::from_slice(&std::fs::read(&cfg_path).map_err(error)?).unwrap_or_default();
    if disk.version < 2 {
        disk.version = 2;
    }
    if let Some(sel) = current_selected
        && disk.games.iter().any(|g| g.id == sel)
    {
        disk.selected_game_id = Some(sel);
    } else if disk.selected_game_id.is_none() {
        disk.selected_game_id = disk.games.first().map(|g| g.id.clone());
    }
    *host.config.write().map_err(error)? = disk.clone();
    Ok(disk)
}

fn game_store_dir(host: &Host, game_id: &str) -> Result<PathBuf> {
    if !valid_game_id(game_id) {
        return Err("Invalid game identifier".into());
    }
    Ok(host.directory.join("games").join(game_id))
}

fn current_game_id(host: &Host) -> Result<String> {
    host.active_store
        .read()
        .map_err(error)?
        .as_ref()
        .map(|(id, _)| id.clone())
        .ok_or_else(|| "선택된 게임이 없습니다.".to_owned())
}

fn touch_store_lru(host: &Host, game_id: &str) {
    if let Ok(mut order) = host.store_order.lock() {
        order.retain(|id| id != game_id);
        order.push_back(game_id.to_owned());
    }
}

async fn open_game_store(host: &Host, game_id: &str) -> Result<Arc<Store>> {
    if !valid_game_id(game_id) {
        return Err("Invalid game identifier".into());
    }
    let mut evicted: Vec<Arc<Store>> = Vec::new();
    let result = {
        let mut guard = host.stores.lock().await;
        if let Some(store) = guard.get(game_id) {
            touch_store_lru(host, game_id);
            return Ok(store.clone());
        }
        let dir = game_store_dir(host, game_id)?;
        std::fs::create_dir_all(&dir).map_err(error)?;
        let store = Arc::new(Store::open(&dir).await?);
        guard.insert(game_id.to_owned(), store.clone());
        touch_store_lru(host, game_id);

        if guard.len() > MAX_OPEN_STORES {
            let active_id = host
                .active_store
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|(id, _)| id.clone()));
            let locked_id = host
                .running_lock
                .read()
                .ok()
                .and_then(|g| g.as_ref().map(|(id, _)| id.clone()));
            if let Ok(mut order) = host.store_order.lock() {
                let mut idx = 0usize;
                while guard.len() > MAX_OPEN_STORES && idx < order.len() {
                    let candidate = &order[idx];
                    if candidate == game_id
                        || active_id.as_deref() == Some(candidate.as_str())
                        || locked_id.as_deref() == Some(candidate.as_str())
                    {
                        idx += 1;
                        continue;
                    }
                    let victim = order.remove(idx).unwrap();
                    if let Some(s) = guard.remove(&victim) {
                        evicted.push(s);
                    }
                }
            }
        }
        store
    };
    for old in evicted {
        let _ = old.checkpoint().await;
    }
    Ok(result)
}

async fn activate_game_store(host: &Host, game_id: &str) -> Result<Arc<Store>> {
    let store = open_game_store(host, game_id).await?;
    *host.active_store.write().map_err(error)? = Some((game_id.to_owned(), store.clone()));
    Ok(store)
}

fn current_store(host: &Host) -> Result<Arc<Store>> {
    host.active_store
        .read()
        .map_err(error)?
        .as_ref()
        .map(|(_, s)| s.clone())
        .ok_or_else(|| "선택된 게임이 없습니다.".to_owned())
}

fn current_game_entry(host: &Host) -> Result<GameEntry> {
    let config = host.config.read().map_err(error)?;
    let id = config
        .selected_game_id
        .as_deref()
        .ok_or("선택된 게임이 없습니다.")?;
    config
        .games
        .iter()
        .find(|g| g.id == id)
        .cloned()
        .ok_or_else(|| "선택된 게임을 목록에서 찾지 못했습니다.".to_owned())
}

fn decode_basic_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let Some(rel_idx) = lower[pos..].find(name) else {
            return None;
        };
        let idx = pos + rel_idx;
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric() && bytes[idx - 1] != b'-';
        let after = idx + name.len();
        if before_ok {
            let rest_lower = lower[after..].trim_start();
            let ws_len = lower[after..].len() - rest_lower.len();
            if rest_lower.starts_with('=') {
                let val_start = after + ws_len + 1;
                let rest = tag[val_start..].trim_start();
                if let Some(first) = rest.chars().next() {
                    if first == '"' || first == '\'' {
                        let inner = &rest[1..];
                        if let Some(end) = inner.find(first) {
                            return Some(inner[..end].trim().to_owned());
                        }
                    } else {
                        let end = rest
                            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                            .unwrap_or(rest.len());
                        return Some(rest[..end].trim().to_owned());
                    }
                }
            }
        }
        pos = after;
    }
    None
}

fn inspect_html_metadata(html_path: &Path) -> HtmlMeta {
    let fallback_title = html_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(ToOwned::to_owned);
    let Ok(mut file) = std::fs::File::open(html_path) else {
        return HtmlMeta {
            title: fallback_title,
            favicon: FaviconKind::None,
            favicon_source: "파일 없음".into(),
        };
    };
    let mut buf = vec![0u8; 64 * 1024];
    let n = file.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    let head = String::from_utf8_lossy(&buf);
    let lower = head.to_ascii_lowercase();

    let title = lower.find("<title").and_then(|start| {
        let open_end = lower[start..].find('>')? + start + 1;
        let close = lower[open_end..].find("</title>")? + open_end;
        let raw = decode_basic_entities(head[open_end..close].trim());
        if raw.is_empty() { None } else { Some(raw) }
    });

    let mut favicon = FaviconKind::None;
    let mut favicon_source = "없음 (이니셜 폴백)".to_owned();
    let root = html_path.parent().and_then(|p| p.canonicalize().ok());

    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("<link") {
        let start = cursor + rel;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag = &head[start..=start + end_rel];
        cursor = start + end_rel + 1;

        let rel_attr = extract_attr(tag, "rel")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_icon = rel_attr
            .split_whitespace()
            .any(|token| token == "icon" || token == "shortcut" || token == "apple-touch-icon");
        if !is_icon {
            continue;
        }
        let Some(raw_href) = extract_attr(tag, "href") else {
            continue;
        };
        let href = decode_basic_entities(raw_href.trim());
        if href.is_empty() {
            continue;
        }
        if href.to_ascii_lowercase().starts_with("data:image/") {
            if href.len() <= 262_144 {
                favicon = FaviconKind::DataUri(href);
                favicon_source = "<link rel=\"icon\"> (data URI)".into();
                break;
            }
            continue;
        }
        if href.contains("://") || href.starts_with("//") {
            continue;
        }
        if let Some(root_dir) = &root {
            let clean = href
                .split(&['?', '#'][..])
                .next()
                .unwrap_or("")
                .trim_start_matches("./")
                .trim_start_matches('/');
            if clean.is_empty() || clean.contains('\\') {
                continue;
            }
            let rel_path = Path::new(clean);
            if rel_path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            {
                continue;
            }
            if let Ok(resolved) = root_dir.join(rel_path).canonicalize()
                && resolved.starts_with(root_dir)
                && resolved.is_file()
                && resolved.metadata().map(|m| m.len() <= 2 * 1024 * 1024).unwrap_or(false)
            {
                favicon_source = format!("<link rel=\"icon\"> ({clean})");
                favicon = FaviconKind::File(resolved);
                break;
            }
        }
    }

    if matches!(favicon, FaviconKind::None)
        && let Some(root_dir) = &root
    {
        for name in ["favicon.ico", "favicon.png", "favicon.svg", "icon.png"] {
            if let Ok(resolved) = root_dir.join(name).canonicalize()
                && resolved.starts_with(root_dir)
                && resolved.is_file()
                && resolved.metadata().map(|m| m.len() <= 2 * 1024 * 1024).unwrap_or(false)
            {
                favicon_source = format!("{name} (게임 폴더)");
                favicon = FaviconKind::File(resolved);
                break;
            }
        }
    }

    HtmlMeta {
        title: title.or(fallback_title),
        favicon,
        favicon_source,
    }
}

fn file_stamp(meta: &std::fs::Metadata) -> (u64, u128) {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (meta.len(), modified)
}

fn inspect_html_metadata_cached(host: &Host, html_path: &Path) -> HtmlMeta {
    let stamp = std::fs::metadata(html_path).ok().map(|m| file_stamp(&m));
    if let Some((len, modified_nanos)) = stamp
        && let Ok(cache) = host.html_meta_cache.read()
        && let Some(cached) = cache.get(html_path)
        && cached.len == len
        && cached.modified_nanos == modified_nanos
    {
        let icon_ok = match &cached.meta.favicon {
            FaviconKind::File(p) => p.is_file(),
            _ => true,
        };
        if icon_ok {
            return cached.meta.clone();
        }
    }
    let meta = inspect_html_metadata(html_path);
    if let Some((len, modified_nanos)) = stamp
        && let Ok(mut cache) = host.html_meta_cache.write()
    {
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(
            html_path.to_path_buf(),
            CachedHtmlMeta {
                len,
                modified_nanos,
                meta: meta.clone(),
            },
        );
    }
    meta
}

fn suggest_game_name(html_path: &Path) -> String {
    let meta = inspect_html_metadata(html_path);
    meta.title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| {
            html_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("HTML 게임")
                .to_owned()
        })
}

async fn add_game_entry(host: &Host, path: PathBuf, name: Option<String>) -> Result<GameEntry> {
    let path = canonical_html_path(path)?;
    let chosen_name = name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| suggest_game_name(&path));
    let entry = update_config(host, |config| {
        let mut candidate = new_game_id();
        while config.games.iter().any(|g| g.id == candidate) {
            candidate = new_game_id();
        }
        let entry = GameEntry {
            id: candidate.clone(),
            name: chosen_name.clone(),
            html_path: path.clone(),
            managed_content_dir: None,
            added_at: now_secs(),
            last_played_at: None,
            audio_volume: None,
            audio_muted: None,
            zoom: None,
            pinned: false,
            note: None,
            total_play_secs: 0,
            custom_icon_path: None,
        };
        config.games.insert(0, entry.clone());
        config.selected_game_id = Some(candidate);
        Ok(entry)
    })?;
    activate_game_store(host, &entry.id).await?;
    Ok(entry)
}

async fn ensure_cli_game(host: &Host, path: PathBuf) -> Result<String> {
    let path = canonical_html_path(path)?;
    let existing = {
        let config = host.config.read().map_err(error)?;
        config
            .games
            .iter()
            .find(|g| g.html_path == path)
            .map(|g| g.id.clone())
    };
    if let Some(id) = existing {
        update_config(host, |config| {
            config.selected_game_id = Some(id.clone());
            Ok(())
        })?;
        activate_game_store(host, &id).await?;
        Ok(id)
    } else {
        Ok(add_game_entry(host, path, None).await?.id)
    }
}

async fn build_game_summary(host: &Host, entry: &GameEntry) -> Result<Value> {
    let exists = entry.html_path.is_file();
    let meta = if exists {
        inspect_html_metadata_cached(host, &entry.html_path)
    } else {
        HtmlMeta {
            title: None,
            favicon: FaviconKind::None,
            favicon_source: "파일 없음".into(),
        }
    };
    let has_custom_icon = entry
        .custom_icon_path
        .as_ref()
        .is_some_and(|p| p.is_file());
    let favicon_url = if has_custom_icon {
        Some(format!("/__favicon__/{}", entry.id))
    } else {
        match &meta.favicon {
            FaviconKind::DataUri(uri) => Some(uri.clone()),
            FaviconKind::File(_) => Some(format!("/__favicon__/{}", entry.id)),
            FaviconKind::None => None,
        }
    };
    let favicon_source = if has_custom_icon {
        "사용자 지정 아이콘".to_owned()
    } else {
        meta.favicon_source
    };

    let store_dir = game_store_dir(host, &entry.id)?;
    let db_exists = store_dir.join("storage.sqlite").is_file();
    let (key_count, session_key_count, total_bytes) = if db_exists {
        let open_store = host.stores.lock().await.get(&entry.id).cloned();
        if let Some(store) = open_store {
            let heads = store.list().await?;
            let mut count = 0usize;
            let mut session_count = 0usize;
            let mut bytes = 0usize;
            for h in heads {
                if h.request.mode == "chunks" && !h.request.key.starts_with("__import_") {
                    if h.request.key.starts_with(SESSION_KEY_PREFIX) {
                        session_count += 1;
                    } else {
                        count += 1;
                    }
                    bytes += h.request.manifest.bytes;
                }
            }
            (count, session_count, bytes)
        } else {
            Store::summarize_path(&store_dir, SESSION_KEY_PREFIX).await?
        }
    } else {
        (0, 0, 0)
    };

    Ok(json!({
        "id": entry.id,
        "name": entry.name,
        "htmlPath": entry.html_path,
        "exists": exists,
        "addedAt": entry.added_at,
        "lastPlayedAt": entry.last_played_at,
        "keyCount": key_count,
        "sessionKeyCount": session_key_count,
        "totalBytes": total_bytes,
        "faviconUrl": favicon_url,
        "faviconSource": favicon_source,
        "dbPath": game_store_dir(host, &entry.id)?.join("storage.sqlite"),
        "runningElsewhere": is_game_locked_elsewhere(host, &entry.id),
        "audioVolume": entry.audio_volume.map(|v| v.min(100)),
        "audioMuted": entry.audio_muted,
        "zoom": entry.zoom,
        "pinned": entry.pinned,
        "note": entry.note,
        "totalPlaySecs": entry.total_play_secs,
        "hasCustomIcon": has_custom_icon,
    }))
}

#[tauri::command]
async fn app_info(host: tauri::State<'_, Arc<Host>>) -> Result<Value> {
    let config = sync_config_from_disk(&host)?;
    let mut game_summaries = Vec::with_capacity(config.games.len());
    for entry in &config.games {
        game_summaries.push(build_game_summary(&host, entry).await?);
    }

    let (active_game_id, heads) = if let Some(id) = &config.selected_game_id {
        if config.games.iter().any(|g| &g.id == id) {
            let store = activate_game_store(&host, id).await?;
            (Some(id.clone()), store.list().await?)
        } else {
            (None, vec![])
        }
    } else {
        (None, vec![])
    };

    let control = if host.testing {
        std::fs::read(host.directory.join("test-control.json"))
            .ok()
            .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
            .unwrap_or_default()
    } else {
        Value::Null
    };

    let active_db_path = active_game_id
        .as_deref()
        .and_then(|id| game_store_dir(&host, id).ok())
        .map(|d| d.join("storage.sqlite"));
    let active_game = active_game_id
        .as_deref()
        .and_then(|id| config.games.iter().find(|g| g.id == id));

    Ok(json!({
        "config": {
            "version": config.version,
            "selectedGameId": active_game_id,
            "autoLaunchGameId": config.auto_launch_game_id,
            "debugMode": config.debug_mode,
            "theme": config.theme,
            "audioVolume": config.audio_volume.unwrap_or(100).min(100),
            "audioMuted": config.audio_muted,
            "onboardingSeen": config.onboarding_seen,
            "inGameGuideSeen": config.in_game_guide_seen,
            "advancedMode": config.advanced_mode,
            "autoCheckUpdates": config.auto_check_updates,
            "skippedUpdateVersion": config.skipped_update_version,
            "mcp": {
                "mode": mcp::normalize_mcp_mode(&config.mcp.mode),
                "port": mcp::effective_mcp_port(config.mcp.port),
                "token": config.mcp.token,
                "allowEval": config.mcp.allow_eval,
                "allowStorageWrite": config.mcp.allow_storage_write,
                "autoSnapshotOnControl": config.mcp.auto_snapshot_on_control,
            },
            "gameHtmlPath": active_game.map(|g| &g.html_path),
            "autoLaunch": active_game_id.is_some() && config.auto_launch_game_id == active_game_id,
        },
        "games": game_summaries,
        "activeGameId": active_game_id,
        "activeDbPath": active_db_path,
        "directory": host.directory,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "isMobile": cfg!(any(target_os = "android", target_os = "ios")),
        "isAndroid": cfg!(target_os = "android"),
        "updaterConfigured": updater::is_public_keys_configured(),
        "testing": host.testing,
        "cliMcp": host.cli_mcp,
        "cliAutoLaunch": host.cli_launch_game_id.is_some(),
        "mcpStatus": mcp::status_json(&host),
        "control": control,
        "heads": heads
    }))
}

fn inspect_game_candidate(host: &Host, path: PathBuf) -> Result<Value> {
    let path = canonical_html_path(path)?;
    let suggested_name = suggest_game_name(&path);
    let duplicate = {
        let config = sync_config_from_disk(host)?;
        config
            .games
            .iter()
            .find(|g| g.html_path == path)
            .map(|g| json!({ "id": g.id, "name": g.name }))
    };
    Ok(json!({
        "cancelled": false,
        "path": path,
        "suggestedName": suggested_name,
        "duplicateOf": duplicate
    }))
}

fn validate_staged_content(host: &Host, staging_dir: &Path, entry_rel: &str) -> Result<(PathBuf, PathBuf)> {
    let staging_root = host.directory.join("staging");
    std::fs::create_dir_all(&staging_root).map_err(error)?;
    let canon_root = strip_windows_prefix(staging_root.canonicalize().map_err(error)?);
    let canon_stage = strip_windows_prefix(staging_dir.canonicalize().map_err(error)?);
    if !canon_stage.starts_with(&canon_root) || canon_stage == canon_root || !canon_stage.is_dir() {
        return Err("임시 게임 폴더 경로가 올바르지 않습니다.".into());
    }
    let rel_clean = Path::new(entry_rel.trim().trim_start_matches(['/', '\\']));
    if rel_clean.as_os_str().is_empty()
        || rel_clean.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err("올바르지 않은 게임 HTML 상대 경로입니다.".into());
    }
    let entry_path = canonical_html_path(canon_stage.join(rel_clean))?;
    if !entry_path.starts_with(&canon_stage) {
        return Err("게임 HTML이 임시 폴더 바깥을 가리킵니다.".into());
    }
    Ok((canon_stage, rel_clean.to_path_buf()))
}

fn move_dir_replacing(src: &Path, dst: &Path) -> Result<()> {
    if dst.exists() {
        std::fs::remove_dir_all(dst).map_err(error)?;
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(error)?;
    }
    if std::fs::rename(src, dst).is_err() {
        copy_dir_recursive(src, dst)?;
        let _ = std::fs::remove_dir_all(src);
    }
    Ok(())
}

#[tauri::command]
async fn app_pick_add_game(
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    #[cfg(desktop)]
    {
        let picked = app
            .dialog()
            .file()
            .add_filter("HTML 게임", &["html", "htm"])
            .blocking_pick_file();
        let Some(picked) = picked else {
            return Ok(json!({ "cancelled": true }));
        };
        inspect_game_candidate(&host, picked.into_path().map_err(error)?)
    }
    #[cfg(target_os = "android")]
    {
        let staging_root = host.directory.join("staging").to_string_lossy().into_owned();
        let handle = app.clone();
        let imported = tokio::task::spawn_blocking(move || {
            handle.nll_android().pick_and_import_game(&staging_root)
        })
        .await
        .map_err(error)??;
        if imported.cancelled {
            return Ok(json!({ "cancelled": true }));
        }
        Ok(json!({
            "cancelled": false,
            "managed": true,
            "kind": imported.kind,
            "stagingDir": imported.staging_dir,
            "htmlCandidates": imported.html_candidates,
            "suggestedName": imported.suggested_name,
            "duplicateOf": Value::Null,
        }))
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = (app, host);
        Err("이 플랫폼에서는 파일 선택기를 지원하지 않습니다.".into())
    }
}

#[tauri::command]
async fn app_pick_backup_text(app: tauri::AppHandle) -> Result<Value> {
    #[cfg(target_os = "android")]
    {
        let handle = app.clone();
        let picked = tokio::task::spawn_blocking(move || {
            handle.nll_android().pick_text_file(128 * 1024 * 1024)
        })
        .await
        .map_err(error)??;
        if picked.cancelled {
            return Ok(json!({ "cancelled": true }));
        }
        return Ok(json!({
            "cancelled": false,
            "name": picked.name,
            "text": picked.text,
        }));
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Err("모바일 백업 선택기 전용 커맨드입니다.".into())
    }
}

#[tauri::command]
fn app_set_android_ui(enabled: bool, bar_style: String, app: tauri::AppHandle) -> Result<()> {
    #[cfg(target_os = "android")]
    {
        app.nll_android().set_android_ui(enabled, bar_style)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (enabled, bar_style, app);
        Ok(())
    }
}

#[tauri::command]
fn app_inspect_game_path(path: PathBuf, host: tauri::State<Arc<Host>>) -> Result<Value> {
    inspect_game_candidate(&host, path)
}

#[tauri::command]
async fn app_read_text_file_for_drop(path: PathBuf) -> Result<String> {
    tokio::task::spawn_blocking(move || -> Result<String> {
        let canonical = strip_windows_prefix(path.canonicalize().map_err(error)?);
        let ext = canonical
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !canonical.is_file() || !matches!(ext.as_str(), "json" | "txt") {
            return Err("JSON 백업 파일(.json)만 불러올 수 있습니다.".into());
        }
        let len = std::fs::metadata(&canonical).map_err(error)?.len();
        if len > 128 * 1024 * 1024 {
            return Err("백업 파일 크기가 128 MiB를 초과했습니다.".into());
        }
        std::fs::read_to_string(&canonical).map_err(error)
    })
    .await
    .map_err(error)?
}

fn classify_drop_paths(paths: &[PathBuf]) -> &'static str {
    let Some(first) = paths.first() else {
        return "unsupported";
    };
    match first
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "html",
        "json" => "json",
        _ => "unsupported",
    }
}

#[tauri::command]
async fn app_add_game(
    path: Option<PathBuf>,
    name: Option<String>,
    staging_dir: Option<PathBuf>,
    entry_rel: Option<String>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    if let (Some(staged), Some(rel)) = (staging_dir, entry_rel) {
        let (canon_stage, rel_path) = validate_staged_content(&host, &staged, &rel)?;
        let staged_html = canon_stage.join(&rel_path);
        let chosen_name = name
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| suggest_game_name(&staged_html));
        let candidate = {
            let config = sync_config_from_disk(&host)?;
            let mut id = new_game_id();
            while config.games.iter().any(|g| g.id == id) {
                id = new_game_id();
            }
            id
        };
        let content_dir = game_store_dir(&host, &candidate)?.join("content");
        move_dir_replacing(&canon_stage, &content_dir)?;
        let final_html = canonical_html_path(content_dir.join(&rel_path))?;
        let entry = update_config(&host, |config| {
            let entry = GameEntry {
                id: candidate.clone(),
                name: chosen_name.clone(),
                html_path: final_html.clone(),
                managed_content_dir: Some(content_dir.clone()),
                added_at: now_secs(),
                last_played_at: None,
                audio_volume: None,
                audio_muted: None,
                zoom: None,
                pinned: false,
                note: None,
                total_play_secs: 0,
                custom_icon_path: None,
            };
            config.games.insert(0, entry.clone());
            config.selected_game_id = Some(candidate.clone());
            Ok(entry)
        })?;
        activate_game_store(&host, &entry.id).await?;
        return build_game_summary(&host, &entry).await;
    }

    let path = path.ok_or("게임 HTML 경로가 필요합니다.")?;
    let entry = add_game_entry(&host, path, name).await?;
    build_game_summary(&host, &entry).await
}

#[tauri::command]
async fn app_select_game(id: String, host: tauri::State<'_, Arc<Host>>) -> Result<Value> {
    if !valid_game_id(&id) {
        return Err("Invalid game identifier".into());
    }
    update_config(&host, |config| {
        if !config.games.iter().any(|g| g.id == id) {
            return Err("목록에서 게임을 찾지 못했습니다.".into());
        }
        config.selected_game_id = Some(id.clone());
        Ok(())
    })?;
    let store = activate_game_store(&host, &id).await?;
    let heads = store.list().await?;
    let _ = mcp::sync_instance_registry(&host);
    Ok(json!({ "activeGameId": id, "heads": heads }))
}

#[tauri::command]
fn app_rename_game(id: String, name: String, host: tauri::State<Arc<Host>>) -> Result<Value> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("게임 이름을 입력해 주세요.".into());
    }
    update_config(&host, |config| {
        let entry = config
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("게임을 찾지 못했습니다.")?;
        entry.name = trimmed.to_owned();
        Ok(json!({ "id": entry.id, "name": entry.name }))
    })
}

#[tauri::command]
async fn app_pick_replace_html(
    id: String,
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    ensure_not_locked_elsewhere(&host, &id)?;
    #[cfg(desktop)]
    {
        let picked = app
            .dialog()
            .file()
            .add_filter("HTML 게임", &["html", "htm"])
            .blocking_pick_file();
        let Some(picked) = picked else {
            return Ok(json!({ "cancelled": true }));
        };
        let path = canonical_html_path(picked.into_path().map_err(error)?)?;
        replace_game_html(&host, &id, path)
    }
    #[cfg(target_os = "android")]
    {
        let staging_root = host.directory.join("staging").to_string_lossy().into_owned();
        let handle = app.clone();
        let imported = tokio::task::spawn_blocking(move || {
            handle.nll_android().pick_and_import_game(&staging_root)
        })
        .await
        .map_err(error)??;
        if imported.cancelled {
            return Ok(json!({ "cancelled": true }));
        }
        if imported.html_candidates.len() == 1 {
            return apply_managed_replace_inner(
                &host,
                &id,
                PathBuf::from(&imported.staging_dir),
                imported.html_candidates[0].clone(),
            );
        }
        Ok(json!({
            "cancelled": false,
            "needsHtmlChoice": true,
            "stagingDir": imported.staging_dir,
            "htmlCandidates": imported.html_candidates,
        }))
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = (id, app, host);
        Err("이 플랫폼에서는 파일 선택기를 지원하지 않습니다.".into())
    }
}

fn apply_managed_replace_inner(
    host: &Host,
    id: &str,
    staging_dir: PathBuf,
    entry_rel: String,
) -> Result<Value> {
    ensure_not_locked_elsewhere(host, id)?;
    let (canon_stage, rel_path) = validate_staged_content(host, &staging_dir, &entry_rel)?;
    let content_dir = game_store_dir(host, id)?.join("content");
    move_dir_replacing(&canon_stage, &content_dir)?;
    let final_html = canonical_html_path(content_dir.join(&rel_path))?;
    update_config(host, |config| {
        let entry = config
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("게임을 찾지 못했습니다.")?;
        entry.html_path = final_html.clone();
        entry.managed_content_dir = Some(content_dir.clone());
        Ok(json!({ "cancelled": false, "id": id, "htmlPath": final_html }))
    })
}

#[tauri::command]
fn app_apply_managed_replace(
    id: String,
    staging_dir: PathBuf,
    entry_rel: String,
    host: tauri::State<Arc<Host>>,
) -> Result<Value> {
    apply_managed_replace_inner(&host, &id, staging_dir, entry_rel)
}

fn replace_game_html(host: &Host, id: &str, path: PathBuf) -> Result<Value> {
    ensure_not_locked_elsewhere(host, id)?;
    let path = canonical_html_path(path)?;
    if let Ok(mut cache) = host.html_meta_cache.write() {
        cache.remove(&path);
    }
    update_config(host, |config| {
        let entry = config
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("게임을 찾지 못했습니다.")?;
        entry.html_path = path.clone();
        Ok(json!({ "cancelled": false, "id": id, "htmlPath": path }))
    })
}

#[tauri::command]
async fn duplicate_profile_entry(host: &Host, id: &str, copy_flag: bool) -> Result<GameEntry> {
    if copy_flag {
        ensure_not_locked_elsewhere(host, id)?;
    }
    let source = {
        let config = sync_config_from_disk(host)?;
        config
            .games
            .iter()
            .find(|g| g.id == id)
            .cloned()
            .ok_or("게임을 찾지 못했습니다.")?
    };

    if copy_flag {
        let src_dir = game_store_dir(host, &source.id)?;
        if src_dir.join("storage.sqlite").is_file() {
            let store = open_game_store(host, &source.id).await?;
            store.checkpoint().await?;
        }
    }

    let suffix = if copy_flag { "분기" } else { "새 프로필" };
    let new_entry = update_config(host, |config| {
        let mut candidate = new_game_id();
        while config.games.iter().any(|g| g.id == candidate) {
            candidate = new_game_id();
        }
        let mut custom_dest: Option<PathBuf> = None;
        if let Some(src_icon) = &source.custom_icon_path
            && src_icon.is_file()
            && let Some(ext) = src_icon.extension().and_then(|v| v.to_str())
        {
            let dst_dir = game_store_dir(host, &candidate)?;
            std::fs::create_dir_all(&dst_dir).map_err(error)?;
            let dst_icon = dst_dir.join(format!("custom-icon.{ext}"));
            if std::fs::copy(src_icon, &dst_icon).is_ok() {
                custom_dest = Some(dst_icon);
            }
        }
        let mut managed_dest: Option<PathBuf> = None;
        let mut target_html = source.html_path.clone();
        if let Some(src_content) = &source.managed_content_dir
            && src_content.is_dir()
        {
            let dst_content = game_store_dir(host, &candidate)?.join("content");
            if copy_dir_recursive(src_content, &dst_content).is_ok() {
                if let Ok(rel) = source.html_path.strip_prefix(src_content) {
                    target_html = dst_content.join(rel);
                }
                managed_dest = Some(dst_content);
            }
        }
        let entry = GameEntry {
            id: candidate.clone(),
            name: format!("{} ({suffix})", source.name),
            html_path: target_html,
            managed_content_dir: managed_dest,
            added_at: now_secs(),
            last_played_at: None,
            audio_volume: source.audio_volume,
            audio_muted: source.audio_muted,
            zoom: source.zoom,
            pinned: false,
            note: source.note.clone(),
            total_play_secs: if copy_flag { source.total_play_secs } else { 0 },
            custom_icon_path: custom_dest,
        };
        config.games.insert(0, entry.clone());
        config.selected_game_id = Some(candidate);
        Ok(entry)
    })?;

    if copy_flag {
        let src_db = game_store_dir(host, &source.id)?.join("storage.sqlite");
        if src_db.is_file() {
            let dst_dir = game_store_dir(host, &new_entry.id)?;
            std::fs::create_dir_all(&dst_dir).map_err(error)?;
            let _ = std::fs::remove_file(dst_dir.join("storage.sqlite-wal"));
            let _ = std::fs::remove_file(dst_dir.join("storage.sqlite-shm"));
            std::fs::copy(&src_db, dst_dir.join("storage.sqlite")).map_err(error)?;
        }
    }

    activate_game_store(host, &new_entry.id).await?;
    Ok(new_entry)
}

#[tauri::command]
async fn app_duplicate_profile(
    id: String,
    copy_saves: Option<bool>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    let copy_flag = copy_saves.unwrap_or(false);
    let new_entry = duplicate_profile_entry(&host, &id, copy_flag).await?;
    build_game_summary(&host, &new_entry).await
}

#[tauri::command]
async fn app_remove_game(
    id: String,
    delete_data: bool,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    if !valid_game_id(&id) {
        return Err("Invalid game identifier".into());
    }
    if delete_data {
        ensure_not_locked_elsewhere(&host, &id)?;
    }
    let next_id = update_config(&host, |config| {
        let before = config.games.len();
        config.games.retain(|g| g.id != id);
        if config.games.len() == before {
            return Err("게임을 찾지 못했습니다.".into());
        }
        if config.auto_launch_game_id.as_deref() == Some(&id) {
            config.auto_launch_game_id = None;
        }
        if config.selected_game_id.as_deref() == Some(&id) {
            config.selected_game_id = config.games.first().map(|g| g.id.clone());
        }
        Ok(config.selected_game_id.clone())
    })?;

    if let Some(active) = host.active_store.read().map_err(error)?.as_ref()
        && active.0 == id
    {
        *host.active_store.write().map_err(error)? = None;
    }

    let removed_store = host.stores.lock().await.remove(&id);
    if let Ok(mut order) = host.store_order.lock() {
        order.retain(|v| v != &id);
    }
    if let Some(store) = removed_store {
        let _ = store.checkpoint().await;
        drop(store);
    }

    if delete_data {
        let dir = game_store_dir(&host, &id)?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(error)?;
        }
    }

    if let Some(next) = &next_id {
        activate_game_store(&host, next).await?;
    }

    Ok(json!({ "removedId": id, "nextSelectedId": next_id }))
}

#[tauri::command]
fn app_set_auto_launch(id: Option<String>, host: tauri::State<Arc<Host>>) -> Result<()> {
    update_config(&host, |config| {
        if let Some(target) = &id
            && !config.games.iter().any(|g| &g.id == target)
        {
            return Err("게임을 찾지 못했습니다.".into());
        }
        config.auto_launch_game_id = id.clone();
        Ok(())
    })
}

#[tauri::command]
fn app_auto_launch(enabled: bool, host: tauri::State<Arc<Host>>) -> Result<()> {
    update_config(&host, |config| {
        config.auto_launch_game_id = if enabled {
            config.selected_game_id.clone()
        } else {
            None
        };
        Ok(())
    })
}

#[tauri::command]
fn app_set_preferences(
    debug_mode: Option<bool>,
    theme: Option<String>,
    audio_volume: Option<u8>,
    audio_muted: Option<bool>,
    onboarding_seen: Option<bool>,
    in_game_guide_seen: Option<bool>,
    host: tauri::State<Arc<Host>>,
) -> Result<()> {
    update_config(&host, |config| {
        if let Some(d) = debug_mode {
            config.debug_mode = d;
        }
        if let Some(t) = &theme
            && matches!(t.as_str(), "dark" | "light")
        {
            config.theme = Some(t.clone());
        }
        if let Some(v) = audio_volume {
            config.audio_volume = Some(v.min(100));
        }
        if let Some(m) = audio_muted {
            config.audio_muted = m;
        }
        if let Some(seen) = onboarding_seen {
            config.onboarding_seen = seen;
        }
        if let Some(seen) = in_game_guide_seen {
            config.in_game_guide_seen = seen;
        }
        Ok(())
    })
}

fn find_ascii_ci(haystack: &[u8], needle_lower: &[u8], start: usize) -> Option<usize> {
    if needle_lower.is_empty() || start + needle_lower.len() > haystack.len() {
        return None;
    }
    let first = needle_lower[0];
    let first_upper = first.to_ascii_uppercase();
    let end = haystack.len() - needle_lower.len();
    let mut i = start;
    while i <= end {
        let b = haystack[i];
        if (b == first || b == first_upper)
            && haystack[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn escape_closing_script(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut pos = 0usize;
    while let Some(idx) = find_ascii_ci(bytes, b"</script", pos) {
        out.push_str(&src[pos..idx]);
        out.push_str("<\\/");
        out.push_str(&src[idx + 2..idx + 8]);
        pos = idx + 8;
    }
    out.push_str(&src[pos..]);
    out
}

fn strip_ascii_prefix_ci<'a>(bytes: &'a [u8], literal: &[u8]) -> Option<&'a [u8]> {
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end < literal.len() {
        return None;
    }
    let start = end - literal.len();
    if &bytes[start..end] == literal {
        Some(&bytes[..start])
    } else {
        None
    }
}

fn is_wml_render_hook(bytes: &[u8], render_start: usize) -> bool {
    let after_start = render_start + "__wmlRender".len();
    let mut i = after_start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'}' {
        return false;
    }
    let Some(before) = strip_ascii_prefix_ci(&bytes[..render_start], b"render:") else {
        return false;
    };
    let Some(before) = strip_ascii_prefix_ci(before, b",") else {
        return false;
    };
    let Some(before) = strip_ascii_prefix_ci(before, b"__wmlE") else {
        return false;
    };
    strip_ascii_prefix_ci(before, b"engine:").is_some()
}

fn rewrite_game_html_bytes(
    html: &str,
    rewritten_runtime: Option<&str>,
    unified_storage: bool,
) -> Result<Vec<u8>> {
    let bytes = html.as_bytes();
    let mut splices: Vec<(usize, usize, Vec<u8>)> = Vec::new();

    if unified_storage {
        struct ScriptTag {
            tag_start: usize,
            body_start: usize,
            tag_end: usize,
            is_game: bool,
            is_runtime: bool,
        }

        let mut scripts = Vec::new();
        let mut pos = 0usize;
        while let Some(tag_start) = find_ascii_ci(bytes, b"<script", pos) {
            let after_kw = tag_start + 7;
            if after_kw < bytes.len()
                && (bytes[after_kw].is_ascii_alphanumeric() || bytes[after_kw] == b'_')
            {
                pos = after_kw;
                continue;
            }
            let Some(rel_gt) = bytes[after_kw..].iter().position(|&b| b == b'>') else {
                break;
            };
            let body_start = after_kw + rel_gt + 1;
            let mut close_search = body_start;
            let mut found_end = None;
            while let Some(close_start) = find_ascii_ci(bytes, b"</script", close_search) {
                let mut close_end = close_start + 8;
                while close_end < bytes.len() && bytes[close_end].is_ascii_whitespace() {
                    close_end += 1;
                }
                if close_end < bytes.len() && bytes[close_end] == b'>' {
                    found_end = Some((close_start, close_end + 1));
                    break;
                }
                close_search = close_start + 8;
            }
            let Some((close_start, tag_end)) = found_end else {
                break;
            };
            pos = tag_end;

            let attrs = &html[after_kw..body_start - 1];
            let src_attr = extract_attr(attrs, "src");
            let type_is_module = extract_attr(attrs, "type")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("module"));
            let is_runtime = src_attr.as_deref().is_some_and(|src| {
                let no_query = src.split('?').next().unwrap_or("");
                let stripped = no_query.strip_prefix("./").unwrap_or(no_query);
                stripped.eq_ignore_ascii_case("wml/runtime/wml-core.js")
            });
            let body = &html[body_start..close_start];
            let is_game = type_is_module
                && src_attr.is_none()
                && body.contains("tavern-game")
                && body.contains("tavern-slot-");

            if is_game || is_runtime {
                scripts.push(ScriptTag {
                    tag_start,
                    body_start,
                    tag_end,
                    is_game,
                    is_runtime,
                });
            }
        }

        let game_scripts: Vec<&ScriptTag> = scripts.iter().filter(|s| s.is_game).collect();
        if game_scripts.len() == 1 {
            let runtime_scripts: Vec<&ScriptTag> =
                scripts.iter().filter(|s| s.is_runtime).collect();
            if runtime_scripts.len() > 1 {
                return Err("WML 실행 코드가 중복되어 저장 처리를 연결할 수 없습니다.".into());
            }
            if let Some(rt_tag) = runtime_scripts.first() {
                let Some(rt_src) = rewritten_runtime else {
                    return Err("WML 실행 파일을 읽지 못했습니다.".into());
                };
                let escaped = escape_closing_script(rt_src);
                let inline = format!("<script>\n{escaped}\n</script>");
                splices.push((rt_tag.tag_start, rt_tag.tag_end, inline.into_bytes()));
            }
            let game_tag = game_scripts[0];
            splices.push((
                game_tag.body_start,
                game_tag.body_start,
                b"\nif (globalThis.__storageBridge && globalThis.__storageBridge.gameStorage && globalThis.__storageBridge.gameStorage.enabled()) await globalThis.__storageBridge.gameStorage.prepare();\n".to_vec(),
            ));
        }
    }

    if unified_storage {
        let hook_matches: Vec<usize> = html
            .match_indices("__wmlRender")
            .filter_map(|(idx, _)| is_wml_render_hook(bytes, idx).then_some(idx))
            .collect();
        if hook_matches.len() > 1 {
            return Err("자동저장 연결 지점을 하나로 확인하지 못했습니다.".into());
        }
        if let Some(&hook_idx) = hook_matches.first() {
            splices.push((
                hook_idx,
                hook_idx + "__wmlRender".len(),
                b"globalThis.__storageBridge.wrapGameRender(__wmlE, __wmlRender)".to_vec(),
            ));
        }
    }

    let mut head_insert_pos = 0usize;
    let mut head_search = 0usize;
    while let Some(head_idx) = find_ascii_ci(bytes, b"<head", head_search) {
        let after = head_idx + 5;
        if after < bytes.len() && (bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_') {
            head_search = after;
            continue;
        }
        if let Some(rel_gt) = bytes[after..].iter().position(|&b| b == b'>') {
            head_insert_pos = after + rel_gt + 1;
        }
        break;
    }
    splices.push((
        head_insert_pos,
        head_insert_pos,
        b"<script src=\"/game-host.js\"></script>".to_vec(),
    ));

    splices.sort_by_key(|(start, end, _)| (*start, *end));
    let mut cursor = 0usize;
    let mut delta: isize = 0;
    for (start, end, rep) in &splices {
        if *start < cursor || *end < *start {
            return Err("게임 HTML 치환 위치가 겹쳤습니다.".into());
        }
        delta += rep.len() as isize - (*end - *start) as isize;
        cursor = *end;
    }

    let final_len = (bytes.len() as isize + delta).max(0) as usize;
    let mut out = Vec::with_capacity(final_len);
    cursor = 0;
    for (start, end, rep) in splices {
        out.extend_from_slice(&bytes[cursor..start]);
        out.extend_from_slice(&rep);
        cursor = end;
    }
    out.extend_from_slice(&bytes[cursor..]);
    Ok(out)
}

fn rewrite_game_html_raw(
    mut bytes: Vec<u8>,
    rewritten_runtime: Option<&str>,
    unified_storage: bool,
) -> Result<Vec<u8>> {
    if !unified_storage {
        let mut head_insert_pos = 0usize;
        let mut head_search = 0usize;
        while let Some(head_idx) = find_ascii_ci(&bytes, b"<head", head_search) {
            let after = head_idx + 5;
            if after < bytes.len()
                && (bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_')
            {
                head_search = after;
                continue;
            }
            if let Some(rel_gt) = bytes[after..].iter().position(|&b| b == b'>') {
                head_insert_pos = after + rel_gt + 1;
            }
            break;
        }
        const TAG: &[u8] = b"<script src=\"/game-host.js\"></script>";
        let tail_len = bytes.len() - head_insert_pos;
        bytes.resize(bytes.len() + TAG.len(), 0);
        bytes.copy_within(
            head_insert_pos..head_insert_pos + tail_len,
            head_insert_pos + TAG.len(),
        );
        bytes[head_insert_pos..head_insert_pos + TAG.len()].copy_from_slice(TAG);
        return Ok(bytes);
    }
    let raw_html = String::from_utf8(bytes).map_err(error)?;
    rewrite_game_html_bytes(&raw_html, rewritten_runtime, true)
}

#[tauri::command]
fn app_game_runtime(host: tauri::State<Arc<Host>>) -> Result<Value> {
    let entry = current_game_entry(&host)?;
    let path = canonical_html_path(entry.html_path)?;
    let html_bytes = std::fs::metadata(&path).map_err(error)?.len();
    let root = path.parent().ok_or("Game folder missing")?.to_owned();
    let runtime = std::fs::read_to_string(root.join("wml/runtime/wml-core.js")).ok();
    Ok(json!({ "htmlBytes": html_bytes, "runtime": runtime, "path": path, "gameId": entry.id }))
}

#[tauri::command]
async fn app_prepare_game(
    html: Option<String>,
    rewritten_runtime: Option<String>,
    unified_storage: Option<bool>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<String> {
    let entry_game = current_game_entry(&host)?;
    ensure_not_locked_elsewhere(&host, &entry_game.id)?;
    let path = canonical_html_path(entry_game.html_path.clone())?;
    let root = strip_windows_prefix(path.parent().ok_or("Game folder missing")?.to_owned());
    let entry = path.file_name().ok_or("Game filename missing")?.to_owned();

    let (prepared_bytes, source_path_for_game, runtime_for_game, unified_for_game) = match html {
        Some(raw) => {
            if raw.len() > MAX_GAME_HTML_BYTES {
                return Err("Game HTML is too large".into());
            }
            (raw.into_bytes(), None, None, false)
        }
        None => {
            let source_path = path.clone();
            let runtime_copy = rewritten_runtime.clone();
            let unified = unified_storage.unwrap_or(false);
            let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                let len = std::fs::metadata(&source_path).map_err(error)?.len();
                if len > MAX_GAME_HTML_BYTES as u64 {
                    return Err("Game HTML is too large".into());
                }
                let raw_bytes = std::fs::read(&source_path).map_err(error)?;
                rewrite_game_html_raw(raw_bytes, runtime_copy.as_deref(), unified)
            })
            .await
            .map_err(error)??;
            (bytes, Some(path), rewritten_runtime, unified)
        }
    };

    acquire_game_lock(&host, &entry_game.id)?;

    let token = uuid::Uuid::new_v4().to_string();
    let url = format!(
        "/__game__/{token}/{}",
        percent_encoding::utf8_percent_encode(
            &entry.to_string_lossy(),
            percent_encoding::NON_ALPHANUMERIC
        )
    );
    *host.game.write().map_err(error)? = Some(Game {
        root,
        entry: PathBuf::from(entry),
        source_path: source_path_for_game,
        rewritten_runtime: runtime_for_game,
        unified_storage: unified_for_game,
        token,
        html: Mutex::new(Some(prepared_bytes)),
    });

    update_config(&host, |config| {
        if let Some(g) = config.games.iter_mut().find(|g| g.id == entry_game.id) {
            g.last_played_at = Some(now_secs());
        }
        Ok(())
    })?;

    let _ = mcp::sync_instance_registry(&host);
    Ok(url)
}

#[tauri::command]
fn app_unmount_game(host: tauri::State<Arc<Host>>) -> Result<()> {
    *host.game.write().map_err(error)? = None;
    release_game_lock(&host);
    let _ = mcp::sync_instance_registry(&host);
    Ok(())
}

#[tauri::command]
async fn proto_prepare(
    request: SaveRequest,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Prepared> {
    current_store(&host)?.prepare(request).await
}

#[tauri::command]
async fn proto_commit(
    id: String,
    fail: bool,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<CommitResult> {
    if fail && !host.testing {
        return Err("Failure injection is available only in isolated tests".into());
    }
    current_store(&host)?.commit(&id, fail).await
}

#[tauri::command]
async fn proto_abort(id: String, host: tauri::State<'_, Arc<Host>>) -> Result<()> {
    current_store(&host)?.abort(&id).await;
    Ok(())
}

#[tauri::command]
async fn proto_upload(
    request: tauri::ipc::Request<'_>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<usize> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("Binary upload required".into());
    };
    let id = request
        .headers()
        .get("x-upload-id")
        .and_then(|v| v.to_str().ok())
        .ok_or("Upload ID missing")?
        .to_owned();
    current_store(&host)?.upload(&id, bytes).await
}

#[tauri::command]
async fn proto_head(
    mode: String,
    key: String,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Option<Commit>> {
    current_store(&host)?.head(&mode, &key).await
}

#[tauri::command]
async fn proto_snapshot(
    mode: String,
    key: String,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<tauri::ipc::Response> {
    match current_store(&host)?.read(&mode, &key).await {
        Ok((commit, bytes)) => {
            let meta = serde_json::to_vec(&commit).map_err(error)?;
            let mut frame = Vec::with_capacity(4 + meta.len() + bytes.len());
            frame.extend_from_slice(&(meta.len() as u32).to_le_bytes());
            frame.extend_from_slice(&meta);
            frame.extend_from_slice(&bytes);
            Ok(tauri::ipc::Response::new(frame))
        }
        Err(e) if e == "Save not found" => Ok(tauri::ipc::Response::new(vec![0; 4])),
        Err(e) => Err(e),
    }
}

#[tauri::command]
async fn proto_remove_many(
    entries: Vec<(String, String)>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<()> {
    current_store(&host)?.remove_many(entries).await
}

#[tauri::command]
async fn app_activate_import(
    prefix: String,
    entries: Vec<(String, String)>,
    replace: bool,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<()> {
    let active_id = current_game_id(&host)?;
    ensure_not_locked_elsewhere(&host, &active_id)?;
    current_store(&host)?
        .activate_import(prefix, entries, replace)
        .await
}

#[tauri::command]
async fn app_import_legacy(
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    let active_id = current_game_id(&host)?;
    ensure_not_locked_elsewhere(&host, &active_id)?;
    let store = current_store(&host)?;
    #[cfg(desktop)]
    {
        let file = app
            .dialog()
            .file()
            .add_filter("기존 실행기 SQLite", &["sqlite", "db"])
            .blocking_pick_file();
        match file {
            Some(path) => store.import_legacy(&path.into_path().map_err(error)?).await,
            None => Ok(json!({ "cancelled": true })),
        }
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, store);
        Err("이전 실행기 SQLite 가져오기는 데스크톱에서만 지원됩니다.".into())
    }
}

fn value_json(commit: &Commit, bytes: &[u8]) -> Result<String> {
    if commit.request.manifest.encoding == "utf16le" {
        let mut out = String::with_capacity(bytes.len() * 3 + 2);
        out.push('"');
        for pair in bytes.chunks_exact(2) {
            out.push_str(&format!(
                "\\u{:04x}",
                u16::from_le_bytes([pair[0], pair[1]])
            ));
        }
        out.push('"');
        Ok(out)
    } else {
        serde_json::to_string(std::str::from_utf8(bytes).map_err(error)?).map_err(error)
    }
}

fn validate_indexed_db_json(raw: Option<&str>) -> Result<(String, usize)> {
    match raw {
        Some(text) if !text.trim().is_empty() => {
            let trimmed = text.trim();
            let parsed: Value = serde_json::from_str(trimmed).map_err(error)?;
            let Some(arr) = parsed.as_array() else {
                return Err("Invalid IndexedDB export payload".into());
            };
            Ok((trimmed.to_owned(), arr.len()))
        }
        _ => Ok(("[]".to_owned(), 0)),
    }
}

async fn write_export_bundle_to_writer<W: Write>(
    store: &Store,
    validated_indexed_db_raw: &str,
    writer: &mut W,
) -> Result<()> {
    let heads = store.list().await?;
    let mut local_keys = Vec::new();
    let mut session_keys = Vec::new();

    for head in heads {
        if head.request.mode != "chunks" || head.request.key.starts_with("__import_") {
            continue;
        }
        if let Some(session_key) = head.request.key.strip_prefix(SESSION_KEY_PREFIX) {
            let export_key = session_key.to_owned();
            session_keys.push((head.request.key, export_key));
        } else {
            local_keys.push((head.request.key.clone(), head.request.key));
        }
    }

    let header = format!(
        "{{\"__nllBackupVersion\":2,\"exportedAt\":{},\"source\":\"nll-launcher\",\"localStorage\":{{",
        now_secs() * 1000
    );
    writer.write_all(header.as_bytes()).map_err(error)?;
    for (idx, (store_key, export_key)) in local_keys.iter().enumerate() {
        if idx > 0 {
            writer.write_all(b",").map_err(error)?;
        }
        let (commit, bytes) = store.read("chunks", store_key).await?;
        let encoded_val = value_json(&commit, &bytes)?;
        let encoded_key = serde_json::to_string(export_key).map_err(error)?;
        writer.write_all(encoded_key.as_bytes()).map_err(error)?;
        writer.write_all(b":").map_err(error)?;
        writer.write_all(encoded_val.as_bytes()).map_err(error)?;
    }
    writer.write_all(b"},\"sessionStorage\":{").map_err(error)?;
    for (idx, (store_key, export_key)) in session_keys.iter().enumerate() {
        if idx > 0 {
            writer.write_all(b",").map_err(error)?;
        }
        let (commit, bytes) = store.read("chunks", store_key).await?;
        let encoded_val = value_json(&commit, &bytes)?;
        let encoded_key = serde_json::to_string(export_key).map_err(error)?;
        writer.write_all(encoded_key.as_bytes()).map_err(error)?;
        writer.write_all(b":").map_err(error)?;
        writer.write_all(encoded_val.as_bytes()).map_err(error)?;
    }
    writer.write_all(b"},\"indexedDB\":").map_err(error)?;
    writer
        .write_all(validated_indexed_db_raw.as_bytes())
        .map_err(error)?;
    writer.write_all(b"}").map_err(error)?;
    writer.flush().map_err(error)?;
    Ok(())
}

async fn write_export_bundle_atomic(
    path: &Path,
    store: &Store,
    validated_indexed_db_raw: &str,
    gzip: bool,
) -> Result<u64> {
    let parent = path.parent().ok_or("Missing destination folder")?;
    std::fs::create_dir_all(parent).map_err(error)?;
    let tmp = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
    let len = if gzip {
        let mut encoder = GzEncoder::new(BufWriter::new(tmp), Compression::fast());
        write_export_bundle_to_writer(store, validated_indexed_db_raw, &mut encoder).await?;
        let buffered = encoder.finish().map_err(error)?;
        let mut tmp = buffered.into_inner().map_err(|e| error(e.into_error()))?;
        tmp.as_file_mut().sync_all().map_err(error)?;
        let len = tmp.as_file().metadata().map_err(error)?.len();
        tmp.persist(path).map_err(|e| error(e.error))?;
        len
    } else {
        let mut buffered = BufWriter::new(tmp);
        write_export_bundle_to_writer(store, validated_indexed_db_raw, &mut buffered).await?;
        let mut tmp = buffered.into_inner().map_err(|e| error(e.into_error()))?;
        tmp.as_file_mut().sync_all().map_err(error)?;
        let len = tmp.as_file().metadata().map_err(error)?.len();
        tmp.persist(path).map_err(|e| error(e.error))?;
        len
    };
    Ok(len)
}

async fn build_export_bundle_json(store: &Store, indexed_db_json: Option<&str>) -> Result<Vec<u8>> {
    let (validated_idb, _) = validate_indexed_db_json(indexed_db_json)?;
    let mut output = Vec::new();
    write_export_bundle_to_writer(store, &validated_idb, &mut output).await?;
    Ok(output)
}

#[tauri::command]
async fn app_export(
    indexed_db_json: Option<String>,
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    let store = current_store(&host)?;
    let safe_name = current_game_entry(&host)
        .map(|g| {
            let clean: String = g
                .name
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            let trimmed = clean.trim_matches('-');
            if trimmed.is_empty() {
                "nll-save".to_owned()
            } else {
                trimmed.to_owned()
            }
        })
        .unwrap_or_else(|_| "nll-save".to_owned());
    let file_name = format!("{safe_name}-backup.json");

    #[cfg(desktop)]
    {
        let file = app
            .dialog()
            .file()
            .set_file_name(file_name)
            .add_filter("JSON 백업", &["json"])
            .blocking_save_file();
        let Some(file) = file else {
            return Ok(json!({ "cancelled": true }));
        };
        let path = file.into_path().map_err(error)?;
        let (validated_idb, _) = validate_indexed_db_json(indexed_db_json.as_deref())?;
        write_export_bundle_atomic(&path, &store, &validated_idb, false).await?;
        Ok(json!({ "saved": true, "path": path }))
    }
    #[cfg(target_os = "android")]
    {
        let (validated_idb, _) = validate_indexed_db_json(indexed_db_json.as_deref())?;
        let tmp_dir = host.directory.join("tmp");
        std::fs::create_dir_all(&tmp_dir).map_err(error)?;
        let tmp_path = tmp_dir.join(format!("export-{}.json", uuid::Uuid::new_v4().simple()));
        write_export_bundle_atomic(&tmp_path, &store, &validated_idb, false).await?;
        let src_str = tmp_path.to_string_lossy().into_owned();
        let handle = app.clone();
        let res = tokio::task::spawn_blocking(move || {
            handle.nll_android().save_text_file(&file_name, "application/json", &src_str)
        })
        .await
        .map_err(error)??;
        let _ = std::fs::remove_file(&tmp_path);
        if res.cancelled {
            return Ok(json!({ "cancelled": true, "saved": false }));
        }
        Ok(json!({ "saved": true, "path": res.name }))
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = (indexed_db_json, app, store, file_name);
        Err("이 플랫폼에서는 백업 내보내기를 지원하지 않습니다.".into())
    }
}

fn snapshots_dir(host: &Host, game_id: &str) -> Result<PathBuf> {
    Ok(game_store_dir(host, game_id)?.join("snapshots"))
}

fn load_snapshot_index(dir: &Path) -> SnapshotIndex {
    let idx_path = dir.join("index.json");
    if idx_path.is_file() {
        std::fs::read(&idx_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    } else {
        SnapshotIndex::default()
    }
}

fn compute_snapshot_fingerprint(
    heads: &[Commit],
    indexed_db_raw: &str,
    idb_count: usize,
) -> (String, usize, usize) {
    let mut keys: Vec<(&str, &str, &str)> = heads
        .iter()
        .filter(|h| h.request.mode == "chunks" && !h.request.key.starts_with("__import_"))
        .map(|h| {
            (
                h.request.key.as_str(),
                h.request.id.as_str(),
                h.request.manifest.root.as_str(),
            )
        })
        .collect();
    keys.sort_unstable_by(|a, b| a.0.cmp(b.0));

    let mut canonical = String::new();
    for (k, id, root) in &keys {
        canonical.push_str(k);
        canonical.push('\n');
        canonical.push_str(id);
        canonical.push('\n');
        canonical.push_str(root);
        canonical.push('\n');
    }
    canonical.push_str("IDB:\n");
    canonical.push_str(indexed_db_raw);
    let fp = launcher_storage::hash(canonical.as_bytes());
    (fp, keys.len(), idb_count)
}

async fn create_snapshot_in_dir(
    snap_dir: &Path,
    store: &Store,
    reason: &str,
    indexed_db_json: Option<&str>,
    force: bool,
) -> Result<Value> {
    if !matches!(
        reason,
        "pre-launch" | "pre-import" | "pre-clear" | "manual"
    ) {
        return Err("지원하지 않는 스냅샷 사유입니다.".into());
    }
    let (indexed_db_raw, idb_count) = validate_indexed_db_json(indexed_db_json)?;
    let heads = store.list().await?;
    let (fingerprint, entry_count, idb_count) =
        compute_snapshot_fingerprint(&heads, &indexed_db_raw, idb_count);

    let mut index = load_snapshot_index(snap_dir);
    if reason == "pre-launch" && entry_count == 0 && idb_count == 0 && !force {
        return Ok(json!({ "created": false, "skipped": true, "reason": "empty" }));
    }
    if !force && index.last_fingerprint.as_deref() == Some(fingerprint.as_str()) {
        return Ok(json!({ "created": false, "skipped": true, "reason": "unchanged" }));
    }

    std::fs::create_dir_all(snap_dir).map_err(error)?;
    let snap_id = format!(
        "snap_{}_{}_{}",
        now_secs(),
        reason,
        &uuid::Uuid::new_v4().simple().to_string()[..6]
    );
    let file_name = format!("{snap_id}.json.gz");
    let byte_len =
        write_export_bundle_atomic(&snap_dir.join(&file_name), store, &indexed_db_raw, true)
            .await?;

    let meta = SnapshotMeta {
        id: snap_id,
        created_at: now_secs(),
        reason: reason.to_owned(),
        fingerprint: fingerprint.clone(),
        byte_len,
        file_name,
        entry_count,
        idb_count,
    };

    index.snapshots.insert(0, meta.clone());
    index.last_fingerprint = Some(fingerprint);

    let mut auto_kept = 0usize;
    let mut manual_kept = 0usize;
    let mut retained = Vec::with_capacity(index.snapshots.len());
    for item in index.snapshots {
        let is_manual = item.reason == "manual";
        let keep = if is_manual {
            if manual_kept < 5 {
                manual_kept += 1;
                true
            } else {
                false
            }
        } else if auto_kept < 5 {
            auto_kept += 1;
            true
        } else {
            false
        };
        if keep && snap_dir.join(&item.file_name).is_file() {
            retained.push(item);
        } else {
            let _ = std::fs::remove_file(snap_dir.join(&item.file_name));
        }
    }
    index.snapshots = retained;
    atomic_file(
        &snap_dir.join("index.json"),
        &serde_json::to_vec_pretty(&index).map_err(error)?,
    )?;

    Ok(json!({ "created": true, "snapshot": meta }))
}

#[tauri::command]
async fn app_create_snapshot(
    reason: String,
    indexed_db_json: Option<String>,
    force: Option<bool>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    let game_id = current_game_id(&host)?;
    let store = current_store(&host)?;
    let snap_dir = snapshots_dir(&host, &game_id)?;
    create_snapshot_in_dir(
        &snap_dir,
        &store,
        &reason,
        indexed_db_json.as_deref(),
        force.unwrap_or(false),
    )
    .await
}

#[tauri::command]
fn app_list_snapshots(host: tauri::State<Arc<Host>>) -> Result<Vec<SnapshotMeta>> {
    let game_id = current_game_id(&host)?;
    let snap_dir = snapshots_dir(&host, &game_id)?;
    let index = load_snapshot_index(&snap_dir);
    Ok(index
        .snapshots
        .into_iter()
        .filter(|s| snap_dir.join(&s.file_name).is_file())
        .collect())
}

fn read_snapshot_bundle_from_dir(snap_dir: &Path, snapshot_id: &str) -> Result<String> {
    let index = load_snapshot_index(snap_dir);
    let item = index
        .snapshots
        .into_iter()
        .find(|s| s.id == snapshot_id)
        .ok_or("스냅샷을 찾지 못했습니다.")?;
    let path = snap_dir.join(&item.file_name);
    if !path.is_file() {
        return Err("스냅샷 파일이 존재하지 않습니다.".into());
    }
    let mut file = std::fs::File::open(&path).map_err(error)?;
    let mut magic = [0u8; 2];
    let read_magic = file.read(&mut magic).map_err(error)?;
    file.seek(SeekFrom::Start(0)).map_err(error)?;
    if read_magic == 2 && magic == [0x1f, 0x8b] {
        let mut decoder = GzDecoder::new(file).take(MAX_GAME_HTML_BYTES as u64 + 1);
        let mut bytes = Vec::new();
        decoder.read_to_end(&mut bytes).map_err(error)?;
        if bytes.len() > MAX_GAME_HTML_BYTES {
            return Err("스냅샷 크기가 허용 한도를 초과했습니다.".into());
        }
        String::from_utf8(bytes).map_err(error)
    } else {
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(error)?;
        Ok(text)
    }
}

#[tauri::command]
async fn app_read_snapshot_bundle(
    snapshot_id: String,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<String> {
    let game_id = current_game_id(&host)?;
    ensure_not_locked_elsewhere(&host, &game_id)?;
    let snap_dir = snapshots_dir(&host, &game_id)?;
    tokio::task::spawn_blocking(move || read_snapshot_bundle_from_dir(&snap_dir, &snapshot_id))
        .await
        .map_err(error)?
}

#[tauri::command]
fn app_delete_snapshot(snapshot_id: String, host: tauri::State<Arc<Host>>) -> Result<()> {
    let game_id = current_game_id(&host)?;
    ensure_not_locked_elsewhere(&host, &game_id)?;
    let snap_dir = snapshots_dir(&host, &game_id)?;
    let mut index = load_snapshot_index(&snap_dir);
    let before = index.snapshots.len();
    index.snapshots.retain(|item| {
        if item.id == snapshot_id {
            let _ = std::fs::remove_file(snap_dir.join(&item.file_name));
            false
        } else {
            true
        }
    });
    if index.snapshots.len() == before {
        return Err("삭제할 스냅샷을 찾지 못했습니다.".into());
    }
    atomic_file(
        &snap_dir.join("index.json"),
        &serde_json::to_vec_pretty(&index).map_err(error)?,
    )
}

#[tauri::command]
fn app_record_play_time(
    id: String,
    seconds: u64,
    host: tauri::State<Arc<Host>>,
) -> Result<()> {
    let delta = seconds.min(86_400 * 7);
    if delta == 0 {
        return Ok(());
    }
    update_config(&host, |config| {
        if let Some(entry) = config.games.iter_mut().find(|g| g.id == id) {
            entry.total_play_secs = entry.total_play_secs.saturating_add(delta);
        }
        Ok(())
    })
}

#[tauri::command]
async fn app_pick_custom_icon(
    id: String,
    clear: Option<bool>,
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    if !valid_game_id(&id) {
        return Err("Invalid game identifier".into());
    }
    let dir = game_store_dir(&host, &id)?;
    let remove_existing = |prev_path: Option<PathBuf>| {
        if let Some(p) = prev_path
            && p.starts_with(&dir)
            && p.is_file()
        {
            let _ = std::fs::remove_file(p);
        }
    };
    if clear.unwrap_or(false) {
        let prev = update_config(&host, |config| {
            let entry = config
                .games
                .iter_mut()
                .find(|g| g.id == id)
                .ok_or("게임을 찾지 못했습니다.")?;
            Ok(entry.custom_icon_path.take())
        })?;
        remove_existing(prev);
        return Ok(json!({ "cancelled": false, "cleared": true }));
    }

    let (ext, bytes) = {
        #[cfg(desktop)]
        {
            let picked = app
                .dialog()
                .file()
                .add_filter("이미지 아이콘", &["png", "ico", "svg", "webp"])
                .blocking_pick_file();
            let Some(picked) = picked else {
                return Ok(json!({ "cancelled": true }));
            };
            let src = strip_windows_prefix(picked.into_path().map_err(error)?);
            let ext = src
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or("png")
                .to_ascii_lowercase();
            if !matches!(ext.as_str(), "png" | "ico" | "svg" | "webp") || !src.is_file() {
                return Err("PNG, ICO, SVG 또는 WebP 이미지 파일을 선택해 주세요.".into());
            }
            if std::fs::metadata(&src).map_err(error)?.len() > 4 * 1024 * 1024 {
                return Err("아이콘 파일 크기는 4 MiB 이하여야 합니다.".into());
            }
            (ext, std::fs::read(&src).map_err(error)?)
        }
        #[cfg(target_os = "android")]
        {
            use base64::Engine;
            let handle = app.clone();
            let picked = tokio::task::spawn_blocking(move || {
                handle.nll_android().pick_binary_file(4 * 1024 * 1024)
            })
            .await
            .map_err(error)??;
            if picked.cancelled {
                return Ok(json!({ "cancelled": true }));
            }
            let ext = picked.ext.to_ascii_lowercase();
            if !matches!(ext.as_str(), "png" | "ico" | "svg" | "webp") {
                return Err("PNG, ICO, SVG 또는 WebP 이미지 파일을 선택해 주세요.".into());
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(picked.base64.trim())
                .map_err(error)?;
            (ext, bytes)
        }
        #[cfg(not(any(desktop, target_os = "android")))]
        {
            let _ = app;
            return Err("이 플랫폼에서는 아이콘 선택을 지원하지 않습니다.".into());
        }
    };
    std::fs::create_dir_all(&dir).map_err(error)?;
    let dest = dir.join(format!("custom-icon.{ext}"));
    let prev = update_config(&host, |config| {
        let entry = config
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("게임을 찾지 못했습니다.")?;
        Ok(entry.custom_icon_path.clone())
    })?;
    if prev.as_ref() != Some(&dest) {
        remove_existing(prev);
    }
    atomic_file(&dest, &bytes)?;
    update_config(&host, |config| {
        let entry = config
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("게임을 찾지 못했습니다.")?;
        entry.custom_icon_path = Some(dest.clone());
        Ok(())
    })?;
    Ok(json!({ "cancelled": false, "path": dest }))
}

async fn build_library_export_bytes(
    host: &Host,
    indexed_db_map_json: Option<&str>,
) -> Result<(Vec<u8>, usize)> {
    let config = sync_config_from_disk(host)?;
    let idb_map: serde_json::Map<String, Value> = match indexed_db_map_json {
        Some(raw) if !raw.trim().is_empty() => serde_json::from_str(raw).unwrap_or_default(),
        _ => serde_json::Map::new(),
    };

    let mut out = format!(
        "{{\"__nllLibraryBackupVersion\":1,\"exportedAt\":{},\"games\":[",
        now_secs() * 1000
    )
    .into_bytes();
    for (idx, entry) in config.games.iter().enumerate() {
        if idx > 0 {
            out.push(b',');
        }
        let store = open_game_store(host, &entry.id).await?;
        let idb_str = idb_map
            .get(&entry.id)
            .and_then(|v| serde_json::to_string(v).ok());
        let (validated_idb, _) = validate_indexed_db_json(idb_str.as_deref())?;
        let meta = json!({
            "id": entry.id,
            "name": entry.name,
            "htmlPath": entry.html_path,
            "note": entry.note,
            "pinned": entry.pinned,
            "audioVolume": entry.audio_volume,
            "audioMuted": entry.audio_muted,
            "zoom": entry.zoom,
        });
        let mut meta_str = serde_json::to_string(&meta).map_err(error)?;
        if meta_str.pop() != Some('}') {
            return Err("Invalid library entry metadata".into());
        }
        out.extend_from_slice(meta_str.as_bytes());
        out.extend_from_slice(b",\"bundle\":");
        write_export_bundle_to_writer(&store, &validated_idb, &mut out).await?;
        out.push(b'}');
    }
    out.extend_from_slice(b"]}");
    Ok((out, config.games.len()))
}

fn parse_library_bundle_bytes(bytes: &[u8]) -> Result<Value> {
    let parsed: Value = serde_json::from_slice(bytes).map_err(error)?;
    if parsed.get("__nllLibraryBackupVersion").and_then(|v| v.as_u64()) != Some(1) {
        return Err("NLL 라이브러리 일괄 백업 파일(__nllLibraryBackupVersion: 1)이 아닙니다.".into());
    }
    let games = parsed
        .get("games")
        .and_then(|v| v.as_array())
        .ok_or("라이브러리 백업에 게임 목록이 없습니다.")?;
    Ok(json!({ "cancelled": false, "games": games }))
}

#[tauri::command]
async fn app_export_library(
    indexed_db_map_json: Option<String>,
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    #[cfg(desktop)]
    {
        let file = app
            .dialog()
            .file()
            .set_file_name("nll-library-backup.json")
            .add_filter("JSON 라이브러리 백업", &["json"])
            .blocking_save_file();
        let Some(file) = file else {
            return Ok(json!({ "cancelled": true }));
        };
        let path = file.into_path().map_err(error)?;
        let (bytes, count) =
            build_library_export_bytes(&host, indexed_db_map_json.as_deref()).await?;
        atomic_file(&path, &bytes)?;
        Ok(json!({ "saved": true, "path": path, "count": count }))
    }
    #[cfg(target_os = "android")]
    {
        let (bytes, count) =
            build_library_export_bytes(&host, indexed_db_map_json.as_deref()).await?;
        let tmp_dir = host.directory.join("tmp");
        std::fs::create_dir_all(&tmp_dir).map_err(error)?;
        let tmp_path = tmp_dir.join(format!("library-{}.json", uuid::Uuid::new_v4().simple()));
        atomic_file(&tmp_path, &bytes)?;
        let src_str = tmp_path.to_string_lossy().into_owned();
        let handle = app.clone();
        let res = tokio::task::spawn_blocking(move || {
            handle.nll_android().save_text_file("nll-library-backup.json", "application/json", &src_str)
        })
        .await
        .map_err(error)??;
        let _ = std::fs::remove_file(&tmp_path);
        if res.cancelled {
            return Ok(json!({ "cancelled": true, "saved": false }));
        }
        Ok(json!({ "saved": true, "path": res.name, "count": count }))
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = (indexed_db_map_json, app, host);
        Err("이 플랫폼에서는 라이브러리 백업을 지원하지 않습니다.".into())
    }
}

#[tauri::command]
async fn app_pick_library_bundle(app: tauri::AppHandle) -> Result<Value> {
    #[cfg(desktop)]
    {
        let file = app
            .dialog()
            .file()
            .add_filter("JSON 라이브러리 백업", &["json"])
            .blocking_pick_file();
        let Some(file) = file else {
            return Ok(json!({ "cancelled": true }));
        };
        let path = strip_windows_prefix(file.into_path().map_err(error)?);
        if std::fs::metadata(&path).map_err(error)?.len() > 256 * 1024 * 1024 {
            return Err("라이브러리 백업 파일 크기가 256 MiB를 초과합니다.".into());
        }
        parse_library_bundle_bytes(&std::fs::read(&path).map_err(error)?)
    }
    #[cfg(target_os = "android")]
    {
        let handle = app.clone();
        let picked = tokio::task::spawn_blocking(move || {
            handle.nll_android().pick_text_file(256 * 1024 * 1024)
        })
        .await
        .map_err(error)??;
        if picked.cancelled {
            return Ok(json!({ "cancelled": true }));
        }
        parse_library_bundle_bytes(picked.text.as_bytes())
    }
    #[cfg(not(any(desktop, target_os = "android")))]
    {
        let _ = app;
        Err("이 플랫폼에서는 라이브러리 백업을 지원하지 않습니다.".into())
    }
}

#[cfg(windows)]
fn encode_base64_utf16le(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[b2 & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

#[tauri::command]
async fn app_create_shortcut(
    id: Option<String>,
    mcp_mode: Option<bool>,
    icon_png_frames: Option<Vec<Vec<u8>>>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    let mcp_flag = mcp_mode.unwrap_or(false);
    let clean_name = |raw: &str, fallback: &str| -> String {
        let s: String = raw
            .chars()
            .map(|c| {
                if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '_'
                } else {
                    c
                }
            })
            .collect::<String>()
            .trim()
            .to_owned();
        if s.is_empty() { fallback.to_owned() } else { s }
    };

    let (base_title, launch_args, ico_dest) = if let Some(game_id) = id {
        if !valid_game_id(&game_id) {
            return Err("Invalid game identifier".into());
        }
        let config = sync_config_from_disk(&host)?;
        let entry = config
            .games
            .iter()
            .find(|g| g.id == game_id)
            .ok_or("게임을 찾지 못했습니다.")?
            .clone();
        let store_dir = game_store_dir(&host, &entry.id)?;
        std::fs::create_dir_all(&store_dir).map_err(error)?;
        let ico_name = if mcp_flag { "shortcut-mcp.ico" } else { "shortcut.ico" };
        let args = if mcp_flag {
            format!("--game-id {} --mcp", entry.id)
        } else {
            format!("--game-id {}", entry.id)
        };
        (
            clean_name(&entry.name, "NLL 게임"),
            args,
            store_dir.join(ico_name),
        )
    } else {
        std::fs::create_dir_all(&host.directory).map_err(error)?;
        let ico_name = if mcp_flag {
            "shortcut-launcher-mcp.ico"
        } else {
            "shortcut-launcher.ico"
        };
        let args = if mcp_flag { "--mcp".to_owned() } else { String::new() };
        ("NLL 실행기".to_owned(), args, host.directory.join(ico_name))
    };

    let link_title = if mcp_flag {
        format!("{base_title} (MCP)")
    } else {
        base_title
    };

    let mut custom_ico: Option<PathBuf> = None;
    if let Some(frames) = icon_png_frames
        && !frames.is_empty()
    {
        let ico_bytes = mcp::build_ico_from_png_frames(&frames)?;
        atomic_file(&ico_dest, &ico_bytes)?;
        custom_ico = Some(strip_windows_prefix(ico_dest));
    }

    let exe_path = strip_windows_prefix(std::env::current_exe().map_err(error)?);
    let work_dir = exe_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    #[cfg(windows)]
    {
        let icon_loc = match &custom_ico {
            Some(ico) => format!("{},0", ico.to_string_lossy()),
            None => format!("{},0", exe_path.to_string_lossy()),
        };
        let lnk_path = tokio::task::spawn_blocking(move || -> Result<String> {
            let esc_ps = |s: &str| s.replace('\'', "''");
            let script = format!(
                "$ws = New-Object -ComObject WScript.Shell; \
                 $desk = [Environment]::GetFolderPath('Desktop'); \
                 $lnkPath = Join-Path $desk ('{title}.lnk'); \
                 $sc = $ws.CreateShortcut($lnkPath); \
                 $sc.TargetPath = '{exe}'; \
                 $sc.Arguments = '{args}'; \
                 $sc.WorkingDirectory = '{cwd}'; \
                 $sc.IconLocation = '{icon}'; \
                 $sc.Save(); \
                 Write-Output $lnkPath",
                title = esc_ps(&link_title),
                exe = esc_ps(&exe_path.to_string_lossy()),
                args = esc_ps(&launch_args),
                cwd = esc_ps(&work_dir.to_string_lossy()),
                icon = esc_ps(&icon_loc),
            );
            let encoded = encode_base64_utf16le(&script);
            let output = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
                .output()
                .map_err(error)?;
            if !output.status.success() {
                let err_txt = String::from_utf8_lossy(&output.stderr);
                return Err(format!("바로가기 생성 실패: {err_txt}"));
            }
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        })
        .await
        .map_err(error)??;
        Ok(json!({ "created": true, "path": lnk_path, "mcpMode": mcp_flag }))
    }

    #[cfg(not(windows))]
    {
        let _ = (exe_path, work_dir, link_title, launch_args, custom_ico);
        Err("바탕화면 바로가기 생성은 Windows에서만 지원됩니다.".into())
    }
}

#[tauri::command]
async fn app_set_mcp_config(
    advanced_mode: Option<bool>,
    mode: Option<String>,
    port: Option<u16>,
    regenerate_token: Option<bool>,
    allow_eval: Option<bool>,
    allow_storage_write: Option<bool>,
    auto_snapshot_on_control: Option<bool>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    update_config(&host, |config| {
        if let Some(adv) = advanced_mode {
            config.advanced_mode = adv;
        }
        if let Some(m) = &mode {
            config.mcp.mode = mcp::normalize_mcp_mode(m).to_owned();
        }
        if let Some(p) = port {
            config.mcp.port = mcp::effective_mcp_port(p);
        }
        if regenerate_token == Some(true) || config.mcp.token.trim().is_empty() {
            config.mcp.token = mcp::generate_token();
        }
        if let Some(v) = allow_eval {
            config.mcp.allow_eval = v;
        }
        if let Some(v) = allow_storage_write {
            config.mcp.allow_storage_write = v;
        }
        if let Some(v) = auto_snapshot_on_control {
            config.mcp.auto_snapshot_on_control = v;
        }
        Ok(())
    })?;
    mcp::reconcile_mcp(&host).await?;
    Ok(mcp::status_json(&host))
}

#[tauri::command]
fn app_mcp_status(host: tauri::State<Arc<Host>>) -> Value {
    mcp::status_json(&host)
}

#[tauri::command]
async fn app_mcp_toggle_session(
    active: bool,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    host.mcp.set_session_override(Some(active));
    mcp::reconcile_mcp(&host).await?;
    Ok(mcp::status_json(&host))
}

#[tauri::command]
fn app_mcp_set_paused(paused: bool, host: tauri::State<Arc<Host>>) -> Result<Value> {
    host.mcp.paused.store(paused, Ordering::SeqCst);
    let _ = mcp::sync_instance_registry(&host);
    Ok(mcp::status_json(&host))
}

#[tauri::command]
async fn app_mcp_bridge_reply(
    req_id: String,
    ok: bool,
    result: Option<Value>,
    err: Option<String>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<()> {
    host.mcp
        .complete_bridge_async(&req_id, ok, result.unwrap_or(Value::Null), err)
        .await;
    Ok(())
}

#[tauri::command]
fn app_open_restore_tool(app: tauri::AppHandle, host: tauri::State<Arc<Host>>) -> Result<()> {
    #[cfg(desktop)]
    {
        let folder = host.directory.join("browser-tools");
        std::fs::create_dir_all(&folder).map_err(error)?;
        atomic_file(
            &folder.join("localstorage-extractor.html"),
            include_bytes!("../../localstorage-extractor.html"),
        )?;
        atomic_file(
            &folder.join("browser-storage-restore.js"),
            include_bytes!("../../browser-storage-restore.js"),
        )?;
        atomic_file(
            &folder.join("browser-storage-bundle.js"),
            include_bytes!("../../browser-storage-bundle.js"),
        )?;
        app.opener()
            .open_path(
                folder.join("localstorage-extractor.html").to_string_lossy(),
                None::<&str>,
            )
            .map_err(error)
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, host);
        Err("외부 브라우저 세이브 도구는 데스크톱에서만 열 수 있습니다.".into())
    }
}

#[cfg(desktop)]
fn validate_icon_rgba(rgba: &[u8], width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return Err("아이콘 크기는 1~256px 범위여야 합니다.".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or("아이콘 크기 계산이 범위를 초과했습니다.")?;
    if rgba.len() != expected {
        return Err("아이콘 RGBA 데이터 길이가 크기와 일치하지 않습니다.".into());
    }
    Ok(())
}

fn clamp_zoom(zoom: f64) -> f64 {
    let base = if zoom.is_finite() {
        zoom.clamp(0.5, 2.0)
    } else {
        1.0
    };
    (base * 100.0).round() / 100.0
}

#[cfg(desktop)]
fn rect_contains_point(rx: i32, ry: i32, rw: u32, rh: u32, px: i64, py: i64) -> bool {
    let x0 = rx as i64;
    let y0 = ry as i64;
    px >= x0 && px < x0 + rw as i64 && py >= y0 && py < y0 + rh as i64
}

#[cfg(desktop)]
fn bounds_visible_on_monitors(bounds: &WindowBounds, monitors: &[tauri::Monitor]) -> bool {
    if bounds.width < 400
        || bounds.height < 300
        || bounds.width > 7680
        || bounds.height > 4320
        || bounds.x < -16000
        || bounds.y < -16000
        || monitors.is_empty()
    {
        return false;
    }
    let cx = bounds.x as i64 + (bounds.width as i64) / 2;
    let cy = bounds.y as i64 + (bounds.height as i64) / 2;
    monitors.iter().any(|m| {
        let p = m.position();
        let s = m.size();
        rect_contains_point(p.x, p.y, s.width, s.height, cx, cy)
    })
}

#[cfg(desktop)]
fn capture_window_bounds(
    window: &tauri::WebviewWindow,
    prev: Option<&WindowBounds>,
) -> Option<WindowBounds> {
    if window.is_fullscreen().unwrap_or(false) {
        return prev.cloned();
    }
    let maximized = window.is_maximized().unwrap_or(false);
    if maximized {
        if let Some(existing) = prev {
            return Some(WindowBounds {
                maximized: true,
                ..existing.clone()
            });
        }
        return Some(WindowBounds {
            x: 100,
            y: 100,
            width: 1440,
            height: 900,
            maximized: true,
        });
    }
    let pos = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    if pos.x <= -32000 || pos.y <= -32000 || size.width < 400 || size.height < 300 {
        return None;
    }
    Some(WindowBounds {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
        maximized: false,
    })
}

#[tauri::command]
fn app_set_game_preferences(
    id: String,
    audio_volume: Option<u8>,
    audio_muted: Option<bool>,
    zoom: Option<f64>,
    pinned: Option<bool>,
    note: Option<String>,
    host: tauri::State<Arc<Host>>,
) -> Result<()> {
    update_config(&host, |config| {
        let entry = config
            .games
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("게임을 찾지 못했습니다.")?;
        if let Some(v) = audio_volume {
            entry.audio_volume = Some(v.min(100));
        }
        if let Some(m) = audio_muted {
            entry.audio_muted = Some(m);
        }
        if let Some(z) = zoom {
            entry.zoom = Some(clamp_zoom(z));
        }
        if let Some(p) = pinned {
            entry.pinned = p;
        }
        if let Some(raw_note) = &note {
            let trimmed = raw_note.trim();
            entry.note = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.chars().take(120).collect())
            };
        }
        Ok(())
    })
}

#[tauri::command]
fn app_toggle_fullscreen(window: tauri::WebviewWindow) -> Result<bool> {
    #[cfg(desktop)]
    {
        let next = !window.is_fullscreen().unwrap_or(false);
        window.set_fullscreen(next).map_err(error)?;
        Ok(next)
    }
    #[cfg(not(desktop))]
    {
        let _ = window;
        Ok(false)
    }
}

#[tauri::command]
fn app_set_zoom(
    id: Option<String>,
    zoom: f64,
    window: tauri::WebviewWindow,
    host: tauri::State<Arc<Host>>,
) -> Result<f64> {
    let clamped = clamp_zoom(zoom);
    #[cfg(desktop)]
    window.set_zoom(clamped).map_err(error)?;
    #[cfg(not(desktop))]
    let _ = window;
    if let Some(game_id) = id {
        update_config(&host, |config| {
            if let Some(entry) = config.games.iter_mut().find(|g| g.id == game_id) {
                entry.zoom = Some(clamped);
            }
            Ok(())
        })?;
    }
    Ok(clamped)
}

#[tauri::command]
fn app_open_game_folder(
    id: String,
    app: tauri::AppHandle,
    host: tauri::State<Arc<Host>>,
) -> Result<()> {
    #[cfg(desktop)]
    {
        let config = sync_config_from_disk(&host)?;
        let entry = config
            .games
            .iter()
            .find(|g| g.id == id)
            .ok_or("게임을 찾지 못했습니다.")?;
        let folder = entry
            .html_path
            .parent()
            .filter(|p| p.is_dir())
            .ok_or("게임 폴더를 찾을 수 없습니다.")?;
        app.opener()
            .open_path(strip_windows_prefix(folder.to_path_buf()).to_string_lossy(), None::<&str>)
            .map_err(error)
    }
    #[cfg(not(desktop))]
    {
        let _ = (id, app, host);
        Err("모바일 환경에서는 폴더 열기를 지원하지 않습니다.".into())
    }
}

#[tauri::command]
fn app_save_window_bounds(
    window: tauri::WebviewWindow,
    host: tauri::State<Arc<Host>>,
) -> Result<()> {
    #[cfg(desktop)]
    {
        if host.testing || window.label() != "main" {
            return Ok(());
        }
        let prev = host.config.read().map_err(error)?.window_bounds.clone();
        if let Some(bounds) = capture_window_bounds(&window, prev.as_ref()) {
            update_config(&host, |config| {
                config.window_bounds = Some(bounds.clone());
                Ok(())
            })?;
        }
    }
    #[cfg(not(desktop))]
    let _ = (window, host);
    Ok(())
}

#[tauri::command]
fn app_set_window_chrome(
    title: Option<String>,
    icon_rgba: Option<Vec<u8>>,
    icon_width: Option<u32>,
    icon_height: Option<u32>,
    window: tauri::WebviewWindow,
) -> Result<()> {
    #[cfg(desktop)]
    {
        if let Some(raw_title) = title {
            let trimmed = raw_title.trim();
            if !trimmed.is_empty() {
                window.set_title(trimmed).map_err(error)?;
            }
        }
        if let (Some(rgba), Some(w), Some(h)) = (icon_rgba, icon_width, icon_height) {
            validate_icon_rgba(&rgba, w, h)?;
            let image = tauri::image::Image::new_owned(rgba, w, h);
            window.set_icon(image).map_err(error)?;
        }
    }
    #[cfg(not(desktop))]
    let _ = (title, icon_rgba, icon_width, icon_height, window);
    Ok(())
}

#[tauri::command]
async fn app_check_update(
    _manual: Option<bool>,
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    let config = sync_config_from_disk(&host)?;
    let keys = match updater::embedded_public_keys() {
        Ok(k) => k,
        Err(e) => {
            return serde_json::to_value(updater::UpdateCheckResult {
                ok: false,
                configured: false,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: env!("CARGO_PKG_VERSION").to_string(),
                remote_version: None,
                manifest: None,
                error: Some(e),
            })
            .map_err(error);
        }
    };
    #[cfg(not(target_os = "android"))]
    let result = {
        let _ = app;
        updater::check_for_update_from_url(
            updater::LATEST_MANIFEST_URL,
            env!("CARGO_PKG_VERSION"),
            &keys,
            config.skipped_update_version.as_deref(),
            false,
        )
        .await
    };
    #[cfg(target_os = "android")]
    let result = {
        let handle = app.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            handle.nll_android().fetch_text(updater::LATEST_ANDROID_MANIFEST_URL, 256 * 1024)
        })
        .await
        .map_err(error)?;
        match fetched {
            Ok(text) => updater::evaluate_manifest_bytes(
                text.as_bytes(),
                env!("CARGO_PKG_VERSION"),
                &keys,
                config.skipped_update_version.as_deref(),
                false,
            ),
            Err(e) => updater::UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: env!("CARGO_PKG_VERSION").to_string(),
                remote_version: None,
                manifest: None,
                error: Some(e),
            },
        }
    };
    update_check_response(&result, &keys)
}

fn update_check_response(
    result: &updater::UpdateCheckResult,
    keys: &updater::PublicKeyBundle,
) -> Result<Value> {
    let mut response = serde_json::to_value(result).map_err(error)?;
    // Display only the local verification keys, never keys from the downloaded manifest.
    if result.ok && result.available && result.manifest.is_some() {
        response["verificationKeys"] = serde_json::to_value(keys).map_err(error)?;
    }
    Ok(response)
}

#[tauri::command]
fn app_set_update_preferences(
    auto_check_updates: Option<bool>,
    skipped_update_version: Option<Option<String>>,
    host: tauri::State<Arc<Host>>,
) -> Result<Value> {
    let updated = update_config(&host, |config| {
        if let Some(enabled) = auto_check_updates {
            config.auto_check_updates = enabled;
        }
        if let Some(skipped) = &skipped_update_version {
            config.skipped_update_version = skipped
                .as_ref()
                .map(|v| v.trim().trim_start_matches('v').to_string())
                .filter(|v| !v.is_empty());
        }
        Ok((config.auto_check_updates, config.skipped_update_version.clone()))
    })?;
    Ok(json!({
        "autoCheckUpdates": updated.0,
        "skippedUpdateVersion": updated.1
    }))
}

#[tauri::command]
fn app_open_release_url(url: Option<String>, app: tauri::AppHandle) -> Result<()> {
    let parsed = updater::validate_release_url(
        url.as_deref().unwrap_or(updater::DEFAULT_RELEASES_URL),
    )?;
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(error)
}

#[tauri::command]
async fn app_download_and_apply_update(
    manifest: updater::ReleaseManifest,
    app: tauri::AppHandle,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    if host.testing {
        return Err("테스트 모드에서는 실행 파일 자동 교체를 실행하지 않습니다.".into());
    }
    if host.game.read().map_err(error)?.is_some() {
        return Err("게임 실행 중에는 업데이트를 적용할 수 없습니다. 게임을 먼저 종료해 주세요.".into());
    }
    if !updater::is_newer_version(env!("CARGO_PKG_VERSION"), &manifest.version)? {
        return Err("현재 실행기보다 새 버전이 아닙니다.".into());
    }
    let keys = updater::embedded_public_keys()?;

    #[cfg(not(target_os = "android"))]
    {
        let current_exe = strip_windows_prefix(std::env::current_exe().map_err(error)?);

        let app_for_progress = app.clone();
        let staged_tmp = updater::download_and_verify_to_temp(
            &manifest,
            &keys,
            &current_exe,
            false,
            cfg!(windows),
            move |evt| {
                let _ = app_for_progress.emit("launcher-update-progress", &evt);
            },
        )
        .await?;

        let _ = app.emit(
            "launcher-update-progress",
            updater::UpdateProgressEvent {
                phase: "applying".into(),
                downloaded: manifest.size,
                total: manifest.size,
                percent: 100,
            },
        );

        let stores: Vec<Arc<Store>> = host.stores.lock().await.values().cloned().collect();
        for store in stores {
            store.checkpoint().await?;
        }
        release_game_lock(&host);
        host.closing.store(true, Ordering::SeqCst);
        mcp::shutdown_mcp(&host).await;

        let old_exe = match updater::replace_executable_atomically(&current_exe, &staged_tmp) {
            Ok(p) => p,
            Err(e) => {
                host.closing.store(false, Ordering::SeqCst);
                return Err(e);
            }
        };

        if let Err(e) = std::process::Command::new(&current_exe).spawn() {
            let _ = std::fs::rename(&old_exe, &current_exe);
            host.closing.store(false, Ordering::SeqCst);
            return Err(format!("새 버전 실행기 재시작에 실패했습니다: {e}"));
        }

        app.exit(0);
        Ok(json!({ "restarting": true, "version": manifest.version }))
    }

    #[cfg(target_os = "android")]
    {
        updater::verify_manifest_signatures(&manifest, &keys)?;
        let _ = updater::validate_download_url(&manifest.download_url, false)?;
        let permission_handle = app.clone();
        let granted = tokio::task::spawn_blocking(move || {
            permission_handle.nll_android().ensure_install_permission()
        })
        .await
        .map_err(error)??;
        if !granted {
            return Ok(json!({
                "androidInstaller": true,
                "started": false,
                "needsPermission": true,
                "version": manifest.version
            }));
        }
        let cache_dir = app.path().app_cache_dir().map_err(error)?;
        let updates_dir = cache_dir.join("updates");
        std::fs::create_dir_all(&updates_dir).map_err(error)?;
        let apk_dest = updates_dir.join("nll-update.apk");
        let apk_dest_str = apk_dest.to_string_lossy().into_owned();

        let _ = app.emit(
            "launcher-update-progress",
            updater::UpdateProgressEvent {
                phase: "connecting".into(),
                downloaded: 0,
                total: manifest.size,
                percent: 0,
            },
        );

        let dl_handle = app.clone();
        let dl_url = manifest.download_url.clone();
        let dl_dest = apk_dest_str.clone();
        let dl_size = manifest.size;
        tokio::task::spawn_blocking(move || {
            dl_handle
                .nll_android()
                .download_file(&dl_url, &dl_dest, dl_size.max(256 * 1024 * 1024))
        })
        .await
        .map_err(error)??;

        let _ = app.emit(
            "launcher-update-progress",
            updater::UpdateProgressEvent {
                phase: "verifying".into(),
                downloaded: manifest.size,
                total: manifest.size,
                percent: 100,
            },
        );

        let verify_path = apk_dest.clone();
        let verify_manifest = manifest.clone();
        let verify_keys = keys;
        let verify_res = tokio::task::spawn_blocking(move || {
            updater::verify_downloaded_file(&verify_path, &verify_manifest, &verify_keys, false, false, true)
        })
        .await
        .map_err(error)?;
        if let Err(e) = verify_res {
            let _ = std::fs::remove_file(&apk_dest);
            return Err(e);
        }

        let stores: Vec<Arc<Store>> = host.stores.lock().await.values().cloned().collect();
        for store in stores {
            store.checkpoint().await?;
        }

        let install_handle = app.clone();
        let install_path = apk_dest_str;
        let res = tokio::task::spawn_blocking(move || install_handle.nll_android().install_apk(&install_path))
            .await
            .map_err(error)??;

        Ok(json!({
            "androidInstaller": true,
            "started": res.started,
            "needsPermission": res.needs_permission,
            "version": manifest.version
        }))
    }
}

#[tauri::command]
fn app_request_close(window: tauri::WebviewWindow) -> Result<()> {
    #[cfg(desktop)]
    {
        window.close().map_err(error)
    }
    #[cfg(not(desktop))]
    {
        window.emit("launcher-close-requested", ()).map_err(error)
    }
}

#[tauri::command]
async fn app_exit(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<()> {
    #[cfg(desktop)]
    if !host.testing && window.label() == "main" {
        let prev = host
            .config
            .read()
            .ok()
            .and_then(|c| c.window_bounds.clone());
        if let Some(bounds) = capture_window_bounds(&window, prev.as_ref()) {
            let _ = update_config(&host, |config| {
                config.window_bounds = Some(bounds.clone());
                Ok(())
            });
        }
    }
    #[cfg(not(desktop))]
    let _ = window;
    let stores: Vec<Arc<Store>> = host.stores.lock().await.values().cloned().collect();
    for store in stores {
        store.checkpoint().await?;
    }
    release_game_lock(&host);
    host.closing.store(true, Ordering::SeqCst);
    mcp::shutdown_mcp(&host).await;
    #[cfg(target_os = "android")]
    {
        app.nll_android().finish_app(false)?;
    }
    #[cfg(not(target_os = "android"))]
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn app_local_proxy(
    request: tauri::ipc::Request<'_>,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<tauri::ipc::Response> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("Binary proxy request required".into());
    };
    let frame = local_proxy::handle_proxy_command(&host, bytes).await?;
    Ok(tauri::ipc::Response::new(frame))
}

#[tauri::command]
async fn app_collect(host: tauri::State<'_, Arc<Host>>) -> Result<Value> {
    let active_id = current_game_id(&host)?;
    ensure_not_locked_elsewhere(&host, &active_id)?;
    current_store(&host)?.collect().await
}

#[tauri::command]
fn app_test_report(report: Value, host: tauri::State<Arc<Host>>) -> Result<()> {
    if !host.testing {
        return Err("Not a test run".into());
    }
    atomic_file(
        &host.directory.join("integration-report.json"),
        &serde_json::to_vec_pretty(&report).map_err(error)?,
    )
}

#[tauri::command]
async fn app_test_import_legacy(
    path: PathBuf,
    host: tauri::State<'_, Arc<Host>>,
) -> Result<Value> {
    let path = path.canonicalize().map_err(error)?;
    if !host.testing || !path.starts_with(host.directory.canonicalize().map_err(error)?) {
        return Err("Test source outside isolated directory".into());
    }
    current_store(&host)?.import_legacy(&path).await
}

struct ResourceResponse {
    body: Vec<u8>,
    mime: String,
    status: u16,
    content_range: Option<String>,
    cache_control: &'static str,
    etag: Option<String>,
}

fn make_etag(meta: &std::fs::Metadata) -> String {
    let (len, modified_nanos) = file_stamp(meta);
    format!("\"{len:x}-{modified_nanos:x}\"")
}

fn if_none_match_matches(request: &tauri::http::Request<Vec<u8>>, etag: &str) -> bool {
    let Some(header) = request
        .headers()
        .get("If-None-Match")
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    header
        .split(',')
        .map(str::trim)
        .any(|tag| tag == etag || tag == "*")
}

fn resource(
    host: &Host,
    request: &tauri::http::Request<Vec<u8>>,
) -> Result<Option<ResourceResponse>> {
    let path = percent_encoding::percent_decode_str(request.uri().path())
        .decode_utf8()
        .map_err(error)?;
    if host.testing && path == "/__test_payload__.json" {
        return Ok(Some(ResourceResponse {
            body: std::fs::read(host.directory.join("payload.json")).map_err(error)?,
            mime: "application/json".into(),
            status: 200,
            content_range: None,
            cache_control: "no-store",
            etag: None,
        }));
    }
    if path == "/__value__" {
        let store = current_store(host)?;
        let url = tauri::Url::parse(&request.uri().to_string()).map_err(error)?;
        let key = url
            .query_pairs()
            .find(|(k, _)| k == "key")
            .map(|(_, v)| v.into_owned())
            .ok_or("Missing save key")?;
        let (commit, bytes) = store.read_blocking("chunks", &key)?;
        let json = format!(
            "{{\"text\":{},\"revision\":{},\"id\":{},\"verified\":true}}",
            value_json(&commit, &bytes)?,
            commit.request.revision,
            serde_json::to_string(&commit.request.id).map_err(error)?
        );
        return Ok(Some(ResourceResponse {
            body: json.into_bytes(),
            mime: "application/json".into(),
            status: 200,
            content_range: None,
            cache_control: "no-store",
            etag: None,
        }));
    }
    if let Some(id) = path.strip_prefix("/__favicon__/") {
        if !valid_game_id(id) {
            return Err("Invalid favicon identifier".into());
        }
        let (html_path, custom_icon) = {
            let config = host.config.read().map_err(error)?;
            let found = config.games.iter().find(|g| g.id == id);
            (
                found.map(|g| g.html_path.clone()),
                found.and_then(|g| g.custom_icon_path.clone()),
            )
        };
        let file_path = if let Some(icon_path) = custom_icon
            && icon_path.is_file()
        {
            icon_path
        } else {
            let Some(html_path) = html_path else {
                return Err("Favicon target missing".into());
            };
            let meta = inspect_html_metadata_cached(host, &html_path);
            match meta.favicon {
                FaviconKind::File(file_path) => file_path,
                _ => return Err("Favicon not found".into()),
            }
        };
        let mime = mime_guess::from_path(&file_path)
            .first_or_octet_stream()
            .to_string();
        let meta = std::fs::metadata(&file_path).map_err(error)?;
        let etag = make_etag(&meta);
        if if_none_match_matches(request, &etag) {
            return Ok(Some(ResourceResponse {
                body: Vec::new(),
                mime,
                status: 304,
                content_range: None,
                cache_control: "private, max-age=300",
                etag: Some(etag),
            }));
        }
        let bytes = std::fs::read(&file_path).map_err(error)?;
        return Ok(Some(ResourceResponse {
            body: bytes,
            mime,
            status: 200,
            content_range: None,
            cache_control: "private, max-age=300",
            etag: Some(etag),
        }));
    }

    let Some(relative) = path.strip_prefix("/__game__/") else {
        return Ok(None);
    };
    let guard = host.game.read().map_err(error)?;
    let game = guard.as_ref().ok_or("Game not mounted")?;
    let (token, relative) = relative.split_once('/').ok_or("Invalid game URL")?;
    if token != game.token || relative.contains('\\') {
        return Err("Invalid game mount".into());
    }
    let relative = Path::new(relative);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Invalid game path".into());
    }
    if relative == game.entry {
        let html_bytes = {
            let mut locked = game.html.lock().map_err(error)?;
            if game.source_path.is_some() {
                locked.take()
            } else {
                locked.clone()
            }
        };
        let bytes = match html_bytes {
            Some(bytes) => bytes,
            None => {
                let Some(src) = &game.source_path else {
                    return Err("Game HTML unavailable".into());
                };
                let raw = std::fs::read(src).map_err(error)?;
                rewrite_game_html_raw(
                    raw,
                    game.rewritten_runtime.as_deref(),
                    game.unified_storage,
                )?
            }
        };
        return Ok(Some(ResourceResponse {
            body: bytes,
            mime: "text/html; charset=utf-8".into(),
            status: 200,
            content_range: None,
            cache_control: "no-store",
            etag: None,
        }));
    }
    let target = strip_windows_prefix(game.root.join(relative).canonicalize().map_err(error)?);
    if !target.starts_with(&game.root) || !target.is_file() {
        return Err("Game asset outside selected folder".into());
    }
    let mime = mime_guess::from_path(&target)
        .first_or_octet_stream()
        .to_string();
    let mut file = std::fs::File::open(&target).map_err(error)?;
    let meta = file.metadata().map_err(error)?;
    let size = meta.len();
    let etag = make_etag(&meta);
    if let Some(range) = request
        .headers()
        .get("Range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes="))
    {
        let (start, end) = range.split_once('-').ok_or("Invalid range")?;
        let start: u64 = start.parse().map_err(error)?;
        if start >= size {
            return Err("Range outside asset".into());
        }
        let end = end
            .parse::<u64>()
            .unwrap_or(size - 1)
            .min(size - 1)
            .min(start + 4 * 1024 * 1024 - 1);
        if end < start {
            return Err("Invalid range".into());
        }
        file.seek(SeekFrom::Start(start)).map_err(error)?;
        let mut bytes = vec![0; (end - start + 1) as usize];
        file.read_exact(&mut bytes).map_err(error)?;
        return Ok(Some(ResourceResponse {
            body: bytes,
            mime,
            status: 206,
            content_range: Some(format!("bytes {start}-{end}/{size}")),
            cache_control: "private, max-age=3600",
            etag: Some(etag),
        }));
    }
    if if_none_match_matches(request, &etag) {
        return Ok(Some(ResourceResponse {
            body: Vec::new(),
            mime,
            status: 304,
            content_range: None,
            cache_control: "private, max-age=3600",
            etag: Some(etag),
        }));
    }
    if size > MAX_GAME_HTML_BYTES as u64 {
        return Err("Asset is too large without a range request".into());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.read_to_end(&mut bytes).map_err(error)?;
    Ok(Some(ResourceResponse {
        body: bytes,
        mime,
        status: 200,
        content_range: None,
        cache_control: "private, max-age=3600",
        etag: Some(etag),
    }))
}

fn apply_resource_response(
    host: &Host,
    request: &tauri::http::Request<Vec<u8>>,
    response: &mut tauri::http::Response<Cow<'static, [u8]>>,
) {
    match resource(host, request) {
        Ok(None) => return,
        Ok(Some(res)) => {
            *response.status_mut() = tauri::http::StatusCode::from_u16(res.status).unwrap();
            response
                .headers_mut()
                .insert("Content-Type", res.mime.parse().unwrap());
            response
                .headers_mut()
                .insert("Cache-Control", res.cache_control.parse().unwrap());
            response
                .headers_mut()
                .insert("Accept-Ranges", "bytes".parse().unwrap());
            response.headers_mut().remove("Content-Security-Policy");
            if let Some(etag) = res.etag {
                response
                    .headers_mut()
                    .insert("ETag", etag.parse().unwrap());
            }
            if let Some(range) = res.content_range {
                response
                    .headers_mut()
                    .insert("Content-Range", range.parse().unwrap());
            }
            *response.body_mut() = Cow::Owned(res.body);
        }
        Err(e) => {
            *response.status_mut() = tauri::http::StatusCode::NOT_FOUND;
            response.headers_mut().remove("Content-Security-Policy");
            *response.body_mut() = Cow::Owned(e.into_bytes());
        }
    }
}

#[cfg(desktop)]
fn handle_new_window(
    app: tauri::AppHandle,
    host: Arc<Host>,
    popup_seq: Arc<AtomicU64>,
    url: tauri::Url,
    features: tauri::webview::NewWindowFeatures,
) -> tauri::webview::NewWindowResponse<tauri::Wry> {
    let label = format!("popup-{}", popup_seq.fetch_add(1, Ordering::Relaxed));
    let title = if url.as_str() == "about:blank" {
        "NLL 실행기"
    } else {
        url.as_str()
    };
    let res_host = host.clone();
    let nested_app = app.clone();
    let nested_host = host;
    let nested_seq = popup_seq;

    let builder = tauri::WebviewWindowBuilder::new(
        &app,
        label,
        tauri::WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title(title)
    .inner_size(1100.0, 780.0)
    .window_features(features)
    .on_document_title_changed(|window, title| {
        if !title.trim().is_empty() {
            let _ = window.set_title(&title);
        }
    })
    .on_web_resource_request(move |request, response| {
        apply_resource_response(&res_host, &request, response);
    })
    .on_new_window(move |url, features| {
        handle_new_window(
            nested_app.clone(),
            nested_host.clone(),
            nested_seq.clone(),
            url,
            features,
        )
    });

    match builder.build() {
        Ok(window) => tauri::webview::NewWindowResponse::Create { window },
        Err(e) => {
            eprintln!("popup create failed: {e}");
            tauri::webview::NewWindowResponse::Allow
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(not(target_os = "android"))]
    updater::cleanup_old_exe_on_startup();
    let args: Vec<String> = std::env::args().collect();
    #[cfg(desktop)]
    if args.iter().any(|v| v == "--mcp-stdio") {
        let code = mcp::stdio::run_stdio_bridge(&args);
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }
    let argument = |name: &str| {
        args.iter()
            .position(|v| v == name)
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
    };
    let test_directory = if cfg!(desktop) { argument("--test-data") } else { None };
    let testing = test_directory.is_some();
    let initial_game = if cfg!(desktop) { argument("--game") } else { None };
    let initial_game_id = if cfg!(desktop) {
        argument("--game-id").map(|p| p.to_string_lossy().into_owned())
    } else {
        None
    };
    let cli_mcp = cfg!(desktop) && args.iter().any(|v| v == "--mcp");
    let cli_launch_game_id = initial_game_id.clone();

    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_nll_android::init());
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_dialog::init());
    }
    builder = builder
        .invoke_handler(tauri::generate_handler![
            app_info,
            app_pick_add_game,
            app_pick_backup_text,
            app_set_android_ui,
            app_inspect_game_path,
            app_read_text_file_for_drop,
            app_add_game,
            app_select_game,
            app_rename_game,
            app_pick_replace_html,
            app_apply_managed_replace,
            app_duplicate_profile,
            app_remove_game,
            app_set_auto_launch,
            app_auto_launch,
            app_set_preferences,
            app_set_game_preferences,
            app_toggle_fullscreen,
            app_set_zoom,
            app_open_game_folder,
            app_save_window_bounds,
            app_game_runtime,
            app_prepare_game,
            app_unmount_game,
            proto_prepare,
            proto_commit,
            proto_abort,
            proto_upload,
            proto_head,
            proto_snapshot,
            proto_remove_many,
            app_activate_import,
            app_import_legacy,
            app_export,
            app_create_snapshot,
            app_list_snapshots,
            app_read_snapshot_bundle,
            app_delete_snapshot,
            app_record_play_time,
            app_pick_custom_icon,
            app_export_library,
            app_pick_library_bundle,
            app_create_shortcut,
            app_set_mcp_config,
            app_mcp_status,
            app_mcp_toggle_session,
            app_mcp_set_paused,
            app_mcp_bridge_reply,
            app_open_restore_tool,
            app_set_window_chrome,
            app_check_update,
            app_set_update_preferences,
            app_download_and_apply_update,
            app_open_release_url,
            app_request_close,
            app_exit,
            app_test_report,
            app_test_import_legacy,
            app_local_proxy,
            app_collect
        ])
        .setup(move |app| {
            let directory = if let Some(path) = test_directory {
                let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .join(".tmp/tauri-launcher");
                std::fs::create_dir_all(&root)?;
                let root = root.canonicalize()?;
                if path.parent().ok_or("Missing test parent")?.canonicalize()? != root {
                    return Err("Test directory must stay under .tmp/tauri-launcher".into());
                }
                std::fs::create_dir_all(&path)?;
                let path = path.canonicalize()?;
                if !path.starts_with(&root) {
                    return Err("Test directory escapes test root".into());
                }
                strip_windows_prefix(path)
            } else {
                let app_dir = strip_windows_prefix(app.path().app_data_dir()?);
                if let Some(parent) = app_dir.parent() {
                    let legacy_dir = parent.join(LEGACY_APP_IDENTIFIER);
                    if let Err(e) = migrate_legacy_dir_pair(&legacy_dir, &app_dir) {
                        eprintln!("Legacy app data migration skipped ({CURRENT_APP_IDENTIFIER}): {e}");
                    }
                }
                app_dir
            };
            std::fs::create_dir_all(&directory)?;
            let mut config: Config = if directory.join("launcher-config.json").is_file() {
                serde_json::from_slice(&std::fs::read(directory.join("launcher-config.json"))?)
                    .unwrap_or_default()
            } else {
                Config::default()
            };
            if config.version < 2 {
                config.version = 2;
            }
            if config.selected_game_id.is_none() {
                config.selected_game_id = config.games.first().map(|g| g.id.clone());
            }
            #[cfg(desktop)]
            let saved_bounds = config.window_bounds.clone();
            let initial_selected = config.selected_game_id.clone();
            let host = Arc::new(Host {
                directory: directory.clone(),
                stores: tokio::sync::Mutex::new(HashMap::new()),
                store_order: Mutex::new(VecDeque::new()),
                active_store: RwLock::new(None),
                config: RwLock::new(config),
                html_meta_cache: RwLock::new(HashMap::new()),
                game: RwLock::new(None),
                running_lock: RwLock::new(None),
                mcp: Arc::new(mcp::McpRuntime::new()),
                cli_mcp,
                cli_launch_game_id,
                closing: AtomicBool::new(false),
                testing,
            });
            host.mcp.set_app_handle(app.handle().clone());
            tauri::async_runtime::block_on(async {
                if let Some(path) = initial_game {
                    ensure_cli_game(&host, path).await?;
                } else if let Some(target_id) = initial_game_id {
                    let matched = {
                        let cfg = host.config.read().map_err(error)?;
                        cfg.games.iter().any(|g| g.id == target_id)
                    };
                    if matched {
                        update_config(&host, |cfg| {
                            cfg.selected_game_id = Some(target_id.clone());
                            Ok(())
                        })?;
                        let _ = activate_game_store(&host, &target_id).await;
                    }
                } else if let Some(id) = initial_selected {
                    let _ = activate_game_store(&host, &id).await;
                }
                #[cfg(desktop)]
                let _ = mcp::reconcile_mcp(&host).await;
                Result::Ok(())
            })?;
            app.manage(host.clone());
            let res_host = host.clone();
            #[cfg(desktop)]
            let profile = directory.join("webview-profile");
            #[cfg(desktop)]
            let popup_seq = Arc::new(AtomicU64::new(1));
            #[cfg(desktop)]
            let nw_app = app.handle().clone();
            #[cfg(desktop)]
            let nw_host = host.clone();
            #[cfg(desktop)]
            let nw_seq = popup_seq.clone();
            let mut window_builder = tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("launcher.html".into()),
            )
            .on_web_resource_request(move |request, response| {
                apply_resource_response(&res_host, &request, response);
            });
            #[cfg(desktop)]
            {
                window_builder = window_builder
                    .title("NLL 실행기")
                    .inner_size(1440.0, 900.0)
                    .visible(!testing || args.iter().any(|v| v == "--show"))
                    .data_directory(profile)
                    .additional_browser_args(
                        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required",
                    )
                    .on_new_window(move |url, features| {
                        handle_new_window(
                            nw_app.clone(),
                            nw_host.clone(),
                            nw_seq.clone(),
                            url,
                            features,
                        )
                    });
            }
            let main_window = window_builder.build()?;
            #[cfg(desktop)]
            if !testing
                && let Some(bounds) = saved_bounds
                && let Ok(monitors) = main_window.available_monitors()
                && bounds_visible_on_monitors(&bounds, &monitors)
            {
                if bounds.maximized {
                    let _ = main_window.maximize();
                } else {
                    let _ = main_window
                        .set_size(tauri::PhysicalSize::new(bounds.width, bounds.height));
                    let _ = main_window
                        .set_position(tauri::PhysicalPosition::new(bounds.x, bounds.y));
                }
            }
            #[cfg(not(desktop))]
            let _ = main_window;
            Ok(())
        });

    #[cfg(desktop)]
    {
        builder = builder.on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let host = window.state::<Arc<Host>>();
                    if !host.closing.load(Ordering::SeqCst) {
                        api.prevent_close();
                        let _ = window.emit("launcher-close-requested", ());
                    }
                }
                tauri::WindowEvent::DragDrop(drop_event) => match drop_event {
                    tauri::DragDropEvent::Enter { paths, .. } => {
                        let _ = window.emit(
                            "launcher-file-drag",
                            json!({ "state": "hover", "kind": classify_drop_paths(paths) }),
                        );
                    }
                    tauri::DragDropEvent::Over { .. } => {}
                    tauri::DragDropEvent::Drop { paths, .. } => {
                        let str_paths: Vec<String> = paths
                            .iter()
                            .map(|p| strip_windows_prefix(p.clone()).to_string_lossy().into_owned())
                            .collect();
                        let _ = window.emit(
                            "launcher-file-drag",
                            json!({ "state": "drop", "paths": str_paths }),
                        );
                    }
                    tauri::DragDropEvent::Leave => {
                        let _ = window.emit("launcher-file-drag", json!({ "state": "leave" }));
                    }
                    _ => {}
                },
                _ => {}
            }
        });
    }

    builder
        .run(tauri::generate_context!())
        .expect("Tauri launcher failed");
}

#[cfg(test)]
mod tests;
