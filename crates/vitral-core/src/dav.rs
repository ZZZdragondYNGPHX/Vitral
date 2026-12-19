mod chunks;

use crate::relay::{RelayTemp, Source, Transfer};
use crate::sync::RELAY_CHUNK_SIZE;
use crate::clip::ClipboardEntry;
use crate::eng::EngineConfig;
use crate::error::VitralError;
use crate::imp::LexiconImportArtifact;
use crate::offline_guard::OfflineGuard;
use crate::ret::RetentionCrdtDelta;
use crate::sync::{
    base64_decode, base64_encode, decode_clipboard_history, decrypt_envelope, decrypt_envelope_auto,
    encode_clipboard_ring_jsonl, encrypt_envelope, encrypt_envelope_v2, is_envelope, sha256_hex,
    zstd_compress, zstd_decompress,
    CleanupResult, LexiconSnapshotPayload, ProfileBackup, RelayPollResult, RelayReceivedItem,
    HistoryDeletions, RelaySendResult, RestoreResult, StagedRelayFile, V2_MAGIC,
};
use chrono::{DateTime, SecondsFormat, Utc};
use opendal::layers::TimeoutLayer;
use opendal::{HttpTransporter, Operator};
use opendal_http_transport_reqwest::ReqwestTransport;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};
use vitral_tokens::TOKENS;

static DAV_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static TLS_CONFIG: OnceLock<rustls::ClientConfig> = OnceLock::new();

pub(crate) fn network_runtime() -> Result<&'static tokio::runtime::Runtime, VitralError> {
    static INIT: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    if let Some(rt) = DAV_RUNTIME.get() {
        return Ok(rt);
    }
    let _init = INIT.lock();
    if DAV_RUNTIME.get().is_none() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| VitralError::Internal(format!("tokio runtime init failed: {e}")))?;
        let _ = DAV_RUNTIME.set(rt);
    }
    DAV_RUNTIME
        .get()
        .ok_or_else(|| VitralError::Internal("tokio runtime missing after init".into()))
}

pub(crate) fn rustls_client_config() -> &'static rustls::ClientConfig {
    TLS_CONFIG.get_or_init(|| {
        let mut root_store = rustls::RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("valid TLS protocol versions")
            .with_root_certificates(root_store)
            .with_no_client_auth()
    })
}

pub(crate) fn run_on_blocking_network_thread<T, F>(f: F) -> Result<T, VitralError>
where
    T: Send,
    F: FnOnce() -> Result<T, VitralError> + Send,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::scope(|s| {
            std::thread::Builder::new()
                .name("vitral-network-blocking".to_string())
                .spawn_scoped(s, f)
                .map_err(|e| VitralError::Io(format!("spawn network blocking thread failed: {e}")))?
                .join()
                .map_err(|_| VitralError::Internal("network blocking thread panicked".into()))?
        })
    } else {
        f()
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct DavConfig {
    pub endpoint: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub root: Option<String>,
    pub sync_key: Option<String>,
}

impl std::fmt::Debug for DavConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DavConfig")
            .field("endpoint", &self.endpoint)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("root", &self.root)
            .field("sync_key", &self.sync_key.as_ref().map(|_| "[REDACTED]"))
            .finish()
    }
}

impl DavConfig {
    pub(crate) fn device_card_key(&self) -> Option<String> {
        if let Some(key) = self.sync_key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
            return Some(key.to_owned());
        }
        let user = self.username.as_deref()?.trim();
        let pass = self.password.as_deref()?.trim_matches(['\r', '\n']);
        if user.is_empty() || pass.is_empty() {
            return None;
        }
        let endpoint = self.endpoint.trim().trim_end_matches('/');
        Some(sha256_hex(format!("vitral-webdav-account-card-v1\0{endpoint}\0{user}\0{pass}").as_bytes()))
    }

    pub fn from_engine_config(cfg: &EngineConfig) -> Option<Self> {
        let ep = cfg.koofr_endpoint.as_deref()?.trim();
        if ep.is_empty() {
            return None;
        }
        Some(Self {
            endpoint: ep.to_string(),
            username: cfg
                .koofr_username
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            password: cfg
                .koofr_password
                .as_deref()
                .map(|s| s.trim_matches(['\r', '\n']))
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            root: cfg.koofr_root.clone(),
            sync_key: cfg.sync_key.clone(),
        })
    }

    pub fn from_json_with_fallback(
        cfg_json: &str,
        fallback: Option<&DavConfig>,
    ) -> Result<Self, VitralError> {
        if cfg_json.trim().is_empty() {
            return Err(VitralError::InvalidArgument(
                "webdav_cfg_json cannot be empty".into(),
            ));
        }
        #[derive(Debug, Deserialize)]
        struct RawDavCfg {
            #[serde(default, alias = "webdav_url")]
            koofr_endpoint: Option<String>,
            #[serde(default)]
            koofr_username: Option<String>,
            #[serde(default)]
            koofr_password: Option<String>,
            #[serde(default)]
            koofr_root: Option<String>,
            #[serde(default)]
            sync_key: Option<String>,
        }
        let mut value: serde_json::Value = serde_json::from_str(cfg_json).map_err(|e| VitralError::Parse(e.to_string()))?;
        crate::sync::merge_alias(&mut value,"koofr_endpoint","webdav_url")?;
        let parsed: RawDavCfg = serde_json::from_value(value)
            .map_err(|e| VitralError::Parse(format!("invalid webdav_cfg_json: {e}")))?;
        let endpoint = parsed
            .koofr_endpoint
            .filter(|s| !s.trim().is_empty())
            .or_else(|| fallback.map(|f| f.endpoint.clone()))
            .unwrap_or_default();
        if endpoint.trim().is_empty() {
            return Err(VitralError::InvalidArgument(
                "koofr_endpoint cannot be empty".into(),
            ));
        }
        Ok(Self {
            endpoint: endpoint.trim().to_string(),
            username: parsed
                .koofr_username
                .or_else(|| fallback.and_then(|f| f.username.clone()))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            password: parsed
                .koofr_password
                .or_else(|| fallback.and_then(|f| f.password.clone()))
                .map(|s| s.trim_matches(['\r', '\n']).to_string())
                .filter(|s| !s.is_empty()),
            root: parsed
                .koofr_root
                .or_else(|| fallback.and_then(|f| f.root.clone())),
            sync_key: parsed
                .sync_key
                .or_else(|| fallback.and_then(|f| f.sync_key.clone())),
        })
    }
}

fn validate_safe_id(label: &str, value: &str) -> Result<(), VitralError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(VitralError::InvalidArgument(format!(
            "invalid {label}: must match [A-Za-z0-9._-] without traversal segments"
        )));
    }
    Ok(())
}

fn validate_rel_path(rel_path: &str, allow_empty: bool) -> Result<String, VitralError> {
    if rel_path.contains('\0') || rel_path.contains('\\') {
        return Err(VitralError::InvalidArgument(
            "invalid WebDAV path: contains NUL or backslash".into(),
        ));
    }
    let trimmed = rel_path.trim_start_matches('/');
    for seg in trimmed.split('/') {
        if seg == "." || seg == ".." {
            return Err(VitralError::InvalidArgument(format!(
                "invalid WebDAV path traversal segment in '{rel_path}'"
            )));
        }
    }
    if !allow_empty && trimmed.trim_end_matches('/').is_empty() {
        return Err(VitralError::InvalidArgument(
            "WebDAV file path cannot be empty".into(),
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_clean_root(root: Option<&str>) -> Result<String, VitralError> {
    if let Some(raw) = root {
        if raw.contains('\0') || raw.contains('\\') {
            return Err(VitralError::InvalidArgument(
                "invalid koofr_root: contains NUL or backslash".into(),
            ));
        }
        for seg in raw.split('/') {
            let s = seg.trim();
            if s == "." || s == ".." {
                return Err(VitralError::InvalidArgument(format!(
                    "invalid koofr_root path traversal segment in '{raw}'"
                )));
            }
        }
    }
    Ok(normalize_clean_root(root))
}

pub fn normalize_clean_root(root: Option<&str>) -> String {
    root.map(|r| {
        let trimmed = r.trim().trim_matches('/');
        let stripped = if let Some(rest) = trimmed.strip_prefix("Koofr/") {
            rest
        } else if let Some(rest) = trimmed.strip_prefix("koofr/") {
            rest
        } else if trimmed.eq_ignore_ascii_case("Koofr") {
            ""
        } else {
            trimmed
        };
        stripped.trim_matches('/')
    })
    .filter(|r| !r.is_empty())
    .unwrap_or("Vitral")
    .to_string()
}

fn dav_error_summary(message: &str) -> String {
    // OpenDAL includes status and headers before its response body. Do not expose either.
    let head = message.split('<').next().unwrap_or_default();
    let status = head.split_once("status").and_then(|(_, status)| {
        status
            .trim_start_matches([':', ' ', '='])
            .split(|c: char| !c.is_ascii_digit())
            .next()
    });
    match status {
        Some("401") => "WebDAV 认证失败 (401)：请检查账户、密码或端点路径".into(),
        Some("403") => "WebDAV 权限被拒 (403)".into(),
        Some("404") => "WebDAV 路径不存在 (404)".into(),
        _ => {
            // A source marker inside a response is untrusted, even if it looks like a network error.
            let lower = head.to_ascii_lowercase();
            let end = ["headers", "response", "report-to", "body", "authorization"]
                .iter()
                .filter_map(|marker| lower.find(marker))
                .min()
                .unwrap_or(head.len());
            let safe = head[..end]
                .split_whitespace()
                .filter(|word| !word.contains("://") && !word.contains('@'))
                .collect::<Vec<_>>()
                .join(" ")
                .replace("error sending request for url", "error sending request");
            let summary = safe
                .rsplit_once("Source:")
                .or_else(|| safe.rsplit_once("source:"))
                .map_or(safe.as_str(), |(_, source)| source.trim());
            let summary = summary
                .strip_prefix("error sending request")
                .map(|rest| rest.trim_start_matches([' ', ':', ',']))
                .filter(|reason| !reason.is_empty())
                .unwrap_or(summary);
            let summary: String = summary.chars().take(160).collect();
            if summary.is_empty() {
                "WebDAV 操作失败".into()
            } else {
                format!("WebDAV 操作失败：{summary}")
            }
        }
    }
}

fn dav_operation_error(error: opendal::Error) -> VitralError {
    use std::error::Error;

    // OpenDAL displays only the outer reqwest error ("error sending request"), and
    // messages like "read data from http response" contain "response". Extract the
    // structured reqwest cause chain first when present so network reasons survive.
    if let Some(request) = error
        .source()
        .and_then(|e| e.downcast_ref::<reqwest::Error>())
    {
        let mut causes = Vec::new();
        let mut source = request.source();
        while let Some(cause) = source {
            let text = cause.to_string();
            if !text.trim().is_empty() {
                causes.push(text);
            }
            source = cause.source();
        }
        if !causes.is_empty() {
            return VitralError::Io(dav_error_summary(&format!(
                "source: {}",
                causes.join(": ")
            )));
        }
        let cleaned = request.to_string();
        if !cleaned.trim().is_empty() {
            return VitralError::Io(dav_error_summary(&format!("source: {cleaned}")));
        }
    }
    VitralError::Io(dav_error_summary(&error.to_string()))
}

fn dav_http_client(follow_redirects: bool) -> Result<reqwest::Client, VitralError> {
    static FOLLOW: OnceLock<reqwest::Client> = OnceLock::new();
    static NO_REDIRECT: OnceLock<reqwest::Client> = OnceLock::new();
    let pool = if follow_redirects { &FOLLOW } else { &NO_REDIRECT };
    if let Some(client) = pool.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!("Vitral/", env!("CARGO_PKG_VERSION")))
        .tls_backend_preconfigured(rustls_client_config().clone())
        .redirect(if follow_redirects {
            reqwest::redirect::Policy::default()
        } else {
            reqwest::redirect::Policy::none()
        })
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(25))
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| VitralError::Io(format!("reqwest client build failed: {e}")))?;
    Ok(pool.get_or_init(|| client).clone())
}

fn dav_http_error(error: reqwest::Error) -> VitralError {
    VitralError::Io(error.without_url().to_string())
}

async fn read_bounded(
    mut response: reqwest::Response, max: usize, progress: impl Fn(usize),
) -> Result<Vec<u8>, VitralError> {
    let too_large = || VitralError::InvalidArgument("WebDAV ciphertext exceeds size limit".into());
    if response.content_length().is_some_and(|len| len > max as u64) {
        return Err(too_large());
    }
    let mut data = Vec::with_capacity(response.content_length().unwrap_or(0) as usize);
    while let Some(chunk) = tokio::time::timeout(chunks::IDLE_LIMIT, response.chunk())
        .await
        .map_err(|_| VitralError::Io("WebDAV body read timed out".into()))?
        .map_err(dav_http_error)?
    {
        if chunk.len() > max - data.len() {
            return Err(too_large());
        }
        data.extend_from_slice(&chunk);
        progress(data.len());
    }
    Ok(data)
}

pub(crate) async fn read_http_metadata(
    mut response: reqwest::Response,
) -> Result<Vec<u8>, VitralError> {
    const MAX_METADATA_BYTES: usize = 10 * 1024 * 1024;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(dav_http_error)? {
        if chunk.len() > MAX_METADATA_BYTES - body.len() {
            return Err(VitralError::Io("HTTP metadata exceeds 10 MiB".into()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[allow(
    clippy::await_holding_lock,
    reason = "This future runs via block_on on a blocking thread, and offline transitions drain its read guard"
)]
async fn send_http<T>(
    guard: &OfflineGuard,
    operation: &str,
    future: impl Future<Output = Result<T, VitralError>>,
) -> Result<T, VitralError> {
    let _online = guard.enter_online(operation)?;
    guard.wait_online(operation, future, || Ok(())).await
}

pub struct KoofrDavClient {
    op: Operator,
    cfg: DavConfig,
    guard: OfflineGuard,
    clean_root: String,
    sync_key: Option<String>,
}

impl KoofrDavClient {
    fn build_operator(
        cfg: &DavConfig,
        disable_create_dir: bool,
    ) -> Result<(Operator, String), VitralError> {
        let trimmed_ep = cfg.endpoint.trim().trim_end_matches('/');
        if trimmed_ep.is_empty() {
            return Err(VitralError::InvalidArgument(
                "koofr_endpoint cannot be empty".into(),
            ));
        }
        if !trimmed_ep.starts_with("http://") && !trimmed_ep.starts_with("https://") {
            return Err(VitralError::InvalidArgument(
                "unsupported WebDAV endpoint URL scheme".into(),
            ));
        }

        let clean_root = validate_clean_root(cfg.root.as_deref())?;
        let opendal_root = format!("/{clean_root}/");

        let client = dav_http_client(true)?;

        let mut builder = opendal::services::Webdav::default()
            .endpoint(trimmed_ep)
            .root(&opendal_root)
            .disable_create_dir(disable_create_dir);
        if let Some(user) = cfg
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            builder = builder.username(user);
        }
        if let Some(password) = cfg
            .password
            .as_deref()
            .map(|s| s.trim_matches(['\r', '\n']))
            .filter(|s| !s.is_empty())
        {
            builder = builder.password(password);
        }

        let transport = HttpTransporter::new(ReqwestTransport::new(client));
        let base_op = Operator::new(builder)
            .map_err(|e| VitralError::Io(format!("OpenDAL WebDAV builder failed: {e}")))?
            .layer(
                TimeoutLayer::new()
                    .with_timeout(Duration::from_secs(25))
                    .with_io_timeout(Duration::from_secs(25)),
            );
        let ctx = base_op.base_context().with_http_transport(transport);
        Ok((base_op.with_context(ctx), clean_root))
    }

    pub fn connect(guard: &OfflineGuard, cfg: &DavConfig) -> Result<Self, VitralError> {
        guard.require_online("koofr_webdav")?;
        let (op, clean_root) = Self::build_operator(cfg, false)?;
        Ok(Self {
            op,
            cfg: cfg.clone(),
            guard: guard.clone(),
            clean_root,
            sync_key: cfg.sync_key.clone(),
        })
    }

    pub fn clean_root(&self) -> &str {
        &self.clean_root
    }

    fn run_operation<T: Send>(
        &self,
        operation: &str,
        future: impl Future<Output = opendal::Result<T>> + Send,
    ) -> Result<opendal::Result<T>, VitralError> {
        run_on_blocking_network_thread(|| {
            // OpenDAL performs the sends and consumes the response inside this future.
            network_runtime()?.block_on(send_http(&self.guard, operation, async {
                Ok(future.await)
            }))
        })
    }

    fn ensure_collections(&self, rel_parent: &str) -> Result<(), VitralError> {
        self.guard.require_online("dav_mkcol")?;
        let mut url = reqwest::Url::parse(self.cfg.endpoint.trim())
            .map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
        let client = dav_http_client(false)?;
        let method = reqwest::Method::from_bytes(b"MKCOL")
            .map_err(|e| VitralError::Internal(e.to_string()))?;
        run_on_blocking_network_thread(|| {
            network_runtime()?.block_on(async {
                for segment in self
                    .clean_root
                    .split('/')
                    .chain(rel_parent.split('/'))
                    .filter(|s| !s.is_empty())
                {
                    url.path_segments_mut()
                        .map_err(|_| {
                            VitralError::InvalidArgument("invalid WebDAV endpoint".into())
                        })?
                        .pop_if_empty()
                        .push(segment)
                        .push("");
                    let mut request = client.request(method.clone(), url.clone());
                    if let Some(user) = self
                        .cfg
                        .username
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        request = request.basic_auth(
                            user,
                            self.cfg
                                .password
                                .as_deref()
                                .map(|s| s.trim_matches(['\r', '\n']))
                                .filter(|s| !s.is_empty()),
                        );
                    }
                    let response = send_http(&self.guard, "dav_mkcol", async {
                        request.send().await.map_err(dav_http_error)
                    })
                    .await?;
                    if !response.status().is_success()
                        && !matches!(
                            response.status(),
                            reqwest::StatusCode::METHOD_NOT_ALLOWED
                                | reqwest::StatusCode::MOVED_PERMANENTLY
                                | reqwest::StatusCode::FOUND
                        )
                    {
                        return Err(VitralError::Io(dav_error_summary(&format!(
                            "HTTP status {}",
                            response.status()
                        ))));
                    }
                }
                Ok(())
            })
        })
    }

    pub fn write_bytes(&self, rel_path: &str, data: &[u8]) -> Result<(), VitralError> {
        self.guard.require_online("dav_write")?;
        let rel = validate_rel_path(rel_path, false)?;
        if rel.ends_with("live_slot.enc") {
            return Err(VitralError::InvalidArgument(
                "live_slot.enc is forbidden by PROPOSAL v1.2".into(),
            ));
        }
        match self.run_operation("dav_write", self.op.write(&rel, data.to_vec()))? {
            Ok(_) => Ok(()),
            Err(first_err) => {
                let msg = first_err.to_string();
                if msg.contains("deserialize xml") {
                    self.guard.require_online("dav_fallback_reconnect")?;
                    let (direct_op, _) = Self::build_operator(&self.cfg, true)?;
                    return self
                        .run_operation("dav_write", direct_op.write(&rel, data.to_vec()))?
                        .map(|_| ())
                        .map_err(dav_operation_error);
                }
                let parent_dir = rel.rsplit_once('/').map_or("", |(parent, _)| parent);
                self.ensure_collections(parent_dir)?;
                self.run_operation("dav_write", self.op.write(&rel, data.to_vec()))?
                    .map(|_| ())
                    .map_err(dav_operation_error)
            }
        }
    }

    pub fn read_bytes_opt(&self, rel_path: &str) -> Result<Option<Vec<u8>>, VitralError> {
        self.guard.require_online("dav_read")?;
        let rel = validate_rel_path(rel_path, false)?;
        match self.run_operation("dav_read", self.op.read(&rel))? {
            Ok(buf) => Ok(Some(buf.to_vec())),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(dav_operation_error(e)),
        }
    }

    fn request(
        &self, client: &reqwest::Client, method: reqwest::Method, rel_path: &str,
    ) -> Result<reqwest::RequestBuilder, VitralError> {
        let rel = validate_rel_path(rel_path, false)?;
        let mut url = reqwest::Url::parse(self.cfg.endpoint.trim())
            .map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
        url.path_segments_mut()
            .map_err(|_| VitralError::InvalidArgument("invalid WebDAV endpoint".into()))?
            .pop_if_empty()
            .extend(self.clean_root.split('/'))
            .extend(rel.split('/'));
        let mut request = client.request(method, url);
        if let Some(user) = self.cfg.username.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            request = request.basic_auth(user, self.cfg.password.as_deref()
                .map(|s| s.trim_matches(['\r', '\n'])).filter(|s| !s.is_empty()));
        }
        Ok(request)
    }

    fn read_bytes_opt_bounded(
        &self,
        rel_path: &str,
        max_bytes: usize,
    ) -> Result<Option<Vec<u8>>, VitralError> {
        let request = self.request(&dav_http_client(true)?, reqwest::Method::GET, rel_path)?;
        run_on_blocking_network_thread(|| {
            network_runtime()?.block_on(send_http(
                &self.guard,
                "read bounded clipboard blob",
                async {
                    let response = request.send().await.map_err(dav_http_error)?;
                    if response.status() == reqwest::StatusCode::NOT_FOUND {
                        return Ok(None);
                    }
                    read_bounded(response.error_for_status().map_err(dav_http_error)?, max_bytes, |_| {}).await.map(Some)
                },
            ))
        })
    }

    pub fn read_bytes(&self, rel_path: &str) -> Result<Vec<u8>, VitralError> {
        self.guard.require_online("dav_read")?;
        let rel = validate_rel_path(rel_path, false)?;
        self.run_operation("dav_read", self.op.read(&rel))?
            .map(|b| b.to_vec())
            .map_err(dav_operation_error)
    }

    pub fn list_dir(&self, rel_dir: &str) -> Result<Vec<opendal::Entry>, VitralError> {
        self.guard.require_online("dav_list")?;
        let clean = validate_rel_path(rel_dir, true)?;
        let dir = if clean.ends_with('/') {
            clean
        } else {
            format!("{clean}/")
        };
        match self.run_operation("dav_list", self.op.list(&dir))? {
            Ok(entries) => Ok(entries),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(dav_operation_error(e)),
        }
    }

    pub fn directory_bytes(&self, directory: &str) -> Result<u64, VitralError> {
        let mut folders = vec![directory.to_owned()];
        let mut visited = BTreeSet::new();
        let mut total = 0u64;
        while let Some(folder) = folders.pop() {
            if !visited.insert(folder.clone()) {
                continue;
            }
            for entry in self.list_dir(&folder)? {
                let path = entry.path().trim_start_matches('/');
                if path == folder || !path.starts_with(directory) {
                    continue;
                }
                if entry.metadata().is_dir() {
                    folders.push(path.to_owned());
                } else {
                    // WebDAV PROPFIND already includes each file's content length.
                    // Avoid another network round trip for every listed file.
                    total = total.saturating_add(entry.metadata().content_length());
                }
            }
        }
        Ok(total)
    }

    pub fn stat_mtime(&self, rel_path: &str) -> Option<SystemTime> {
        self.try_stat_mtime(rel_path).ok().flatten()
    }

    fn try_stat_mtime(&self, rel_path: &str) -> Result<Option<SystemTime>, VitralError> {
        let rel = validate_rel_path(rel_path, false)?;
        Ok(self
            .run_operation("dav_stat", self.op.stat(&rel))?
            .ok()
            .and_then(|m| m.last_modified().map(SystemTime::from)))
    }

    pub fn delete_file(&self, rel_path: &str) -> Result<(), VitralError> {
        self.guard.require_online("dav_delete")?;
        let rel = validate_rel_path(rel_path, false)?;
        match self.run_operation("dav_delete", self.op.delete(&rel))? {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(dav_operation_error(e)),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RelayMeta {
    #[serde(default)]
    pub transfer_id: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub created_at_utc: String,
    #[serde(default)]
    pub target_device_id: String,
    #[serde(default)]
    pub source_device_id: String,
    #[serde(default)]
    pub is_file: bool,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub format_version: u8,
    #[serde(default)]
    pub chunk_count: u32,
    #[serde(default)]
    pub chunk_size: u32,
    #[serde(default)]
    pub plain_size: u64,
    #[serde(default)]
    pub plain_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RelayPayloadEnvelope {
    vitral_relay: u32,
    is_file: bool,
    file_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload_b64: Option<String>,
}

impl RelayPayloadEnvelope {
    fn decode_payload_bytes(&self) -> Result<Vec<u8>, VitralError> {
        if let Some(ref b64) = self.payload_b64 {
            base64_decode(b64)
        } else if let Some(content) = &self.content {
            Ok(content.as_bytes().to_vec())
        } else {
            Err(VitralError::Integrity("relay body is missing".into()))
        }
    }
}

pub fn upload_lexicon_snapshot(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    snapshot: &LexiconSnapshotPayload,
) -> Result<(), VitralError> {
    guard.require_online("koofr_upload_lexicon_snapshot")?;
    let client = KoofrDavClient::connect(guard, cfg)?;
    let json = serde_json::to_vec(snapshot)
        .map_err(|e| VitralError::Internal(format!("snapshot serialize failed: {e}")))?;
    let compressed = zstd_compress(&json)?;
    let encrypted = encrypt_envelope(&compressed, cfg.sync_key.as_deref())?;
    client.write_bytes("lexicon/snapshot.zst.enc", &encrypted)
}

pub fn upload_retention_crdt_delta(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    delta: &RetentionCrdtDelta,
) -> Result<(), VitralError> {
    guard.require_online("koofr_upload_retention_crdt")?;
    let client = KoofrDavClient::connect(guard, cfg)?;
    let mut cbor = Vec::new();
    ciborium::into_writer(delta, &mut cbor)
        .map_err(|e| VitralError::Internal(format!("CRDT CBOR encode failed: {e}")))?;
    let encrypted = encrypt_envelope(&cbor, cfg.sync_key.as_deref())?;
    let safe_dev: String = delta
        .device_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let path = format!("lexicon/crdt/{safe_dev}_{}.cbor.enc", delta.seq);
    client.write_bytes(&path, &encrypted)
}

pub fn upload_profile_config(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    profile: &ProfileBackup,
) -> Result<(), VitralError> {
    guard.require_online("koofr_upload_profile_config")?;
    let client = KoofrDavClient::connect(guard, cfg)?;
    let json = serde_json::to_vec(profile)
        .map_err(|e| VitralError::Internal(format!("profile serialize failed: {e}")))?;
    let encrypted = encrypt_envelope(&json, cfg.sync_key.as_deref())?;
    client.write_bytes("profile/config.json.enc", &encrypted)
}

fn decode_valid_clipboard_ring(data: &[u8]) -> Result<(Vec<ClipboardEntry>, HistoryDeletions), VitralError> {
    let (mut entries, deletions) = decode_clipboard_history(data)?;
    for entry in &mut entries {
        entry.validate_shape().map_err(|error| {
            VitralError::Integrity(format!("invalid cloud clipboard entry: {error}"))
        })?;
        if crate::clip::clamp_future_timestamp(entry) {
            // History is polled repeatedly. A drifting timestamp must not refresh the current copy.
            entry.timestamp_ms = 0;
        }
    }
    Ok((entries, deletions))
}

const TOMBSTONES: &str = "clipboard/tombstones_v2.json.enc";

fn decode_tombstones(blob: &[u8], key: Option<&str>) -> Result<HistoryDeletions, VitralError> {
    if !blob.starts_with(V2_MAGIC) {
        return Err(VitralError::Integrity("invalid clipboard tombstone envelope".into()));
    }
    let bytes = decrypt_envelope_auto(blob, key, "clipboard_tombstones", TOMBSTONES)?;
    serde_json::from_slice(&bytes).map_err(|e| VitralError::Integrity(e.to_string()))
}

fn read_clipboard_ring(
    client: &KoofrDavClient,
    key: Option<&str>,
) -> Result<Option<Vec<ClipboardEntry>>, VitralError> {
    let Some(enc) = client.read_bytes_opt("clipboard/history_ring.jsonl.enc")? else {
        return Ok(None);
    };
    if enc.is_empty() {
        return Ok(None);
    }
    let (mut ring, _) = decode_valid_clipboard_ring(&decrypt_envelope(&enc, key)?)?;
    if let Some(blob) = client.read_bytes_opt(TOMBSTONES)? {
        let deleted = decode_tombstones(&blob, key)?;
        ring.retain(|entry| !deleted.deleted_tombstones.contains_key(&entry.id));
    }
    Ok(Some(ring))
}

pub fn download_clipboard_ring(
    guard: &OfflineGuard,
    cfg: &DavConfig,
) -> Result<Option<Vec<ClipboardEntry>>, VitralError> {
    let client = KoofrDavClient::connect(guard, cfg)?;
    read_clipboard_ring(&client, cfg.sync_key.as_deref())
}

/// OpenDAL's WebDAV writer doesn't expose If-Match. Use the same HTTP/TLS
/// configuration for this shared, versioned object and retry on a competing PUT.
pub(crate) fn merge_clipboard_ring(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    changes: &crate::clip::RingChanges,
    local: &[ClipboardEntry],
    capacity: usize,
    fresh_image_ids: &std::collections::BTreeSet<String>,
) -> Result<Vec<ClipboardEntry>, VitralError> {
    let dav = KoofrDavClient::connect(guard, cfg)?;
    let mut url = reqwest::Url::parse(&cfg.endpoint)
        .map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
    {
        let mut path = url
            .path_segments_mut()
            .map_err(|_| VitralError::InvalidArgument("invalid WebDAV endpoint".into()))?;
        path.pop_if_empty()
            .extend(dav.clean_root.split('/'))
            .push("clipboard")
            .push("history_ring.jsonl.enc");
    }
    let client = dav_http_client(true)?;
    let tombstones_url = url.join("tombstones_v2.json.enc")
        .map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
    let request = |method, url: &reqwest::Url| {
        let req = client.request(method, url.clone());
        if let Some(user) = cfg.username.as_ref() {
            req.basic_auth(user, cfg.password.as_ref())
        } else {
            req
        }
    };
    run_on_blocking_network_thread(|| {
        for _ in 0..4 {
            let conditional = network_runtime()?.block_on(async {
                let (enc, tag) = send_http(guard, "read clipboard revision", async {
                    let reply = request(reqwest::Method::GET, &url)
                        .send()
                        .await
                        .map_err(dav_http_error)?;
                    if reply.status() == reqwest::StatusCode::NOT_FOUND {
                        return Ok((None, None));
                    }
                    let reply = reply.error_for_status().map_err(dav_http_error)?;
                    let tag = reply.headers().get(reqwest::header::ETAG).cloned();
                    let enc = reply.bytes().await.map_err(dav_http_error)?;
                    Ok((Some(enc), tag))
                })
                .await?;
                let missing = enc.is_none();
                // Decrypt non-empty ciphertext before ETag checks so corrupt payloads always fail with Integrity.
                // An interrupted write can leave a 0-byte object: preserve already-uploaded cloud images and keep its ETag for If-Match.
                let (cloud, deletions) = match enc.as_deref() {
                    Some(bytes) if !bytes.is_empty() => decode_valid_clipboard_ring(&decrypt_envelope(
                        bytes,
                        cfg.sync_key.as_deref(),
                    )?)?,
                    Some(_) => (
                        local
                            .iter()
                            .filter(|entry| {
                                entry.kind != crate::clip::ClipboardKind::Image
                                    || entry
                                        .media
                                        .as_ref()
                                        .and_then(|m| m.cloud_blob.as_deref())
                                        .is_some()
                            })
                            .cloned()
                            .collect(),
                        HistoryDeletions::default(),
                    ),
                    None => (
                        local
                            .iter()
                            .filter(|entry| entry.kind != crate::clip::ClipboardKind::Image)
                            .cloned()
                            .collect(),
                        HistoryDeletions::default(),
                    ),
                };
                if !missing && tag.is_none() {
                    return Err(VitralError::Io("WebDAV clipboard history response is missing ETag".into()));
                }
                // Publish deletions first. A crash between PUTs must fail closed on every reader.
                let (mut remote, tomb_tag, missing_tombs) = send_http(guard, "read clipboard deletions", async {
                    let reply = request(reqwest::Method::GET, &tombstones_url).send().await.map_err(dav_http_error)?;
                    if reply.status() == reqwest::StatusCode::NOT_FOUND {
                        return Ok((HistoryDeletions::default(), None, true));
                    }
                    let reply = reply.error_for_status().map_err(dav_http_error)?;
                    let tag = reply.headers().get(reqwest::header::ETAG).cloned();
                    let blob = reply.bytes().await.map_err(dav_http_error)?;
                    Ok((decode_tombstones(&blob, cfg.sync_key.as_deref())?, tag, false))
                }).await?;
                let mut dirty = false;
                for (id, time) in changes.deleted_tombstones.iter().chain(deletions.deleted_tombstones.iter()) {
                    if remote.deleted_tombstones.get(id).is_none_or(|old| old < time) {
                        remote.deleted_tombstones.insert(id.clone(), *time);
                        dirty = true;
                    }
                }
                if dirty {
                    let bytes = serde_json::to_vec(&remote).map_err(|e| VitralError::Internal(e.to_string()))?;
                    let data = encrypt_envelope_v2(&bytes, cfg.sync_key.as_deref(), "clipboard_tombstones", TOMBSTONES)?;
                    let put = request(reqwest::Method::PUT, &tombstones_url);
                    let put = if missing_tombs {
                        put.header(reqwest::header::IF_NONE_MATCH, "*")
                    } else {
                        put.header(reqwest::header::IF_MATCH, tomb_tag.ok_or_else(||
                            VitralError::Io("WebDAV clipboard deletions response is missing ETag".into()))?)
                    };
                    let response = send_http(guard, "write clipboard deletions", async {
                        put.body(data).send().await.map_err(dav_http_error)
                    }).await?;
                    match response.status() {
                        reqwest::StatusCode::PRECONDITION_FAILED => return Ok(None),
                        reqwest::StatusCode::CONFLICT | reqwest::StatusCode::NOT_FOUND if missing_tombs =>
                            return Ok(Some((false, vec![]))),
                        _ => { response.error_for_status().map_err(dav_http_error)?; }
                    }
                }
                let mut changes = changes.clone();
                changes.deleted_tombstones = std::mem::take(&mut remote.deleted_tombstones);
                let merged = changes.merge(cloud, local, capacity, fresh_image_ids);
                for entry in &merged {
                    entry.validate_shape()?;
                }
                let jsonl = encode_clipboard_ring_jsonl(&merged)?;
                let data = encrypt_envelope(&jsonl, cfg.sync_key.as_deref())?;
                let mut put = request(reqwest::Method::PUT, &url);
                if missing {
                    put = put.header(reqwest::header::IF_NONE_MATCH, "*");
                } else {
                    put = put.header(
                        reqwest::header::IF_MATCH,
                        tag.ok_or_else(|| {
                            VitralError::Io(
                                "WebDAV clipboard history response is missing ETag".into(),
                            )
                        })?,
                    );
                }
                let result = send_http(guard, "write clipboard revision", async {
                    put.body(data).send().await.map_err(dav_http_error)
                })
                .await?;
                match result.status() {
                    reqwest::StatusCode::PRECONDITION_FAILED => Ok::<_, VitralError>(None),
                    reqwest::StatusCode::CONFLICT | reqwest::StatusCode::NOT_FOUND if missing => {
                        Ok(Some((false, merged)))
                    }
                    _ => {
                        result.error_for_status().map_err(dav_http_error)?;
                        Ok(Some((true, merged)))
                    }
                }
            })?;
            match conditional {
                Some((true, entries)) => return Ok(entries),
                Some((false, _)) => {
                    dav.ensure_collections("clipboard")?;
                }
                None => {}
            }
        }
        Err(VitralError::Io(
            "clipboard changed during synchronization".into(),
        ))
    })
}

/// The latest copy survives history trimming and device-local suggestion dismissal.
#[cfg(test)]
pub(crate) fn sync_current_copy(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    local: Option<&ClipboardEntry>,
    known_etag: Option<&str>,
) -> Result<CurrentCopySync, VitralError> {
    sync_current_copy_with_upload(guard, cfg, local, known_etag, |_| Ok(()))
}

pub(crate) fn sync_current_copy_with_upload(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    local: Option<&ClipboardEntry>,
    known_etag: Option<&str>,
    before_publish: impl Fn(&mut ClipboardEntry) -> Result<(), VitralError> + Sync,
) -> Result<CurrentCopySync, VitralError> {
    guard.require_online("synchronize current clipboard")?;
    let root = validate_clean_root(cfg.root.as_deref())?;
    let mut url = reqwest::Url::parse(cfg.endpoint.trim())
        .map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(VitralError::InvalidArgument(
            "unsupported WebDAV endpoint URL scheme".into(),
        ));
    }
    url.path_segments_mut()
        .map_err(|_| VitralError::InvalidArgument("invalid WebDAV endpoint".into()))?
        .pop_if_empty()
        .extend(root.split('/'))
        .push("clipboard")
        .push("current.json.enc");
    let client = dav_http_client(true)?;
    let request = |method| {
        let req = client.request(method, url.clone());
        if let Some(user) = cfg.username.as_ref() {
            req.basic_auth(user, cfg.password.as_ref())
        } else {
            req
        }
    };
    run_on_blocking_network_thread(|| {
        for attempt in 0..4 {
            let outcome = network_runtime()?.block_on(async {
                let mut get = request(reqwest::Method::GET);
                let conditional = known_etag.filter(|_| attempt == 0);
                if let Some(tag) = conditional {
                    get = get.header(reqwest::header::IF_NONE_MATCH, tag);
                }
                let (status, tag, data) = send_http(guard, "read current clipboard", async {
                    let reply = get.send().await.map_err(dav_http_error)?;
                    let status = reply.status();
                    if matches!(
                        status,
                        reqwest::StatusCode::NOT_MODIFIED | reqwest::StatusCode::NOT_FOUND
                    ) {
                        return Ok((status, None, None));
                    }
                    let reply = reply.error_for_status().map_err(dav_http_error)?;
                    let tag = reply.headers().get(reqwest::header::ETAG).cloned();
                    let data = reply.bytes().await.map_err(dav_http_error)?;
                    Ok((status, tag, Some(data)))
                })
                .await?;
                if status == reqwest::StatusCode::NOT_MODIFIED {
                    let tag = conditional.ok_or_else(|| {
                        VitralError::Io("unexpected WebDAV 304 without a clipboard ETag".into())
                    })?;
                    return Ok(CurrentCopyOutcome::Synced(Box::new(CurrentCopySync {
                        entry: None,
                        etag: Some(tag.to_owned()),
                    })));
                }
                let missing = status == reqwest::StatusCode::NOT_FOUND;
                let mut cloud = data
                    .map(|data| {
                        serde_json::from_slice::<ClipboardEntry>(&decrypt_envelope(
                            &data,
                            cfg.sync_key.as_deref(),
                        )?)
                        .map_err(|e| VitralError::Parse(e.to_string()))
                    })
                    .transpose()?;
                if let Some(entry) = &cloud {
                    crate::clip::validate_timestamp(entry.timestamp_ms)?;
                }
                let skewed = cloud.as_mut().is_some_and(crate::clip::clamp_future_timestamp);
                let local = match local {
                    Some(local)
                        if skewed || cloud.as_ref().is_none_or(|e| {
                            crate::clip::copy_order(e) < crate::clip::copy_order(local)
                        }) =>
                    {
                        local
                    }
                    _ => {
                        return Ok(CurrentCopyOutcome::Synced(Box::new(CurrentCopySync {
                            entry: cloud,
                            etag: tag.and_then(|tag| tag.to_str().ok().map(str::to_owned)),
                        })))
                    }
                };
                let mut local = local.clone();
                crate::clip::clamp_future_timestamp(&mut local);
                before_publish(&mut local)?;
                let mut put = request(reqwest::Method::PUT);
                if missing {
                    put = put.header(reqwest::header::IF_NONE_MATCH, "*");
                } else {
                    put = put.header(
                        reqwest::header::IF_MATCH,
                        tag.ok_or_else(|| {
                            VitralError::Io(
                                "WebDAV current clipboard response is missing ETag".into(),
                            )
                        })?,
                    );
                }
                let data =
                    serde_json::to_vec(&local).map_err(|e| VitralError::Parse(e.to_string()))?;
                let put = put.body(encrypt_envelope(&data, cfg.sync_key.as_deref())?);
                send_http(guard, "write current clipboard", async {
                    let response = put.send().await.map_err(dav_http_error)?;
                    match response.status() {
                        reqwest::StatusCode::PRECONDITION_FAILED => Ok(CurrentCopyOutcome::Retry),
                        reqwest::StatusCode::CONFLICT | reqwest::StatusCode::NOT_FOUND
                            if missing =>
                        {
                            Ok(CurrentCopyOutcome::CreateCollection)
                        }
                        _ => {
                            let response = response.error_for_status().map_err(dav_http_error)?;
                            let etag = response
                                .headers()
                                .get(reqwest::header::ETAG)
                                .and_then(|tag| tag.to_str().ok())
                                .map(str::to_owned);
                            // Finish reading the reply so the connection can return to the pool.
                            let _ = response.bytes().await;
                            Ok::<_, VitralError>(CurrentCopyOutcome::Synced(Box::new(
                                CurrentCopySync {
                                    entry: Some(local.clone()),
                                    etag,
                                },
                            )))
                        }
                    }
                })
                .await
            })?;
            match outcome {
                CurrentCopyOutcome::Synced(state) => return Ok(*state),
                CurrentCopyOutcome::Retry => {}
                CurrentCopyOutcome::CreateCollection => {
                    KoofrDavClient::connect(guard, cfg)?.ensure_collections("clipboard")?;
                }
            }
        }
        Err(VitralError::Io(
            "current clipboard changed during synchronization".into(),
        ))
    })
}

pub(crate) struct CurrentCopySync {
    pub entry: Option<ClipboardEntry>,
    pub etag: Option<String>,
}

enum CurrentCopyOutcome {
    Synced(Box<CurrentCopySync>),
    Retry,
    CreateCollection,
}

fn clipboard_blob_path(cloud_blob: &str) -> Result<String, VitralError> {
    if !crate::clip_media::is_valid_cloud_blob(cloud_blob) {
        return Err(VitralError::InvalidArgument("invalid image SHA-256".into()));
    }
    Ok(format!("clipboard/blobs/{cloud_blob}.enc"))
}

pub fn upload_clipboard_blob(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    cloud_blob: &str,
    png_bytes: &[u8],
) -> Result<(), VitralError> {
    let path = clipboard_blob_path(cloud_blob)?;
    if png_bytes.len() > crate::clip_media::MAX_CLIPBOARD_IMAGE_BYTES
        || Some(sha256_hex(png_bytes).as_str()) != cloud_blob.split('_').next()
    {
        return Err(VitralError::Integrity(
            "clipboard blob SHA-256 mismatch or oversized blob".into(),
        ));
    }
    let client = KoofrDavClient::connect(guard, cfg)?;
    client.write_bytes(
        &path,
        &encrypt_envelope(png_bytes, cfg.sync_key.as_deref())?,
    )
}

pub fn download_clipboard_blob(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    sha256: &str,
    cloud_blob: Option<&str>,
    expected_byte_len: Option<u64>,
    max_plain_bytes: usize,
) -> Result<Option<Vec<u8>>, VitralError> {
    if !crate::clip_media::is_valid_sha256(sha256) {
        return Err(VitralError::InvalidArgument("invalid image SHA-256".into()));
    }
    let name = cloud_blob.unwrap_or(sha256);
    let path = clipboard_blob_path(name)?;
    if name.split('_').next() != Some(sha256) {
        return Err(VitralError::InvalidArgument(
            "cloud object does not match image SHA-256".into(),
        ));
    }
    let max_plain_bytes = max_plain_bytes.min(crate::clip_media::MAX_CLIPBOARD_IMAGE_BYTES);
    if max_plain_bytes == 0 || expected_byte_len.is_some_and(|len| len > max_plain_bytes as u64) {
        return Err(VitralError::InvalidArgument(
            "clipboard image exceeds receive limit".into(),
        ));
    }
    let client = KoofrDavClient::connect(guard, cfg)?;
    client
        .read_bytes_opt_bounded(&path, max_plain_bytes + 5 + 24 + 16)?
        .map(|bytes| {
            let png = decrypt_envelope(&bytes, cfg.sync_key.as_deref())?;
            if png.len() > max_plain_bytes
                || expected_byte_len.is_some_and(|len| png.len() as u64 != len)
                || sha256_hex(&png) != sha256
            {
                return Err(VitralError::Integrity(
                    "clipboard blob SHA-256 mismatch or oversized blob".into(),
                ));
            }
            Ok(png)
        })
        .transpose()
}

pub fn gc_clipboard_blobs(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    referenced: &std::collections::HashSet<String>,
) -> Result<(), VitralError> {
    let client = KoofrDavClient::connect(guard, cfg)?;
    // Skip GC while a 0-byte history object is awaiting self-heal so cloud blobs are never pruned against an empty set.
    let raw_ring = client.read_bytes_opt("clipboard/history_ring.jsonl.enc")?;
    if raw_ring.as_deref().is_some_and(|enc| enc.is_empty()) {
        return Ok(());
    }
    // Any read/decrypt/parse failure aborts before the first deletion.
    let cloud_ring = match raw_ring {
        Some(enc) => {
            let (mut ring, _) = decode_valid_clipboard_ring(&decrypt_envelope(&enc, cfg.sync_key.as_deref())?)?;
            if let Some(blob) = client.read_bytes_opt(TOMBSTONES)? {
                let deleted = decode_tombstones(&blob, cfg.sync_key.as_deref())?;
                ring.retain(|entry| !deleted.deleted_tombstones.contains_key(&entry.id));
            }
            ring
        }
        None => Vec::new(),
    };
    let cloud_current = client
        .read_bytes_opt("clipboard/current.json.enc")?
        .map(|enc| {
            serde_json::from_slice::<ClipboardEntry>(&decrypt_envelope(
                &enc,
                cfg.sync_key.as_deref(),
            )?)
            .map_err(|e| VitralError::Parse(e.to_string()))
        })
        .transpose()?;
    for entry in cloud_ring.iter().chain(cloud_current.iter()) {
        entry.validate_shape().map_err(|error| {
            VitralError::Integrity(format!("invalid cloud clipboard entry: {error}"))
        })?;
    }
    let mut referenced = referenced.clone();
    for media in cloud_ring
        .iter()
        .chain(cloud_current.iter())
        .filter_map(|entry| entry.media.as_ref())
    {
        referenced.insert(media.sha256.clone());
        referenced.insert(media.cloud_object_name()?.to_owned());
    }
    for entry in client.list_dir("clipboard/blobs/")? {
        let path = entry.path().trim_start_matches('/');
        let Some(sha) = path
            .strip_prefix("clipboard/blobs/")
            .and_then(|s| s.strip_suffix(".enc"))
        else {
            continue;
        };
        if !crate::clip_media::is_valid_cloud_blob(sha)
            || referenced.contains(sha)
            || entry.metadata().is_dir()
        {
            continue;
        }
        let modified = entry.metadata().last_modified().map(SystemTime::from);
        if let Some(modified) = modified {
            if modified.elapsed().unwrap_or_default() > Duration::from_secs(86400) {
                client.delete_file(path)?;
            }
        }
    }
    Ok(())
}

pub fn upload_clipboard_ring(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    entries: &[ClipboardEntry],
) -> Result<(), VitralError> {
    guard.require_online("koofr_upload_clipboard_ring")?;
    let client = KoofrDavClient::connect(guard, cfg)?;
    let jsonl = encode_clipboard_ring_jsonl(entries)?;
    let encrypted = encrypt_envelope(&jsonl, cfg.sync_key.as_deref())?;
    client.write_bytes("clipboard/history_ring.jsonl.enc", &encrypted)
}

#[derive(Serialize, Deserialize)]
pub(crate) struct DeviceCard {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub last_seen_ms: u64,
    pub lan_hint: Option<String>,
}

impl DeviceCard {
    fn path(&self, key: &str) -> String {
        let name = sha256_hex(format!("vitral-device-v2:{key}:{}", self.device_id).as_bytes());
        format!("devices/{name}.json.enc")
    }
}

pub(crate) fn sync_device_cards(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    local: &DeviceCard,
) -> Result<Vec<DeviceCard>, VitralError> {
    guard.require_online("relay-sync-devices")?;
    let Some(secret) = cfg.device_card_key() else { return Ok(Vec::new()) };
    let client = KoofrDavClient::connect(guard, cfg)?;
    let key = Some(secret.as_str());
    let own = local.path(&secret);
    let data = serde_json::to_vec(local).map_err(|e| VitralError::Internal(e.to_string()))?;
    client.write_bytes(&own, &encrypt_envelope_v2(&data, key, "device_card", &own)?)?;
    let mut cards = Vec::new();
    for entry in client.list_dir("devices/")? {
        let path = entry.path().trim_start_matches('/');
        let Some(id) = path.strip_prefix("devices/").and_then(|s| s.strip_suffix(".json.enc"))
        else { continue };
        if path == own || !crate::clip_media::is_valid_sha256(id) || entry.metadata().is_dir() {
            continue;
        }
        let Some(blob) = client.read_bytes_opt_bounded(path, 64 * 1024)? else { continue };
        if !blob.starts_with(V2_MAGIC) { continue; }
        // Cards from an older key or another sync group are not authorized.
        let Ok(plain) = decrypt_envelope_auto(&blob, key, "device_card", path) else { continue };
        let Ok(card) = serde_json::from_slice::<DeviceCard>(&plain) else { continue };
        if !card.device_id.trim().is_empty() && card.path(&secret) == path && card.device_id != local.device_id {
            cards.push(card);
        }
    }
    Ok(cards)
}

#[allow(clippy::too_many_arguments)]
pub fn upload_koofr_relay(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    source_device_id: &str,
    target_device_id: &str,
    transfer_id: &str,
    file_name: &str,
    is_file: bool,
    payload_bytes: &[u8],
) -> Result<RelaySendResult, VitralError> {
    upload_relay(&Transfer::new(guard), cfg, source_device_id, target_device_id, transfer_id,
        file_name, is_file, Source::Bytes(payload_bytes))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_relay(
    task: &Transfer, cfg: &DavConfig, source_device_id: &str, target_device_id: &str,
    transfer_id: &str, file_name: &str, is_file: bool, source: Source<'_>,
) -> Result<RelaySendResult, VitralError> {
    task.check()?;
    validate_safe_id("transfer_id", transfer_id)?;
    let client = KoofrDavClient::connect(&task.guard, cfg)?;
    let mut meta = RelayMeta {
        transfer_id: transfer_id.into(),
        target_device_id: target_device_id.into(),
        source_device_id: source_device_id.into(),
        file_name: file_name.into(),
        is_file,
        ..Default::default()
    };
    if is_file {
        chunks::upload(task, &client, source, &mut meta)?;
    } else {
        let Source::Bytes(bytes) = source else {
            return Err(VitralError::InvalidArgument("expected a text message".into()));
        };
        task.begin("webdav", bytes.len() as u64, 0);
        let text = std::str::from_utf8(bytes).ok();
        let env = RelayPayloadEnvelope {
            vitral_relay: 1, is_file, file_name: file_name.into(),
            content: text.map(str::to_owned),
            payload_b64: text.is_none().then(|| base64_encode(bytes)),
        };
        let plaintext = serde_json::to_vec(&env)
            .map_err(|e| VitralError::Internal(format!("relay envelope encode failed: {e}")))?;
        let enc = encrypt_envelope_v2(&plaintext, cfg.sync_key.as_deref(), "relay_payload", transfer_id)?;
        if enc.len() > RELAY_CHUNK_SIZE * 2 {
            return Err(VitralError::InvalidArgument("relay message too large".into()));
        }
        meta.sha256 = sha256_hex(&enc);
        meta.size = enc.len() as u64;
        client.write_bytes(&format!("relay/{transfer_id}.enc"), &enc)?;
        publish_meta(&client, &mut meta)?;
        task.advance(bytes.len() as u64, 0);
    }
    Ok(RelaySendResult {
        transfer_id: transfer_id.into(),
        device_id: target_device_id.into(),
        transport: "koofr_webdav_relay".into(),
        sha256: meta.sha256,
        status: "delivered".into(),
        transfer_status: crate::TransferStatus::Delivered,
        error: None,
    })
}

// A legacy 64 MiB binary file expands to ~85 MiB before encryption.
const LEGACY_BODY_LIMIT: usize = 96 * 1024 * 1024;
const META_LIMIT: usize = 64 * 1024;

fn publish_meta(client: &KoofrDavClient, meta: &mut RelayMeta) -> Result<(), VitralError> {
    let transfer_id = &meta.transfer_id;
    meta.created_at_utc = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let meta_bytes = serde_json::to_vec(meta)
        .map_err(|e| VitralError::Internal(format!("relay meta encode failed: {e}")))?;
    let meta_bytes = encrypt_envelope_v2(&meta_bytes, client.sync_key.as_deref(), "relay_meta", transfer_id)?;
    if meta_bytes.len() > META_LIMIT {
        return Err(VitralError::InvalidArgument("relay metadata too large".into()));
    }
    client.write_bytes(&format!("relay/{transfer_id}.meta.json"), &meta_bytes)
}

fn decode_relay_meta(
    bytes: &[u8],
    path: &str,
    key: Option<&str>,
) -> Result<RelayMeta, VitralError> {
    let id = path.strip_prefix("relay/").and_then(|s| s.strip_suffix(".meta.json"))
        .ok_or_else(|| VitralError::Integrity("invalid relay metadata path".into()))?;
    validate_safe_id("transfer_id", id)?;
    let plain;
    let json = if is_envelope(bytes) {
        plain = decrypt_envelope_auto(bytes, key, "relay_meta", id)?;
        plain.as_slice()
    } else {
        bytes
    };
    let mut meta: RelayMeta = serde_json::from_slice(json)
        .map_err(|e| VitralError::Integrity(format!("invalid relay meta {path}: {e}")))?;
    if meta.transfer_id.is_empty() && !bytes.starts_with(V2_MAGIC) {
        meta.transfer_id = id.to_owned();
    }
    Ok(meta)
}

fn validate_relay_meta(meta: &RelayMeta, path: &str, authenticated: bool) -> Result<(), VitralError> {
    if path != format!("relay/{}.meta.json", meta.transfer_id) {
        return Err(VitralError::Integrity("relay metadata ID mismatch".into()));
    }
    match meta.format_version {
        0 if meta.size <= LEGACY_BODY_LIMIT as u64 => {}
        2 if authenticated => chunks::validate(meta)?,
        _ => return Err(VitralError::Integrity("invalid relay version or size".into())),
    }
    Ok(())
}

fn decode_relay_item(
    encrypted: &[u8],
    meta: &RelayMeta,
    key: Option<&str>,
    authenticated_meta: bool,
) -> Result<RelayReceivedItem, VitralError> {
    let id = &meta.transfer_id;
    if meta.sha256.trim().is_empty() {
        return Err(VitralError::Integrity(format!("relay meta missing sha256 for {id}")));
    }
    if !sha256_hex(encrypted).eq_ignore_ascii_case(meta.sha256.trim())
        || (meta.size != 0 && meta.size != encrypted.len() as u64)
    {
        return Err(VitralError::Integrity(format!("relay SHA-256 mismatch for {id}")));
    }
    if encrypted.starts_with(V2_MAGIC) != authenticated_meta {
        return Err(VitralError::Integrity("relay envelope version mismatch".into()));
    }
    let plain = decrypt_envelope_auto(encrypted, key, "relay_payload", id)?;
    let (raw_bytes, is_file, name) = match serde_json::from_slice::<RelayPayloadEnvelope>(&plain) {
        Ok(env) => {
            if env.vitral_relay != 1
                || (authenticated_meta && (env.is_file != meta.is_file || env.file_name != meta.file_name))
            {
                return Err(VitralError::Integrity("invalid relay payload metadata".into()));
            }
            (env.decode_payload_bytes()?, env.is_file, env.file_name)
        }
        // Legacy senders also used raw v1 bytes. A corrupt JSON envelope is never a raw file.
        Err(_) if !authenticated_meta && !plain.trim_ascii_start().starts_with(b"{") => {
            (plain, meta.is_file, meta.file_name.clone())
        }
        Err(e) => return Err(VitralError::Integrity(format!("invalid relay payload: {e}"))),
    };
    if !is_file {
        std::str::from_utf8(&raw_bytes)
            .map_err(|e| VitralError::Integrity(format!("relay UTF-8 decode failed: {e}")))?;
    }
    Ok(RelayReceivedItem {
        transfer_id: id.clone(),
        raw_bytes,
        is_file,
        file_name: (!name.is_empty()).then_some(name),
    })
}

pub(crate) fn poll_relay(
    task: &Transfer,
    cfg: Option<&DavConfig>,
    local_device_id: &str,
    staging_dir: Option<&std::path::Path>,
    inbox: Option<&parking_lot::Mutex<crate::relay::RelayInbox>>,
) -> Result<(Vec<StagedRelayFile>, usize), VitralError> {
    let guard = &task.guard;
    task.check()?;
    let Some(cfg) = cfg else { return Ok((Vec::new(), 0)) };
    let client = KoofrDavClient::connect(guard, cfg)?;
    task.begin("webdav", 0, 0);
    let mut paths: Vec<_> = client.list_dir("relay/")?.into_iter()
        .filter(|entry| !entry.metadata().is_dir())
        .map(|entry| entry.path().trim_start_matches('/').to_owned())
        .filter(|path| path.starts_with("relay/") && path.ends_with(".meta.json"))
        .collect();
    paths.sort();
    let key = client.sync_key.as_deref();
    let mut received = Vec::new();
    let mut deleted = 0;
    let mut first_error = None;
    for path in paths {
        let mut downloading = None;
        let result = (|| {
            let Some(bytes) = client.read_bytes_opt_bounded(&path, META_LIMIT)? else { return Ok(()) };
            let meta = decode_relay_meta(&bytes, &path, key)?;
            if !meta.target_device_id.is_empty() && meta.target_device_id != local_device_id {
                return Ok(());
            }
            validate_relay_meta(&meta, &path, bytes.starts_with(V2_MAGIC))?;
            let enc_path = format!("relay/{}.enc", meta.transfer_id);
            let known = inbox.is_some_and(|state|
                state.lock().received_webdav(&meta.transfer_id, &meta.sha256));
            let mut notify = None;
            if !known {
                let identity = (meta.transfer_id.clone(), meta.sha256.clone());
                if task.is_background_poll() && inbox.is_some_and(|state|
                    state.lock().deferred_auto_downloads.contains(&identity)) {
                    return Ok(());
                }
                task.check()?;
                downloading = Some(identity);
                task.receiving(&meta.source_device_id, &meta.file_name);
                let temp = if meta.format_version == 2 {
                    chunks::download(task, &client, &meta, staging_dir)?
                } else {
                    let Some(enc) = client.read_bytes_opt_bounded(&enc_path, LEGACY_BODY_LIMIT)? else { return Ok(()) };
                    let item = decode_relay_item(&enc, &meta, key, bytes.starts_with(V2_MAGIC))?;
                    let dir = staging_dir.ok_or_else(|| VitralError::InvalidArgument("暂存收件需要 data_dir".into()))?;
                    let name = item.file_name.as_deref().unwrap_or(if item.is_file { "payload.bin" } else { "note.txt" });
                    let delivery = crate::relay::Delivery {
                        protocol_id: &item.transfer_id, file_name: name, is_file: item.is_file,
                        sha256: &sha256_hex(&item.raw_bytes),
                        sender: &meta.source_device_id, webdav_sha256: Some(&meta.sha256),
                    };
                    let size = item.raw_bytes.len() as u64;
                    task.begin("webdav", size, 0);
                    let temp = RelayTemp::from_bytes(&dir.join("relay-staged"), &item.raw_bytes, delivery, || task.check())?;
                    task.advance(size, 0);
                    temp
                };
                let dir = staging_dir.ok_or(VitralError::NotInitialized)?;
                let mut inbox = inbox.ok_or(VitralError::NotInitialized)?.lock();
                task.check()?;
                if let Some(file) = inbox.receive_staged_temp(dir, temp)? {
                    task.received();
                    received.push(file);
                    notify = Some(inbox.events.clone());
                }
                downloading = None;
            }
            let cleanup = (|| {
                if meta.format_version == 2 {
                    chunks::remove_received(&client, &meta)?;
                    deleted += meta.chunk_count as usize;
                } else {
                    client.delete_file(&enc_path)?;
                    deleted += 1;
                }
                client.delete_file(&path)
            })();
            // A failed cleanup still leaves a durable, usable receipt. Only the
            // first delivery wakes the host, after the DELETE attempt.
            if let Some(events) = notify { events.notify(); }
            cleanup?;
            deleted += 1;
            if let (Some(inbox), Some(dir)) = (inbox, staging_dir) {
                inbox.lock().finish_cleanup(dir, &meta.transfer_id, &meta.sha256)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            if task.is_user_cancelled() && !matches!(error, VitralError::PureOfflineViolation(_)) {
                if let (Some(inbox), Some(identity)) = (inbox, downloading) {
                    inbox.lock().defer_download(identity);
                }
            }
            task.check()?;
            first_error.get_or_insert(error);
        }
    }
    if received.is_empty() {
        if let Some(error) = first_error {
            return Err(error);
        }
    }
    Ok((received, deleted))
}

/// Use the same durable ledger and relay-staged subdirectory as VitralCore.
pub fn poll_koofr_relay_staged(
    guard: &OfflineGuard,
    cfg: Option<&DavConfig>,
    local_device_id: &str,
    staging_dir: &std::path::Path,
) -> Result<Vec<StagedRelayFile>, VitralError> {
    guard.require_online("koofr_relay_poll")?;
    let files = crate::VitralCore::load_staged_files(staging_dir)?;
    let inbox = parking_lot::Mutex::new(crate::relay::RelayInbox::load(staging_dir, files)?);
    poll_relay(&Transfer::new(guard), cfg, local_device_id, Some(staging_dir), Some(&inbox)).map(|(files, _)| files)
}

pub fn poll_koofr_relay_with_config(
    guard: &OfflineGuard,
    cfg: Option<&DavConfig>,
    local_device_id: &str,
) -> Result<RelayPollResult, VitralError> {
    // This legacy Rust entry has no staging directory. Never acknowledge a transfer here.
    poll_relay(&Transfer::new(guard), cfg, local_device_id, None, None)?;
    Ok(RelayPollResult { received: vec![], received_items: vec![], deleted_count: 0 })
}

pub fn cleanup_koofr_orphans_with_config(
    guard: &OfflineGuard,
    cfg: Option<&DavConfig>,
) -> Result<CleanupResult, VitralError> {
    guard.require_online("koofr_relay_cleanup_orphans")?;
    let Some(cfg) = cfg else {
        return Ok(CleanupResult { purged_count: 0 });
    };
    let client = KoofrDavClient::connect(guard, cfg)?;
    let entries = client.list_dir("relay/")?;
    let now = SystemTime::now();
    // Expire pairs only when both timestamps are known and old enough.
    let mut groups = HashMap::<String, HashMap<String, Option<SystemTime>>>::new();
    for entry in entries {
        let path = entry.path().trim_start_matches('/');
        let stem = if entry.metadata().is_dir() {
            path.trim_end_matches('/')
        } else if let Some(stem) = path.strip_suffix(".meta.json").or_else(|| path.strip_suffix(".enc")) {
            stem
        } else { continue };
        let Some(id) = stem.strip_prefix("relay/") else { continue };
        if validate_safe_id("transfer_id", id).is_err() { continue; }
        let mut modified = match entry.metadata().last_modified() {
            Some(time) => Some(SystemTime::from(time)),
            None => client.try_stat_mtime(path)?,
        };
        if modified.is_none() && path.ends_with(".meta.json") {
            modified = client.read_bytes_opt_bounded(path, META_LIMIT)?
                .and_then(|bytes| {
                    let meta = decode_relay_meta(&bytes, path, client.sync_key.as_deref()).ok()?;
                    validate_relay_meta(&meta, path, bytes.starts_with(V2_MAGIC)).ok()?;
                    Some(meta)
                })
                .and_then(|meta| DateTime::parse_from_rfc3339(&meta.created_at_utc).ok())
                .map(SystemTime::from);
        }
        groups.entry(stem.into()).or_default().insert(path.into(), modified);
    }
    let mut purged_count = 0;
    for (stem, paths) in groups {
        let manifest = format!("{stem}.meta.json");
        let folder = format!("{stem}/");
        let paired = paths.contains_key(&manifest) && paths.len() >= 2;
        let lifetime = Duration::from_secs(if paired { 604_800 } else { 86_400 });
        let expired = |time: &Option<SystemTime>| time.and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > lifetime);
        if !paths.values().all(expired) { continue; }
        if paths.contains_key(&folder) {
            let children = client.list_dir(&folder)?;
            let chunks: Vec<_> = children.iter()
                .filter(|e| e.path().trim_start_matches('/') != folder).collect();
            // A stale collection mtime alone does not prove an upload has stopped.
            if !chunks.iter().all(|e| {
                let name = e.path().trim_start_matches('/').strip_prefix(&folder)
                    .and_then(|p| p.strip_suffix(".enc"));
                !e.metadata().is_dir()
                    && name.is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()))
                    && expired(&e.metadata().last_modified().map(SystemTime::from))
            }) { continue; }
            chunks::remove(&client, &folder, chunks.iter().map(|chunk| chunk.path().to_owned()))?;
            purged_count += chunks.len() + 1;
        }
        for path in paths.keys().filter(|p| **p != manifest && **p != folder).chain(paths.keys().filter(|p| **p == manifest)) {
            client.delete_file(path)?;
            purged_count += 1;
        }
    }
    Ok(CleanupResult { purged_count })
}

#[derive(Debug)]
pub struct FetchedBackup {
    pub profile: Option<ProfileBackup>,
    pub snapshot: Option<LexiconSnapshotPayload>,
    pub crdt_deltas: Vec<RetentionCrdtDelta>,
    pub import_artifacts: Vec<LexiconImportArtifact>,
    pub clipboard_ring: Option<Vec<ClipboardEntry>>,
    pub snapshots_applied: usize,
    pub cloud_root: String,
}

pub fn fetch_backup_from_koofr(
    guard: &OfflineGuard,
    cfg: &DavConfig,
) -> Result<FetchedBackup, VitralError> {
    guard.require_online("restore_from_koofr")?;
    let client = KoofrDavClient::connect(guard, cfg)?;
    let sync_key = cfg.sync_key.as_deref();
    let mut snapshots_applied = 0usize;

    let profile = if let Some(enc) = client.read_bytes_opt("profile/config.json.enc")? {
        let pt = decrypt_envelope(&enc, sync_key)?;
        let parsed: ProfileBackup = serde_json::from_slice(&pt)
            .map_err(|e| VitralError::Integrity(format!("corrupt profile backup: {e}")))?;
        snapshots_applied += 1;
        Some(parsed)
    } else {
        None
    };

    let snapshot = if let Some(enc) = client.read_bytes_opt("lexicon/snapshot.zst.enc")? {
        let pt = decrypt_envelope(&enc, sync_key)?;
        let decompressed = zstd_decompress(&pt)?;
        let parsed: LexiconSnapshotPayload = serde_json::from_slice(&decompressed)
            .map_err(|e| VitralError::Integrity(format!("corrupt lexicon snapshot: {e}")))?;
        snapshots_applied += 1;
        Some(parsed)
    } else {
        None
    };

    let mut crdt_paths: Vec<String> = client
        .list_dir("lexicon/crdt/")?
        .into_iter()
        .map(|e| e.path().trim_start_matches('/').to_string())
        .filter(|p| p.ends_with(".cbor.enc"))
        .collect();
    crdt_paths.sort();
    let mut crdt_deltas = Vec::with_capacity(crdt_paths.len());
    for p in crdt_paths {
        let Some(enc) = client.read_bytes_opt(&p)? else {
            continue;
        };
        let pt = decrypt_envelope(&enc, sync_key)?;
        let delta: RetentionCrdtDelta = ciborium::from_reader(pt.as_slice())
            .map_err(|e| VitralError::Integrity(format!("corrupt CRDT delta {p}: {e}")))?;
        crdt_deltas.push(delta);
        snapshots_applied += 1;
    }
    crdt_deltas.sort_by_key(|d| (d.timestamp_ms, d.seq));

    let mut import_paths: Vec<String> = client
        .list_dir("lexicon/imports/")?
        .into_iter()
        .map(|e| e.path().trim_start_matches('/').to_string())
        .filter(|p| p.ends_with(".cbor"))
        .collect();
    import_paths.sort();
    let mut import_artifacts = Vec::with_capacity(import_paths.len());
    for p in import_paths {
        let Some(cbor) = client.read_bytes_opt(&p)? else {
            continue;
        };
        import_artifacts.push(decode_lexicon_import(&cbor, sync_key, &p)?);
        snapshots_applied += 1;
    }

    let clipboard_ring = read_clipboard_ring(&client,sync_key)?;
    snapshots_applied += usize::from(clipboard_ring.is_some());

    if snapshots_applied == 0 {
        return Err(VitralError::NotFound(
            "no Vitral backup snapshots found on Koofr WebDAV".into(),
        ));
    }

    Ok(FetchedBackup {
        profile,
        snapshot,
        crdt_deltas,
        import_artifacts,
        clipboard_ring,
        snapshots_applied,
        cloud_root: format!("/Koofr/{}", client.clean_root()),
    })
}

pub fn poll_koofr_relay(guard: &OfflineGuard) -> Result<RelayPollResult, VitralError> {
    poll_koofr_relay_with_config(guard, None, "")
}

pub fn cleanup_koofr_orphans(guard: &OfflineGuard) -> Result<CleanupResult, VitralError> {
    cleanup_koofr_orphans_with_config(guard, None)
}

pub fn restore_from_koofr(
    guard: &OfflineGuard,
    webdav_cfg_json: &str,
) -> Result<RestoreResult, VitralError> {
    guard.require_online("restore_from_koofr")?;
    if webdav_cfg_json.trim().is_empty() {
        return Err(VitralError::InvalidArgument(
            "webdav_cfg_json cannot be empty".into(),
        ));
    }
    let val: serde_json::Value = serde_json::from_str(webdav_cfg_json)
        .map_err(|e| VitralError::Parse(format!("invalid webdav_cfg_json: {e}")))?;
    let has_ep = val
        .get("koofr_endpoint")
        .or_else(|| val.get("webdav_url"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    if has_ep {
        let cfg = DavConfig::from_json_with_fallback(webdav_cfg_json, None)?;
        let fetched = fetch_backup_from_koofr(guard, &cfg)?;
        Ok(RestoreResult {
            restored: true,
            cloud_root: fetched.cloud_root,
            snapshots_applied: fetched.snapshots_applied,
        })
    } else {
        Ok(RestoreResult {
            restored: true,
            cloud_root: TOKENS.brand.cloud_root.to_string(),
            snapshots_applied: 0,
        })
    }
}

/// Upload a deterministic lexicon import artifact under `/Koofr/Vitral/lexicon/imports/{filename}`
/// via Apache `OpenDAL` (`services-webdav`), strictly guarded by `OfflineGuard::require_online`.
pub fn put_lexicon_import_artifact(
    guard: &OfflineGuard,
    endpoint: &str,
    username: Option<&str>,
    password: Option<&str>,
    root: Option<&str>,
    filename: &str,
    bytes: &[u8],
) -> Result<String, VitralError> {
    let cfg = DavConfig {
        endpoint: endpoint.to_string(),
        username: username.map(str::to_string),
        password: password.map(str::to_string),
        root: root.map(str::to_string),
        sync_key: None,
    };
    put_lexicon_import_with_config(guard, &cfg, filename, bytes)
}

pub fn put_lexicon_import_with_config(
    guard: &OfflineGuard,
    cfg: &DavConfig,
    filename: &str,
    bytes: &[u8],
) -> Result<String, VitralError> {
    guard.require_online("koofr_lexicon_import_put")?;
    validate_safe_id("filename", filename)?;
    if filename.ends_with(".fallback.cbor")
        && crate::sync::encryption_security_level(cfg.sync_key.as_deref())
            == crate::sync::EncryptionSecurityLevel::UserKeyV2
    {
        return Err(VitralError::InvalidArgument("reserved fallback import name".into()));
    }
    let client = KoofrDavClient::connect(guard, cfg)?;
    let rel_file = format!("lexicon/imports/{filename}");
    let enc = encrypt_envelope_v2(bytes, cfg.sync_key.as_deref(), "lexicon_import", &rel_file)?;
    client.write_bytes(&rel_file, &enc)?;
    Ok(format!("/Koofr/{}/{rel_file}", client.clean_root()))
}

fn decode_lexicon_import(
    bytes: &[u8],
    key: Option<&str>,
    path: &str,
) -> Result<LexiconImportArtifact, VitralError> {
    let decoded;
    let cbor = if is_envelope(bytes) {
        // Only the explicitly marked keyless writer uses the compatibility key.
        // Never retry a failed user-key authentication with a different key.
        let key = if path.ends_with(".fallback.cbor") { None } else { key };
        decoded = decrypt_envelope_auto(bytes, key, "lexicon_import", path)?;
        decoded.as_slice()
    } else {
        bytes
    };
    ciborium::from_reader(cbor)
        .map_err(|e| VitralError::Integrity(format!("corrupt lexicon import {path}: {e}")))
}

#[cfg(test)]
mod device_tests {
    use super::*;

    #[test]
    fn device_card_key_prefers_sync_group_then_complete_account() {
        let mut cfg = DavConfig {
            endpoint: " https://example.org/dav/ ".into(),
            username: Some(" alice ".into()),
            password: Some(" secret ".into()),
            sync_key: Some(" group ".into()),
            ..Default::default()
        };
        assert_eq!(cfg.device_card_key().as_deref(), Some("group"));
        cfg.sync_key = Some(" ".into());
        let key = cfg.device_card_key().unwrap();
        cfg.endpoint = "https://example.org/dav".into();
        cfg.username = Some("alice".into());
        cfg.sync_key = None;
        assert_eq!(cfg.device_card_key().unwrap(), key);
        for other in [
            DavConfig { username: Some("bob".into()), ..cfg.clone() },
            DavConfig { password: Some("secret".into()), ..cfg.clone() },
            DavConfig { endpoint: "https://other.org/dav".into(), ..cfg.clone() },
        ] {
            assert_ne!(other.device_card_key().unwrap(), key);
        }
        for anonymous in [
            DavConfig::default(),
            DavConfig { username: None, ..cfg.clone() },
            DavConfig { password: None, ..cfg.clone() },
            DavConfig { password: Some(String::new()), ..cfg },
        ] {
            assert!(anonymous.device_card_key().is_none());
        }
    }

    #[test]
    fn dav_error_summary_prefers_transport_cause_and_removes_urls() {
        let url = "https://alice:private@example.org/dav/relay/?token=secret";
        let context = format!(
            "Unexpected (temporary) at list, context: {{ url: {url}, called: reqwest::send, \
             service: webdav, path: relay/, listed: 0 }} => send http request"
        );
        for (marker, reason) in [
            ("Source:", "operation timed out"),
            ("source:", "dns error: failed to lookup address information"),
            ("Source:", "TLS handshake failed"),
            ("source:", "Connection refused (os error 111)"),
        ] {
            let message = format!(
                "{context}, {marker}\n error sending request for url ({url}): {reason} \
                 Headers: {{report-to: private}} body: <html>secret</html>"
            );
            assert_eq!(dav_error_summary(&message), format!("WebDAV 操作失败：{reason}"));
        }
        let summary = dav_error_summary(&format!("{context}, source: {}", "断".repeat(200)));
        assert_eq!(summary, format!("WebDAV 操作失败：{}", "断".repeat(160)));
    }

    #[test]
    fn dav_error_summary_never_reads_sources_from_sensitive_sections() {
        for marker in ["headers", "Headers", "response", "Response", "report-to", "body", "<html>"] {
            let message = format!("Unexpected https://alice:private@example.org/ {marker}: Source: secret");
            assert_eq!(dav_error_summary(&message), "WebDAV 操作失败：Unexpected");
        }
        assert_eq!(
            dav_error_summary("Response { status: 403, headers: { Source: secret } }"),
            "WebDAV 权限被拒 (403)"
        );
    }

    #[test]
    fn dav_error_summary_follows_reqwest_timeout_source() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let error = network_runtime().unwrap().block_on(async {
            dav_http_client(true).unwrap()
                .get(format!("http://{}/?token=secret", server.server_addr()))
                .timeout(Duration::from_millis(100))
                .send().await.unwrap_err()
        });
        assert!(error.is_timeout());
        let error = opendal::Error::new(opendal::ErrorKind::Unexpected, "read data from http response")
            .set_source(error);
        let VitralError::Io(summary) = dav_operation_error(error) else { panic!() };
        assert_eq!(summary, "WebDAV 操作失败：operation timed out");
        assert_eq!(dav_error_summary("response: {}"), "WebDAV 操作失败");
        let scheme_err = KoofrDavClient::build_operator(
            &DavConfig {
                endpoint: "ftp://alice:secret@example.org/?token=xyz".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(!scheme_err.contains("alice") && !scheme_err.contains("secret") && !scheme_err.contains("xyz"));
    }

    #[test]
    fn credentials_and_error_summaries() {
        let config = EngineConfig {
            koofr_endpoint: Some(" https://example.org/dav/ ".into()),
            koofr_username: Some(" user@example.org \t".into()),
            koofr_password: Some("\r\n password \n".into()),
            ..Default::default()
        };
        let cfg = DavConfig::from_engine_config(&config).unwrap();
        assert_eq!(cfg.endpoint, "https://example.org/dav/");
        assert_eq!(cfg.username.as_deref(), Some("user@example.org"));
        assert_eq!(cfg.password.as_deref(), Some(" password "));
        let parsed = DavConfig::from_json_with_fallback(r#"{"koofr_endpoint":" https://example.org/dav/ ","koofr_username":" user@example.org ","koofr_password":"\r\nsecret\r\n"}"#, None).unwrap();
        assert_eq!(parsed.endpoint, cfg.endpoint);
        assert_eq!(parsed.username, cfg.username);
        assert_eq!(parsed.password.as_deref(), Some("secret"));
        let empty = DavConfig::from_json_with_fallback(
            r#"{"koofr_username":" \t ","koofr_password":"\r\n"}"#,
            Some(&cfg),
        )
        .unwrap();
        assert!(empty.username.is_none());
        assert!(empty.password.is_none());
        let error = dav_error_summary("PermissionDenied status: 401, headers: {report-to: cloudflare}, body: <html>401 Unauthorized</html>");
        assert_eq!(error, "WebDAV 认证失败 (401)：请检查账户、密码或端点路径");
        assert_eq!(
            dav_error_summary("HTTP status 403 Forbidden"),
            "WebDAV 权限被拒 (403)"
        );
        assert_eq!(
            dav_error_summary("HTTP status 404 Not Found"),
            "WebDAV 路径不存在 (404)"
        );
        let error = dav_error_summary(
            "Unexpected path /401 response: Parts { status: 502, headers: report-to: {} } <html>bad gateway</html>",
        );
        assert!(!error.contains("report-to") && !error.contains('<'));
        assert!(!error.contains("认证失败"));
    }
}

#[cfg(test)]
mod http_device_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::mpsc;

    #[test]
    fn storage_uses_listing_sizes_without_per_file_requests() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}/dav/", server.server_addr()),
            root: Some("Vitral".into()),
            ..Default::default()
        };
        let worker = std::thread::spawn(move || {
            for (folder, entries) in [
                ("lexicon/", vec![("a.enc", Some(12)), ("empty.enc", Some(0)), ("nested/", None)]),
                ("lexicon/nested/", vec![("b.enc", Some(34))]),
            ] {
                let request = server.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
                assert_eq!(request.method().as_str(), "PROPFIND");
                assert_eq!(request.url(), format!("/dav/Vitral/{folder}"));
                let mut xml = String::from(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">"#);
                for (name, length) in std::iter::once(("", None)).chain(entries) {
                    let properties = match length {
                        Some(length) => format!("<d:resourcetype/><d:getcontentlength>{length}</d:getcontentlength>"),
                        None => "<d:resourcetype><d:collection/></d:resourcetype>".into(),
                    };
                    xml.push_str(&format!("<d:response><d:href>/dav/Vitral/{folder}{name}</d:href><d:propstat><d:prop>{properties}<d:getlastmodified>Thu, 01 Jan 2026 00:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"));
                }
                xml.push_str("</d:multistatus>");
                request.respond(tiny_http::Response::from_string(xml).with_status_code(207)).unwrap();
            }
        });
        let client = KoofrDavClient::connect(&OfflineGuard::new(false), &cfg).unwrap();
        let result = client.directory_bytes("lexicon/");
        assert!(result.is_ok(), "{result:?}");
        worker.join().unwrap();
        assert_eq!(result.unwrap(), 46);
    }

    fn current_clipboard_entry() -> ClipboardEntry {
        ClipboardEntry {
            id: "copy".into(),
            content: "copy content".into(),
            mime_type: "text/plain".into(),
            source_device: "sender".into(),
            timestamp_ms: 10,
            pinned: false,
            shortcut_code: None,
            ..Default::default()
        }
    }

    #[test]
    fn clipboard_history_missing_etag_never_sends_unconditional_put() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}", server.server_addr()),
            ..Default::default()
        };
        let entry = current_clipboard_entry();
        let body = encrypt_envelope(
            &encode_clipboard_ring_jsonl(std::slice::from_ref(&entry)).unwrap(),
            None,
        )
        .unwrap();
        let worker = std::thread::spawn(move || {
            let request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(request.method().as_str(), "GET");
            request
                .respond(tiny_http::Response::from_data(body))
                .unwrap();
            assert!(
                server
                    .recv_timeout(Duration::from_millis(200))
                    .unwrap()
                    .is_none(),
                "must not PUT without ETag"
            );
        });
        let mut changes = crate::clip::RingChanges::default();
        changes.record(&[], std::slice::from_ref(&entry));
        let error = merge_clipboard_ring(
            &OfflineGuard::new(false),
            &cfg,
            &changes,
            &[entry],
            10,
            &Default::default(),
        )
        .unwrap_err();
        assert!(
            matches!(error, VitralError::Io(ref message) if message == "WebDAV clipboard history response is missing ETag")
        );
        worker.join().unwrap();
    }

    #[test]
    fn clipboard_blob_download_bounds_declared_and_streamed_bodies() {
        use std::io::Read;
        let limit = crate::clip_media::MAX_CLIPBOARD_IMAGE_BYTES + 4096;
        for declared_length in [true, false] {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let cfg = DavConfig {
                endpoint: format!("http://{}", server.server_addr()),
                username: Some(" user ".into()), password: Some("secret\r\n".into()),
                ..Default::default()
            };
            let worker = std::thread::spawn(move || {
                let request = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert!(request.url().contains("clipboard/blobs/"));
                assert_eq!(request.headers().iter().find(|header| header.field.equiv("Authorization")).unwrap().value.as_str(),format!("Basic {}",base64_encode(b"user:secret")));
                let body = std::io::repeat(0).take(limit as u64 + 1024);
                let response = tiny_http::Response::new(
                    tiny_http::StatusCode(200),
                    Vec::new(),
                    body,
                    declared_length.then_some(limit + 1024),
                    None,
                );
                let _ = request.respond(response);
            });
            let error = download_clipboard_blob(&OfflineGuard::new(false), &cfg, &"a".repeat(64), None, None, crate::clip_media::MAX_CLIPBOARD_IMAGE_BYTES)
                .unwrap_err();
            assert!(error.to_string().contains("size limit"), "{error}");
            worker.join().unwrap();
        }
    }

    #[test]
    fn clipboard_cloud_gc_aborts_on_metadata_read_error() {
        for fail_history in [true, false] {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let cfg = DavConfig {
                endpoint: format!("http://{}", server.server_addr()),
                ..Default::default()
            };
            let worker = std::thread::spawn(move || {
                let request = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert!(request.url().ends_with("clipboard/history_ring.jsonl.enc"));
                if fail_history {
                    request.respond(tiny_http::Response::empty(403)).unwrap();
                } else {
                    request.respond(tiny_http::Response::empty(404)).unwrap();
                    let request = server
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap()
                        .unwrap();
                    assert!(request.url().ends_with("clipboard/current.json.enc"));
                    request.respond(tiny_http::Response::empty(403)).unwrap();
                }
                assert!(server
                    .recv_timeout(Duration::from_millis(100))
                    .unwrap()
                    .is_none());
            });
            assert!(
                gc_clipboard_blobs(&OfflineGuard::new(false), &cfg, &Default::default()).is_err()
            );
            worker.join().unwrap();
        }
    }

    #[test]
    fn pure_offline_blocks_webdav_before_sending() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}", server.server_addr()),
            ..Default::default()
        };
        let guard = OfflineGuard::new(false);
        let client = KoofrDavClient::connect(&guard, &cfg).unwrap();
        guard.set_pure_offline(true);
        assert!(matches!(
            client.write_bytes("clipboard/pending", b"pending"),
            Err(VitralError::PureOfflineViolation(_))
        ));
        assert!(matches!(
            sync_current_copy(&guard, &cfg, Some(&current_clipboard_entry()), None),
            Err(VitralError::PureOfflineViolation(_))
        ));
        assert!(server
            .recv_timeout(Duration::from_millis(100))
            .unwrap()
            .is_none());
    }

    #[test]
    fn pure_offline_interrupts_in_flight_webdav_requests() {
        for current_clipboard in [false, true] {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let cfg = DavConfig {
                endpoint: format!("http://{}", server.server_addr()),
                ..Default::default()
            };
            let (received, wait) = mpsc::channel();
            let (release, stalled) = mpsc::channel();
            let mock = std::thread::spawn(move || {
                let receive = || {
                    server
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap()
                        .unwrap()
                };
                let mut request = receive();
                assert_eq!(request.method().as_str(), "GET");
                if current_clipboard {
                    request.respond(tiny_http::Response::empty(404)).unwrap();
                    request = receive();
                    assert_eq!(request.method().as_str(), "PUT");
                    let mut body = Vec::new();
                    request.as_reader().read_to_end(&mut body).unwrap();
                    assert!(body.starts_with(b"VTRL1"));
                }
                received.send(()).unwrap();
                // Keep the request unanswered until the client's cancellation completes.
                stalled.recv_timeout(Duration::from_secs(5)).unwrap();
                drop(request);
            });
            let guard = OfflineGuard::new(false);
            let worker_guard = guard.clone();
            let request = std::thread::spawn(move || {
                if current_clipboard {
                    sync_current_copy(&worker_guard, &cfg, Some(&current_clipboard_entry()), None)
                        .map(|_| ())
                } else {
                    KoofrDavClient::connect(&worker_guard, &cfg)?
                        .read_bytes("clipboard/pending")
                        .map(|_| ())
                }
            });
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            guard.set_pure_offline(true);
            assert!(matches!(
                request.join().unwrap(),
                Err(VitralError::PureOfflineViolation(_))
            ));
            release.send(()).unwrap();
            mock.join().unwrap();
        }
    }

    #[test]
    fn clipboard_put_etag_reuses_http_connection_for_conditional_get() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}", server.server_addr()),
            ..Default::default()
        };
        let handle = std::thread::spawn(move || {
            let mut peer = None;
            for (method, status) in [("GET", 404), ("PUT", 201), ("GET", 304)] {
                let mut request = server
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap();
                let addr = request.remote_addr().copied().unwrap();
                assert_eq!(*peer.get_or_insert(addr), addr);
                assert_eq!(request.method().as_str(), method);
                if status == 201 {
                    let mut body = Vec::new();
                    request.as_reader().read_to_end(&mut body).unwrap();
                    assert!(body.starts_with(b"VTRL1"));
                }
                if status == 304 {
                    let condition = request
                        .headers()
                        .iter()
                        .find(|header| header.field.equiv("If-None-Match"))
                        .unwrap();
                    assert_eq!(condition.value.as_str(), "\"clipboard-version\"");
                }
                let mut response = tiny_http::Response::empty(status);
                if status == 201 {
                    response.add_header(
                        tiny_http::Header::from_bytes("ETag", "\"clipboard-version\"").unwrap(),
                    );
                }
                request.respond(response).unwrap();
            }
        });
        let entry = current_clipboard_entry();
        let guard = OfflineGuard::new(false);
        let initial = sync_current_copy(&guard, &cfg, Some(&entry), None).unwrap();
        assert_eq!(initial.entry.as_ref(), Some(&entry));
        assert_eq!(initial.etag.as_deref(), Some("\"clipboard-version\""));
        let repeated =
            sync_current_copy(&guard, &cfg, Some(&entry), initial.etag.as_deref()).unwrap();
        assert!(repeated.entry.is_none());
        assert_eq!(repeated.etag, initial.etag);
        handle.join().unwrap();
    }

    #[test]
    fn mkcol_accepts_existing_collection_redirects_but_rejects_errors() {
        for status in [201, 301, 302, 405, 401, 403, 500] {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let cfg = DavConfig {
                endpoint: format!("http://{}/dav/", server.server_addr()),
                root: Some("Vitral".into()),
                ..Default::default()
            };
            let handle = std::thread::spawn(move || {
                let request = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert_eq!(request.method().as_str(), "MKCOL");
                let response = tiny_http::Response::empty(status)
                    .with_header(tiny_http::Header::from_bytes("Location", request.url()).unwrap());
                request.respond(response).unwrap();
            });
            let client = KoofrDavClient::connect(&OfflineGuard::new(false), &cfg).unwrap();
            assert_eq!(
                client.ensure_collections("").is_ok(),
                matches!(status, 201 | 301 | 302 | 405),
                "{status}"
            );
            handle.join().unwrap();
        }
    }

    #[test]
    fn opendal_and_mkcol_trim_auth_and_hide_html() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let count = socket.read(&mut buf).unwrap();
                    assert_ne!(count, 0);
                    request.extend_from_slice(&buf[..count]);
                }
                requests.push(String::from_utf8(request).unwrap());
                let body = "<html><title>401 Unauthorized</title></html>";
                write!(socket, "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nContent-Type: text/html\r\nreport-to: {{\"group\":\"cloudflare\"}}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        let cfg = DavConfig {
            endpoint: format!(" http://{address}/dav/ "),
            username: Some(" user ".into()),
            password: Some("\r\npass\r\n".into()),
            root: None,
            sync_key: None,
        };
        let client = KoofrDavClient::connect(&OfflineGuard::new(false), &cfg).unwrap();
        for error in [
            client.read_bytes("file").unwrap_err(),
            client.ensure_collections("").unwrap_err(),
        ] {
            let VitralError::Io(message) = error else {
                panic!("expected I/O error")
            };
            assert_eq!(message, "WebDAV 认证失败 (401)：请检查账户、密码或端点路径");
        }
        for request in server.join().unwrap() {
            let request = request.to_ascii_lowercase();
            assert!(
                request.contains("authorization: basic dxnlcjpwyxnz"),
                "{request}"
            );
            assert!(request.contains("user-agent: vitral/"), "{request}");
        }
    }
}

#[cfg(test)]
mod relay_tests {
    use super::*;
    use parking_lot::Mutex;
    use std::fs;
    use std::sync::mpsc;

    type Objects = Mutex<HashMap<String, Vec<u8>>>;

    // Record what actually crossed HTTP. In particular, inspect the filesystem at DELETE time.
    fn with_dav(before_delete: impl Fn(&str) + Sync, run: impl FnOnce(&DavConfig, &Objects)) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let cfg = DavConfig {
            endpoint: format!("http://{}", server.server_addr()),
            sync_key: Some("private-sync-key".into()),
            ..Default::default()
        };
        let objects = &Objects::default();
        let (stop, stopping) = mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let before_delete = &before_delete;
            scope.spawn(move || {
                while stopping.try_recv() == Err(mpsc::TryRecvError::Empty) {
                    let Some(mut req) = server.recv_timeout(Duration::from_millis(30)).unwrap() else {
                        continue;
                    };
                    let path = req.url().trim_start_matches("/Vitral/").to_owned();
                    let mut body = Vec::new();
                    req.as_reader().read_to_end(&mut body).unwrap();
                    let mut files = objects.lock();
                    let (code, data) = match req.method().as_str() {
                        "GET" => match files.get(&path) {
                            Some(data) => (200, data.clone()),
                            None => (404, vec![]),
                        },
                        "PUT" => {
                            if path == "clipboard/history_ring.jsonl.enc" && files.get(&path).is_some_and(Vec::is_empty) {
                                assert!(req.headers().iter().any(|h|
                                    h.field.equiv("If-Match") && h.value.as_str() == "\"v1\""));
                            }
                            files.insert(path, body);
                            (201, vec![])
                        }
                        "DELETE" => {
                            before_delete(&path);
                            if path.ends_with('/') {
                                files.retain(|name, _| !name.starts_with(&path));
                            } else {
                                files.remove(&path);
                            }
                            (204,vec![])
                        }
                        "MKCOL" => (201, vec![]),
                        "PROPFIND" => {
                            let mut xml = String::from(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">"#);
                            xml.push_str(&format!("<d:response><d:href>/Vitral/{path}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype><d:getlastmodified>Thu, 01 Jan 2026 00:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"));
                            for (p, data) in files.iter().filter(|(p, _)| p.starts_with(&path)) {
                                xml.push_str(&format!("<d:response><d:href>/Vitral/{p}</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>{}</d:getcontentlength><d:getlastmodified>Thu, 01 Jan 2026 00:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>", data.len()));
                            }
                            xml.push_str("</d:multistatus>");
                            (207, xml.into_bytes())
                        }
                        other => panic!("unexpected HTTP method {other}"),
                    };
                    let mut response = tiny_http::Response::from_data(data).with_status_code(code);
                    response.add_header(tiny_http::Header::from_bytes("ETag", "\"v1\"").unwrap());
                    req.respond(response).unwrap();
                }
            });
            run(&cfg, objects);
            drop(stop);
        });
    }

    #[test]
    fn core_import_lexicon_uses_configured_user_key() {
        with_dav(|_| panic!("no deletes"), |cfg, objects| {
            let dir = std::env::temp_dir().join(format!("vitral-import-key-{}",std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("words.tsv");
            std::fs::write(&path, "林妍\tlin yan\t200\n").unwrap();
            let settings = serde_json::json!({"data_dir":dir,"koofr_endpoint":cfg.endpoint,
                "sync_key":cfg.sync_key,"background_sync":true,"assets_dir":"/missing-assets"});
            let core = crate::VitralCore::init(&settings.to_string()).unwrap();
            let report = core.import_lexicon(&path,crate::imp::LexiconFormat::Tsv).unwrap();
            assert_eq!(report.imported_count,1);
            drop(core);
            let files = objects.lock();
            let (path, blob) = files.iter().find(|(path,_)| path.starts_with("lexicon/imports/")).unwrap();
            assert!(!path.ends_with(".fallback.cbor"));
            assert!(blob.starts_with(V2_MAGIC));
            assert!(decode_lexicon_import(blob,None,path).is_err());
            assert!(decode_lexicon_import(blob,cfg.sync_key.as_deref(),path).is_ok());
            std::fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn lexicon_import_upload_is_bound_to_path_and_restores_legacy_cbor() {
        let guard = OfflineGuard::new(false);
        let art = LexiconImportArtifact {
            schema_version:1, source_filename:"private.tsv".into(), format:crate::imp::LexiconFormat::Tsv,
            sha256:sha256_hex(b"[]"), entry_count:0, entries:vec![],
        };
        let mut cbor = vec![];
        ciborium::into_writer(&art, &mut cbor).unwrap();
        with_dav(|_| panic!("no deletes"), |cfg, objects| {
            put_lexicon_import_with_config(&guard, cfg, "words.cbor", &cbor).unwrap();
            let path = "lexicon/imports/words.cbor";
            let blob = objects.lock()[path].clone();
            assert!(blob.starts_with(V2_MAGIC));
            assert!(!blob.windows(11).any(|w| w == b"private.tsv"));
            assert!(decode_lexicon_import(&blob, None, path).is_err());
            assert!(decode_lexicon_import(&blob, cfg.sync_key.as_deref(), "lexicon/imports/moved.cbor").is_err());
            objects.lock().insert("lexicon/imports/old.cbor".into(), cbor.clone());
            objects.lock().insert("lexicon/imports/v1.cbor".into(), encrypt_envelope(&cbor, cfg.sync_key.as_deref()).unwrap());
            let restored = fetch_backup_from_koofr(&guard, cfg).unwrap();
            assert_eq!(restored.import_artifacts.len(),3);
            assert!(restored.import_artifacts.iter().all(|artifact| artifact.source_filename == art.source_filename));
            objects.lock().get_mut(path).unwrap()[24] ^= 1;
            assert!(matches!(fetch_backup_from_koofr(&guard, cfg), Err(VitralError::Integrity(_))));
        });
    }

    #[test]
    fn relay_stages_and_rechecks_before_delete_and_keeps_corrupt_siblings() {
        let guard = OfflineGuard::new(false);
        let dir = std::env::temp_dir().join(format!("vitral-staged-{}-{}",std::process::id(),crate::ret::RetentionEngine::now_epoch_ms()));
        let payload = b"\x00\xffbinary";
        with_dav(|path| {
            assert!(matches!(path, "relay/b-ok/000000.enc" | "relay/b-ok/" | "relay/b-ok.meta.json"));
            let files = fs::read_dir(dir.join("relay-staged")).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
            assert_eq!(files.len(),1);
            let landed = files[0].path();
            assert!(!landed.ends_with("secret.bin") && landed.extension().is_none());
            assert_eq!(fs::read(&landed).unwrap(), payload);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(fs::metadata(landed).unwrap().permissions().mode() & 0o777, 0o600);
            }
        }, |cfg, objects| {
            upload_koofr_relay(&guard, cfg, "sender", "pc", "b-ok", "../secret.bin", true, payload).unwrap();
            let meta = &objects.lock()["relay/b-ok.meta.json"].clone();
            assert!(meta.starts_with(V2_MAGIC));
            assert!(!meta.windows(6).any(|s| s == b"secret" || s == b"sender"));
            assert!(decode_relay_meta(meta,"relay/alias.meta.json",cfg.sync_key.as_deref()).is_err());
            fs::write(&dir,b"cannot be a directory").unwrap();
            assert!(matches!(poll_koofr_relay_staged(&guard, Some(cfg), "pc", &dir), Err(VitralError::Io(_))));
            assert_eq!(objects.lock().len(),2);
            fs::remove_file(&dir).unwrap();
            for id in ["a-bad","c-bad"] {
                upload_koofr_relay(&guard,cfg,"sender","pc",id,"bad.bin",true,payload).unwrap();
                objects.lock().get_mut(&format!("relay/{id}/000000.enc")).unwrap()[24] ^= 1;
            }
            let items = poll_koofr_relay_staged(&guard, Some(cfg), "pc", &dir).unwrap();
            assert_eq!(items.len(),1);
            assert_eq!(items[0].protocol_id,"b-ok");
            assert_ne!(items[0].transfer_id,"b-ok");
            assert_eq!(items[0].file_name,"secret.bin");
            assert_eq!(items[0].sender_device,"sender");
            assert_eq!(items[0].sha256,sha256_hex(payload));
            assert_eq!(items[0].size_bytes,payload.len() as u64);
            assert_eq!(fs::read(&items[0].local_path).unwrap(),payload);
            assert_eq!(objects.lock().len(),4);
            assert!(matches!(poll_koofr_relay_staged(&guard, Some(cfg), "pc", &dir), Err(VitralError::Integrity(_))));
            fs::remove_dir_all(&dir).unwrap();
        });
    }

    #[test]
    fn relay_filters_foreign_versions_and_oversize_before_validation() {
        let guard = OfflineGuard::new(false);
        with_dav(|_| panic!("no deletes"), |cfg, objects| {
            for (version, size) in [(0, 96 * 1024 * 1024 + 1), (3, 0), (2, 0)] {
                let meta = serde_json::json!({
                    "transfer_id":"foreign", "target_device_id":"other",
                    "format_version":version, "size":size
                });
                objects.lock().insert("relay/foreign.meta.json".into(), serde_json::to_vec(&meta).unwrap());
                poll_koofr_relay_with_config(&guard, Some(cfg), "pc").unwrap();
                assert!(matches!(poll_koofr_relay_with_config(&guard, Some(cfg), "other"),
                    Err(VitralError::Integrity(_))));
            }
        });
        let mut meta = RelayMeta { transfer_id: "old".into(), size: 96 * 1024 * 1024, ..Default::default() };
        validate_relay_meta(&meta, "relay/old.meta.json", false).unwrap();
        meta.size += 1;
        assert!(validate_relay_meta(&meta, "relay/old.meta.json", false).is_err());
    }

    #[test]
    fn relay_legacy_meta_and_malformed_envelope_do_not_lose_other_receipts() {
        let guard = OfflineGuard::new(false);
        with_dav(|path| assert!(path.starts_with("relay/a.")), |cfg, objects| {
            for (id, bytes) in [("a",b"old text".as_slice()),("b",br#"{"vitral_relay":1,"is_file":true"#.as_slice())] {
                let enc = encrypt_envelope(bytes, cfg.sync_key.as_deref()).unwrap();
                let meta = serde_json::json!({"transfer_id":id,"sha256":sha256_hex(&enc),"target_device_id":"pc"});
                objects.lock().insert(format!("relay/{id}.meta.json"),serde_json::to_vec(&meta).unwrap());
                objects.lock().insert(format!("relay/{id}.enc"),enc);
            }
            assert!(poll_koofr_relay_with_config(&guard, Some(cfg), "pc").is_err());
            assert_eq!(objects.lock().len(),4);
            let dir = std::env::temp_dir().join(format!("vitral-old-receipt-{}",std::process::id()));
            let received = poll_koofr_relay_staged(&guard, Some(cfg), "pc", &dir).unwrap();
            assert_eq!(std::fs::read(&received[0].local_path).unwrap(), b"old text");
            std::fs::remove_dir_all(dir).unwrap();
            assert_eq!(objects.lock().len(),2);
        });
    }

    #[test]
    fn clipboard_empty_object_repairs_conditionally_but_corruption_is_never_overwritten() {
        let guard = OfflineGuard::new(false);
        let path = "clipboard/history_ring.jsonl.enc";
        let entry = ClipboardEntry {
            id: "local".into(), content: "copy".into(), timestamp_ms: 123, ..Default::default()
        };
        with_dav(|_| panic!("no deletes"), |cfg, objects| {
            let local = std::slice::from_ref(&entry);
            let merge = || merge_clipboard_ring(&guard, cfg, &Default::default(), local, 10, &Default::default());
            objects.lock().insert(path.into(), Vec::new());
            assert!(download_clipboard_ring(&guard, cfg).unwrap().is_none());
            assert_eq!(merge().unwrap(), local);
            assert_eq!(download_clipboard_ring(&guard, cfg).unwrap().unwrap(), local);

            for blob in [vec![0], encrypt_envelope(b"", Some("wrong-key")).unwrap()] {
                objects.lock().insert(path.into(), blob.clone());
                assert!(matches!(download_clipboard_ring(&guard, cfg), Err(VitralError::Integrity(_))));
                assert!(matches!(merge(), Err(VitralError::Integrity(_))));
                assert_eq!(objects.lock()[path], blob);
            }
        });
    }

    #[test]
    fn clipboard_dav_tombstones_outlive_an_empty_ring_and_late_publication() {
        let guard = OfflineGuard::new(false);
        let original = ClipboardEntry {id:"copy-1".into(),content:"original".into(),timestamp_ms:123,..Default::default()};
        let before = std::slice::from_ref(&original);
        with_dav(|_| panic!("no deletes"), |cfg, objects| {
            upload_clipboard_ring(&guard,cfg,before).unwrap();
            let mut a = crate::clip::RingChanges::default();
            a.record(before,&[]);
            let merge = |changes: &crate::clip::RingChanges, local:&[ClipboardEntry]| merge_clipboard_ring(&guard,cfg,changes,local,10,&Default::default()).unwrap();
            assert!(merge(&a,&[]).is_empty());
            let mut b = crate::clip::RingChanges::default();
            let changed = ClipboardEntry{group:Some("offline edit".into()),..original.clone()};
            b.record(before,std::slice::from_ref(&changed));
            assert!(merge(&b,std::slice::from_ref(&changed)).is_empty());
            b.record(&[],before);
            assert!(merge(&b,before).is_empty());
            let blob = &objects.lock()["clipboard/history_ring.jsonl.enc"].clone();
            let jsonl = decrypt_envelope(blob,cfg.sync_key.as_deref()).unwrap();
            assert!(jsonl.is_empty());
            let deleted = decode_tombstones(&objects.lock()[TOMBSTONES], cfg.sync_key.as_deref()).unwrap();
            upload_clipboard_ring(&guard, cfg, before).unwrap();
            assert!(download_clipboard_ring(&guard,cfg).unwrap().unwrap().is_empty());
            assert!(deleted.deleted_tombstones.contains_key(&original.id));
        });
    }
}
