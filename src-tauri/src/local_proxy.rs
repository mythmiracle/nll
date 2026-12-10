use crate::{Host, Result, error, mcp};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;
#[cfg(any(target_os = "android", test))]
use std::net::SocketAddr;
#[cfg(not(target_os = "android"))]
use std::sync::OnceLock;
#[cfg(any(target_os = "android", test))]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

pub(crate) const MAX_PROXY_REQ_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_PROXY_RES_BYTES: usize = 64 * 1024 * 1024;
const MAX_PROXY_META_BYTES: usize = 1024 * 1024;
pub(crate) const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub(crate) const MAX_TIMEOUT_MS: u64 = 300_000;

fn default_method() -> String {
    "GET".to_owned()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocalProxyMeta {
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocalProxyResponseMeta {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoopbackHostKind {
    Localhost,
    Ipv4,
    Ipv6,
}

#[derive(Debug)]
pub(crate) struct ValidatedTarget {
    pub url: Url,
    pub host_kind: LoopbackHostKind,
    pub port: u16,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub origin: String,
    pub host_header: String,
    pub timeout_ms: u64,
}

fn is_stripped_request_header(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "host"
            | "origin"
            | "referer"
            | "connection"
            | "keep-alive"
            | "transfer-encoding"
            | "content-length"
            | "cookie"
            | "upgrade"
            | "te"
            | "trailer"
            | "accept-encoding"
    ) || name_lower.starts_with("proxy-")
        || name_lower.starts_with("sec-")
}

#[cfg(any(target_os = "android", test))]
fn is_stripped_response_header(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "connection"
            | "keep-alive"
            | "transfer-encoding"
            | "content-length"
            | "upgrade"
            | "te"
            | "trailer"
    ) || name_lower.starts_with("proxy-")
}

fn valid_header_token(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b':' | b'(' | b')' | b'<' | b'>' | b'@' | b',' | b';' | b'\\' | b'"' | b'/' | b'[' | b']' | b'?' | b'=' | b'{' | b'}'))
        && !value.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0'))
}

pub(crate) fn validate_loopback_target(
    meta: &LocalProxyMeta,
    blocked_ports: &HashSet<u16>,
) -> Result<ValidatedTarget> {
    let parsed = Url::parse(meta.url.trim()).map_err(|e| format!("잘못된 로컬 URL: {e}"))?;
    if parsed.scheme() != "http" {
        return Err("루프백 프록시는 http:// URL만 지원합니다.".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL에 사용자 인증 정보를 포함할 수 없습니다.".into());
    }
    if parsed.port() == Some(0) {
        return Err("올바른 포트를 지정해 주세요.".into());
    }
    let host_kind = match parsed.host() {
        Some(url::Host::Domain(domain)) if domain.eq_ignore_ascii_case("localhost") => {
            LoopbackHostKind::Localhost
        }
        Some(url::Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST => LoopbackHostKind::Ipv4,
        Some(url::Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST => LoopbackHostKind::Ipv6,
        _ => {
            return Err(
                "로컬 루프백 HTTP 주소(127.0.0.1, localhost, [::1])만 프록시할 수 있습니다."
                    .into(),
            );
        }
    };

    let port = parsed.port_or_known_default().unwrap_or(80);
    if blocked_ports.contains(&port) {
        return Err("NLL MCP 제어 포트에는 게임에서 연결할 수 없습니다.".into());
    }

    let method = meta.method.trim().to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS"
    ) {
        return Err(format!("지원하지 않는 HTTP 메서드입니다: {method}"));
    }

    let host_only = match host_kind {
        LoopbackHostKind::Localhost => "localhost",
        LoopbackHostKind::Ipv4 => "127.0.0.1",
        LoopbackHostKind::Ipv6 => "[::1]",
    };
    let origin = if let Some(explicit_port) = parsed.port() {
        format!("http://{host_only}:{explicit_port}")
    } else {
        format!("http://{host_only}")
    };
    let host_header = if parsed.port().is_some() {
        format!("{host_only}:{port}")
    } else {
        host_only.to_owned()
    };

    let mut clean_headers = Vec::new();
    for (k, v) in &meta.headers {
        let name = k.trim();
        let lower = name.to_ascii_lowercase();
        if is_stripped_request_header(&lower) {
            continue;
        }
        if !valid_header_token(name, v) {
            return Err("올바르지 않은 HTTP 헤더 형식입니다.".into());
        }
        clean_headers.push((name.to_owned(), v.clone()));
    }

    let timeout_ms = meta
        .timeout_ms
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .min(MAX_TIMEOUT_MS);

    Ok(ValidatedTarget {
        url: parsed,
        host_kind,
        port,
        method,
        headers: clean_headers,
        origin,
        host_header,
        timeout_ms,
    })
}

pub(crate) fn decode_request_frame(raw: &[u8]) -> Result<(LocalProxyMeta, &[u8])> {
    if raw.len() < 4 {
        return Err("Invalid local proxy request frame".into());
    }
    let meta_len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    if meta_len == 0 || meta_len > MAX_PROXY_META_BYTES || 4 + meta_len > raw.len() {
        return Err("Invalid local proxy metadata length".into());
    }
    let body = &raw[4 + meta_len..];
    if body.len() > MAX_PROXY_REQ_BYTES {
        return Err("로컬 HTTP 요청 크기가 32 MiB를 초과했습니다.".into());
    }
    let meta: LocalProxyMeta =
        serde_json::from_slice(&raw[4..4 + meta_len]).map_err(error)?;
    Ok((meta, body))
}

pub(crate) fn encode_response_frame(
    meta: &LocalProxyResponseMeta,
    body: &[u8],
) -> Result<Vec<u8>> {
    let meta_bytes = serde_json::to_vec(meta).map_err(error)?;
    let mut frame = Vec::with_capacity(4 + meta_bytes.len() + body.len());
    frame.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(&meta_bytes);
    frame.extend_from_slice(body);
    Ok(frame)
}

#[cfg(not(target_os = "android"))]
static PROXY_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

#[cfg(not(target_os = "android"))]
fn proxy_client() -> Result<&'static reqwest::Client> {
    if let Some(client) = PROXY_CLIENT.get() {
        return Ok(client);
    }
    let built = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("로컬 프록시 클라이언트 초기화 실패: {e}"))?;
    let _ = PROXY_CLIENT.set(built);
    Ok(PROXY_CLIENT.get().expect("client initialized"))
}

#[cfg(not(target_os = "android"))]
pub(crate) async fn execute_local_proxy(
    target: ValidatedTarget,
    body: Vec<u8>,
) -> Result<(LocalProxyResponseMeta, Vec<u8>)> {
    let client = proxy_client()?;
    let method = reqwest::Method::from_bytes(target.method.as_bytes()).map_err(error)?;
    let mut req = client
        .request(method, target.url.as_str())
        .timeout(Duration::from_millis(target.timeout_ms))
        .header("Origin", &target.origin)
        .header("Accept-Encoding", "identity");
    for (k, v) in &target.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if !body.is_empty() {
        req = req.body(body);
    }

    let mut res = req.send().await.map_err(error)?;
    let status = res.status().as_u16();
    let status_text = res
        .status()
        .canonical_reason()
        .unwrap_or("")
        .to_owned();

    let mut res_headers = Vec::new();
    for (name, val) in res.headers() {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "connection" | "keep-alive" | "transfer-encoding" | "content-length" | "upgrade" | "te" | "trailer"
        ) {
            continue;
        }
        if let Ok(text) = val.to_str() {
            res_headers.push((name.as_str().to_owned(), text.to_owned()));
        }
    }

    let mut out = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(error)? {
        if out.len() + chunk.len() > MAX_PROXY_RES_BYTES {
            return Err("로컬 HTTP 응답 크기가 64 MiB를 초과했습니다.".into());
        }
        out.extend_from_slice(&chunk);
    }

    Ok((
        LocalProxyResponseMeta {
            status,
            status_text,
            headers: res_headers,
        },
        out,
    ))
}

#[cfg(any(target_os = "android", test))]
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(any(target_os = "android", test))]
fn decode_chunked_body(buf: &mut Vec<u8>) -> Result<Option<Vec<u8>>> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    loop {
        let Some(rel_crlf) = find_subslice(&buf[pos..], b"\r\n") else {
            return Ok(None);
        };
        let line_bytes = &buf[pos..pos + rel_crlf];
        let line = std::str::from_utf8(line_bytes).map_err(error)?;
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| "잘못된 chunked 인코딩 길이입니다.".to_owned())?;
        pos += rel_crlf + 2;
        if chunk_len == 0 {
            if buf.len() >= pos + 2 && &buf[pos..pos + 2] == b"\r\n" {
                return Ok(Some(out));
            }
            if find_subslice(&buf[pos..], b"\r\n\r\n").is_some() {
                return Ok(Some(out));
            }
            return Ok(None);
        }
        if out.len().saturating_add(chunk_len) > MAX_PROXY_RES_BYTES {
            return Err("로컬 HTTP 응답 크기가 64 MiB를 초과했습니다.".into());
        }
        if buf.len() < pos + chunk_len + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&buf[pos..pos + chunk_len]);
        pos += chunk_len;
        if &buf[pos..pos + 2] != b"\r\n" {
            return Err("잘못된 chunked 인코딩 종결입니다.".into());
        }
        pos += 2;
    }
}

#[cfg(any(target_os = "android", test))]
pub(crate) async fn send_raw_http1(
    target: ValidatedTarget,
    body: Vec<u8>,
) -> Result<(LocalProxyResponseMeta, Vec<u8>)> {
    let fut = async move {
        let mut stream = match target.host_kind {
            LoopbackHostKind::Ipv4 => {
                let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, target.port));
                tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(addr))
                    .await
                    .map_err(|_| "로컬 서버 연결 시간이 초과되었습니다.".to_owned())?
                    .map_err(error)?
            }
            LoopbackHostKind::Ipv6 => {
                let addr = SocketAddr::from((Ipv6Addr::LOCALHOST, target.port));
                tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(addr))
                    .await
                    .map_err(|_| "로컬 서버 연결 시간이 초과되었습니다.".to_owned())?
                    .map_err(error)?
            }
            LoopbackHostKind::Localhost => {
                let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, target.port));
                match tokio::time::timeout(
                    Duration::from_secs(3),
                    tokio::net::TcpStream::connect(v4),
                )
                .await
                {
                    Ok(Ok(s)) => s,
                    _ => {
                        let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, target.port));
                        tokio::time::timeout(
                            Duration::from_secs(3),
                            tokio::net::TcpStream::connect(v6),
                        )
                        .await
                        .map_err(|_| "로컬 서버 연결 시간이 초과되었습니다.".to_owned())?
                        .map_err(error)?
                    }
                }
            }
        };

        let path_and_query = match target.url.query() {
            Some(q) if !q.is_empty() => format!("{}?{q}", target.url.path()),
            _ => target.url.path().to_owned(),
        };
        let mut head = format!(
            "{} {path_and_query} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nConnection: close\r\nAccept-Encoding: identity\r\n",
            target.method, target.host_header, target.origin
        );
        if !body.is_empty() || matches!(target.method.as_str(), "POST" | "PUT" | "PATCH") {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        for (k, v) in &target.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");

        stream.write_all(head.as_bytes()).await.map_err(error)?;
        if !body.is_empty() {
            stream.write_all(&body).await.map_err(error)?;
        }
        stream.flush().await.map_err(error)?;

        let mut buf = Vec::with_capacity(8192);
        let header_end = loop {
            if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                break pos;
            }
            if buf.len() > 256 * 1024 {
                return Err("로컬 HTTP 응답 헤더가 너무 큽니다.".into());
            }
            let mut tmp = [0u8; 8192];
            let n = stream.read(&mut tmp).await.map_err(error)?;
            if n == 0 {
                return Err("로컬 서버가 완전한 HTTP 응답 전에 연결을 닫았습니다.".into());
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let header_text = std::str::from_utf8(&buf[..header_end]).map_err(error)?;
        let mut lines = header_text.split("\r\n");
        let status_line = lines.next().ok_or("HTTP 상태 줄이 비어 있습니다.")?;
        let mut status_parts = status_line.splitn(3, ' ');
        let _proto = status_parts.next().ok_or("HTTP 프로토콜 누락")?;
        let status: u16 = status_parts
            .next()
            .ok_or("HTTP 상태 코드 누락")?
            .trim()
            .parse()
            .map_err(error)?;
        let status_text = status_parts.next().unwrap_or("").trim().to_owned();

        let mut is_chunked = false;
        let mut content_length: Option<usize> = None;
        let mut res_headers = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let Some((raw_name, raw_val)) = line.split_once(':') else {
                continue;
            };
            let name = raw_name.trim();
            let val = raw_val.trim();
            let lower = name.to_ascii_lowercase();
            if lower == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if lower == "content-length" {
                content_length = val.parse::<usize>().ok();
            }
            if !is_stripped_response_header(&lower) {
                res_headers.push((name.to_owned(), val.to_owned()));
            }
        }

        let body_start = header_end + 4;
        let mut body_buf = buf.split_off(body_start);

        let no_body = target.method == "HEAD" || (100..200).contains(&status) || status == 204 || status == 304;
        let response_body = if no_body {
            Vec::new()
        } else if is_chunked {
            loop {
                if let Some(decoded) = decode_chunked_body(&mut body_buf)? {
                    break decoded;
                }
                if body_buf.len() > MAX_PROXY_RES_BYTES + 1024 * 1024 {
                    return Err("로컬 HTTP 응답 크기가 64 MiB를 초과했습니다.".into());
                }
                let mut tmp = [0u8; 16384];
                let n = stream.read(&mut tmp).await.map_err(error)?;
                if n == 0 {
                    return Err("불완전한 chunked HTTP 응답입니다.".into());
                }
                body_buf.extend_from_slice(&tmp[..n]);
            }
        } else if let Some(expected_len) = content_length {
            if expected_len > MAX_PROXY_RES_BYTES {
                return Err("로컬 HTTP 응답 크기가 64 MiB를 초과했습니다.".into());
            }
            while body_buf.len() < expected_len {
                let mut tmp = [0u8; 16384];
                let n = stream.read(&mut tmp).await.map_err(error)?;
                if n == 0 {
                    return Err("로컬 서버 응답이 Content-Length보다 일찍 종료되었습니다.".into());
                }
                body_buf.extend_from_slice(&tmp[..n]);
            }
            body_buf.truncate(expected_len);
            body_buf
        } else {
            loop {
                let mut tmp = [0u8; 16384];
                let n = stream.read(&mut tmp).await.map_err(error)?;
                if n == 0 {
                    break;
                }
                if body_buf.len() + n > MAX_PROXY_RES_BYTES {
                    return Err("로컬 HTTP 응답 크기가 64 MiB를 초과했습니다.".into());
                }
                body_buf.extend_from_slice(&tmp[..n]);
            }
            body_buf
        };

        Ok((
            LocalProxyResponseMeta {
                status,
                status_text,
                headers: res_headers,
            },
            response_body,
        ))
    };

    tokio::time::timeout(Duration::from_millis(target.timeout_ms), fut)
        .await
        .map_err(|_| "로컬 HTTP 요청 시간이 초과되었습니다.".to_owned())?
}

pub(crate) async fn handle_proxy_command(
    host: &Host,
    raw_request: &[u8],
) -> Result<Vec<u8>> {
    let (meta, body_slice) = decode_request_frame(raw_request)?;
    let blocked = mcp::blocked_local_ports(host);
    let target = validate_loopback_target(&meta, &blocked)?;
    let body = body_slice.to_vec();

    #[cfg(not(target_os = "android"))]
    let (res_meta, res_body) = execute_local_proxy(target, body).await?;
    #[cfg(target_os = "android")]
    let (res_meta, res_body) = send_raw_http1(target, body).await?;

    encode_response_frame(&res_meta, &res_body)
}
