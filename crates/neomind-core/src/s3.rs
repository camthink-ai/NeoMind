//! Pure-Rust S3-compatible object storage client (AWS Signature V4) and
//! background image offloader.
//!
//! NeoMind only writes (`PUT`) and reads back (`GET`/`HEAD`) objects — it
//! intentionally never deletes objects in S3 so bucket lifecycle and retention
//! stay under the operator's object-storage policy (MinIO, RustFS, Aliyun OSS,
//! Tencent COS, AWS S3, Cloudflare R2, NAS S3).

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// SHA-256 hex digest of an empty body (used for signed GET / HEAD requests).
const EMPTY_PAYLOAD_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Bounded channel capacity for pending image offload notifications.
const OFFLOAD_QUEUE_CAPACITY: usize = 2048;

/// Maximum concurrent S3 uploads performed by the background worker.
const MAX_UPLOAD_CONCURRENCY: usize = 4;

/// Maximum entries tracked in the in-memory `uploaded_keys` dedup set (used
/// when `delete_local_after_upload == false` to avoid unbounded RAM growth).
const MAX_TRACKED_UPLOADED_KEYS: usize = 50_000;

/// Interval for draining deferred local file deletions (`local_grace_secs`).
const DELETE_TICK_INTERVAL: Duration = Duration::from_secs(15);

/// Interval for offline catch-up sweeps picking up files left on disk after
/// network outages or process restarts.
const SWEEP_TICK_INTERVAL: Duration = Duration::from_secs(60);

/// Maximum files queued per catch-up sweep pass.
const MAX_SWEEP_BATCH: usize = 128;

/// Minimum age before a file is picked up by the offline catch-up sweep
/// (avoids racing a brand-new local write that already enqueued itself).
const SWEEP_MIN_AGE_SECS: u64 = 10;

/// Connection and access settings for an S3-compatible endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3ClientConfig {
    /// Base HTTP(S) endpoint URL, e.g. `http://192.168.1.10:9000` (no trailing `/`).
    pub endpoint: String,
    /// Signing region, e.g. `us-east-1`, `oss-cn-hangzhou`.
    pub region: String,
    /// Target bucket name.
    pub bucket: String,
    /// Optional object key prefix (no leading/trailing `/`).
    pub prefix: String,
    /// AWS/S3 Access Key ID.
    pub access_key_id: String,
    /// AWS/S3 Secret Access Key.
    pub secret_access_key: String,
    /// `true` = path-style (`http://host/bucket/key`, MinIO/RustFS/NAS default);
    /// `false` = virtual-hosted style (`https://bucket.host/key`, Aliyun OSS / AWS S3).
    pub force_path_style: bool,
}

impl S3ClientConfig {
    /// Normalize and validate fields before constructing an [`S3Client`].
    pub fn normalized(mut self) -> Result<Self, S3Error> {
        self.endpoint = self.endpoint.trim().trim_end_matches('/').to_string();
        self.region = self.region.trim().to_string();
        if self.region.is_empty() {
            self.region = "us-east-1".to_string();
        }
        self.bucket = self.bucket.trim().to_string();
        self.prefix = self.prefix.trim().trim_matches('/').to_string();
        self.access_key_id = self.access_key_id.trim().to_string();
        self.secret_access_key = self.secret_access_key.trim().to_string();

        if !self.endpoint.starts_with("http://") && !self.endpoint.starts_with("https://") {
            return Err(S3Error::Config(
                "endpoint must start with http:// or https://".to_string(),
            ));
        }
        let parsed = url::Url::parse(&self.endpoint)
            .map_err(|e| S3Error::Config(format!("invalid endpoint URL: {e}")))?;
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err(S3Error::Config(
                "endpoint URL must include a host".to_string(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(S3Error::Config(
                "endpoint URL must not contain embedded credentials".to_string(),
            ));
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(S3Error::Config(
                "endpoint URL must not contain query parameters or fragments".to_string(),
            ));
        }
        if let Some(host) = parsed.host()
            && is_blocked_metadata_host(&host)
        {
            return Err(S3Error::Config(
                "endpoint URL must not target a cloud metadata or link-local address".to_string(),
            ));
        }
        if !is_valid_bucket_name(&self.bucket, self.force_path_style) {
            let mode = if self.force_path_style {
                "path-style"
            } else {
                "virtual-hosted"
            };
            return Err(S3Error::Config(format!(
                "invalid {mode} bucket name (1-63 ASCII chars, no '..', no URL delimiters)"
            )));
        }
        if self.access_key_id.is_empty() {
            return Err(S3Error::Config(
                "access_key_id must not be empty".to_string(),
            ));
        }
        if self.secret_access_key.is_empty() {
            return Err(S3Error::Config(
                "secret_access_key must not be empty".to_string(),
            ));
        }
        Ok(self)
    }
}

/// Edge local-file retention behavior after an image is uploaded to S3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S3OffloadPolicy {
    /// Remove the local copy after a successful S3 `PUT` to reclaim eMMC space.
    /// Never deletes objects in S3.
    pub delete_local_after_upload: bool,
    /// Seconds to keep the local copy warm after upload before deleting it.
    pub local_grace_secs: u64,
}

impl Default for S3OffloadPolicy {
    fn default() -> Self {
        Self {
            delete_local_after_upload: true,
            local_grace_secs: 60,
        }
    }
}

/// Snapshot of runtime offload counters surfaced by `/api/settings/image-storage`.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct S3OffloadStatsSnapshot {
    pub active: bool,
    pub uploaded_count: u64,
    pub uploaded_bytes: u64,
    pub failed_count: u64,
    pub last_upload_at: Option<i64>,
    pub last_error: Option<String>,
}

/// Downloaded object payload and optional `Content-Type` header.
pub type S3Object = (Vec<u8>, Option<String>);

/// Errors produced by [`S3Client`].
#[derive(Debug, thiserror::Error)]
pub enum S3Error {
    #[error("invalid S3 configuration: {0}")]
    Config(String),
    #[error("S3 HTTP error: {0}")]
    Http(String),
    #[error("S3 returned HTTP {status}: {body}")]
    Status { status: u16, body: String },
    #[error("S3 object exceeds maximum allowed size ({0} bytes)")]
    TooLarge(u64),
}

/// RFC 3986 percent-encoding required by AWS Signature V4.
fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && byte == b'/');
        if keep {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(msg);
    mac.finalize().into_bytes().to_vec()
}

fn host_with_optional_port(parsed: &url::Url) -> Result<String, S3Error> {
    let host = parsed
        .host_str()
        .ok_or_else(|| S3Error::Config("endpoint URL missing host".to_string()))?;
    let host_part = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Ok(match parsed.port() {
        Some(port) => format!("{host_part}:{port}"),
        None => host_part,
    })
}

fn is_valid_bucket_name(bucket: &str, force_path_style: bool) -> bool {
    let bytes = bucket.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    if bucket.contains("..") {
        return false;
    }
    bytes.iter().all(|&b| {
        b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || (force_path_style && b == b'_')
    })
}

fn is_blocked_metadata_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Ipv4(ip) => {
            ip.is_link_local() || *ip == std::net::Ipv4Addr::new(100, 100, 100, 200)
        }
        url::Host::Ipv6(ip) => {
            let segs = ip.segments();
            let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
            let is_aws_imds = *ip == std::net::Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);
            let is_mapped_blocked = ip.to_ipv4_mapped().is_some_and(|v4| {
                v4.is_link_local() || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200)
            });
            is_link_local || is_aws_imds || is_mapped_blocked
        }
        url::Host::Domain(domain) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            matches!(
                normalized.as_str(),
                "metadata.google.internal"
                    | "metadata.goog"
                    | "metadata"
                    | "instance-data"
                    | "instance-data.ec2.internal"
            )
        }
    }
}

fn status_or_redirect_error(
    status: reqwest::StatusCode,
    location: Option<&str>,
    body: &str,
) -> S3Error {
    if status.is_redirection() {
        let loc_part = location
            .filter(|l| !l.trim().is_empty())
            .map(|l| format!(" to {l}"))
            .unwrap_or_default();
        return S3Error::Status {
            status: status.as_u16(),
            body: format!(
                "Unexpected redirect{loc_part} — check endpoint URL, region, and Force Path-Style setting"
            ),
        };
    }
    S3Error::Status {
        status: status.as_u16(),
        body: truncate_err_body(body),
    }
}

/// Pure-Rust AWS Signature V4 S3 client.
pub struct S3Client {
    config: S3ClientConfig,
    http: reqwest::Client,
}

impl S3Client {
    /// Construct a validated [`S3Client`] backed by a reusable `reqwest::Client`.
    pub fn new(config: S3ClientConfig) -> Result<Self, S3Error> {
        let config = config.normalized()?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| S3Error::Http(format!("failed to build HTTP client: {e}")))?;
        Ok(Self { config, http })
    }

    /// Build `(full_url, host_header, canonical_uri)` for `rel_key`.
    /// Passing an empty `rel_key` targets the bucket root (for `HEAD` health check).
    pub fn build_object_url(&self, rel_key: &str) -> Result<(String, String, String), S3Error> {
        let parsed = url::Url::parse(&self.config.endpoint)
            .map_err(|e| S3Error::Config(format!("invalid endpoint URL: {e}")))?;
        let scheme = parsed.scheme();
        let base_host = host_with_optional_port(&parsed)?;
        let base_path = parsed.path().trim_end_matches('/');

        let trimmed_key = rel_key.trim_start_matches('/');
        let full_key = if trimmed_key.is_empty() {
            String::new()
        } else if self.config.prefix.is_empty() {
            trimmed_key.to_string()
        } else {
            format!("{}/{}", self.config.prefix, trimmed_key)
        };

        let full_url = if self.config.force_path_style {
            let encoded_bucket = aws_uri_encode(&self.config.bucket, true);
            let canonical_uri = if full_key.is_empty() {
                if base_path.is_empty() {
                    format!("/{encoded_bucket}")
                } else {
                    format!("{base_path}/{encoded_bucket}")
                }
            } else {
                let encoded_key = aws_uri_encode(&full_key, false);
                if base_path.is_empty() {
                    format!("/{encoded_bucket}/{encoded_key}")
                } else {
                    format!("{base_path}/{encoded_bucket}/{encoded_key}")
                }
            };
            format!("{scheme}://{base_host}{canonical_uri}")
        } else {
            let bucket_label = self.config.bucket.to_ascii_lowercase();
            let host_header = format!("{bucket_label}.{base_host}");
            let canonical_uri = if full_key.is_empty() {
                "/".to_string()
            } else {
                format!("/{}", aws_uri_encode(&full_key, false))
            };
            format!("{scheme}://{host_header}{canonical_uri}")
        };

        let final_url = url::Url::parse(&full_url)
            .map_err(|e| S3Error::Config(format!("invalid computed object URL: {e}")))?;
        if !final_url.username().is_empty() || final_url.password().is_some() {
            return Err(S3Error::Config(
                "computed object URL must not contain embedded credentials".to_string(),
            ));
        }
        if final_url
            .host()
            .is_none_or(|h| is_blocked_metadata_host(&h))
        {
            return Err(S3Error::Config(
                "computed object URL targets a blocked metadata or link-local address".to_string(),
            ));
        }
        let host_header = host_with_optional_port(&final_url)?;
        let canonical_uri = final_url.path().to_string();
        Ok((final_url.as_str().to_string(), host_header, canonical_uri))
    }

    /// Compute AWS Signature V4 headers for an S3 HTTP request.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_v4(
        &self,
        method: &str,
        canonical_uri: &str,
        canonical_query: &str,
        host: &str,
        content_type: Option<&str>,
        payload_sha256: &str,
        now: DateTime<Utc>,
    ) -> Vec<(&'static str, String)> {
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();

        let mut canonical_headers_list: Vec<(&'static str, String)> = Vec::with_capacity(4);
        if let Some(ct) = content_type {
            canonical_headers_list.push(("content-type", ct.trim().to_string()));
        }
        canonical_headers_list.push(("host", host.to_string()));
        canonical_headers_list.push(("x-amz-content-sha256", payload_sha256.to_string()));
        canonical_headers_list.push(("x-amz-date", amz_date.clone()));
        canonical_headers_list.sort_by_key(|(k, _)| *k);

        let mut canonical_headers = String::new();
        let mut signed_headers_parts = Vec::with_capacity(canonical_headers_list.len());
        for (k, v) in &canonical_headers_list {
            canonical_headers.push_str(k);
            canonical_headers.push(':');
            canonical_headers.push_str(v);
            canonical_headers.push('\n');
            signed_headers_parts.push(*k);
        }
        let signed_headers = signed_headers_parts.join(";");

        let canonical_request = format!(
            "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
        );
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.config.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );

        let k_secret = format!("AWS4{}", self.config.secret_access_key);
        let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
        let k_region = hmac_sha256(&k_date, self.config.region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.config.access_key_id
        );

        let mut headers = vec![
            ("authorization", authorization),
            ("x-amz-content-sha256", payload_sha256.to_string()),
            ("x-amz-date", amz_date),
        ];
        if let Some(ct) = content_type {
            headers.push(("content-type", ct.trim().to_string()));
        }
        headers
    }

    /// Upload an object via signed `PUT`.
    pub async fn put_object(
        &self,
        rel_key: &str,
        bytes: &[u8],
        content_type: &str,
    ) -> Result<(), S3Error> {
        let (full_url, host, canonical_uri) = self.build_object_url(rel_key)?;
        let payload_sha256 = sha256_hex(bytes);
        let headers = self.sign_v4(
            "PUT",
            &canonical_uri,
            "",
            &host,
            Some(content_type),
            &payload_sha256,
            Utc::now(),
        );

        let mut req = self.http.put(&full_url).body(bytes.to_vec());
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| S3Error::Http(format!("PUT {rel_key} failed: {e}")))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp.text().await.unwrap_or_default();
        Err(status_or_redirect_error(status, location.as_deref(), &body))
    }

    /// Read an object via signed `GET`. Returns `Ok(None)` on HTTP `404` and
    /// refuses payloads exceeding `max_bytes` before buffering them whole.
    pub async fn get_object(
        &self,
        rel_key: &str,
        max_bytes: u64,
    ) -> Result<Option<S3Object>, S3Error> {
        let (full_url, host, canonical_uri) = self.build_object_url(rel_key)?;
        let headers = self.sign_v4(
            "GET",
            &canonical_uri,
            "",
            &host,
            None,
            EMPTY_PAYLOAD_SHA256,
            Utc::now(),
        );

        let mut req = self.http.get(&full_url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let mut resp = req
            .send()
            .await
            .map_err(|e| S3Error::Http(format!("GET {rel_key} failed: {e}")))?;
        let status = resp.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        if !status.is_success() {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body = resp.text().await.unwrap_or_default();
            return Err(status_or_redirect_error(status, location.as_deref(), &body));
        }

        if let Some(len) = resp.content_length()
            && len > max_bytes
        {
            return Err(S3Error::TooLarge(len));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| S3Error::Http(format!("reading GET {rel_key} body failed: {e}")))?
        {
            let next_len = buf.len() as u64 + chunk.len() as u64;
            if next_len > max_bytes {
                return Err(S3Error::TooLarge(next_len));
            }
            buf.extend_from_slice(&chunk);
        }

        Ok(Some((buf, content_type)))
    }

    /// Check whether an object exists via signed `HEAD`.
    pub async fn head_object(&self, rel_key: &str) -> Result<bool, S3Error> {
        let (full_url, host, canonical_uri) = self.build_object_url(rel_key)?;
        let headers = self.sign_v4(
            "HEAD",
            &canonical_uri,
            "",
            &host,
            None,
            EMPTY_PAYLOAD_SHA256,
            Utc::now(),
        );

        let mut req = self.http.head(&full_url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| S3Error::Http(format!("HEAD {rel_key} failed: {e}")))?;
        let status = resp.status();
        if status.is_success() {
            Ok(true)
        } else if status.as_u16() == 404 {
            Ok(false)
        } else {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body = resp.text().await.unwrap_or_default();
            Err(status_or_redirect_error(status, location.as_deref(), &body))
        }
    }

    /// Probe connectivity and credentials via a signed `HEAD` on the bucket
    /// root. Never creates, modifies, or deletes objects.
    pub async fn test_connection(&self) -> Result<(), S3Error> {
        let (full_url, host, canonical_uri) = self.build_object_url("")?;
        let headers = self.sign_v4(
            "HEAD",
            &canonical_uri,
            "",
            &host,
            None,
            EMPTY_PAYLOAD_SHA256,
            Utc::now(),
        );

        let mut req = self.http.head(&full_url);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| S3Error::Http(format!("HEAD bucket failed: {e}")))?;
        let status_code = resp.status();
        let status = status_code.as_u16();
        if (200..300).contains(&status) {
            return Ok(());
        }
        match status {
            404 => Err(S3Error::Status {
                status,
                body: "Bucket not found".to_string(),
            }),
            403 => Err(S3Error::Status {
                status,
                body: "Access denied — verify Access Key, Secret Key, and bucket permissions"
                    .to_string(),
            }),
            _ => {
                let location = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.to_string());
                let body = resp.text().await.unwrap_or_default();
                Err(status_or_redirect_error(
                    status_code,
                    location.as_deref(),
                    &body,
                ))
            }
        }
    }
}

fn truncate_err_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.len() <= 240 {
        trimmed.to_string()
    } else {
        format!("{}…", &trimmed[..trimmed.floor_char_boundary(240)])
    }
}

// ============================================================================
// Global S3 image offloading runtime
// ============================================================================

struct OffloadItem {
    rel_key: String,
    full_path: PathBuf,
    content_type: String,
    from_sweep: bool,
}

enum UploadOutcome {
    Uploaded(u64),
    AlreadyRemote,
    LocalGone,
    Failed(String),
}

struct BoundedKeySet {
    set: HashSet<String>,
    order: VecDeque<String>,
    cap: usize,
}

impl BoundedKeySet {
    fn new(cap: usize) -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    fn contains(&self, key: &str) -> bool {
        self.set.contains(key)
    }

    fn insert(&mut self, key: String) {
        if self.set.contains(&key) {
            return;
        }
        if self.set.len() >= self.cap
            && let Some(oldest) = self.order.pop_front()
        {
            self.set.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.set.insert(key);
    }

    fn snapshot(&self) -> HashSet<String> {
        self.set.clone()
    }
}

#[derive(Default)]
struct S3OffloadStats {
    uploaded_count: AtomicU64,
    uploaded_bytes: AtomicU64,
    failed_count: AtomicU64,
    last_upload_at: AtomicI64,
    last_error: parking_lot::RwLock<Option<String>>,
}

struct S3ImageRuntime {
    client: Arc<S3Client>,
    images_dir: PathBuf,
    handle: tokio::runtime::Handle,
    tx: tokio::sync::mpsc::Sender<OffloadItem>,
    stats: Arc<S3OffloadStats>,
    cancel: Arc<AtomicBool>,
    notify_stop: Arc<tokio::sync::Notify>,
}

static S3_RUNTIME: parking_lot::RwLock<Option<Arc<S3ImageRuntime>>> =
    parking_lot::RwLock::new(None);

fn guess_image_mime_from_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("tiff" | "tif") => "image/tiff",
        _ => "application/octet-stream",
    }
}

fn remove_local_copy_and_empty_parents(path: &Path, images_root: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(
                category = "storage",
                file = %path.display(),
                error = %e,
                "S3 offload: failed to remove local image copy"
            );
        }
        return;
    }
    let mut cur = path.parent();
    while let Some(dir) = cur {
        if crate::paths::paths_refer_to_same_dir(dir, images_root) {
            break;
        }
        match std::fs::remove_dir(dir) {
            Ok(()) => cur = dir.parent(),
            Err(_) => break,
        }
    }
}

fn collect_pending_sweep_items(
    images_dir: &Path,
    already_uploaded: &HashSet<String>,
) -> Vec<OffloadItem> {
    if !images_dir.exists() {
        return Vec::new();
    }
    let now = std::time::SystemTime::now();
    let min_age = Duration::from_secs(SWEEP_MIN_AGE_SECS);
    let mut found: Vec<(std::time::SystemTime, OffloadItem)> = Vec::new();
    let mut stack = vec![images_dir.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('.') || name.contains(".tmp") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            if now.duration_since(mtime).unwrap_or_default() < min_age {
                continue;
            }
            let Ok(rel) = path.strip_prefix(images_dir) else {
                continue;
            };
            let rel_key = rel.to_string_lossy().replace('\\', "/");
            if rel_key.is_empty() || already_uploaded.contains(&rel_key) {
                continue;
            }
            found.push((
                mtime,
                OffloadItem {
                    rel_key,
                    content_type: guess_image_mime_from_path(&path).to_string(),
                    full_path: path,
                    from_sweep: true,
                },
            ));
        }
    }

    found.sort_by_key(|(mtime, _)| *mtime);
    found
        .into_iter()
        .take(MAX_SWEEP_BATCH)
        .map(|(_, item)| item)
        .collect()
}

/// Stop and clear the global S3 image offload runtime, if active.
///
/// Safe to call from outside a Tokio runtime (e.g. during graceful shutdown or
/// before reconfiguring on restart).
pub fn shutdown_runtime() {
    let prev = {
        let mut guard = S3_RUNTIME.write();
        guard.take()
    };
    if let Some(old) = prev {
        old.cancel.store(true, Ordering::Release);
        old.notify_stop.notify_waiters();
    }
}

/// Configure (or disable with `None`) the global S3 image offload runtime.
///
/// Must be called from inside a Tokio runtime when `config` is `Some(...)`.
/// Hot-reloading cleanly stops any previous background worker.
pub fn configure_runtime(
    config: Option<(S3ClientConfig, S3OffloadPolicy)>,
    images_dir: PathBuf,
) -> Result<(), S3Error> {
    shutdown_runtime();

    let Some((cfg, policy)) = config else {
        return Ok(());
    };

    let client = Arc::new(S3Client::new(cfg)?);
    let handle = tokio::runtime::Handle::current();
    let (tx, rx) = tokio::sync::mpsc::channel(OFFLOAD_QUEUE_CAPACITY);
    let stats = Arc::new(S3OffloadStats::default());
    let cancel = Arc::new(AtomicBool::new(false));
    let notify_stop = Arc::new(tokio::sync::Notify::new());

    let rt = Arc::new(S3ImageRuntime {
        client: Arc::clone(&client),
        images_dir: images_dir.clone(),
        handle: handle.clone(),
        tx,
        stats: Arc::clone(&stats),
        cancel: Arc::clone(&cancel),
        notify_stop: Arc::clone(&notify_stop),
    });

    *S3_RUNTIME.write() = Some(rt);

    handle.spawn(run_offload_worker(
        client,
        images_dir,
        policy,
        rx,
        stats,
        cancel,
        notify_stop,
    ));

    Ok(())
}

async fn perform_offload_item(
    client: &S3Client,
    policy: S3OffloadPolicy,
    item: &OffloadItem,
) -> UploadOutcome {
    if item.from_sweep && !policy.delete_local_after_upload {
        match client.head_object(&item.rel_key).await {
            Ok(true) => return UploadOutcome::AlreadyRemote,
            Ok(false) => {}
            Err(e) => return UploadOutcome::Failed(e.to_string()),
        }
    }
    let path_for_read = item.full_path.clone();
    let read_res = tokio::task::spawn_blocking(move || std::fs::read(&path_for_read)).await;
    let bytes = match read_res {
        Ok(Ok(b)) => b,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return UploadOutcome::LocalGone;
        }
        Ok(Err(e)) => return UploadOutcome::Failed(e.to_string()),
        Err(e) => return UploadOutcome::Failed(e.to_string()),
    };
    let byte_len = bytes.len() as u64;
    match client
        .put_object(&item.rel_key, &bytes, &item.content_type)
        .await
    {
        Ok(()) => UploadOutcome::Uploaded(byte_len),
        Err(e) => UploadOutcome::Failed(e.to_string()),
    }
}

async fn run_offload_worker(
    client: Arc<S3Client>,
    images_dir: PathBuf,
    policy: S3OffloadPolicy,
    mut rx: tokio::sync::mpsc::Receiver<OffloadItem>,
    stats: Arc<S3OffloadStats>,
    cancel: Arc<AtomicBool>,
    notify_stop: Arc<tokio::sync::Notify>,
) {
    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_UPLOAD_CONCURRENCY));
    let (done_tx, mut done_rx) =
        tokio::sync::mpsc::channel::<(String, PathBuf, UploadOutcome)>(OFFLOAD_QUEUE_CAPACITY);
    let mut uploaded_keys = BoundedKeySet::new(MAX_TRACKED_UPLOADED_KEYS);
    let mut in_flight: HashSet<String> = HashSet::new();
    let mut pending_deletes: Vec<(String, PathBuf, Instant)> = Vec::new();
    let mut pending_delete_keys: HashSet<String> = HashSet::new();
    let start = tokio::time::Instant::now();
    let mut delete_tick =
        tokio::time::interval_at(start + DELETE_TICK_INTERVAL, DELETE_TICK_INTERVAL);
    let mut sweep_tick = tokio::time::interval_at(start + SWEEP_TICK_INTERVAL, SWEEP_TICK_INTERVAL);
    delete_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    sweep_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let spawn_upload = |item: OffloadItem,
                        in_flight: &mut HashSet<String>,
                        pending_delete_keys: &HashSet<String>,
                        uploaded_keys: &BoundedKeySet| {
        if in_flight.contains(&item.rel_key)
            || pending_delete_keys.contains(&item.rel_key)
            || uploaded_keys.contains(&item.rel_key)
        {
            return;
        }
        in_flight.insert(item.rel_key.clone());
        let client = Arc::clone(&client);
        let sem = Arc::clone(&sem);
        let done_tx = done_tx.clone();
        tokio::spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return;
            };
            let outcome = perform_offload_item(&client, policy, &item).await;
            let _ = done_tx.send((item.rel_key, item.full_path, outcome)).await;
        });
    };

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            _ = notify_stop.notified() => break,
            Some(item) = rx.recv() => {
                spawn_upload(item, &mut in_flight, &pending_delete_keys, &uploaded_keys);
            }
            Some((rel_key, full_path, outcome)) = done_rx.recv() => {
                in_flight.remove(&rel_key);
                match outcome {
                    UploadOutcome::LocalGone => {
                        // Local file already gone before upload; nothing to delete or count.
                    }
                    UploadOutcome::AlreadyRemote => {
                        // Object already exists in S3 (e.g. post-restart sweep with
                        // delete_local_after_upload == false); cache key to avoid re-PUT.
                        uploaded_keys.insert(rel_key);
                    }
                    UploadOutcome::Uploaded(byte_len) => {
                        stats.uploaded_count.fetch_add(1, Ordering::Relaxed);
                        stats.uploaded_bytes.fetch_add(byte_len, Ordering::Relaxed);
                        stats.last_upload_at.store(Utc::now().timestamp(), Ordering::Relaxed);
                        *stats.last_error.write() = None;
                        if policy.delete_local_after_upload {
                            // Do NOT keep deleted keys in `uploaded_keys`: deterministic
                            // filenames (e.g. chat-<hash>.png) may be written again later
                            // and must be re-offloaded and deleted instead of stranding.
                            if policy.local_grace_secs == 0 {
                                let root = images_dir.clone();
                                tokio::task::spawn_blocking(move || {
                                    remove_local_copy_and_empty_parents(&full_path, &root);
                                });
                            } else if pending_delete_keys.insert(rel_key.clone()) {
                                pending_deletes.push((rel_key, full_path, Instant::now()));
                            }
                        } else {
                            uploaded_keys.insert(rel_key);
                        }
                    }
                    UploadOutcome::Failed(err_msg) => {
                        stats.failed_count.fetch_add(1, Ordering::Relaxed);
                        *stats.last_error.write() = Some(err_msg.clone());
                        tracing::warn!(
                            category = "storage",
                            key = %rel_key,
                            error = %err_msg,
                            "S3 image offload failed; keeping local copy for retry"
                        );
                    }
                }
            }
            _ = delete_tick.tick() => {
                if policy.delete_local_after_upload && !pending_deletes.is_empty() {
                    let grace = Duration::from_secs(policy.local_grace_secs);
                    let mut ready = Vec::new();
                    let mut idx = 0;
                    while idx < pending_deletes.len() {
                        if pending_deletes[idx].2.elapsed() >= grace {
                            let (key, path, _) = pending_deletes.swap_remove(idx);
                            pending_delete_keys.remove(&key);
                            ready.push(path);
                        } else {
                            idx += 1;
                        }
                    }
                    if !ready.is_empty() {
                        let root = images_dir.clone();
                        tokio::task::spawn_blocking(move || {
                            for p in ready {
                                remove_local_copy_and_empty_parents(&p, &root);
                            }
                        });
                    }
                }
            }
            _ = sweep_tick.tick() => {
                let dir = images_dir.clone();
                let mut seen = uploaded_keys.snapshot();
                seen.extend(pending_delete_keys.iter().cloned());
                seen.extend(in_flight.iter().cloned());
                let items = tokio::task::spawn_blocking(move || {
                    collect_pending_sweep_items(&dir, &seen)
                })
                .await
                .unwrap_or_default();
                for item in items {
                    spawn_upload(item, &mut in_flight, &pending_delete_keys, &uploaded_keys);
                }
            }
        }
    }
}

/// Non-blocking notification invoked after persisting an image to local disk.
pub fn notify_image_saved(rel_key: &str, full_path: &Path, content_type: &str) {
    let rt = match S3_RUNTIME.read().as_ref() {
        Some(rt) => Arc::clone(rt),
        None => return,
    };
    if !crate::paths::path_is_inside_dir(full_path, &rt.images_dir) {
        return;
    }
    let _ = rt.tx.try_send(OffloadItem {
        rel_key: rel_key.trim_start_matches('/').to_string(),
        full_path: full_path.to_path_buf(),
        content_type: content_type.to_string(),
        from_sweep: false,
    });
}

/// Return the active [`S3Client`] when `data_dir` maps to the configured images dir.
pub fn active_client_for_data_dir(data_dir: &Path) -> Option<Arc<S3Client>> {
    let rt = S3_RUNTIME.read().as_ref().map(Arc::clone)?;
    let target_images = crate::paths::images_dir_for(data_dir);
    if crate::paths::paths_refer_to_same_dir(&target_images, &rt.images_dir) {
        Some(Arc::clone(&rt.client))
    } else {
        None
    }
}

/// Synchronous bridge for reading an object from S3 when `data_dir` matches the
/// active runtime. Safe from both blocking worker threads and async runtimes.
pub fn get_object_sync_for_data_dir(
    data_dir: &Path,
    rel_key: &str,
    max_bytes: u64,
) -> Option<Result<Option<S3Object>, S3Error>> {
    let target_images = crate::paths::images_dir_for(data_dir);
    get_object_sync_for_images_dir(&target_images, rel_key, max_bytes)
}

/// Synchronous bridge for reading an object from S3 when `images_dir` matches
/// the active runtime.
pub fn get_object_sync_for_images_dir(
    images_dir: &Path,
    rel_key: &str,
    max_bytes: u64,
) -> Option<Result<Option<S3Object>, S3Error>> {
    let rt = S3_RUNTIME.read().as_ref().map(Arc::clone)?;
    if !crate::paths::paths_refer_to_same_dir(images_dir, &rt.images_dir) {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let client = Arc::clone(&rt.client);
    let key = rel_key.trim_start_matches('/').to_string();
    rt.handle.spawn(async move {
        let _ = tx.send(client.get_object(&key, max_bytes).await);
    });
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(res) => Some(res),
        Err(e) => Some(Err(S3Error::Http(format!("S3 GET timed out: {e}")))),
    }
}

/// Synchronous `HEAD` check when `data_dir` matches the active runtime.
pub fn head_object_sync_for_data_dir(data_dir: &Path, rel_key: &str) -> bool {
    let Some(rt) = S3_RUNTIME.read().as_ref().map(Arc::clone) else {
        return false;
    };
    let target_images = crate::paths::images_dir_for(data_dir);
    if !crate::paths::paths_refer_to_same_dir(&target_images, &rt.images_dir) {
        return false;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let client = Arc::clone(&rt.client);
    let key = rel_key.trim_start_matches('/').to_string();
    rt.handle.spawn(async move {
        let _ = tx.send(client.head_object(&key).await);
    });
    matches!(rx.recv_timeout(Duration::from_secs(5)), Ok(Ok(true)))
}

/// Return current offload statistics for API display.
pub fn offload_stats() -> S3OffloadStatsSnapshot {
    let Some(rt) = S3_RUNTIME.read().as_ref().map(Arc::clone) else {
        return S3OffloadStatsSnapshot::default();
    };
    let last_ts = rt.stats.last_upload_at.load(Ordering::Relaxed);
    S3OffloadStatsSnapshot {
        active: true,
        uploaded_count: rt.stats.uploaded_count.load(Ordering::Relaxed),
        uploaded_bytes: rt.stats.uploaded_bytes.load(Ordering::Relaxed),
        failed_count: rt.stats.failed_count.load(Ordering::Relaxed),
        last_upload_at: (last_ts > 0).then_some(last_ts),
        last_error: rt.stats.last_error.read().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sample_config(endpoint: &str, force_path_style: bool) -> S3ClientConfig {
        S3ClientConfig {
            endpoint: endpoint.to_string(),
            region: "us-east-1".to_string(),
            bucket: "neomind-imgs".to_string(),
            prefix: "/edge-01/".to_string(),
            access_key_id: "AKIAEXAMPLE".to_string(),
            secret_access_key: "SECRETEXAMPLE".to_string(),
            force_path_style,
        }
    }

    #[test]
    fn build_object_url_supports_path_and_virtual_hosted_styles() {
        let path_client = S3Client::new(sample_config("http://127.0.0.1:9000/", true)).unwrap();
        let (url, host, uri) = path_client.build_object_url("cam 1/image/123.jpg").unwrap();
        assert_eq!(host, "127.0.0.1:9000");
        assert_eq!(uri, "/neomind-imgs/edge-01/cam%201/image/123.jpg");
        assert_eq!(
            url,
            "http://127.0.0.1:9000/neomind-imgs/edge-01/cam%201/image/123.jpg"
        );

        let vhost_client =
            S3Client::new(sample_config("https://oss-cn-hangzhou.aliyuncs.com", false)).unwrap();
        let (url, host, uri) = vhost_client.build_object_url("cam/image/1.png").unwrap();
        assert_eq!(host, "neomind-imgs.oss-cn-hangzhou.aliyuncs.com");
        assert_eq!(uri, "/edge-01/cam/image/1.png");
        assert_eq!(
            url,
            "https://neomind-imgs.oss-cn-hangzhou.aliyuncs.com/edge-01/cam/image/1.png"
        );

        let (root_url, _, root_uri) = path_client.build_object_url("").unwrap();
        assert_eq!(root_uri, "/neomind-imgs");
        assert_eq!(root_url, "http://127.0.0.1:9000/neomind-imgs");
    }

    #[test]
    fn sign_v4_is_deterministic_with_expected_headers() {
        let client = S3Client::new(sample_config("http://127.0.0.1:9000", true)).unwrap();
        let now = DateTime::parse_from_rfc3339("2026-12-22T01:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let payload_hash = sha256_hex(b"hello");
        let h1 = client.sign_v4(
            "PUT",
            "/neomind-imgs/edge-01/a.png",
            "",
            "127.0.0.1:9000",
            Some("image/png"),
            &payload_hash,
            now,
        );
        let h2 = client.sign_v4(
            "PUT",
            "/neomind-imgs/edge-01/a.png",
            "",
            "127.0.0.1:9000",
            Some("image/png"),
            &payload_hash,
            now,
        );
        assert_eq!(h1, h2);
        let auth = &h1.iter().find(|(k, _)| *k == "authorization").unwrap().1;
        assert!(auth.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/20261222/us-east-1/s3/aws4_request, SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date, Signature="
        ));
    }

    #[tokio::test]
    async fn client_round_trips_against_local_mock_s3_server() {
        use std::collections::HashMap;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let store: Arc<tokio::sync::Mutex<HashMap<String, Vec<u8>>>> =
            Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        let store_srv = Arc::clone(&store);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store = Arc::clone(&store_srv);
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end;
                    loop {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let mut lines = head.lines();
                    let req_line = lines.next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let mut content_len = 0usize;
                    let mut has_auth = false;
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            } else if k.eq_ignore_ascii_case("authorization")
                                && v.trim().starts_with("AWS4-HMAC-SHA256")
                            {
                                has_auth = true;
                            }
                        }
                    }
                    if !has_auth {
                        let _ = sock
                            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    let mut body = raw[header_end..].to_vec();
                    while body.len() < content_len {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        body.extend_from_slice(&buf[..n]);
                    }
                    body.truncate(content_len);

                    match method {
                        "PUT" => {
                            store.lock().await.insert(path.to_string(), body);
                            let _ = sock
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                        "HEAD" => {
                            let exists =
                                path == "/neomind-imgs" || store.lock().await.contains_key(path);
                            if exists {
                                let _ = sock
                                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                    .await;
                            } else {
                                let _ = sock
                                    .write_all(
                                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    )
                                    .await;
                            }
                        }
                        "GET" => {
                            if let Some(data) = store.lock().await.get(path).cloned() {
                                let resp_head = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = sock.write_all(resp_head.as_bytes()).await;
                                let _ = sock.write_all(&data).await;
                            } else {
                                let _ = sock
                                    .write_all(
                                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    )
                                    .await;
                            }
                        }
                        _ => {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    }
                });
            }
        });

        let client = S3Client::new(sample_config(&format!("http://{addr}"), true)).unwrap();
        client.test_connection().await.unwrap();
        assert!(!client.head_object("cam/img/1.png").await.unwrap());
        assert!(
            client
                .get_object("cam/img/1.png", 1024)
                .await
                .unwrap()
                .is_none()
        );

        client
            .put_object("cam/img/1.png", b"png-bytes-123", "image/png")
            .await
            .unwrap();
        assert!(client.head_object("cam/img/1.png").await.unwrap());

        let (data, ct) = client
            .get_object("cam/img/1.png", 1024)
            .await
            .unwrap()
            .expect("object exists");
        assert_eq!(data, b"png-bytes-123");
        assert_eq!(ct.as_deref(), Some("image/png"));

        let too_large = client.get_object("cam/img/1.png", 4).await;
        assert!(matches!(too_large, Err(S3Error::TooLarge(_))));

        let missing_bucket = S3Client::new(S3ClientConfig {
            bucket: "nonexistent".to_string(),
            ..sample_config(&format!("http://{addr}"), true)
        })
        .unwrap();
        assert!(matches!(
            missing_bucket.test_connection().await,
            Err(S3Error::Status { status: 404, .. })
        ));

        srv.abort();
    }

    #[test]
    fn normalized_blocks_metadata_and_userinfo_but_allows_lan() {
        for blocked in [
            "http://169.254.169.254",
            "http://169.254.170.2",
            "http://100.100.100.200",
            "http://[fd00:ec2::254]",
            "http://[::ffff:169.254.169.254]",
            "http://[fe80::1]:9000",
            "http://metadata.google.internal",
            "http://metadata.goog.",
            "http://user:pass@192.168.1.10:9000",
            "http://192.168.1.10:9000?foo=bar",
            "http://192.168.1.10:9000#frag",
        ] {
            assert!(
                matches!(
                    sample_config(blocked, true).normalized(),
                    Err(S3Error::Config(_))
                ),
                "expected config rejection for {blocked}"
            );
        }

        for allowed in [
            "http://192.168.1.10:9000",
            "http://10.0.0.5:9000",
            "http://172.16.0.8:9000",
            "http://127.0.0.1:9000",
        ] {
            assert!(
                sample_config(allowed, true).normalized().is_ok(),
                "expected LAN/local endpoint to be allowed: {allowed}"
            );
        }
    }

    #[test]
    fn bounded_key_set_evicts_fifo_instead_of_clearing_all() {
        let mut set = BoundedKeySet::new(3);
        set.insert("a".to_string());
        set.insert("b".to_string());
        set.insert("c".to_string());
        // Inserting existing key must not evict "a".
        set.insert("b".to_string());
        assert!(set.contains("a"));
        set.insert("d".to_string());
        assert!(!set.contains("a"));
        assert!(set.contains("b"));
        assert!(set.contains("c"));
        assert!(set.contains("d"));
    }

    #[tokio::test]
    async fn client_refuses_redirects_with_actionable_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 301 Moved Permanently\r\nLocation: http://169.254.169.254/latest\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });

        let client = S3Client::new(sample_config(&format!("http://{addr}"), true)).unwrap();
        let err = client
            .get_object("cam/img/1.png", 1024)
            .await
            .expect_err("redirect must not be followed");
        match err {
            S3Error::Status { status, body } => {
                assert_eq!(status, 301);
                assert!(body.contains("redirect") && body.contains("Force Path-Style"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        srv.abort();
    }

    #[tokio::test]
    async fn sweep_skips_put_when_object_already_exists_remotely() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let head_hits = Arc::new(AtomicU64::new(0));
        let put_hits = Arc::new(AtomicU64::new(0));
        let head_hits_srv = Arc::clone(&head_hits);
        let put_hits_srv = Arc::clone(&put_hits);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let head_hits = Arc::clone(&head_hits_srv);
                let put_hits = Arc::clone(&put_hits_srv);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let method = req.split_whitespace().next().unwrap_or("");
                    match method {
                        "HEAD" => {
                            head_hits.fetch_add(1, Ordering::Relaxed);
                            let _ = sock
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                        "PUT" => {
                            put_hits.fetch_add(1, Ordering::Relaxed);
                            let _ = sock
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                        _ => {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    }
                });
            }
        });

        let client = S3Client::new(sample_config(&format!("http://{addr}"), true)).unwrap();
        let policy = S3OffloadPolicy {
            delete_local_after_upload: false,
            local_grace_secs: 0,
        };
        let tmp = std::env::temp_dir().join(format!("nm-s3-sweep-{}", std::process::id()));
        let _ = std::fs::write(&tmp, b"already-on-s3");
        let item = OffloadItem {
            rel_key: "cam/img/already.png".to_string(),
            full_path: tmp.clone(),
            content_type: "image/png".to_string(),
            from_sweep: true,
        };

        let outcome = perform_offload_item(&client, policy, &item).await;
        assert!(matches!(outcome, UploadOutcome::AlreadyRemote));
        assert_eq!(head_hits.load(Ordering::Relaxed), 1);
        assert_eq!(put_hits.load(Ordering::Relaxed), 0);

        let _ = std::fs::remove_file(&tmp);
        srv.abort();
    }

    #[test]
    fn bucket_validation_blocks_ssrf_delimiters_and_lowercases_vhost_host() {
        for bad in [
            "169.254.169.254?",
            "user@169.254.169.254#",
            "bad:80",
            "a..b",
            ".leading",
            "trailing.",
            "under_score",
        ] {
            let cfg = S3ClientConfig {
                bucket: bad.to_string(),
                ..sample_config("https://oss-cn-hangzhou.aliyuncs.com", false)
            };
            assert!(
                matches!(cfg.normalized(), Err(S3Error::Config(_))),
                "expected virtual-hosted bucket rejection for {bad}"
            );
        }

        for bad in ["169.254.169.254?", "user@host", "bad:80", "a..b", ".lead"] {
            let cfg = S3ClientConfig {
                bucket: bad.to_string(),
                ..sample_config("http://127.0.0.1:9000", true)
            };
            assert!(
                matches!(cfg.normalized(), Err(S3Error::Config(_))),
                "expected path-style bucket rejection for {bad}"
            );
        }

        // Uppercase bucket in virtual-hosted mode must sign lowercase Host matching URL.
        let vhost = S3Client::new(S3ClientConfig {
            bucket: "MyBucket".to_string(),
            ..sample_config("https://oss-cn-hangzhou.aliyuncs.com", false)
        })
        .unwrap();
        let (url, host, uri) = vhost.build_object_url("cam/1.png").unwrap();
        assert_eq!(host, "mybucket.oss-cn-hangzhou.aliyuncs.com");
        assert_eq!(
            url,
            "https://mybucket.oss-cn-hangzhou.aliyuncs.com/edge-01/cam/1.png"
        );
        assert_eq!(uri, "/edge-01/cam/1.png");
    }

    #[tokio::test]
    async fn delete_local_mode_reuploads_and_removes_rewritten_same_key() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let put_hits = Arc::new(AtomicU64::new(0));
        let put_hits_srv = Arc::clone(&put_hits);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let put_hits = Arc::clone(&put_hits_srv);
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 2048];
                    let header_end;
                    loop {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let content_len: usize = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let mut body = raw[header_end..].to_vec();
                    while body.len() < content_len {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        body.extend_from_slice(&buf[..n]);
                    }
                    put_hits.fetch_add(1, Ordering::Relaxed);
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });

        let root = std::env::temp_dir().join(format!("nm-s3-reupload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file_path = root.join("chat-samehash.png");

        let client =
            Arc::new(S3Client::new(sample_config(&format!("http://{addr}"), true)).unwrap());
        let policy = S3OffloadPolicy {
            delete_local_after_upload: true,
            local_grace_secs: 0,
        };
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let stats = Arc::new(S3OffloadStats::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let notify_stop = Arc::new(tokio::sync::Notify::new());

        let worker = tokio::spawn(run_offload_worker(
            client,
            root.clone(),
            policy,
            rx,
            Arc::clone(&stats),
            Arc::clone(&cancel),
            Arc::clone(&notify_stop),
        ));

        for expected in 1u64..=2 {
            std::fs::write(&file_path, b"same-content").unwrap();
            tx.send(OffloadItem {
                rel_key: "chat-samehash.png".to_string(),
                full_path: file_path.clone(),
                content_type: "image/png".to_string(),
                from_sweep: false,
            })
            .await
            .unwrap();

            tokio::time::timeout(Duration::from_secs(5), async {
                while file_path.exists() || stats.uploaded_count.load(Ordering::Relaxed) < expected
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("rewritten same-key file must be re-uploaded and deleted");
        }

        assert_eq!(put_hits.load(Ordering::Relaxed), 2);
        cancel.store(true, Ordering::Release);
        notify_stop.notify_waiters();
        let _ = worker.await;
        let _ = std::fs::remove_dir_all(&root);
        srv.abort();
    }
}
