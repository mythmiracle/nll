use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use fips204::{
    ml_dsa_87,
    traits::{SerDes, Verifier},
};
#[cfg(not(target_os = "android"))]
use futures_util::StreamExt;
use rsa::{
    PublicKey,
    pkcs8::DecodePublicKey,
    sha2::Sha512,
    traits::PublicKeyParts,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::Path,
};
#[cfg(not(target_os = "android"))]
use std::{io::Write, path::PathBuf, time::Duration};
use url::Url;

pub const REPO_OWNER: &str = "mythmiracle";
pub const REPO_NAME: &str = "nll";
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/mythmiracle/nll/releases/latest/download/latest.json";
pub const LATEST_ANDROID_MANIFEST_URL: &str =
    "https://github.com/mythmiracle/nll/releases/latest/download/latest-android.json";
pub const DEFAULT_RELEASES_URL: &str =
    "https://github.com/mythmiracle/nll/releases";
const SIGN_CONTEXT: &[u8] = b"nll-release-v1";
pub const SIGNATURE_SCHEME: &str = "ml-dsa-87+rsa-4096-pss-sha512";
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_UPDATE_BYTES: u64 = 256 * 1024 * 1024;

const ALLOWED_DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicKeyBundle {
    pub schema_version: u32,
    pub configured: bool,
    #[serde(default)]
    pub ml_dsa87_public_key_base64: String,
    #[serde(default)]
    pub rsa4096_public_key_pem: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HybridSignatures {
    pub scheme: String,
    pub ml_dsa87_base64: String,
    pub rsa4096_pss_sha512_base64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifest {
    pub schema_version: u32,
    pub version: String,
    pub published_at: String,
    pub asset_name: String,
    pub size: u64,
    pub sha256: String,
    pub download_url: String,
    #[serde(default)]
    pub release_url: String,
    #[serde(default)]
    pub notes: String,
    pub signatures: HybridSignatures,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    pub percent: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub ok: bool,
    pub configured: bool,
    pub available: bool,
    pub up_to_date: bool,
    pub skipped: bool,
    pub current_version: String,
    pub remote_version: Option<String>,
    pub manifest: Option<ReleaseManifest>,
    pub error: Option<String>,
}

pub fn embedded_public_keys() -> Result<PublicKeyBundle, String> {
    serde_json::from_str(include_str!("../release-public-keys.json"))
        .map_err(|e| format!("내장 릴리스 공개키 파싱 실패: {e}"))
}

pub fn is_public_keys_configured() -> bool {
    embedded_public_keys()
        .map(|k| {
            k.configured
                && !k.ml_dsa87_public_key_base64.trim().is_empty()
                && !k.rsa4096_public_key_pem.trim().is_empty()
        })
        .unwrap_or(false)
}

pub fn canonical_release_payload(manifest: &ReleaseManifest) -> Vec<u8> {
    format!(
        "nll-release-v1\nversion:{}\npublished_at:{}\nasset_name:{}\nsize:{}\nsha256:{}\ndownload_url:{}\n",
        manifest.version.trim(),
        manifest.published_at.trim(),
        manifest.asset_name.trim(),
        manifest.size,
        manifest.sha256.trim().to_ascii_lowercase(),
        manifest.download_url.trim(),
    )
    .into_bytes()
}

pub fn verify_manifest_signatures(
    manifest: &ReleaseManifest,
    keys: &PublicKeyBundle,
) -> Result<(), String> {
    if !keys.configured
        || keys.ml_dsa87_public_key_base64.trim().is_empty()
        || keys.rsa4096_public_key_pem.trim().is_empty()
    {
        return Err("릴리스 서명 검증 공개키가 아직 설정되지 않았습니다.".into());
    }
    if manifest.schema_version != 1 {
        return Err(format!("지원하지 않는 매니페스트 버전: {}", manifest.schema_version));
    }
    if manifest.signatures.scheme != SIGNATURE_SCHEME {
        return Err(format!(
            "지원하지 않는 서명 알고리즘 조합: {}",
            manifest.signatures.scheme
        ));
    }
    if manifest.size == 0 || manifest.size > MAX_UPDATE_BYTES {
        return Err(format!("업데이트 파일 크기가 허용 범위를 벗어났습니다: {}B", manifest.size));
    }

    let payload = canonical_release_payload(manifest);

    // 1. ML-DSA-87 (NIST FIPS 204 Level 5)
    let mldsa_pk_bytes = B64
        .decode(keys.ml_dsa87_public_key_base64.trim())
        .map_err(|e| format!("ML-DSA-87 공개키 Base64 오류: {e}"))?;
    let mldsa_pk_arr: [u8; ml_dsa_87::PK_LEN] = mldsa_pk_bytes.try_into().map_err(|v: Vec<u8>| {
        format!(
            "ML-DSA-87 공개키 길이 오류: {} (기대값 {})",
            v.len(),
            ml_dsa_87::PK_LEN
        )
    })?;
    let mldsa_pk = ml_dsa_87::PublicKey::try_from_bytes(mldsa_pk_arr)
        .map_err(|e| format!("ML-DSA-87 공개키 파싱 실패: {e}"))?;

    let mldsa_sig_bytes = B64
        .decode(manifest.signatures.ml_dsa87_base64.trim())
        .map_err(|e| format!("ML-DSA-87 서명 Base64 오류: {e}"))?;
    let mldsa_sig: [u8; ml_dsa_87::SIG_LEN] = mldsa_sig_bytes.try_into().map_err(|v: Vec<u8>| {
        format!(
            "ML-DSA-87 서명 길이 오류: {} (기대값 {})",
            v.len(),
            ml_dsa_87::SIG_LEN
        )
    })?;
    if !mldsa_pk.verify(&payload, &mldsa_sig, SIGN_CONTEXT) {
        return Err("ML-DSA-87 양자내성 서명 검증에 실패했습니다.".into());
    }

    // 2. RSA-4096-PSS-SHA512
    let rsa_pk = PublicKey::from_public_key_pem(keys.rsa4096_public_key_pem.trim())
        .map_err(|e| format!("RSA-4096 공개키 파싱 실패: {e}"))?;
    if rsa_pk.n().bit_width() < 4096 {
        return Err(format!(
            "RSA 공개키 길이가 4096비트 미만입니다: {}",
            rsa_pk.n().bit_width()
        ));
    }
    let rsa_sig_bytes = B64
        .decode(manifest.signatures.rsa4096_pss_sha512_base64.trim())
        .map_err(|e| format!("RSA-PSS 서명 Base64 오류: {e}"))?;
    rsa_pk
        .pss_verify::<Sha512>(&payload, &rsa_sig_bytes)
        .map_err(|e| format!("RSA-4096-PSS-SHA512 서명 검증에 실패했습니다: {e}"))?;

    Ok(())
}

pub fn validate_download_url(raw: &str, allow_localhost: bool) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|e| format!("잘못된 다운로드 URL: {e}"))?;
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    if allow_localhost && (host == "127.0.0.1" || host == "localhost") {
        if url.scheme() == "http" || url.scheme() == "https" {
            return Ok(url);
        }
        return Err("테스트 URL 스킴이 올바르지 않습니다.".into());
    }
    if url.scheme() != "https" {
        return Err("업데이트 URL은 HTTPS만 허용됩니다.".into());
    }
    if host == "github.com" {
        let prefix = format!("/{REPO_OWNER}/{REPO_NAME}/releases/");
        if !url.path().starts_with(&prefix) {
            return Err("허용된 저장소의 GitHub Releases 경로가 아닙니다.".into());
        }
        return Ok(url);
    }
    if ALLOWED_DOWNLOAD_HOSTS.iter().any(|allowed| *allowed == host) {
        return Ok(url);
    }
    Err(format!("허용되지 않은 다운로드 호스트입니다: {host}"))
}

pub fn validate_release_url(raw: &str) -> Result<Url, String> {
    let candidate = if raw.trim().is_empty() {
        DEFAULT_RELEASES_URL
    } else {
        raw.trim()
    };
    let url = Url::parse(candidate).map_err(|e| format!("잘못된 릴리스 URL: {e}"))?;
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let repo_prefix = format!("/{REPO_OWNER}/{REPO_NAME}");
    if url.scheme() != "https"
        || host != "github.com"
        || (!url.path().starts_with(&format!("{repo_prefix}/")) && url.path() != repo_prefix)
    {
        return Err("허용된 GitHub 저장소 URL만 열 수 있습니다.".into());
    }
    Ok(url)
}

pub fn is_newer_version(current: &str, remote: &str) -> Result<bool, String> {
    let cur = Version::parse(current.trim().trim_start_matches('v'))
        .map_err(|e| format!("현재 버전 형식 오류({current}): {e}"))?;
    let rem = Version::parse(remote.trim().trim_start_matches('v'))
        .map_err(|e| format!("원격 버전 형식 오류({remote}): {e}"))?;
    Ok(rem > cur)
}

pub fn evaluate_manifest_bytes(
    bytes: &[u8],
    current_version: &str,
    keys: &PublicKeyBundle,
    skipped_version: Option<&str>,
    allow_localhost: bool,
) -> UpdateCheckResult {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return UpdateCheckResult {
            ok: false,
            configured: true,
            available: false,
            up_to_date: false,
            skipped: false,
            current_version: current_version.to_string(),
            remote_version: None,
            manifest: None,
            error: Some("매니페스트 크기가 제한을 초과했습니다.".into()),
        };
    }

    let manifest: ReleaseManifest = match serde_json::from_slice(bytes) {
        Ok(m) => m,
        Err(e) => {
            return UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: current_version.to_string(),
                remote_version: None,
                manifest: None,
                error: Some(format!("매니페스트 JSON 파싱 실패: {e}")),
            };
        }
    };

    if let Err(e) = verify_manifest_signatures(&manifest, keys) {
        return UpdateCheckResult {
            ok: false,
            configured: true,
            available: false,
            up_to_date: false,
            skipped: false,
            current_version: current_version.to_string(),
            remote_version: Some(manifest.version),
            manifest: None,
            error: Some(e),
        };
    }

    if let Err(e) = validate_download_url(&manifest.download_url, allow_localhost) {
        return UpdateCheckResult {
            ok: false,
            configured: true,
            available: false,
            up_to_date: false,
            skipped: false,
            current_version: current_version.to_string(),
            remote_version: Some(manifest.version),
            manifest: None,
            error: Some(e),
        };
    }

    let newer = match is_newer_version(current_version, &manifest.version) {
        Ok(v) => v,
        Err(e) => {
            return UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: current_version.to_string(),
                remote_version: Some(manifest.version),
                manifest: None,
                error: Some(e),
            };
        }
    };

    if !newer {
        return UpdateCheckResult {
            ok: true,
            configured: true,
            available: false,
            up_to_date: true,
            skipped: false,
            current_version: current_version.to_string(),
            remote_version: Some(manifest.version),
            manifest: None,
            error: None,
        };
    }

    let is_skipped = skipped_version
        .map(|s| s.trim().trim_start_matches('v') == manifest.version.trim().trim_start_matches('v'))
        .unwrap_or(false);

    UpdateCheckResult {
        ok: true,
        configured: true,
        available: true,
        up_to_date: false,
        skipped: is_skipped,
        current_version: current_version.to_string(),
        remote_version: Some(manifest.version.clone()),
        manifest: Some(manifest),
        error: None,
    }
}

pub fn verify_downloaded_file(
    path: &Path,
    manifest: &ReleaseManifest,
    keys: &PublicKeyBundle,
    allow_localhost: bool,
    require_pe_magic: bool,
    require_zip_magic: bool,
) -> Result<(), String> {
    verify_manifest_signatures(manifest, keys)?;
    let _ = validate_download_url(&manifest.download_url, allow_localhost)?;

    let mut file = fs::File::open(path)
        .map_err(|e| format!("다운로드된 업데이트 파일을 열지 못했습니다: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("다운로드된 파일 정보 조회 실패: {e}"))?;
    if meta.len() > MAX_UPDATE_BYTES || meta.len() != manifest.size {
        return Err(format!(
            "다운로드 크기가 서명된 매니페스트 크기와 일치하지 않습니다 (수신: {}B, 기대: {}B).",
            meta.len(),
            manifest.size
        ));
    }

    let mut hasher = Sha256::new();
    let mut first_two = [0u8; 2];
    let mut first_len = 0usize;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("업데이트 파일 읽기 실패: {e}"))?;
        if n == 0 {
            break;
        }
        if first_len < 2 {
            let take = (2 - first_len).min(n);
            first_two[first_len..first_len + take].copy_from_slice(&buf[..take]);
            first_len += take;
        }
        hasher.update(&buf[..n]);
    }

    if require_pe_magic && (first_len < 2 || &first_two != b"MZ") {
        return Err("다운로드된 파일이 유효한 Windows 실행 파일(PE)이 아닙니다.".into());
    }
    if require_zip_magic && (first_len < 2 || &first_two != b"PK") {
        return Err("다운로드된 파일이 유효한 Android 패키지(APK)가 아닙니다.".into());
    }

    let actual_sha: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !actual_sha.eq_ignore_ascii_case(&manifest.sha256) {
        return Err("다운로드된 파일의 SHA-256 무결성 검증에 실패했습니다.".into());
    }

    Ok(())
}

#[cfg(not(target_os = "android"))]
pub fn build_http_client(
    allow_localhost: bool,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 6 {
            return attempt.error("리다이렉트 횟수 제한을 초과했습니다.");
        }
        if let Err(err) = validate_download_url(attempt.url().as_str(), allow_localhost) {
            return attempt.error(err);
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        .user_agent(format!("nll-launcher/{}", env!("CARGO_PKG_VERSION")))
        .redirect(policy)
        .build()
        .map_err(|e| format!("HTTP 클라이언트 초기화 실패: {e}"))
}

#[cfg(not(target_os = "android"))]
pub async fn check_for_update_from_url(
    manifest_url: &str,
    current_version: &str,
    keys: &PublicKeyBundle,
    skipped_version: Option<&str>,
    allow_localhost: bool,
) -> UpdateCheckResult {
    if !keys.configured
        || keys.ml_dsa87_public_key_base64.trim().is_empty()
        || keys.rsa4096_public_key_pem.trim().is_empty()
    {
        return UpdateCheckResult {
            ok: false,
            configured: false,
            available: false,
            up_to_date: false,
            skipped: false,
            current_version: current_version.to_string(),
            remote_version: None,
            manifest: None,
            error: Some("릴리스 서명 공개키가 아직 설정되지 않았습니다.".into()),
        };
    }

    let url = match validate_download_url(manifest_url, allow_localhost) {
        Ok(u) => u,
        Err(e) => {
            return UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: current_version.to_string(),
                remote_version: None,
                manifest: None,
                error: Some(e),
            };
        }
    };

    let client = match build_http_client(allow_localhost, Duration::from_secs(8)) {
        Ok(c) => c,
        Err(e) => {
            return UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: current_version.to_string(),
                remote_version: None,
                manifest: None,
                error: Some(e),
            };
        }
    };

    let response = match client.get(url).send().await {
        Ok(r) => r,
        Err(e) => {
            return UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: current_version.to_string(),
                remote_version: None,
                manifest: None,
                error: Some(format!("릴리스 확인 연결 실패: {e}")),
            };
        }
    };

    if !response.status().is_success() {
        return UpdateCheckResult {
            ok: false,
            configured: true,
            available: false,
            up_to_date: false,
            skipped: false,
            current_version: current_version.to_string(),
            remote_version: None,
            manifest: None,
            error: Some(format!("릴리스 확인 응답 오류 (HTTP {})", response.status())),
        };
    }

    let bytes = match response.bytes().await {
        Ok(b) if b.len() <= MAX_MANIFEST_BYTES => b,
        Ok(_) => {
            return UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: current_version.to_string(),
                remote_version: None,
                manifest: None,
                error: Some("매니페스트 크기가 제한을 초과했습니다.".into()),
            };
        }
        Err(e) => {
            return UpdateCheckResult {
                ok: false,
                configured: true,
                available: false,
                up_to_date: false,
                skipped: false,
                current_version: current_version.to_string(),
                remote_version: None,
                manifest: None,
                error: Some(format!("매니페스트 수신 실패: {e}")),
            };
        }
    };

    evaluate_manifest_bytes(
        &bytes,
        current_version,
        keys,
        skipped_version,
        allow_localhost,
    )
}

#[cfg(not(target_os = "android"))]
pub fn ensure_dir_writable(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".nll-write-probe-{}", uuid::Uuid::new_v4().simple()));
    fs::write(&probe, b"ok").map_err(|e| {
        format!(
            "현재 실행 파일 폴더에 쓰기 권한이 없습니다 ({}). GitHub Releases에서 직접 내려받아 교체해 주세요: {e}",
            dir.display()
        )
    })?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

#[cfg(not(target_os = "android"))]
pub async fn download_and_verify_to_temp<F>(
    manifest: &ReleaseManifest,
    keys: &PublicKeyBundle,
    target_exe: &Path,
    allow_localhost: bool,
    require_pe_magic: bool,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(UpdateProgressEvent),
{
    verify_manifest_signatures(manifest, keys)?;
    let url = validate_download_url(&manifest.download_url, allow_localhost)?;

    let parent = target_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or("실행 파일의 부모 폴더를 확인할 수 없습니다.")?;
    ensure_dir_writable(parent)?;

    let file_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("nll-launcher.exe");
    let tmp_path = parent.join(format!("{file_name}.update.tmp"));
    let _ = fs::remove_file(&tmp_path);

    on_progress(UpdateProgressEvent {
        phase: "connecting".into(),
        downloaded: 0,
        total: manifest.size,
        percent: 0,
    });

    let client = build_http_client(allow_localhost, Duration::from_secs(180))?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("업데이트 파일 다운로드 연결 실패: {e}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "업데이트 파일 다운로드 응답 오류 (HTTP {})",
            response.status()
        ));
    }

    let result = async {
        let mut file = fs::File::create(&tmp_path)
            .map_err(|e| format!("임시 업데이트 파일 생성 실패: {e}"))?;
        let mut hasher = Sha256::new();
        let mut downloaded: u64 = 0;
        let mut first_two = [0u8; 2];
        let mut first_len = 0usize;
        let mut last_percent: u8 = 0;

        let mut stream = response.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| format!("다운로드 수신 중 오류: {e}"))?;
            let next_total = downloaded.saturating_add(chunk.len() as u64);
            if next_total > MAX_UPDATE_BYTES || next_total > manifest.size {
                return Err("다운로드된 파일 크기가 서명된 매니페스트 크기와 다릅니다.".into());
            }
            if first_len < 2 {
                let take = (2 - first_len).min(chunk.len());
                first_two[first_len..first_len + take].copy_from_slice(&chunk[..take]);
                first_len += take;
            }
            file.write_all(&chunk)
                .map_err(|e| format!("임시 업데이트 파일 쓰기 실패: {e}"))?;
            hasher.update(&chunk);
            downloaded = next_total;

            let pct = if manifest.size > 0 {
                ((downloaded.saturating_mul(100)) / manifest.size).min(100) as u8
            } else {
                0
            };
            if pct != last_percent || downloaded == manifest.size {
                last_percent = pct;
                on_progress(UpdateProgressEvent {
                    phase: "downloading".into(),
                    downloaded,
                    total: manifest.size,
                    percent: pct,
                });
            }
        }

        if downloaded != manifest.size {
            return Err(format!(
                "다운로드 크기가 일치하지 않습니다 (수신: {downloaded}B, 기대: {}B).",
                manifest.size
            ));
        }

        on_progress(UpdateProgressEvent {
            phase: "verifying".into(),
            downloaded,
            total: manifest.size,
            percent: 100,
        });

        if require_pe_magic && (first_len < 2 || &first_two != b"MZ") {
            return Err("다운로드된 파일이 유효한 Windows 실행 파일(PE)이 아닙니다.".into());
        }

        let actual_sha: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if !actual_sha.eq_ignore_ascii_case(&manifest.sha256) {
            return Err("다운로드된 파일의 SHA-256 무결성 검증에 실패했습니다.".into());
        }

        file.flush()
            .map_err(|e| format!("임시 파일 버퍼 플러시 실패: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("임시 파일 디스크 동기화 실패: {e}"))?;
        Ok(())
    }
    .await;

    if let Err(err) = result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(tmp_path)
}

#[cfg(not(target_os = "android"))]
pub fn old_backup_path_for(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

#[cfg(not(target_os = "android"))]
pub fn replace_executable_atomically(
    current_exe: &Path,
    staged_tmp: &Path,
) -> Result<PathBuf, String> {
    if !staged_tmp.is_file() {
        return Err("검증된 임시 업데이트 파일이 존재하지 않습니다.".into());
    }
    let old_exe = old_backup_path_for(current_exe);
    if old_exe.exists() {
        let _ = fs::remove_file(&old_exe);
    }
    fs::rename(current_exe, &old_exe)
        .map_err(|e| format!("기존 실행 파일 백업 이동 실패: {e}"))?;
    if let Err(e) = fs::rename(staged_tmp, current_exe) {
        let _ = fs::rename(&old_exe, current_exe);
        return Err(format!("새 실행 파일 교체 실패(기존 파일 복구됨): {e}"));
    }
    Ok(old_exe)
}

#[cfg(not(target_os = "android"))]
pub fn cleanup_old_exe_on_startup() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let old_exe = old_backup_path_for(&exe);
    if old_exe.exists() {
        let _ = fs::remove_file(&old_exe);
    }
    if let Some(parent) = exe.parent()
        && let Some(name) = exe.file_name().and_then(|n| n.to_str())
    {
        let tmp = parent.join(format!("{name}.update.tmp"));
        if tmp.exists() {
            let _ = fs::remove_file(&tmp);
        }
    }
}
