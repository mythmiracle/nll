use super::{McpContext, allowed_origin, constant_time_eq, tools};
use crate::{Result, error};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use uuid::Uuid;

const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

pub(crate) async fn serve_listener(
    listener: TcpListener,
    ctx: McpContext,
    mut cancel_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            changed = cancel_rx.changed() => {
                if changed.is_err() || *cancel_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let req_ctx = ctx.clone();
                        tokio::spawn(async move {
                            let _ = handle_connection(stream, req_ctx).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        }
    }
}

pub(crate) fn extract_bearer(headers: &HashMap<String, String>) -> Option<&str> {
    let auth = headers.get("authorization")?;
    let mut parts = auth.splitn(2, char::is_whitespace);
    let scheme = parts.next()?.trim();
    let token = parts.next()?.trim();
    if scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() {
        Some(token)
    } else {
        None
    }
}

pub(crate) async fn read_http_request<S: AsyncReadExt + Unpin>(
    stream: &mut S,
) -> Result<Option<HttpRequest>> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return Err("HTTP 헤더 크기 제한을 초과했습니다.".into());
        }
        let n = stream.read(&mut tmp).await.map_err(error)?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err("잘린 HTTP 요청입니다.".into());
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let header_str = std::str::from_utf8(&buf[..header_end - 4]).map_err(error)?;
    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().ok_or("빈 HTTP 요청 줄입니다.")?;
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().ok_or("HTTP 메서드 누락")?.to_ascii_uppercase();
    let target = req_parts.next().ok_or("HTTP 경로 누락")?;
    let path = target.split('?').next().unwrap_or("/").to_owned();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        return Err("HTTP 본문이 허용 크기(8MiB)를 초과했습니다.".into());
    }

    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let remain = content_len - body.len();
        let mut chunk = vec![0u8; remain.min(16384)];
        let n = stream.read(&mut chunk).await.map_err(error)?;
        if n == 0 {
            return Err("HTTP 본문이 조기 종료되었습니다.".into());
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_len);

    Ok(Some(HttpRequest {
        method,
        path,
        headers,
        body,
    }))
}

async fn write_http_response<S: AsyncWriteExt + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.map_err(error)?;
    if !body.is_empty() {
        stream.write_all(body).await.map_err(error)?;
    }
    stream.flush().await.map_err(error)
}

pub(crate) async fn process_authorized_http_request(
    req: &HttpRequest,
    ctx: &McpContext,
) -> (u16, &'static str, Vec<(String, String)>, Vec<u8>) {
    if let Some(origin) = req.headers.get("origin") {
        if !allowed_origin(origin) {
            return (
                403,
                "Forbidden",
                vec![],
                serde_json::to_vec(&json!({ "error": "Origin not allowed" })).unwrap(),
            );
        }
    }

    let expected_token = ctx.host.mcp.snapshot_state().token;
    let bearer = extract_bearer(&req.headers).unwrap_or("");
    if !constant_time_eq(bearer, &expected_token) {
        return (
            401,
            "Unauthorized",
            vec![("WWW-Authenticate".into(), "Bearer".into())],
            serde_json::to_vec(&json!({ "error": "Invalid or missing Bearer token" })).unwrap(),
        );
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/internal/tool") => {
            let parsed: std::result::Result<Value, _> = serde_json::from_slice(&req.body);
            match parsed {
                Ok(payload) => {
                    let name = payload
                        .get("toolName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let args = payload.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    let session_id = payload
                        .get("sessionId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("default");
                    match tools::execute_local_tool(ctx, session_id, name, args).await {
                        Ok(result) => (
                            200,
                            "OK",
                            vec![],
                            serde_json::to_vec(&json!({ "ok": true, "result": result })).unwrap(),
                        ),
                        Err(e) => (
                            200,
                            "OK",
                            vec![],
                            serde_json::to_vec(&json!({ "ok": false, "error": e })).unwrap(),
                        ),
                    }
                }
                Err(e) => (
                    400,
                    "Bad Request",
                    vec![],
                    serde_json::to_vec(&json!({ "ok": false, "error": format!("Invalid JSON: {e}") })).unwrap(),
                ),
            }
        }
        ("POST", "/mcp") | ("POST", "/") => {
            let session_id = req
                .headers
                .get("mcp-session-id")
                .cloned()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("sess_{}", Uuid::new_v4().simple()));
            let parsed: std::result::Result<Value, _> = serde_json::from_slice(&req.body);
            match parsed {
                Ok(val) => {
                    let resp_opt = tools::handle_jsonrpc(ctx, &session_id, val).await;
                    let hdrs = vec![("Mcp-Session-Id".into(), session_id)];
                    match resp_opt {
                        Some(body_val) => (
                            200,
                            "OK",
                            hdrs,
                            serde_json::to_vec(&body_val).unwrap(),
                        ),
                        None => (202, "Accepted", hdrs, vec![]),
                    }
                }
                Err(e) => (
                    400,
                    "Bad Request",
                    vec![],
                    serde_json::to_vec(&json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("Parse error: {e}") }
                    }))
                    .unwrap(),
                ),
            }
        }
        ("DELETE", "/mcp") => {
            if let Some(sid) = req.headers.get("mcp-session-id") {
                ctx.host.mcp.clear_session(sid);
            }
            (200, "OK", vec![], serde_json::to_vec(&json!({ "closed": true })).unwrap())
        }
        ("GET", "/mcp") => (
            405,
            "Method Not Allowed",
            vec![("Allow".into(), "POST, DELETE".into())],
            serde_json::to_vec(&json!({ "error": "Use POST /mcp for JSON-RPC" })).unwrap(),
        ),
        _ => (
            404,
            "Not Found",
            vec![],
            serde_json::to_vec(&json!({ "error": "Not found" })).unwrap(),
        ),
    }
}

async fn handle_connection(mut stream: TcpStream, ctx: McpContext) -> Result<()> {
    let req = match tokio::time::timeout(Duration::from_secs(15), read_http_request(&mut stream))
        .await
    {
        Ok(Ok(Some(r))) => r,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(e)) => {
            let _ = write_http_response(
                &mut stream,
                400,
                "Bad Request",
                &[],
                "application/json",
                serde_json::to_vec(&json!({ "error": e }))
                    .unwrap()
                    .as_slice(),
            )
            .await;
            return Ok(());
        }
        Err(_) => return Ok(()),
    };

    let (status, reason, hdrs, body) = process_authorized_http_request(&req, &ctx).await;
    let borrowed: Vec<(&str, &str)> = hdrs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let _ = write_http_response(
        &mut stream,
        status,
        reason,
        &borrowed,
        "application/json",
        &body,
    )
    .await;
    Ok(())
}

pub(crate) async fn forward_to_worker(
    port: u16,
    token: &str,
    session_id: &str,
    tool_name: &str,
    args: Value,
) -> Result<Value> {
    let body = serde_json::to_vec(&json!({
        "sessionId": session_id,
        "toolName": tool_name,
        "arguments": args,
    }))
    .map_err(error)?;

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| format!("워커 창(:{port}) 연결 실패: {e}"))?;
    let head = format!(
        "POST /internal/tool HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.map_err(error)?;
    stream.write_all(&body).await.map_err(error)?;
    stream.flush().await.map_err(error)?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.map_err(error)?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("워커 HTTP 응답 형식이 올바르지 않습니다.")?;
    let resp_body = &raw[split + 4..];
    let parsed: Value = serde_json::from_slice(resp_body).map_err(error)?;
    if parsed.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
    } else {
        Err(parsed
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("워커 도구 실행 실패")
            .to_owned())
    }
}
