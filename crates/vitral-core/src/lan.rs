mod http;
use crate::clip::{ClipboardEntry, ClipboardKind};
use crate::clip_media::{is_valid_sha256, MAX_CLIPBOARD_IMAGE_BYTES};
#[cfg(feature = "experimental-extensions")]
use crate::continuum::{ContinuumManager, ContinuumPayload, DraftHandoff, PairedDeviceGrant, FRAME_LIMIT};
use crate::dav::{
    network_runtime, run_on_blocking_network_thread,
};
use crate::error::VitralError;
use crate::offline_guard::OfflineGuard;
#[cfg(feature = "experimental-extensions")]
use crate::ret::RetentionEngine;
use crate::sync::{
    decrypt_envelope, encrypt_envelope, sha256_hex, LanPeer,
};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::future::Future;
use std::net::TcpListener;
use std::sync::mpsc;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub const LOCALSEND_DEFAULT_PORT: u16 = 53317;
pub const LOCALSEND_MDNS_TYPE: &str = "_localsend._tcp.local.";
const POLL_INTERVAL: Duration = Duration::from_millis(25);
pub(crate) const MAX_CLIPBOARD_BODY_BYTES: usize = 256 * 1024;
const MAX_PENDING_CLIPBOARD_ENTRIES: usize = 32;
pub const MAX_CLIPBOARD_ITEM_BODY_BYTES: usize = 24 * 1024 * 1024;
const MAX_CLIPBOARD_INBOX_BYTES: usize = 64 * 1024 * 1024;

pub fn normalize_friend_url(raw: &str) -> Result<String, VitralError> {
    let raw = raw.trim();
    let value = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let mut url =
        reqwest::Url::parse(&value).map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
    if url.scheme() != "http"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(VitralError::InvalidArgument(
            "expected LAN friend http://host:port".into(),
        ));
    }
    // Url normalizes explicit :80 away; preserve it rather than selecting the discovery port.
    let authority = raw
        .split_once("://")
        .map_or(raw, |(_, rest)| rest)
        .trim_end_matches('/');
    let has_port = if authority.starts_with('[') {
        authority.contains("]:")
    } else {
        authority.contains(':')
    };
    if has_port && authority.rsplit(':').next().is_none_or(|port| port.is_empty()) {
        return Err(VitralError::InvalidArgument("invalid LAN friend port".into()));
    }
    if !has_port {
        url.set_port(Some(LOCALSEND_DEFAULT_PORT))
            .map_err(|_| VitralError::InvalidArgument("invalid LAN friend port".into()))?;
    }
    let port = url.port().unwrap_or(80);
    Ok(format!(
        "http://{}:{port}",
        url.host_str().expect("validated host")
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingClipboardItem {
    pub entry: ClipboardEntry,
    pub png_bytes: Option<Vec<u8>>,
}

impl IncomingClipboardItem {
    fn memory_bytes(&self) -> usize {
        self.png_bytes.as_ref().map_or(0, Vec::len)
            + self.entry.content.len()
            + self.entry.html_content.as_ref().map_or(0, String::len)
            + serde_json::to_vec(&self.entry).map_or(0, |v| v.len())
    }
}

#[cfg(test)]
impl PartialEq<ClipboardEntry> for IncomingClipboardItem {
    fn eq(&self, other: &ClipboardEntry) -> bool {
        self.png_bytes.is_none() && self.entry == *other
    }
}

#[cfg(feature = "experimental-extensions")]
const CONTINUUM_PATH: &str = "/api/vitral/v1/continuum";
#[cfg(feature = "experimental-extensions")]
const DRAFT_PATH: &str = "/api/vitral/v1/continuum/draft";
static CLIPBOARD_RX_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct LocalSendDeviceInfo {
    pub alias: String,
    pub version: String,
    pub device_type: String,
    pub fingerprint: String,
    pub port: u16,
    pub protocol: String,
}

const LOCAL_DEVICE_TYPE: &str = if cfg!(target_os = "android") { "mobile" } else { "desktop" };

fn localsend_platform(device_type: Option<&str>) -> &'static str {
    match device_type {
        Some("mobile") => "android",
        Some("desktop") => "desktop",
        _ => "",
    }
}

impl LocalSendDeviceInfo {
    pub fn new(device_id: &str, device_name: &str, port: u16) -> Self {
        Self {
            alias: device_name.to_string(),
            version: "2.1".to_string(),
            device_type: LOCAL_DEVICE_TYPE.to_string(),
            fingerprint: device_id.to_string(),
            port,
            protocol: "http".to_string(),
        }
    }
}

#[derive(Default)]
struct ClipboardInbox {
    events: Option<Arc<crate::sync::SyncEvents>>,
    sync_key: Option<String>,
    entries: Vec<IncomingClipboardItem>,
    revision: u64,
}

impl ClipboardInbox {
    fn has_key(&self) -> bool {
        self.sync_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty())
    }

    fn receive(&mut self, body: &[u8]) -> u16 {
        // The WebDAV format has a built-in fallback key. LAN requires a shared secret.
        let Some(key) = self
            .sync_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
        else {
            return 403;
        };
        let Ok(data) = decrypt_envelope(body, Some(key)) else {
            return 403;
        };
        let item = if data.starts_with(b"VCIP1") {
            if data.len() < 9 {
                return 400;
            }
            let meta_len = u32::from_be_bytes(data[5..9].try_into().expect("four bytes")) as usize;
            if meta_len > MAX_CLIPBOARD_ITEM_BODY_BYTES || meta_len > data.len() - 9 {
                return 400;
            }
            let Ok(entry) = serde_json::from_slice::<ClipboardEntry>(&data[9..9 + meta_len]) else {
                return 400;
            };
            let png = &data[9 + meta_len..];
            if entry.kind == ClipboardKind::Image {
                let Some(media) = entry.media.as_ref() else {
                    return 422;
                };
                if png.is_empty()
                    || png.len() > MAX_CLIPBOARD_IMAGE_BYTES
                    || !is_valid_sha256(&media.sha256)
                    || sha256_hex(png) != media.sha256
                    || media.byte_len != png.len() as u64
                {
                    return 422;
                }
                IncomingClipboardItem {
                    entry,
                    png_bytes: Some(png.to_vec()),
                }
            } else {
                if !png.is_empty() {
                    return 422;
                }
                IncomingClipboardItem {
                    entry,
                    png_bytes: None,
                }
            }
        } else {
            let Ok(entry) = serde_json::from_slice::<ClipboardEntry>(&data) else {
                return 400;
            };
            if !entry.is_legacy_text() { return 400; }
            IncomingClipboardItem {
                entry,
                png_bytes: None,
            }
        };
        if item.entry.validate_shape().is_err() { return 400; }
        let item_bytes = item.memory_bytes();
        if item_bytes > MAX_CLIPBOARD_INBOX_BYTES {
            return 413;
        }
        while self.entries.len() >= MAX_PENDING_CLIPBOARD_ENTRIES
            || self
                .entries
                .iter()
                .map(IncomingClipboardItem::memory_bytes)
                .sum::<usize>()
                + item_bytes
                > MAX_CLIPBOARD_INBOX_BYTES
        {
            let (index, oldest) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, item)| crate::clip::copy_order(&item.entry))
                .expect("nonempty full clipboard inbox");
            if crate::clip::copy_order(&item.entry) <= crate::clip::copy_order(&oldest.entry) {
                return 204;
            }
            self.entries.swap_remove(index);
        }
        self.entries.push(item);
        self.revision = CLIPBOARD_RX_SEQ.fetch_add(1, Ordering::Relaxed);
        if let Some(events) = &self.events {
            events.notify();
        }
        204
    }
}

pub struct LocalSendReceiverHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    clipboard: Arc<Mutex<ClipboardInbox>>,
    #[cfg(feature = "experimental-extensions")]
    continuum: Arc<Mutex<ContinuumManager>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl LocalSendReceiverHandle {
    /// The input thread never waits for a LAN worker performing authentication.
    #[cfg(feature = "experimental-extensions")]
    pub fn try_continuum(&self) -> Option<parking_lot::MutexGuard<'_, ContinuumManager>> {
        if self.stop.load(Ordering::Acquire) { return None; }
        self.continuum.try_lock()
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            j.thread().unpark();
            let _ = j.join();
        }
    }
}

impl Drop for LocalSendReceiverHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct DiscoverySession {
    receiver: LocalSendReceiverHandle,
    _mdns: MdnsRegistration,
}

impl DiscoverySession {
    #[cfg(test)]
    pub(crate) fn loopback_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.receiver.port())
    }

    #[cfg(feature = "experimental-extensions")]
    pub(crate) fn lan_url(&self) -> Result<String, VitralError> {
        // Select the interface used for local multicast without transmitting a packet.
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").map_err(|e| VitralError::Io(e.to_string()))?;
        socket.connect("224.0.0.251:5353").map_err(|e| VitralError::Io(e.to_string()))?;
        let ip = socket.local_addr().map_err(|e| VitralError::Io(e.to_string()))?.ip();
        if ip.is_loopback() || ip.is_unspecified() {
            return Err(VitralError::Io("没有可用的局域网地址".into()));
        }
        Ok(format!("http://{ip}:{}", self.receiver.port()))
    }

    #[cfg(feature = "experimental-extensions")]
    pub fn try_continuum(&self) -> Option<parking_lot::MutexGuard<'_, ContinuumManager>> {
        self.receiver.try_continuum()
    }

    pub fn start(
        guard: &OfflineGuard,
        id: &str,
        name: &str,
        sync_key: Option<String>,
    ) -> Result<Self, VitralError> {
        Self::start_on_port(guard, id, name, sync_key, None)
    }

    pub fn start_on_port(
        guard: &OfflineGuard,
        id: &str,
        name: &str,
        sync_key: Option<String>,
        port: Option<u16>,
    ) -> Result<Self, VitralError> {
        let mut info = LocalSendDeviceInfo::new(id, name, 0);
        let bind = format!("0.0.0.0:{}", port.unwrap_or(LOCALSEND_DEFAULT_PORT));
        let receiver = LocalSendTransport::start_receiver_bound(
            guard,
            &bind,
            info.clone(),
            http::IDLE_TIMEOUT,
            true,
        )?;
        receiver.clipboard.lock().sync_key = sync_key;
        info.port = receiver.port();
        let mdns = LocalSendTransport::register_mdns(guard, &info)?;
        Ok(Self {
            receiver,
            _mdns: mdns,
        })
    }

    pub fn take_received_clipboard(&self) -> Vec<IncomingClipboardItem> {
        std::mem::take(&mut self.receiver.clipboard.lock().entries)
    }

    pub(crate) fn has_received_clipboard(&self) -> bool {
        !self.receiver.clipboard.lock().entries.is_empty()
    }

    pub(crate) fn attach_events(&self, events: &Arc<crate::sync::SyncEvents>) {
        self.receiver.clipboard.lock().events = Some(events.clone());
    }

    pub(crate) fn clipboard_revision(&self) -> u64 {
        self.receiver.clipboard.try_lock().map_or(0, |inbox| inbox.revision)
    }

    pub(crate) fn set_clipboard_key(&self, sync_key: Option<String>) {
        let mut inbox = self.receiver.clipboard.lock();
        if inbox.sync_key != sync_key {
            inbox.sync_key = sync_key;
            inbox.entries.clear();
        }
    }
}

/// Registration owns its daemon until explicit drop or the next offline transition.
pub struct MdnsRegistration {
    stop: mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for MdnsRegistration {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct MdnsDaemon(ServiceDaemon);

impl MdnsDaemon {
    fn new() -> Result<Self, VitralError> {
        ServiceDaemon::new().map(Self)
            .map_err(|e| VitralError::Io(format!("mDNS daemon start failed: {e}")))
    }
}

impl Drop for MdnsDaemon {
    fn drop(&mut self) {
        // These private daemons enqueue at most one registration or browse at a time.
        match self.0.shutdown() {
            Ok(shutdown) => {
                if let Err(error) = shutdown.recv_timeout(Duration::from_millis(250)) {
                    eprintln!("Vitral: mDNS shutdown acknowledgement: {error}");
                }
            }
            Err(mdns_sd::Error::DaemonShutdown) => {}
            Err(error) => eprintln!("Vitral: mDNS shutdown: {error}"),
        }
    }
}

struct ReceiverState<'a> {
    guard: &'a OfflineGuard,
    clipboard: Arc<Mutex<ClipboardInbox>>,
    #[cfg(feature = "experimental-extensions")]
    continuum: Arc<Mutex<ContinuumManager>>,
}

impl ReceiverState<'_> {
    fn handle(&self, mut req: http::Request<'_>) {
        let url = std::mem::take(&mut req.url);
        let method = req.method.to_ascii_uppercase();
        let (path, _query) = url.split_once('?').unwrap_or((&url, ""));
        // Continuum authorizes its own frames independently of clipboard keys.
        #[cfg(feature = "experimental-extensions")]
        if matches!(path, CONTINUUM_PATH | DRAFT_PATH) {
            if method != "POST" || !_query.is_empty() {
                let _ = req.empty(405);
                return;
            }
            let body = match req.body(FRAME_LIMIT) {
                Ok(body) => body,
                Err(code) => {
                    let _ = req.empty(code);
                    return;
                }
            };
            let code = if req.stopped() {
                403
            } else if let Some(mut manager) = self.continuum.try_lock() {
                match manager.ingest_authenticated(&body, path == DRAFT_PATH, RetentionEngine::now_epoch_ms()) {
                    Ok(_) => 204,
                    Err(VitralError::Io(_)) => 503,
                    Err(_) => 403,
                }
            } else {
                503
            };
            let _ = req.empty(code);
            return;
        }

        let item = match path {
            "/api/localsend/v2/vitral-clipboard" | "/api/vitral/v1/clipboard" => false,
            "/api/localsend/v2/vitral-clipboard-item" | "/api/vitral/v1/clipboard-item" => true,
            _ => {
                let _ = req.text(404, "Not Found");
                return;
            }
        };
        if method != "POST" {
            let _ = req.text(405, "Method Not Allowed");
            return;
        }
        if self.guard.is_pure_offline() || !self.clipboard.lock().has_key() {
            let _ = req.empty(403);
            return;
        }
        let limit = if item { MAX_CLIPBOARD_ITEM_BODY_BYTES } else { MAX_CLIPBOARD_BODY_BYTES };
        let body = match req.body(limit) {
            Ok(body) => body,
            Err(code) => {
                let _ = req.empty(code);
                return;
            }
        };
        let status = if self.guard.is_pure_offline() {
            403
        } else {
            let mut inbox = self.clipboard.lock();
            if item {
                inbox.receive(&body)
            } else {
                match decrypt_envelope(&body, inbox.sync_key.as_deref()) {
                    Ok(data) => match serde_json::from_slice::<ClipboardEntry>(&data) {
                        Ok(entry) if entry.is_legacy_text() => inbox.receive(&body),
                        _ => 400,
                    },
                    Err(_) => 403,
                }
            }
        };
        let _ = req.empty(status);
    }
}

pub struct LocalSendTransport;

impl LocalSendTransport {
    pub fn start_receiver(
        guard: &OfflineGuard,
        bind_addr: &str,
        info: LocalSendDeviceInfo,
    ) -> Result<LocalSendReceiverHandle, VitralError> {
        Self::start_receiver_with_timeout(guard, bind_addr, info, http::IDLE_TIMEOUT)
    }

    fn start_receiver_with_timeout(
        guard: &OfflineGuard,
        bind_addr: &str,
        info: LocalSendDeviceInfo,
        idle_timeout: Duration,
    ) -> Result<LocalSendReceiverHandle, VitralError> {
        Self::start_receiver_bound(guard, bind_addr, info, idle_timeout, false)
    }

    fn start_receiver_bound(
        guard: &OfflineGuard, bind_addr: &str, _info: LocalSendDeviceInfo,
        idle_timeout: Duration, fallback_ephemeral: bool,
    ) -> Result<LocalSendReceiverHandle, VitralError> {
        let bind_addr = bind_addr.to_owned();
        let (ready, started) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let clipboard = Arc::new(Mutex::new(ClipboardInbox::default()));
        let clipboard_bg = Arc::clone(&clipboard);
        #[cfg(feature = "experimental-extensions")]
        let continuum = Arc::new(Mutex::new(ContinuumManager::for_receiver(&_info.fingerprint, guard)));
        #[cfg(feature = "experimental-extensions")]
        let continuum_bg = Arc::clone(&continuum);
        let guard = guard.clone();
        let join = std::thread::spawn(move || {
            let run = || -> Result<(), VitralError> {
                let _online = guard.enter_online("localsend_start_receiver")?;
                let server = match TcpListener::bind(&bind_addr) {
                    Ok(server) => server,
                    Err(error) if fallback_ephemeral && error.kind() == std::io::ErrorKind::AddrInUse =>
                        TcpListener::bind("0.0.0.0:0").map_err(|e| VitralError::Io(e.to_string()))?,
                    Err(error) => return Err(VitralError::Io(format!("LocalSend bind {bind_addr} failed: {error}"))),
                };
                let addr = server
                    .local_addr()
                    .map_err(|e| VitralError::Io(e.to_string()))?;
                server
                    .set_nonblocking(true)
                    .map_err(|e| VitralError::Io(e.to_string()))?;
                let state = ReceiverState {
                    guard: &guard,
                    clipboard: clipboard_bg,
                    #[cfg(feature = "experimental-extensions")]
                    continuum: continuum_bg,
                };
                let _ = ready.send(Ok(addr));
                std::thread::scope(|scope| {
                    let mut workers = Vec::<std::thread::ScopedJoinHandle<'_, ()>>::new();
                    while !stop_bg.load(Ordering::Acquire) && !guard.is_pure_offline() {
                        workers.retain(|worker| !worker.is_finished());
                        if workers.len() < 4 {
                            match server.accept() {
                                Ok((stream, _)) => {
                                    let (stop, guard, state) = (&stop_bg, &guard, &state);
                                    workers.push(scope.spawn(move || {
                                        if let Ok(req) =
                                            http::Request::accept(stream, stop, guard, idle_timeout)
                                        {
                                            state.handle(req);
                                        }
                                    }));
                                    continue;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => break,
                            }
                        }
                        std::thread::park_timeout(POLL_INTERVAL);
                    }
                    stop_bg.store(true, Ordering::Release);
                });
                #[cfg(feature = "experimental-extensions")]
                if let Some(mut manager) = state.continuum.try_lock() {
                    manager.cancel_on_focus_or_policy("LAN receiver stopped");
                }
                Ok(())
            };
            if let Err(error) = run() {
                let _ = ready.send(Err(error));
            }
        });
        let addr = started
            .recv()
            .map_err(|e| VitralError::Internal(e.to_string()))??;

        Ok(LocalSendReceiverHandle {
            addr,
            stop,
            clipboard,
            #[cfg(feature = "experimental-extensions")]
            continuum,
            join: Some(join),
        })
    }

    #[cfg(feature = "experimental-extensions")]
    pub fn send_continuum_message(
        guard: &OfflineGuard,
        base_url: &str,
        grant: &PairedDeviceGrant,
        session_id: &str,
        seq: u64,
        payload: &ContinuumPayload,
    ) -> Result<(), VitralError> {
        guard.require_online("continuum_message")?;
        Self::post_continuum(guard, base_url, CONTINUUM_PATH, grant.seal_message(session_id, seq, payload)?)
    }

    #[cfg(feature = "experimental-extensions")]
    pub fn send_draft_handoff(
        guard: &OfflineGuard,
        base_url: &str,
        grant: &PairedDeviceGrant,
        session_id: &str,
        seq: u64,
        draft: &DraftHandoff,
    ) -> Result<(), VitralError> {
        guard.require_online("continuum_draft")?;
        Self::post_continuum(guard, base_url, DRAFT_PATH, grant.seal_draft(session_id, seq, draft)?)
    }

    #[cfg(feature = "experimental-extensions")]
    fn post_continuum(guard: &OfflineGuard, base_url: &str, path: &str, body: Vec<u8>) -> Result<(), VitralError> {
        let url = format!("{}{path}", normalize_friend_url(base_url)?);
        let request = localsend_http_client()?.post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .timeout(Duration::from_millis(1500));
        run_localsend_http(guard, "continuum_send", async {
            send_localsend_request(request).await?;
            Ok(())
        })
    }

    pub async fn push_clipboard_item_to_peer(
        guard: &OfflineGuard,
        base_url: &str,
        entry: &ClipboardEntry,
        png_bytes: Option<&[u8]>,
        sync_key: &str,
    ) -> Result<(), VitralError> {
        guard.require_online("localsend_clipboard_item_push")?;
        if sync_key.trim().is_empty() {
            return Err(VitralError::InvalidArgument(
                "LocalSend clipboard requires a sync key".into(),
            ));
        }
        let mut url = reqwest::Url::parse(&normalize_friend_url(base_url)?)
            .map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
        url.set_path("/api/localsend/v2/vitral-clipboard-item");
        let meta = serde_json::to_vec(entry).map_err(|e| VitralError::Parse(e.to_string()))?;
        let png = png_bytes.unwrap_or_default();
        if meta.len().saturating_add(png.len()).saturating_add(64) > MAX_CLIPBOARD_ITEM_BODY_BYTES {
            return Err(VitralError::InvalidArgument(
                "LocalSend clipboard item exceeds 24 MiB".into(),
            ));
        }
        let mut frame = Vec::with_capacity(9 + meta.len() + png.len());
        frame.extend_from_slice(b"VCIP1");
        frame.extend_from_slice(&(meta.len() as u32).to_be_bytes());
        frame.extend_from_slice(&meta);
        frame.extend_from_slice(png);
        let encrypted = encrypt_envelope(&frame, Some(sync_key))?;
        let timeout = if entry.kind == ClipboardKind::Image {
            Duration::from_secs(10)
        } else {
            Duration::from_millis(1500)
        };
        let request = localsend_http_client()?
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(encrypted)
            .timeout(timeout);
        let guard = guard.clone();
        tokio::task::spawn_blocking(move || {
            run_localsend_http(&guard, "localsend_clipboard_item_push", async {
                send_localsend_request(request).await?;
                Ok(())
            })
        })
        .await
        .map_err(|e| VitralError::Internal(e.to_string()))?
    }

    pub async fn push_clipboard_to_peer(
        guard: &OfflineGuard,
        base_url: &str,
        entry: &ClipboardEntry,
        sync_key: &str,
    ) -> Result<(), VitralError> {
        guard.require_online("localsend_clipboard_push")?;
        if sync_key.trim().is_empty() {
            return Err(VitralError::InvalidArgument(
                "LocalSend clipboard requires a sync key".into(),
            ));
        }
        let mut url = reqwest::Url::parse(base_url)
            .map_err(|e| VitralError::InvalidArgument(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(VitralError::InvalidArgument(
                "invalid LocalSend clipboard URL".into(),
            ));
        }
        url.path_segments_mut()
            .map_err(|_| VitralError::InvalidArgument("invalid LocalSend clipboard URL".into()))?
            .pop_if_empty()
            .extend(["api", "localsend", "v2", "vitral-clipboard"]);
        let data = serde_json::to_vec(entry).map_err(|e| VitralError::Parse(e.to_string()))?;
        let encrypted = encrypt_envelope(&data, Some(sync_key))?;
        if encrypted.len() > MAX_CLIPBOARD_BODY_BYTES {
            return Err(VitralError::InvalidArgument(
                "LocalSend clipboard exceeds 256 KiB".into(),
            ));
        }
        let request = localsend_http_client()?
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(encrypted)
            .timeout(Duration::from_millis(1500));
        let guard = guard.clone();
        tokio::task::spawn_blocking(move || {
            run_localsend_http(&guard, "localsend_clipboard_push", async {
                send_localsend_request(request).await?;
                Ok(())
            })
        })
        .await
        .map_err(|e| VitralError::Internal(e.to_string()))?
    }

    pub fn register_mdns(
        guard: &OfflineGuard,
        info: &LocalSendDeviceInfo,
    ) -> Result<MdnsRegistration, VitralError> {
        let host_name = format!("{}.local.", info.fingerprint);
        let props = [
            ("alias", info.alias.as_str()),
            ("version", info.version.as_str()),
            ("fingerprint", info.fingerprint.as_str()),
            ("deviceType", info.device_type.as_str()),
            ("protocol", info.protocol.as_str()),
        ];
        let svc = ServiceInfo::new(
            LOCALSEND_MDNS_TYPE,
            &info.fingerprint,
            &host_name,
            "",
            info.port,
            &props[..],
        )
        .map_err(|e| VitralError::Internal(format!("mDNS ServiceInfo failed: {e}")))?;
        let guard = guard.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let (stop, cancelled) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let run = || -> Result<(), VitralError> {
                let _online = guard.enter_online("localsend_mdns_register")?;
                let daemon = MdnsDaemon::new()?;
                daemon.0.register(svc.enable_addr_auto())
                    .map_err(|e| VitralError::Io(format!("mDNS register failed: {e}")))?;
                let _ = ready.send(Ok(()));
                while !guard.is_pure_offline()
                    && cancelled.recv_timeout(POLL_INTERVAL) == Err(mpsc::RecvTimeoutError::Timeout) {}
                Ok(())
            };
            if let Err(e) = run() {
                let _ = ready.send(Err(e));
            }
        });
        started.recv().map_err(|e| VitralError::Internal(e.to_string()))??;
        Ok(MdnsRegistration { stop, worker: Some(worker) })
    }

    pub fn discover_mdns_peers(
        guard: &OfflineGuard,
        timeout: Duration,
    ) -> Result<Vec<LanPeer>, VitralError> {
        let _online = guard.enter_online("localsend_mdns_discover")?;
        let mdns = MdnsDaemon::new()?;
        let rx = mdns.0
            .browse(LOCALSEND_MDNS_TYPE)
            .map_err(|e| VitralError::Io(format!("mDNS browse failed: {e}")))?;
        let deadline = Instant::now() + timeout;
        let mut peers = Vec::new();
        let mut seen = HashSet::new();
        while Instant::now() < deadline {
            if guard.require_online("localsend_mdns_discover").is_err() {
                break;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(rem.min(POLL_INTERVAL)) {
                Ok(ServiceEvent::ServiceResolved(resolved)) => {
                    let fp = resolved
                        .get_property_val_str("fingerprint")
                        .unwrap_or_else(|| resolved.get_fullname())
                        .to_string();
                    if !seen.insert(fp.clone()) {
                        continue;
                    }
                    let alias = resolved
                        .get_property_val_str("alias")
                        .unwrap_or(&fp)
                        .to_string();
                    let Some(ip) = resolved.get_addresses_v4().into_iter().next() else {
                        continue;
                    };
                    let port = resolved.get_port();
                    peers.push(LanPeer {
                        device_id: fp,
                        device_name: alias,
                        platform: localsend_platform(resolved.get_property_val_str("deviceType")).into(),
                        lan_online: Some(true),
                        localsend_url: Some(format!("http://{ip}:{port}")),
                    });
                }
                Ok(_) => {}
                Err(mdns_sd::RecvTimeoutError::Timeout) => continue,
                Err(mdns_sd::RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = mdns.0.stop_browse(LOCALSEND_MDNS_TYPE);
        drop(mdns);
        guard.require_online("localsend_mdns_discover")?;
        Ok(peers)
    }

}

fn localsend_http_client() -> Result<&'static reqwest::Client, VitralError> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .tls_backend_preconfigured(crate::dav::rustls_client_config().clone())
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_millis(1500))
                .timeout(Duration::from_secs(15))
                .pool_idle_timeout(Duration::from_secs(30))
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| VitralError::Io(e.clone()))
}

fn run_localsend_http<T: Send>(
    guard: &OfflineGuard,
    operation: &str,
    future: impl Future<Output = Result<T, VitralError>> + Send,
) -> Result<T, VitralError> {
    run_on_blocking_network_thread(|| {
        let _online = guard.enter_online(operation)?;
        network_runtime()?.block_on(guard.wait_online(operation, future, || Ok(())))
    })
}

async fn send_localsend_request(
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, VitralError> {
    let response = request.send().await.map_err(|e| {
        VitralError::Io(format!("LocalSend transport error: {}", e.without_url()))
    })?;
    let status = response.status();
    match status.as_u16() {
        code if !status.is_success() => {
            Err(VitralError::Io(format!("LocalSend HTTP error status {code}")))
        }
        _ => Ok(response),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::ClipboardPayload;
    use crate::VitralCore;

    fn receiver_url(receiver: &VitralCore) -> String {
        let start = Instant::now();
        loop {
            if let Some(session) = receiver.lan_session.lock().as_ref() {
                return session.loopback_url();
            }
            assert!(start.elapsed() < Duration::from_secs(3), "LAN receiver did not start");
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    fn clipboard_entry() -> ClipboardEntry {
        ClipboardEntry {
            id: "lan-copy".into(),
            content: "剪贴板内容".into(),
            mime_type: "text/plain".into(),
            source_device: "sender".into(),
            timestamp_ms: 10,
            pinned: false,
            shortcut_code: None,
            ..Default::default()
        }
    }

    #[test]
    fn localsend_device_types_map_to_platforms() {
        assert_eq!(localsend_platform(Some("mobile")), "android");
        assert_eq!(localsend_platform(Some("desktop")), "desktop");
        assert_eq!(localsend_platform(None), "");
    }

    #[test]
    fn switching_offline_drains_active_mdns_discovery() {
        let guard = OfflineGuard::new(false);
        let discovery_guard = guard.clone();
        let discovery = std::thread::spawn(move || {
            LocalSendTransport::discover_mdns_peers(&discovery_guard, Duration::from_secs(2))
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        while !guard.has_online_operation() {
            assert!(Instant::now() < deadline, "discovery did not enter the online gate");
            std::thread::yield_now();
        }
        // Allow the browse loop to enter its timed receive on the active daemon.
        std::thread::sleep(2 * POLL_INTERVAL);
        let start = Instant::now();
        guard.set_pure_offline(true);
        assert!(matches!(discovery.join().unwrap(), Err(VitralError::PureOfflineViolation(_))));
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn receiver_closes_listener_and_accepted_connections_on_stop_or_offline() {
        use std::io::Read;
        for offline in [false, true] {
            let guard = OfflineGuard::new(false);
            let mut receiver = LocalSendTransport::start_receiver(
                &guard, "127.0.0.1:0", LocalSendDeviceInfo::new("receiver", "Receiver", 0),
            ).unwrap();
            let mut peer = std::net::TcpStream::connect(receiver.addr).unwrap();
            peer.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
            let start = Instant::now();
            if offline {
                guard.set_pure_offline(true);
            } else {
                receiver.stop();
            }
            assert!(start.elapsed() < Duration::from_millis(500));
            assert!(std::net::TcpStream::connect(receiver.addr).is_err());
            match peer.read(&mut [0]) {
                Ok(0) => {}
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
                result => panic!("peer still open: {result:?}"),
            }
        }
    }

    #[test]
    fn silent_connections_time_out_and_release_receiver_slots() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        let guard = OfflineGuard::new(false);
        let receiver = LocalSendTransport::start_receiver_with_timeout(
            &guard,
            "127.0.0.1:0",
            LocalSendDeviceInfo::new("receiver", "Receiver", 0),
            Duration::from_millis(100),
        )
        .unwrap();
        let mut silent: Vec<_> = (0..4)
            .map(|_| TcpStream::connect(receiver.addr).unwrap())
            .collect();
        // Queue the normal request behind all four silent peers.
        let start = Instant::now();
        let mut peer = TcpStream::connect(receiver.addr).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        peer.write_all(b"POST /api/vitral/v1/clipboard HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        let mut reply = String::new();
        peer.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 403 "), "{reply}");
        assert!(start.elapsed() < Duration::from_secs(1));
        for stream in &mut silent {
            stream
                .set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        }
    }

    #[test]
    fn clipboard_endpoint_authenticates_and_enforces_offline() {
        let guard = OfflineGuard::new(false);
        let receiver = LocalSendTransport::start_receiver(
            &guard,
            "127.0.0.1:0",
            LocalSendDeviceInfo::new("receiver", "Receiver", 0),
        )
        .unwrap();
        let key = "shared-clipboard-key";
        receiver.clipboard.lock().sync_key = Some(key.into());
        let url = receiver.base_url();
        let entry = clipboard_entry();
        let send = |guard, key| {
            network_runtime()
                .unwrap()
                .block_on(LocalSendTransport::push_clipboard_to_peer(guard, &url, &entry, key))
        };

        let wrong = send(&guard, "wrong-key").unwrap_err();
        assert!(wrong.to_string().contains("403"));
        assert!(receiver.clipboard.lock().entries.is_empty());
        let endpoint = format!("{url}/api/vitral/v1/clipboard");
        for (body, code) in [
            (b"plaintext".to_vec(), 403),
            (vec![0; MAX_CLIPBOARD_BODY_BYTES + 1], 413),
        ] {
            let request = localsend_http_client()
                .unwrap()
                .post(&endpoint)
                .body(body)
                .timeout(Duration::from_secs(2));
            let error = run_localsend_http(
                &guard,
                "localsend_clipboard_test",
                send_localsend_request(request),
            )
            .unwrap_err();
            assert_eq!(
                error,
                VitralError::Io(format!("LocalSend HTTP error status {code}"))
            );
        }

        let image = ClipboardEntry { kind: ClipboardKind::Image, ..entry.clone() };
        let error = network_runtime().unwrap().block_on(LocalSendTransport::push_clipboard_to_peer(&guard,&url,&image,key)).unwrap_err();
        assert!(error.to_string().contains("400"));
        assert!(receiver.clipboard.lock().entries.is_empty());
        for invalid in [
            ClipboardEntry { mime_type:"IMAGE/PNG".into(),..entry.clone() },
            ClipboardEntry { content:String::new(),..entry.clone() },
            ClipboardEntry { kind:ClipboardKind::Html,..entry.clone() },
        ] {
            let error = network_runtime().unwrap().block_on(LocalSendTransport::push_clipboard_to_peer(&guard,&url,&invalid,key)).unwrap_err();
            assert!(error.to_string().contains("400"));
        }
        send(&guard, key).unwrap();
        assert_eq!(
            receiver.clipboard.lock().entries.as_slice(),
            std::slice::from_ref(&entry)
        );
        guard.set_pure_offline(true);
        assert!(matches!(
            send(&guard, key),
            Err(VitralError::PureOfflineViolation(_))
        ));
        assert!(std::net::TcpStream::connect(receiver.addr).is_err());
        assert_eq!(receiver.clipboard.lock().entries, [entry]);
    }

    #[test]
    fn clipboard_plain_text_fanout_preserves_legacy_endpoint() {
        let key = "legacy-compatible-key";
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let sender = VitralCore::init(
            &serde_json::json!({
                "sync_key":key,"clipboard_lan_friends":[format!("http://{}",server.server_addr())],
            })
            .to_string(),
        )
        .unwrap();
        let worker = std::thread::spawn(move || {
            let mut paths = Vec::new();
            for _ in 0..3 {
                let mut request = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let path = request.url().to_owned();
                let mut body = Vec::new();
                request.as_reader().read_to_end(&mut body).unwrap();
                let plain = decrypt_envelope(&body, Some(key)).unwrap();
                assert_eq!(
                    plain.starts_with(b"VCIP1"),
                    path.ends_with("clipboard-item")
                );
                paths.push(path);
                request.respond(tiny_http::Response::empty(204)).unwrap();
            }
            paths
        });
        // Wait for each fanout before starting the next so request order is meaningful.
        for (timestamp_ms, content, html_content) in [
            (1, "plain".into(), None),
            (2, "rich".into(), Some("<b>rich</b>".into())),
            (3, "a".repeat(MAX_CLIPBOARD_BODY_BYTES), None),
        ] {
            let (kind, mime_type) = if html_content.is_some() {
                (ClipboardKind::Html, "text/html".into())
            } else {
                (ClipboardKind::Text, "text/plain".into())
            };
            sender.clipboard_push_local(ClipboardPayload {
                kind,
                content,
                html_content,
                timestamp_ms,
                mime_type,
                ..Default::default()
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if sender.sync_status().last_lan_sync_ms >= timestamp_ms {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            // Clear the per-send result so the next iteration awaits its own completion.
            sender.sync.lock().last_lan_sync_ms = 0;
        }
        assert_eq!(
            worker.join().unwrap(),
            [
                "/api/localsend/v2/vitral-clipboard",
                "/api/localsend/v2/vitral-clipboard-item",
                "/api/localsend/v2/vitral-clipboard-item",
            ]
        );
    }

    #[test]
    fn clipboard_image_friend_loopback_and_tampered_sha() {
        let key = "image-loopback-key";
        let root = std::env::temp_dir().join(format!("vitral-lan-image-{}", std::process::id()));
        let receiver = VitralCore::init(
            &serde_json::json!({
                "device_id":"image-receiver", "data_dir":root.join("receiver"), "sync_key":key,
            })
            .to_string(),
        )
        .unwrap();
        let url = receiver_url(&receiver);
        let sender = VitralCore::init(&serde_json::json!({
            "device_id":"image-sender", "data_dir":root.join("sender"), "sync_key":key,
            "clipboard_lan_friends":[url.trim_start_matches("http://")],
        }).to_string()).unwrap();
        let mut seed = 42u32;
        let image = image::RgbaImage::from_fn(400, 400, |_, _| {
            let mut pixel = [0; 4];
            for channel in &mut pixel {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *channel = seed as u8;
            }
            image::Rgba(pixel)
        });
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        assert!(png.len() > 256 * 1024);
        let sent = sender
            .clipboard_push_image(
                None,
                Some(&png),
                Some("image.png".into()),
                None,
                Some(20),
                false,
            )
            .unwrap();
        let entry = sent.ring[0].clone();
        let deadline = Instant::now() + Duration::from_secs(10);
        while receiver.clipboard_lan_revision() == 0 {
            assert!(Instant::now() < deadline, "image never reached friend");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            receiver
                .lan_session
                .lock()
                .as_ref()
                .unwrap()
                .receiver
                .clipboard
                .lock()
                .entries
                .len(),
            1
        );
        assert_eq!(
            receiver.quick_paste_state().current_copy,
            Some(entry.clone())
        );
        assert_eq!(receiver.clipboard_state().ring, std::slice::from_ref(&entry));
        let sha = &entry.media.as_ref().unwrap().sha256;
        assert_eq!(
            receiver
                .clipboard_blob_store()
                .unwrap()
                .read_blob(sha)
                .unwrap(),
            Some(png.clone())
        );
        receiver.clipboard_pin(&entry.id, Some("img")).unwrap();
        receiver
            .clipboard_set_group(&entry.id, Some("images"))
            .unwrap();
        let revision = receiver.clipboard_lan_revision();
        let changes = receiver.sync.lock().clipboard_changes.clone();
        let promoted = sender.clipboard_promote(&entry.id).unwrap();
        assert_ne!(promoted.id,entry.id);
        let deadline = Instant::now() + Duration::from_secs(10);
        while receiver.clipboard_lan_revision() == revision {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let received = receiver.quick_paste_state().current_copy.unwrap();
        assert_eq!(received.id,promoted.id);
        let ring = receiver.clipboard_state().ring;
        assert_eq!(ring.len(), 1);
        assert_eq!(ring[0].id, entry.id);
        assert!(ring[0].timestamp_ms < received.timestamp_ms);
        assert_eq!(receiver.sync.lock().clipboard_changes, changes);
        assert!(ring[0].pinned);
        assert_eq!(ring[0].shortcut_code.as_deref(), Some("img"));
        assert_eq!(ring[0].group.as_deref(), Some("images"));
        assert!(!receiver.on_ime_open().candidate_visible);
        let mut tampered = entry;
        tampered.media.as_mut().unwrap().sha256 = "0".repeat(64);
        let error = network_runtime()
            .unwrap()
            .block_on(LocalSendTransport::push_clipboard_item_to_peer(
                &sender.offline_guard,
                &url,
                &tampered,
                Some(&png),
                key,
            ))
            .unwrap_err();
        assert!(error.to_string().contains("422"));
        drop(sender);
        drop(receiver);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn friend_urls_validate_and_discovery_falls_back_from_occupied_port() {
        assert_eq!(normalize_friend_url("host").unwrap(), "http://host:53317");
        assert_eq!(normalize_friend_url("host:80").unwrap(), "http://host:80");
        assert_eq!(
            normalize_friend_url("http://[::1]").unwrap(),
            "http://[::1]:53317"
        );
        for url in [
            "https://host",
            "http://host/path",
            "http://user@host",
            "http://host?x",
            "host:bad",
        ] {
            assert!(normalize_friend_url(url).is_err(), "{url}");
        }
        let guard = OfflineGuard::new(false);
        let occupied = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let session =
            DiscoverySession::start_on_port(&guard, "fallback", "Fallback", None, Some(port))
                .unwrap();
        assert_ne!(session.receiver.port(), port);
    }

    #[test]
    fn clipboard_push_reaches_known_lan_peer_without_webdav() {
        let key = "shared-clipboard-key";
        let receiver = VitralCore::init(
            &serde_json::json!({
                "device_id": "receiver", "sync_key": key
            })
            .to_string(),
        )
        .unwrap();
        let url = receiver_url(&receiver);
        let since = receiver.sync_event_seq();
        let sender = VitralCore::init(
            &serde_json::json!({
                "device_id": "sender", "sync_key": key,
                "known_devices": [{
                    "device_id": "receiver", "device_name": "Receiver", "tier": "lan",
                    "lan_online": true, "localsend_url": url
                }]
            })
            .to_string(),
        )
        .unwrap();
        let expected = clipboard_entry();
        sender.clipboard_push(ClipboardPayload {
            id: Some(expected.id.clone()),
            content: expected.content.clone(),
            mime_type: expected.mime_type.clone(),
            source_device: String::new(),
            timestamp_ms: expected.timestamp_ms,
            ..Default::default()
        });
        let seq = crate::commands::execute(&receiver, "sync-wait-event",
            &serde_json::json!({"since_seq":since, "timeout_ms":2000})).unwrap();
        assert!(seq.as_u64().unwrap() > since);
        assert_eq!(receiver.poll_clipboard_fast().unwrap().current_copy, Some(expected.clone()));
        assert_eq!(receiver.clipboard_state().ring,[expected]);
    }


}

#[cfg(test)]
#[cfg(feature = "experimental-extensions")]
mod continuum_tests {
    use super::*;
    use crate::continuum::{ContinuumCapability, ContinuumEvent, ContinuumSessionState, EditorBinding};

    #[test]
    fn continuum_http_authentication_isolated_from_clipboard_and_localsend() {
        let guard = OfflineGuard::new(false);
        let receiver = LocalSendTransport::start_receiver(
            &guard, "127.0.0.1:0", LocalSendDeviceInfo::new("pc", "Computer", 0),
        ).unwrap();
        let url = receiver.base_url();
        let now = RetentionEngine::now_epoch_ms();
        let mut m = receiver.try_continuum().unwrap();
        let challenge = m.create_pairing_challenge(now).unwrap();
        let grant = m.accept_pairing(&challenge,"phone","Phone",
            vec![ContinuumCapability::VoiceMic,ContinuumCapability::DraftHandoff],now).unwrap();
        let binding = EditorBinding{editor_id:"doc".into(),editor_epoch:4,app_id:"editor".into(),is_sensitive:false};
        let id = m.open_session(binding.clone(),"phone",ContinuumCapability::VoiceMic,60_000,now,false).unwrap().session_id;
        let draft_session = m.open_session(binding,"phone",ContinuumCapability::DraftHandoff,60_000,now,false).unwrap().session_id;
        let msg = ContinuumPayload::PreviewText{text:"hello".into(),revision:1,stable_prefix:"he".into()};
        let send = |peer, seq| LocalSendTransport::send_continuum_message(&guard,&url,peer,&id,seq,&msg);
        assert!(send(&grant,1).unwrap_err().to_string().contains("503"));
        drop(m);
        receiver.clipboard.lock().sync_key = Some("a".repeat(64));
        let mut wrong = grant.clone();
        wrong.shared_secret_hex = "a".repeat(64);
        assert!(send(&wrong,1).unwrap_err().to_string().contains("403"));
        let packet = grant.seal_message(&id,1,&msg).unwrap();
        let agent:ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2))).build().into();
        for path in [DRAFT_PATH, "/api/localsend/v2/continuum", "/api/vitral/v1/clipboard"] {
            assert!(agent.post(format!("{url}{path}")).send(packet.as_slice()).is_err());
        }
        assert!(matches!(
            agent.post(format!("{url}{CONTINUUM_PATH}")).send(vec![0;FRAME_LIMIT+1].as_slice()),
            Err(ureq::Error::StatusCode(413))
        ));
        send(&grant,1).unwrap();
        assert!(send(&grant,1).unwrap_err().to_string().contains("403"));
        let mut m = receiver.try_continuum().unwrap();
        assert!(matches!(m.take_events(now).as_slice(),[ContinuumEvent::Message {seq:1,..}]));
        drop(m);
        let offer = ContinuumPayload::FinalOffer {commit_id:"one".into(),text:"hello".into(),revision:1};
        LocalSendTransport::send_continuum_message(&guard,&url,&grant,&id,2,&offer).unwrap();
        let draft = DraftHandoff{draft_id:"draft".into(),revision:1,base_revision:0,owner_device:"phone".into(),
            text:"草稿".into(),locked_spans:vec![],language:"zh".into(),updated_at_ms:now,expires_at_ms:now+60_000,conflict_copy:None};
        LocalSendTransport::send_draft_handoff(&guard,&url,&grant,&draft_session,1,&draft).unwrap();
        assert!(receiver.clipboard.lock().entries.is_empty());
        let mut m = receiver.try_continuum().unwrap();
        assert_eq!(m.session(&id).unwrap().state, ContinuumSessionState::OfferReady);
        assert_eq!(m.accept_offer(&id,"one","doc",4).unwrap(),"hello");
        assert_eq!(m.take_draft_handoff("draft",1,now).unwrap().text,"草稿");
        drop(m);
        guard.set_pure_offline(true);
        assert!(matches!(send(&grant,3),Err(VitralError::PureOfflineViolation(_))));
        assert!(receiver.try_continuum().is_none());
    }

}
