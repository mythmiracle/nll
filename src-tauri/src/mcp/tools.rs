use super::{
    McpContext, McpInstanceRecord, http, list_live_instances, normalize_mcp_mode,
};
#[cfg(not(test))]
use super::screenshot;
use crate::{Result, build_game_summary, current_game_id, sync_config_from_disk};
#[cfg(not(test))]
use base64::Engine;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[cfg(not(test))]
use tauri::Manager;

fn tool_def(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": properties,
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
    })
}

pub(crate) fn tool_definitions() -> Vec<Value> {
    let target_prop = json!({ "type": "string", "description": "대상 창 instanceId, gameId 또는 게임 이름 (생략 시 현재 기본 창)" });
    vec![
        tool_def(
            "mcp_list_instances",
            "현재 MCP 허브에 연결된 모든 NLL 실행기 창(허브/워커) 목록을 조회합니다.",
            json!({}),
            &[],
        ),
        tool_def(
            "mcp_select_instance",
            "이후 도구 호출에서 기본으로 사용할 NLL 실행기 창을 지정합니다.",
            json!({ "target": { "type": "string", "description": "instanceId, gameId 또는 게임 이름" } }),
            &["target"],
        ),
        tool_def(
            "mcp_get_capabilities",
            "현재 대상 창의 MCP 역할, 권한(allowEval, allowStorageWrite) 및 일시중지 상태를 확인합니다.",
            json!({ "target": target_prop }),
            &[],
        ),
        tool_def(
            "launcher_status",
            "실행기 상태(선택 게임, 게임 실행 여부, 볼륨, 배율, 전체화면, 저장 상태)를 조회합니다.",
            json!({ "target": target_prop }),
            &[],
        ),
        tool_def(
            "launcher_list_games",
            "라이브러리에 등록된 전체 게임 목록과 메타데이터를 조회합니다.",
            json!({ "target": target_prop }),
            &[],
        ),
        tool_def(
            "launcher_select_game",
            "실행기에서 다른 게임 프로필로 전환합니다.",
            json!({
                "target": target_prop,
                "gameId": { "type": "string", "description": "전환할 게임 프로필 ID" }
            }),
            &["gameId"],
        ),
        tool_def(
            "launcher_launch_game",
            "현재 선택된 게임(또는 지정 gameId)을 실행합니다.",
            json!({
                "target": target_prop,
                "gameId": { "type": "string", "description": "선택적으로 먼저 전환 후 실행할 gameId" }
            }),
            &[],
        ),
        tool_def(
            "launcher_refresh_game",
            "실행 중인 게임을 다시 불러옵니다(새로고침).",
            json!({ "target": target_prop }),
            &[],
        ),
        tool_def(
            "launcher_return_to_launcher",
            "실행 중인 게임을 안전하게 종료하고 실행기 화면으로 복귀합니다.",
            json!({ "target": target_prop }),
            &[],
        ),
        tool_def(
            "launcher_set_audio",
            "현재 선택된 게임의 볼륨(0~100) 및 음소거를 설정합니다.",
            json!({
                "target": target_prop,
                "volume": { "type": "integer", "minimum": 0, "maximum": 100 },
                "muted": { "type": "boolean" }
            }),
            &[],
        ),
        tool_def(
            "launcher_set_display",
            "화면 배율(0.5~2.0) 및 전체화면 여부를 설정합니다.",
            json!({
                "target": target_prop,
                "zoom": { "type": "number", "minimum": 0.5, "maximum": 2.0 },
                "fullscreen": { "type": "boolean" }
            }),
            &[],
        ),
        tool_def(
            "launcher_snapshot",
            "타임머신 세이브 스냅샷 목록을 보거나 생성·복원합니다.",
            json!({
                "target": target_prop,
                "action": { "type": "string", "enum": ["list", "create", "restore"] },
                "snapshotId": { "type": "string", "description": "restore 시 필수 스냅샷 ID" }
            }),
            &["action"],
        ),
        tool_def(
            "game_observe",
            "실행 중인 게임 화면의 가시 텍스트, 클릭·입력 가능한 요소 목록(e1, e2...), 변경 diff 및 최근 오류를 반환합니다.",
            json!({
                "target": target_prop,
                "diffOnly": { "type": "boolean", "description": "직전 관찰 대비 새로 바뀐 텍스트 위주 반환" },
                "maxTextChars": { "type": "integer", "description": "본문 텍스트 최대 글자 수 (기본 12000)" }
            }),
            &[],
        ),
        tool_def(
            "game_screenshot",
            "실행 중인 창(Canvas·WebGL·DOM 포함)을 PNG 이미지로 캡처하고 좌표 환산 메타데이터를 함께 반환합니다.",
            json!({ "target": target_prop }),
            &[],
        ),
        tool_def(
            "game_wait",
            "특정 텍스트/셀렉터의 출현·소멸 또는 DOM 변화 안정화까지 대기합니다.",
            json!({
                "target": target_prop,
                "text": { "type": "string" },
                "selector": { "type": "string" },
                "absent": { "type": "boolean", "description": "true면 사라질 때까지 대기" },
                "idleMs": { "type": "integer", "description": "DOM 변화 없을 때 안정화 간주 시간(ms)" },
                "timeoutMs": { "type": "integer", "description": "최대 대기 시간(ms, 기본 10000)" }
            }),
            &[],
        ),
        tool_def(
            "game_click",
            "game_observe의 ref(예: 'e1'), CSS 셀렉터 또는 텍스트로 요소를 클릭합니다.",
            json!({
                "target": target_prop,
                "ref": { "type": "string" },
                "selector": { "type": "string" },
                "text": { "type": "string" },
                "button": { "type": "string", "enum": ["left", "right", "middle"] },
                "clicks": { "type": "integer", "minimum": 1, "maximum": 3 },
                "observeAfter": { "type": "boolean", "description": "클릭 후 안정화 뒤 새 observe 결과를 바로 포함" }
            }),
            &[],
        ),
        tool_def(
            "game_click_xy",
            "Canvas·WebGL 게임 등에서 좌표(CSS 또는 스크린샷 이미지 픽셀 좌표)로 클릭 또는 드래그합니다.",
            json!({
                "target": target_prop,
                "x": { "type": "number" },
                "y": { "type": "number" },
                "space": { "type": "string", "enum": ["css", "image"], "description": "좌표 기준 (image면 game_screenshot 해상도를 자동 환산)" },
                "imageWidth": { "type": "number", "description": "space=image일 때 스크린샷 가로 픽셀" },
                "imageHeight": { "type": "number", "description": "space=image일 때 스크린샷 세로 픽셀" },
                "button": { "type": "string", "enum": ["left", "right", "middle"] },
                "clicks": { "type": "integer", "minimum": 1, "maximum": 3 },
                "dragToX": { "type": "number" },
                "dragToY": { "type": "number" },
                "observeAfter": { "type": "boolean" }
            }),
            &["x", "y"],
        ),
        tool_def(
            "game_type",
            "입력창에 텍스트를 입력합니다.",
            json!({
                "target": target_prop,
                "ref": { "type": "string" },
                "selector": { "type": "string" },
                "text": { "type": "string" },
                "clear": { "type": "boolean", "description": "기존 값 비우고 입력 (기본 true)" },
                "submit": { "type": "boolean", "description": "입력 후 Enter 키 전송" },
                "observeAfter": { "type": "boolean" }
            }),
            &["text"],
        ),
        tool_def(
            "game_select",
            "<select> 드롭다운 옵션을 값 또는 레이블로 선택합니다.",
            json!({
                "target": target_prop,
                "ref": { "type": "string" },
                "selector": { "type": "string" },
                "value": { "type": "string" },
                "label": { "type": "string" },
                "observeAfter": { "type": "boolean" }
            }),
            &[],
        ),
        tool_def(
            "game_press_key",
            "게임 화면에 키보드 키 입력을 전송합니다.",
            json!({
                "target": target_prop,
                "key": { "type": "string" },
                "ctrl": { "type": "boolean" },
                "alt": { "type": "boolean" },
                "shift": { "type": "boolean" },
                "meta": { "type": "boolean" },
                "observeAfter": { "type": "boolean" }
            }),
            &["key"],
        ),
        tool_def(
            "game_scroll",
            "게임 화면 또는 지정 요소의 스크롤을 이동합니다.",
            json!({
                "target": target_prop,
                "ref": { "type": "string" },
                "selector": { "type": "string" },
                "dx": { "type": "number" },
                "dy": { "type": "number" },
                "to": { "type": "string", "enum": ["top", "bottom"] }
            }),
            &[],
        ),
        tool_def(
            "game_eval",
            "(권한 allowEval 필요) 실행 중인 게임 iframe 컨텍스트에서 JavaScript를 실행합니다.",
            json!({
                "target": target_prop,
                "script": { "type": "string" }
            }),
            &["script"],
        ),
        tool_def(
            "storage_list_keys",
            "현재 선택된 게임의 localStorage/sessionStorage 키와 크기를 조회합니다.",
            json!({
                "target": target_prop,
                "prefix": { "type": "string" }
            }),
            &[],
        ),
        tool_def(
            "storage_read_key",
            "현재 선택된 게임의 특정 저장소 키 값을 읽습니다.",
            json!({
                "target": target_prop,
                "key": { "type": "string" },
                "storage": { "type": "string", "enum": ["local", "session"] },
                "offset": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200000 }
            }),
            &["key"],
        ),
        tool_def(
            "storage_write_key",
            "(권한 allowStorageWrite 필요) 현재 게임의 저장소 키에 값을 기록합니다.",
            json!({
                "target": target_prop,
                "key": { "type": "string" },
                "value": { "type": "string" },
                "storage": { "type": "string", "enum": ["local", "session"] }
            }),
            &["key", "value"],
        ),
        tool_def(
            "storage_delete_key",
            "(권한 allowStorageWrite 필요) 현재 게임의 저장소 키를 삭제합니다.",
            json!({
                "target": target_prop,
                "key": { "type": "string" },
                "storage": { "type": "string", "enum": ["local", "session"] }
            }),
            &["key"],
        ),
    ]
}

fn find_matching_instance<'a>(
    instances: &'a [McpInstanceRecord],
    target: &str,
) -> std::result::Result<&'a McpInstanceRecord, String> {
    let needle = target.trim();
    if let Some(m) = instances.iter().find(|i| i.instance_id == needle) {
        return Ok(m);
    }
    if let Some(m) = instances
        .iter()
        .find(|i| i.active_game_id.as_deref() == Some(needle))
    {
        return Ok(m);
    }
    let exact_names: Vec<&McpInstanceRecord> = instances
        .iter()
        .filter(|i| {
            i.game_name
                .as_deref()
                .map(|n| n.eq_ignore_ascii_case(needle))
                .unwrap_or(false)
        })
        .collect();
    if exact_names.len() == 1 {
        return Ok(exact_names[0]);
    }
    let lower = needle.to_ascii_lowercase();
    let partial: Vec<&McpInstanceRecord> = instances
        .iter()
        .filter(|i| {
            i.game_name
                .as_deref()
                .map(|n| n.to_ascii_lowercase().contains(&lower))
                .unwrap_or(false)
        })
        .collect();
    if partial.len() == 1 {
        return Ok(partial[0]);
    }
    if partial.len() > 1 || exact_names.len() > 1 {
        return Err(format!(
            "대상 '{needle}'에 해당하는 실행 창이 여러 개입니다. instanceId를 지정해 주세요."
        ));
    }
    Err(format!("대상 MCP 실행 창 '{needle}'을 찾지 못했습니다."))
}

fn is_readonly_tool(name: &str, args: &Value) -> bool {
    match name {
        "mcp_list_instances"
        | "mcp_select_instance"
        | "mcp_get_capabilities"
        | "launcher_status"
        | "launcher_list_games"
        | "game_observe"
        | "game_screenshot"
        | "game_wait"
        | "storage_list_keys"
        | "storage_read_key" => true,
        "launcher_snapshot" => {
            args.get("action").and_then(|v| v.as_str()) == Some("list")
        }
        _ => false,
    }
}

fn is_gameplay_control_tool(name: &str) -> bool {
    matches!(
        name,
        "game_click" | "game_click_xy" | "game_type" | "game_select" | "game_press_key" | "game_eval"
    )
}

pub(crate) async fn execute_local_tool(
    ctx: &McpContext,
    session_id: &str,
    name: &str,
    args: Value,
) -> Result<Value> {
    let host = &ctx.host;
    let cfg = sync_config_from_disk(host)?;

    if host.mcp.paused.load(Ordering::Relaxed) && !is_readonly_tool(name, &args) {
        return Err(
            "MCP 제어가 사용자에 의해 일시중지(Kill Switch) 상태입니다. 창 우측 하단 배지에서 재개해 주세요."
                .into(),
        );
    }

    if name == "game_eval" && !cfg.mcp.allow_eval {
        return Err(
            "임의 JS 실행(game_eval) 권한이 비활성화되어 있습니다. 앱 설정 → 고급 기능 → MCP에서 허용해 주세요."
                .into(),
        );
    }
    if matches!(name, "storage_write_key" | "storage_delete_key") && !cfg.mcp.allow_storage_write {
        return Err(
            "저장소 직접 쓰기/삭제 권한이 비활성화되어 있습니다. 앱 설정 → 고급 기능 → MCP에서 허용해 주세요."
                .into(),
        );
    }

    if is_gameplay_control_tool(name) && cfg.mcp.auto_snapshot_on_control {
        if host.mcp.mark_auto_snapshotted_if_needed(session_id).await {
            let _ = host
                .mcp
                .call_webview("ensure_mcp_snapshot", json!({}), Duration::from_secs(10))
                .await;
        }
    }

    let result_val: Value = match name {
        "mcp_get_capabilities" => super::status_json(host),
        "launcher_list_games" => {
            let mut summaries = Vec::with_capacity(cfg.games.len());
            for entry in &cfg.games {
                summaries.push(build_game_summary(host, entry).await?);
            }
            json!({
                "selectedGameId": cfg.selected_game_id,
                "games": summaries,
            })
        }
        "launcher_status" => {
            let selected = current_game_id(host).ok();
            let selected_summary = if let Some(id) = &selected {
                if let Some(entry) = cfg.games.iter().find(|g| &g.id == id) {
                    Some(build_game_summary(host, entry).await?)
                } else {
                    None
                }
            } else {
                None
            };
            let web_meta = host
                .mcp
                .call_webview("launcher_status", json!({}), Duration::from_secs(5))
                .await
                .unwrap_or_else(|_| json!({}));
            json!({
                "instanceId": host.mcp.instance_id,
                "mcpMode": normalize_mcp_mode(&cfg.mcp.mode),
                "paused": host.mcp.paused.load(Ordering::Relaxed),
                "activeGameId": selected,
                "gameRunning": host.game.read().map(|g| g.is_some()).unwrap_or(false),
                "selectedGame": selected_summary,
                "webview": web_meta,
            })
        }
        "game_screenshot" => {
            #[cfg(test)]
            {
                return Err("WebView not attached in unit test".into());
            }
            #[cfg(not(test))]
            {
                let app = host
                    .mcp
                    .get_app_handle()
                    .ok_or("실행기 WebView 창이 준비되지 않았습니다.")?;
                let main_win = app
                    .get_webview_window("main")
                    .ok_or("메인 창을 찾을 수 없습니다.")?;
                let meta = host
                    .mcp
                    .call_webview("game_viewport_meta", json!({}), Duration::from_secs(5))
                    .await
                    .unwrap_or_else(|_| json!({}));
                let png = screenshot::capture_webview_png(&main_win).await?;
                let (img_w, img_h) = if png.len() >= 24 && &png[0..8] == b"\x89PNG\r\n\x1a\n" {
                    (
                        u32::from_be_bytes([png[16], png[17], png[18], png[19]]),
                        u32::from_be_bytes([png[20], png[21], png[22], png[23]]),
                    )
                } else {
                    (0, 0)
                };
                let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
                let mut info = meta;
                info["imageWidth"] = json!(img_w);
                info["imageHeight"] = json!(img_h);
                info["byteLength"] = json!(png.len());
                return Ok(json!({
                    "content": [
                        { "type": "image", "data": b64, "mimeType": "image/png" },
                        { "type": "text", "text": serde_json::to_string(&info).unwrap_or_default() }
                    ]
                }));
            }
        }
        "launcher_select_game"
        | "launcher_launch_game"
        | "launcher_refresh_game"
        | "launcher_return_to_launcher"
        | "launcher_set_audio"
        | "launcher_set_display"
        | "launcher_snapshot"
        | "game_observe"
        | "game_wait"
        | "game_click"
        | "game_click_xy"
        | "game_type"
        | "game_select"
        | "game_press_key"
        | "game_scroll"
        | "game_eval"
        | "storage_list_keys"
        | "storage_read_key"
        | "storage_write_key"
        | "storage_delete_key" => {
            let timeout = match name {
                "game_wait" | "launcher_launch_game" | "launcher_refresh_game"
                | "launcher_snapshot" => Duration::from_secs(35),
                _ => Duration::from_secs(15),
            };
            host.mcp.call_webview(name, args, timeout).await?
        }
        other => return Err(format!("알 수 없는 MCP 도구입니다: {other}")),
    };

    let text = serde_json::to_string(&result_val).map_err(crate::error)?;
    Ok(json!({
        "content": [{ "type": "text", "text": text }]
    }))
}

async fn handle_single_rpc(ctx: &McpContext, session_id: &str, req: Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    if method == "notifications/initialized" || method.starts_with("notifications/") {
        return None;
    }

    let req_id = id?;

    let ok_resp = |res: Value| {
        json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": res,
        })
    };
    let err_resp = |code: i64, msg: &str| {
        json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": code, "message": msg },
        })
    };

    match method {
        "initialize" => Some(ok_resp(json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {
                "tools": { "listChanged": false }
            },
            "serverInfo": {
                "name": "nll-launcher-mcp",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }))),
        "ping" => Some(ok_resp(json!({}))),
        "tools/list" => Some(ok_resp(json!({
            "tools": tool_definitions()
        }))),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let res = dispatch_tool_call(ctx, session_id, name, args).await;
            match res {
                Ok(v) => Some(ok_resp(v)),
                Err(msg) => Some(ok_resp(json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": msg }]
                }))),
            }
        }
        other => Some(err_resp(-32601, &format!("Method not found: {other}"))),
    }
}

pub(crate) async fn dispatch_tool_call(
    ctx: &McpContext,
    session_id: &str,
    name: &str,
    args: Value,
) -> Result<Value> {
    let host = &ctx.host;
    match name {
        "mcp_list_instances" => {
            let list = list_live_instances(&host.directory, Some(&host.mcp.instance_id));
            let current_target = host.mcp.get_target_for_session(session_id);
            let txt = serde_json::to_string(&json!({
                "hubInstanceId": host.mcp.instance_id,
                "selectedTarget": current_target,
                "instances": list,
            }))
            .map_err(crate::error)?;
            Ok(json!({ "content": [{ "type": "text", "text": txt }] }))
        }
        "mcp_select_instance" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("target 파라미터가 필요합니다.")?;
            let list = list_live_instances(&host.directory, Some(&host.mcp.instance_id));
            let matched = find_matching_instance(&list, target)?.clone();
            host.mcp
                .set_target_for_session(session_id, matched.instance_id.clone());
            let txt = serde_json::to_string(&json!({
                "selected": matched,
            }))
            .map_err(crate::error)?;
            Ok(json!({ "content": [{ "type": "text", "text": txt }] }))
        }
        _ => {
            let explicit_target = args
                .get("target")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let target_hint =
                explicit_target.or_else(|| host.mcp.get_target_for_session(session_id));

            if let Some(t) = target_hint {
                let list = list_live_instances(&host.directory, Some(&host.mcp.instance_id));
                let matched = find_matching_instance(&list, &t)?;
                if matched.instance_id == host.mcp.instance_id {
                    execute_local_tool(ctx, session_id, name, args).await
                } else {
                    let token = host.mcp.snapshot_state().token;
                    http::forward_to_worker(matched.worker_port, &token, session_id, name, args)
                        .await
                }
            } else {
                execute_local_tool(ctx, session_id, name, args).await
            }
        }
    }
}

pub(crate) async fn handle_jsonrpc(ctx: &McpContext, session_id: &str, body: Value) -> Option<Value> {
    if let Value::Array(items) = body {
        let mut out = Vec::new();
        for item in items {
            if let Some(r) = handle_single_rpc(ctx, session_id, item).await {
                out.push(r);
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(Value::Array(out))
        }
    } else {
        handle_single_rpc(ctx, session_id, body).await
    }
}
