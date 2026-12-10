use super::{DEFAULT_MCP_PORT, McpConfig, list_live_instances, probe_worker_alive};
use crate::{Config, Result, error};
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn pick_existing_or_current(base: &Path) -> PathBuf {
    let current = base.join(crate::CURRENT_APP_IDENTIFIER);
    if current.join("launcher-config.json").is_file() || current.join("games").is_dir() {
        return current;
    }
    let legacy = base.join(crate::LEGACY_APP_IDENTIFIER);
    if legacy.join("launcher-config.json").is_file() || legacy.join("games").is_dir() {
        return legacy;
    }
    current
}

fn default_app_data_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    {
        let appdata = std::env::var_os("APPDATA")
            .ok_or("APPDATA 환경 변수를 찾지 못했습니다.")?;
        return Ok(pick_existing_or_current(&PathBuf::from(appdata)));
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            return Ok(pick_existing_or_current(&PathBuf::from(xdg)));
        }
        let home = std::env::var_os("HOME").ok_or("HOME 환경 변수를 찾지 못했습니다.")?;
        Ok(pick_existing_or_current(&PathBuf::from(home).join(".local/share")))
    }
}

fn load_config_mcp(dir: &Path) -> McpConfig {
    std::fs::read(dir.join("launcher-config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Config>(&b).ok())
        .map(|c| c.mcp)
        .unwrap_or_default()
}

fn resolve_hub_port(dir: &Path, explicit_port: Option<u16>, cfg: &McpConfig) -> u16 {
    if let Some(p) = explicit_port
        && p != 0
    {
        return p;
    }
    let instances = list_live_instances(dir, None);
    if let Some(hub) = instances.iter().find(|i| i.is_hub && i.hub_port != 0) {
        return hub.hub_port;
    }
    if cfg.port != 0 {
        cfg.port
    } else {
        DEFAULT_MCP_PORT
    }
}

pub(crate) fn post_mcp_blocking(
    port: u16,
    token: &str,
    session_id: &mut Option<String>,
    body: &[u8],
) -> Result<(u16, Vec<u8>)> {
    let mut stream = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_secs(10),
    )
    .map_err(|e| format!("MCP 허브(127.0.0.1:{port}) 연결 실패: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let sess_hdr = match session_id.as_deref() {
        Some(sid) if !sid.is_empty() => format!("Mcp-Session-Id: {sid}\r\n"),
        _ => String::new(),
    };
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n{sess_hdr}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).map_err(error)?;
    stream.write_all(body).map_err(error)?;
    stream.flush().map_err(error)?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(error)?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("MCP 허브 HTTP 응답 형식이 올바르지 않습니다.")?;
    let header_txt = String::from_utf8_lossy(&raw[..split]);
    let mut lines = header_txt.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(500);
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("mcp-session-id") {
                let val = v.trim();
                if !val.is_empty() {
                    *session_id = Some(val.to_owned());
                }
            }
        }
    }
    Ok((status_code, raw[split + 4..].to_vec()))
}

pub(crate) fn run_stdio_bridge(args: &[String]) -> i32 {
    let arg_val = |flag: &str| -> Option<String> {
        args.iter()
            .position(|v| v == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let test_dir = arg_val("--test-data").map(PathBuf::from);
    let game_id = arg_val("--game-id");
    let explicit_port = arg_val("--port").and_then(|p| p.parse::<u16>().ok());
    let auto_launch = args.iter().any(|a| a == "--auto-launch");

    let dir = match test_dir.clone() {
        Some(p) => p,
        None => match default_app_data_dir() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("NLL --mcp-stdio error: {e}");
                return 1;
            }
        },
    };

    let mut cfg = load_config_mcp(&dir);
    let mut port = resolve_hub_port(&dir, explicit_port, &cfg);

    if !probe_worker_alive(port) && auto_launch {
        if let Ok(exe) = std::env::current_exe() {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--mcp");
            if let Some(td) = &test_dir {
                cmd.arg("--test-data").arg(td);
            }
            if let Some(gid) = &game_id {
                cmd.arg("--game-id").arg(gid);
            }
            if cmd.spawn().is_ok() {
                let deadline = Instant::now() + Duration::from_secs(15);
                while Instant::now() < deadline {
                    cfg = load_config_mcp(&dir);
                    port = resolve_hub_port(&dir, explicit_port, &cfg);
                    if !cfg.token.is_empty() && probe_worker_alive(port) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut session_id: Option<String> = None;

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Re-read config/hub port on demand so hub failover or token update stays seamless
        cfg = load_config_mcp(&dir);
        port = resolve_hub_port(&dir, explicit_port, &cfg);

        match post_mcp_blocking(port, &cfg.token, &mut session_id, trimmed.as_bytes()) {
            Ok((202, _)) => {}
            Ok((status, body)) if status < 400 => {
                if !body.is_empty() {
                    let _ = out.write_all(&body);
                    let _ = out.write_all(b"\n");
                    let _ = out.flush();
                }
            }
            Ok((status, body)) => {
                let id_val = serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .and_then(|v| v.get("id").cloned())
                    .unwrap_or(Value::Null);
                let msg = String::from_utf8_lossy(&body);
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "error": { "code": -32000, "message": format!("HTTP {status}: {msg}") }
                });
                let _ = writeln!(out, "{err_resp}");
                let _ = out.flush();
            }
            Err(e) => {
                let id_val = serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .and_then(|v| v.get("id").cloned())
                    .unwrap_or(Value::Null);
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "error": { "code": -32001, "message": e }
                });
                let _ = writeln!(out, "{err_resp}");
                let _ = out.flush();
            }
        }
    }
    0
}
