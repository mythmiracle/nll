use crate::{
    Host, Result, atomic_file, error, now_secs, open_exclusive_lock_file, sync_config_from_disk,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
#[cfg(not(test))]
use std::sync::atomic::AtomicU64;
use tokio::sync::{Mutex, oneshot, watch};
use uuid::Uuid;

#[cfg(not(test))]
use tauri::{Emitter, Manager};

pub mod http;
pub mod screenshot;
pub mod stdio;
pub mod tools;

pub(crate) const DEFAULT_MCP_PORT: u16 = 39120;

fn default_mcp_mode() -> String {
    "off".to_owned()
}

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpConfig {
    #[serde(default = "default_mcp_mode")]
    pub mode: String,
    #[serde(default = "default_mcp_port")]
    pub port: u16,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub allow_eval: bool,
    #[serde(default)]
    pub allow_storage_write: bool,
    #[serde(default = "default_true")]
    pub auto_snapshot_on_control: bool,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            mode: default_mcp_mode(),
            port: default_mcp_port(),
            token: String::new(),
            allow_eval: false,
            allow_storage_write: false,
            auto_snapshot_on_control: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpInstanceRecord {
    pub instance_id: String,
    pub pid: u32,
    pub worker_port: u16,
    pub hub_port: u16,
    pub is_hub: bool,
    pub active_game_id: Option<String>,
    pub game_name: Option<String>,
    pub running: bool,
    pub paused: bool,
    pub started_at: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct McpLiveState {
    pub active: bool,
    pub role: String,
    pub worker_port: u16,
    pub hub_port: u16,
    pub configured_port: u16,
    pub token: String,
}

#[derive(Clone)]
pub(crate) struct McpContext {
    pub host: Arc<Host>,
}

pub(crate) struct McpRuntime {
    pub instance_id: String,
    pub started_at: u64,
    pub paused: AtomicBool,
    session_override: RwLock<Option<bool>>,
    state: RwLock<McpLiveState>,
    reconcile_mutex: Mutex<()>,
    listeners_cancel: RwLock<Option<watch::Sender<bool>>>,
    #[cfg(not(test))]
    app_handle: RwLock<Option<tauri::AppHandle>>,
    pending_bridge: Mutex<HashMap<String, oneshot::Sender<Result<Value>>>>,
    #[cfg(not(test))]
    bridge_seq: AtomicU64,
    session_targets: RwLock<HashMap<String, String>>,
    auto_snapshotted_sessions: Mutex<HashSet<String>>,
}

impl McpRuntime {
    pub fn new() -> Self {
        let short = &Uuid::new_v4().simple().to_string()[..8];
        Self {
            instance_id: format!("inst_{short}"),
            started_at: now_secs(),
            paused: AtomicBool::new(false),
            session_override: RwLock::new(None),
            state: RwLock::new(McpLiveState {
                role: "off".to_owned(),
                ..Default::default()
            }),
            reconcile_mutex: Mutex::new(()),
            listeners_cancel: RwLock::new(None),
            #[cfg(not(test))]
            app_handle: RwLock::new(None),
            pending_bridge: Mutex::new(HashMap::new()),
            #[cfg(not(test))]
            bridge_seq: AtomicU64::new(1),
            session_targets: RwLock::new(HashMap::new()),
            auto_snapshotted_sessions: Mutex::new(HashSet::new()),
        }
    }

    pub fn set_app_handle(&self, app: tauri::AppHandle) {
        #[cfg(not(test))]
        if let Ok(mut g) = self.app_handle.write() {
            *g = Some(app);
        }
        #[cfg(test)]
        let _ = app;
    }

    #[cfg(not(test))]
    pub fn get_app_handle(&self) -> Option<tauri::AppHandle> {
        self.app_handle.read().ok().and_then(|g| g.clone())
    }

    pub fn set_session_override(&self, val: Option<bool>) {
        if let Ok(mut g) = self.session_override.write() {
            *g = val;
        }
    }

    pub fn get_session_override(&self) -> Option<bool> {
        self.session_override.read().ok().and_then(|g| *g)
    }

    pub fn snapshot_state(&self) -> McpLiveState {
        self.state
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_target_for_session(&self, session_id: &str, instance_id: String) {
        if let Ok(mut g) = self.session_targets.write() {
            g.insert(session_id.to_owned(), instance_id);
        }
    }

    pub fn get_target_for_session(&self, session_id: &str) -> Option<String> {
        self.session_targets
            .read()
            .ok()
            .and_then(|g| g.get(session_id).cloned())
    }

    pub fn clear_session(&self, session_id: &str) {
        if let Ok(mut g) = self.session_targets.write() {
            g.remove(session_id);
        }
    }

    pub async fn mark_auto_snapshotted_if_needed(&self, key: &str) -> bool {
        let mut guard = self.auto_snapshotted_sessions.lock().await;
        guard.insert(key.to_owned())
    }

    pub async fn complete_bridge_async(
        &self,
        req_id: &str,
        ok: bool,
        result: Value,
        err_msg: Option<String>,
    ) {
        let mut guard = self.pending_bridge.lock().await;
        if let Some(tx) = guard.remove(req_id) {
            if ok {
                let _ = tx.send(Ok(result));
            } else {
                let _ = tx.send(Err(err_msg.unwrap_or_else(|| "WebView 브릿지 오류".into())));
            }
        }
    }

    #[cfg(not(test))]
    pub async fn call_webview(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let app = self
            .get_app_handle()
            .ok_or("실행기 WebView 창을 찾을 수 없습니다.")?;
        let main_win = app
            .get_webview_window("main")
            .ok_or("메인 창을 찾을 수 없습니다.")?;
        let seq = self.bridge_seq.fetch_add(1, Ordering::Relaxed);
        let req_id = format!("mcp_req_{seq}");
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending_bridge.lock().await;
            guard.insert(req_id.clone(), tx);
        }
        if let Err(e) = main_win.emit(
            "mcp-bridge-request",
            json!({ "reqId": req_id, "method": method, "params": params }),
        ) {
            self.pending_bridge.lock().await.remove(&req_id);
            return Err(format!("브릿지 이벤트 전달 실패: {e}"));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("WebView 브릿지 응답 채널이 닫혔습니다.".into()),
            Err(_) => {
                self.pending_bridge.lock().await.remove(&req_id);
                Err(format!("WebView 브릿지 응답 시간 초과: {method}"))
            }
        }
    }

    #[cfg(test)]
    pub async fn call_webview(&self, _method: &str, _params: Value, _timeout: Duration) -> Result<Value> {
        Err("WebView not attached in unit test".into())
    }
}

pub(crate) fn generate_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub(crate) fn normalize_mcp_mode(mode: &str) -> &'static str {
    match mode.trim().to_ascii_lowercase().as_str() {
        "always" => "always",
        "shortcut" => "shortcut",
        _ => "off",
    }
}

pub(crate) fn effective_mcp_port(raw: u16) -> u16 {
    if raw == 0 {
        DEFAULT_MCP_PORT
    } else {
        raw
    }
}

pub(crate) fn blocked_local_ports(host: &Host) -> HashSet<u16> {
    let mut ports = HashSet::new();
    if let Ok(cfg) = host.config.read() {
        let configured = effective_mcp_port(cfg.mcp.port);
        if configured != 0 {
            ports.insert(configured);
        }
    }
    let state = host.mcp.snapshot_state();
    for p in [state.hub_port, state.worker_port, state.configured_port] {
        if p != 0 {
            ports.insert(p);
        }
    }
    let json_path = host.directory.join("mcp-instances.json");
    if let Ok(raw) = std::fs::read(&json_path)
        && let Ok(records) = serde_json::from_slice::<Vec<McpInstanceRecord>>(&raw)
    {
        for rec in records {
            if rec.hub_port != 0 {
                ports.insert(rec.hub_port);
            }
            if rec.worker_port != 0 {
                ports.insert(rec.worker_port);
            }
        }
    }
    ports
}

pub(crate) fn should_activate_mcp(host: &Host, cfg: &McpConfig) -> bool {
    if let Some(over) = host.mcp.get_session_override() {
        return over;
    }
    if host.cli_mcp {
        return true;
    }
    normalize_mcp_mode(&cfg.mode) == "always"
}

pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn allowed_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "http://127.0.0.1",
        "http://localhost",
        "http://[::1]",
        "https://127.0.0.1",
        "https://localhost",
        "tauri://localhost",
        "http://tauri.localhost",
    ] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.is_empty() || rest.starts_with(':') || rest.starts_with('/') {
                return true;
            }
        }
    }
    false
}

pub(crate) fn build_ico_from_png_frames(frames: &[Vec<u8>]) -> Result<Vec<u8>> {
    if frames.is_empty() || frames.len() > 16 {
        return Err("아이콘 프레임 개수가 올바르지 않습니다 (1~16개).".into());
    }
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let mut dims = Vec::with_capacity(frames.len());
    for png in frames {
        if png.len() < 24 || &png[0..8] != PNG_SIG || &png[12..16] != b"IHDR" {
            return Err("유효한 PNG 아이콘 프레임이 아닙니다.".into());
        }
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        if w == 0 || h == 0 || w > 256 || h > 256 {
            return Err("아이콘 프레임 크기는 1~256px 범위여야 합니다.".into());
        }
        dims.push((
            if w == 256 { 0u8 } else { w as u8 },
            if h == 256 { 0u8 } else { h as u8 },
            png.len(),
        ));
    }

    let header_len = 6 + 16 * frames.len();
    let total_payload: usize = frames.iter().map(|f| f.len()).sum();
    let mut out = Vec::with_capacity(header_len + total_payload);
    // ICONDIR: reserved(2)=0, type(2)=1 (icon), count(2)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(frames.len() as u16).to_le_bytes());

    let mut offset = header_len as u32;
    for (w_byte, h_byte, len) in &dims {
        out.push(*w_byte);
        out.push(*h_byte);
        out.push(0); // color count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // color planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(*len as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset = offset
            .checked_add(*len as u32)
            .ok_or("아이콘 데이터 크기가 4GiB를 초과했습니다.")?;
    }
    for png in frames {
        out.extend_from_slice(png);
    }
    Ok(out)
}

fn registry_paths(dir: &Path) -> (PathBuf, PathBuf) {
    (
        dir.join("mcp-instances.json"),
        dir.join("mcp-instances.lock"),
    )
}

pub(crate) fn probe_worker_alive(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(80)).is_ok()
}

pub(crate) fn list_live_instances(dir: &Path, self_id: Option<&str>) -> Vec<McpInstanceRecord> {
    let (json_path, lock_path) = registry_paths(dir);
    let _lock = open_exclusive_lock_file(&lock_path).ok();
    let raw = std::fs::read(&json_path).ok();
    let mut list: Vec<McpInstanceRecord> = raw
        .as_deref()
        .and_then(|b| serde_json::from_slice(b).ok())
        .unwrap_or_default();
    let self_pid = std::process::id();
    let before = list.len();
    list.retain(|item| {
        if Some(item.instance_id.as_str()) == self_id || item.pid == self_pid {
            return true;
        }
        probe_worker_alive(item.worker_port)
    });
    if list.len() != before {
        if let Ok(bytes) = serde_json::to_vec_pretty(&list) {
            let _ = atomic_file(&json_path, &bytes);
        }
    }
    list
}

pub(crate) fn sync_instance_registry(host: &Host) -> Result<()> {
    let state = host.mcp.snapshot_state();
    let (json_path, lock_path) = registry_paths(&host.directory);
    std::fs::create_dir_all(&host.directory).map_err(error)?;
    let _lock = open_exclusive_lock_file(&lock_path).map_err(error)?;
    let mut list: Vec<McpInstanceRecord> = std::fs::read(&json_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();

    let self_pid = std::process::id();
    list.retain(|item| {
        item.instance_id != host.mcp.instance_id
            && item.pid != self_pid
            && probe_worker_alive(item.worker_port)
    });

    if state.active && state.worker_port != 0 {
        let cfg = host.config.read().map_err(error)?;
        let active_id = cfg.selected_game_id.clone();
        let game_name = active_id
            .as_deref()
            .and_then(|id| cfg.games.iter().find(|g| g.id == id))
            .map(|g| g.name.clone());
        let running = host.game.read().map_err(error)?.is_some();
        list.push(McpInstanceRecord {
            instance_id: host.mcp.instance_id.clone(),
            pid: self_pid,
            worker_port: state.worker_port,
            hub_port: if state.role == "hub" {
                state.hub_port
            } else {
                state.configured_port
            },
            is_hub: state.role == "hub",
            active_game_id: active_id,
            game_name,
            running,
            paused: host.mcp.paused.load(Ordering::Relaxed),
            started_at: host.mcp.started_at,
        });
    }

    let bytes = serde_json::to_vec_pretty(&list).map_err(error)?;
    atomic_file(&json_path, &bytes)
}

pub(crate) fn remove_from_instance_registry(host: &Host) {
    let (json_path, lock_path) = registry_paths(&host.directory);
    if !json_path.is_file() {
        return;
    }
    if let Ok(_lock) = open_exclusive_lock_file(&lock_path) {
        let mut list: Vec<McpInstanceRecord> = std::fs::read(&json_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        list.retain(|item| item.instance_id != host.mcp.instance_id);
        if let Ok(bytes) = serde_json::to_vec_pretty(&list) {
            let _ = atomic_file(&json_path, &bytes);
        }
    }
}

pub(crate) async fn reconcile_mcp(host: &Arc<Host>) -> Result<McpLiveState> {
    let _guard = host.mcp.reconcile_mutex.lock().await;
    let cfg = {
        let mut cfg = sync_config_from_disk(host)?;
        if cfg.mcp.token.trim().is_empty() {
            cfg.mcp.token = generate_token();
            let tok = cfg.mcp.token.clone();
            drop(cfg);
            let _ = crate::update_config(host, |c| {
                if c.mcp.token.trim().is_empty() {
                    c.mcp.token = tok.clone();
                }
                Ok(())
            });
            sync_config_from_disk(host)?
        } else {
            cfg
        }
    };

    let want_active = !host.closing.load(Ordering::SeqCst) && should_activate_mcp(host, &cfg.mcp);
    let desired_hub_port = effective_mcp_port(cfg.mcp.port);
    let token = cfg.mcp.token.clone();

    let prev = host.mcp.snapshot_state();
    if prev.active && want_active && prev.configured_port == desired_hub_port && prev.token == token
    {
        let _ = sync_instance_registry(host);
        return Ok(prev);
    }

    // Tear down any existing listeners cleanly
    if let Ok(mut cancel_guard) = host.mcp.listeners_cancel.write() {
        if let Some(tx) = cancel_guard.take() {
            let _ = tx.send(true);
        }
    }

    if !want_active {
        let off = McpLiveState {
            active: false,
            role: "off".to_owned(),
            worker_port: 0,
            hub_port: 0,
            configured_port: desired_hub_port,
            token,
        };
        if let Ok(mut st) = host.mcp.state.write() {
            *st = off.clone();
        }
        remove_from_instance_registry(host);
        return Ok(off);
    }

    let (cancel_tx, cancel_rx) = watch::channel(false);
    if let Ok(mut cancel_guard) = host.mcp.listeners_cancel.write() {
        *cancel_guard = Some(cancel_tx);
    }

    let worker_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(error)?;
    let worker_port = worker_listener.local_addr().map_err(error)?.port();

    let hub_try = tokio::net::TcpListener::bind(("127.0.0.1", desired_hub_port)).await;
    let ctx = McpContext { host: host.clone() };

    let worker_ctx = ctx.clone();
    let worker_cancel = cancel_rx.clone();
    tokio::spawn(async move {
        http::serve_listener(worker_listener, worker_ctx, worker_cancel).await;
    });

    let live = match hub_try {
        Ok(hub_listener) => {
            let actual_hub = hub_listener.local_addr().map_err(error)?.port();
            let hub_ctx = ctx.clone();
            let hub_cancel = cancel_rx.clone();
            tokio::spawn(async move {
                http::serve_listener(hub_listener, hub_ctx, hub_cancel).await;
            });
            McpLiveState {
                active: true,
                role: "hub".to_owned(),
                worker_port,
                hub_port: actual_hub,
                configured_port: desired_hub_port,
                token,
            }
        }
        Err(_) => {
            // Worker mode: periodically attempt hub promotion in case current hub exits
            let promo_host = host.clone();
            let mut promo_cancel = cancel_rx.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        changed = promo_cancel.changed() => {
                            if changed.is_err() || *promo_cancel.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_millis(1500)) => {
                            if *promo_cancel.borrow() || promo_host.closing.load(Ordering::SeqCst) {
                                break;
                            }
                            if let Ok(hub_listener) = tokio::net::TcpListener::bind(("127.0.0.1", desired_hub_port)).await {
                                let actual_hub = hub_listener.local_addr().map(|a| a.port()).unwrap_or(desired_hub_port);
                                if let Ok(mut st) = promo_host.mcp.state.write() {
                                    if st.active {
                                        st.role = "hub".to_owned();
                                        st.hub_port = actual_hub;
                                    }
                                }
                                let _ = sync_instance_registry(&promo_host);
                                let hub_ctx = McpContext { host: promo_host.clone() };
                                http::serve_listener(hub_listener, hub_ctx, promo_cancel).await;
                                break;
                            }
                        }
                    }
                }
            });
            McpLiveState {
                active: true,
                role: "worker".to_owned(),
                worker_port,
                hub_port: 0,
                configured_port: desired_hub_port,
                token,
            }
        }
    };

    if let Ok(mut st) = host.mcp.state.write() {
        *st = live.clone();
    }
    let _ = sync_instance_registry(host);
    Ok(live)
}

pub(crate) async fn shutdown_mcp(host: &Arc<Host>) {
    let _guard = host.mcp.reconcile_mutex.lock().await;
    if let Ok(mut cancel_guard) = host.mcp.listeners_cancel.write() {
        if let Some(tx) = cancel_guard.take() {
            let _ = tx.send(true);
        }
    }
    if let Ok(mut st) = host.mcp.state.write() {
        st.active = false;
        st.role = "off".to_owned();
        st.hub_port = 0;
        st.worker_port = 0;
    }
    remove_from_instance_registry(host);
}

pub(crate) fn status_json(host: &Host) -> Value {
    let cfg = host.config.read().map(|g| g.clone()).unwrap_or_default();
    let st = host.mcp.snapshot_state();
    let instances = list_live_instances(&host.directory, Some(&host.mcp.instance_id));
    let exe_path = std::env::current_exe()
        .ok()
        .map(crate::strip_windows_prefix);
    json!({
        "advancedMode": cfg.advanced_mode,
        "mode": normalize_mcp_mode(&cfg.mcp.mode),
        "configuredPort": effective_mcp_port(cfg.mcp.port),
        "token": cfg.mcp.token,
        "allowEval": cfg.mcp.allow_eval,
        "allowStorageWrite": cfg.mcp.allow_storage_write,
        "autoSnapshotOnControl": cfg.mcp.auto_snapshot_on_control,
        "active": st.active,
        "role": st.role,
        "hubPort": st.hub_port,
        "workerPort": st.worker_port,
        "instanceId": host.mcp.instance_id,
        "paused": host.mcp.paused.load(Ordering::Relaxed),
        "exePath": exe_path,
        "instances": instances,
    })
}
