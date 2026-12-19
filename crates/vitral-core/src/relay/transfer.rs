use crate::{
    offline_guard::OfflineGuard, sync::MAX_RELAY_FILE_BYTES, TransferStatus, VitralCore,
    VitralError,
};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

#[derive(Clone, Copy)]
pub(crate) enum Source<'a> {
    File(&'a Path),
    Bytes(&'a [u8]),
}

impl<'a> Source<'a> {
    pub fn parse(
        device: &str,
        data: &'a str,
        is_file: bool,
    ) -> Result<(Self, &'a str), VitralError> {
        if device.trim().is_empty() || data.is_empty() {
            return Err(VitralError::InvalidArgument(
                "device_id and path_or_text must be non-empty".into(),
            ));
        }
        if is_file {
            let path = Path::new(data);
            Ok((
                Self::File(path),
                path.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("payload.bin"),
            ))
        } else {
            Ok((Self::Bytes(data.as_bytes()), "note.txt"))
        }
    }

    pub fn size(self) -> Result<u64, VitralError> {
        let size = match self {
            Self::Bytes(data) => data.len() as u64,
            Self::File(path) => {
                let meta = path.metadata().map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => {
                        VitralError::NotFound(format!("relay file not found: {}", path.display()))
                    }
                    _ => super::io(e),
                })?;
                if !meta.is_file() {
                    return Err(VitralError::InvalidArgument(
                        "expected a regular file".into(),
                    ));
                }
                meta.len()
            }
        };
        if size > MAX_RELAY_FILE_BYTES {
            return Err(VitralError::InvalidArgument(
                "relay file exceeds 8 GiB".into(),
            ));
        }
        Ok(size)
    }

    pub fn open(self) -> Result<Box<dyn Read + Send + 'a>, VitralError> {
        Ok(match self {
            Self::File(path) => Box::new(std::fs::File::open(path).map_err(super::io)?),
            Self::Bytes(data) => Box::new(data),
        })
    }
}

#[derive(Default, Serialize)]
struct Progress {
    #[serde(skip)]
    background_auto: bool,
    #[serde(skip)]
    receiving_file: bool,
    device_id: String,
    file_name: String,
    transport: &'static str,
    state: &'static str,
    bytes_done: u64,
    #[serde(skip)]
    in_flight: Option<Arc<AtomicU64>>,
    bytes_total: u64,
    chunks_done: u32,
    chunks_total: u32,
    transfer_status: Option<TransferStatus>,
    received_count: usize,
    error: Option<String>,
}

impl Progress {
    fn is_silent_background_poll(&self) -> bool {
        self.background_auto
            && !self.receiving_file
            && self.received_count == 0
            && self.bytes_total == 0
            && self.file_name.is_empty()
    }
}

pub(crate) struct Transfer {
    id: String,
    direction: &'static str,
    pub guard: OfflineGuard,
    // Cleanup can ignore user cancellation, never the physical offline gate.
    pub cleanup_guard: OfflineGuard,
    cancelled: Arc<AtomicBool>,
    progress: Mutex<Progress>,
}

impl Transfer {
    pub fn new(guard: &OfflineGuard) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        Self {
            id: String::new(),
            direction: "",
            guard: guard.scoped(cancelled.clone()),
            cleanup_guard: guard.clone(),
            cancelled,
            progress: Mutex::new(Progress {
                state: "running",
                ..Default::default()
            }),
        }
    }

    pub fn is_user_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn is_background_poll(&self) -> bool {
        self.progress.lock().background_auto
    }

    pub fn check(&self) -> Result<(), VitralError> {
        self.guard.require_online("relay transfer")
    }

    pub fn begin(&self, transport: &'static str, size: u64, chunks: u32) {
        let mut p = self.progress.lock();
        p.transport = transport;
        p.bytes_done = 0;
        p.in_flight = None;
        p.chunks_done = 0;
        p.bytes_total = size;
        p.chunks_total = chunks;
    }

    pub fn receiving(&self, device: &str, name: &str) {
        let mut p = self.progress.lock();
        p.receiving_file = true;
        p.device_id = device.into();
        p.file_name = name.into();
    }

    pub fn received(&self) {
        let mut p = self.progress.lock();
        p.received_count += 1;
        p.transfer_status = Some(TransferStatus::Received);
    }

    // Each retry reports against the last verified boundary. A late HTTP
    // body poll cannot change the progress of a subsequent chunk.
    pub fn track_chunk(&self) -> Arc<AtomicU64> {
        let counter = Arc::new(AtomicU64::new(0));
        self.progress.lock().in_flight = Some(counter.clone());
        counter
    }

    pub fn advance(&self, done: u64, chunks: u32) {
        let mut p = self.progress.lock();
        p.in_flight = None;
        p.bytes_done = done;
        p.chunks_done = chunks;
    }

    fn started(&self) -> Value {
        json!({"task_id": self.id, "direction": self.direction, "state":"running"})
    }
}

#[derive(Default)]
pub(crate) struct TransferTasks(Mutex<VecDeque<Arc<Transfer>>>);

impl TransferTasks {
    pub fn status(&self, id: Option<&str>) -> Value {
        let tasks: Vec<_> = self
            .0
            .lock()
            .iter()
            .rev()
            .filter(|t| id.is_none_or(|id| t.id == id))
            .filter_map(|t| {
                let progress = t.progress.lock();
                if id.is_none()
                    && progress.state == "running"
                    && progress.is_silent_background_poll()
                {
                    return None;
                }
                let mut value = json!(*progress);
                if let Some(counter) = &progress.in_flight {
                    let sent = counter
                        .load(Ordering::Relaxed)
                        .min(crate::sync::RELAY_CHUNK_SIZE as u64);
                    value["bytes_done"] =
                        json!((progress.bytes_done + sent).min(progress.bytes_total));
                }
                value["task_id"] = json!(t.id);
                value["direction"] = json!(t.direction);
                Some(value)
            })
            .collect();
        json!({"tasks":tasks})
    }

    pub fn cancel(&self, id: &str) -> bool {
        self.0.lock().iter().any(|t| {
            t.id == id
                && t.progress.lock().state == "running"
                && !t.cancelled.swap(true, Ordering::AcqRel)
        })
    }

    fn finish(&self, task: &Arc<Transfer>, result: Result<Option<TransferStatus>, VitralError>) {
        let mut tasks = self.0.lock();
        // Order history by completion, even when a long upload finishes last.
        tasks.retain(|other| !Arc::ptr_eq(other, task));
        {
            let mut p = task.progress.lock();
            p.in_flight = None;
            let cancelled = task.is_user_cancelled()
                || matches!(result, Err(VitralError::PureOfflineViolation(_)));
            match result {
                Ok(status) => {
                    p.state = "completed";
                    p.transfer_status = status.or(p.transfer_status);
                    if p.background_auto && p.received_count == 0 && p.bytes_total == 0 {
                        return;
                    }
                }
                Err(_) if cancelled => {
                    p.state = "cancelled";
                    if p.is_silent_background_poll() {
                        return;
                    }
                }
                Err(error) => {
                    p.state = "failed";
                    let message = error.to_string();
                    if p.is_silent_background_poll() {
                        eprintln!("Vitral: relay background poll: {message}");
                        return;
                    }
                    p.error = Some(message);
                }
            }
        }
        tasks.push_back(task.clone());
        let mut done = tasks
            .iter()
            .filter(|t| t.progress.lock().state != "running");
        if done.clone().count() > 32 {
            let oldest = done.next().unwrap().clone();
            tasks.retain(|t| !Arc::ptr_eq(t, &oldest));
        }
    }
}

impl VitralCore {
    pub(crate) fn start_transfer(
        &self,
        send: Option<(&str, &str, bool)>,
    ) -> Result<Value, VitralError> {
        self.spawn_transfer(send, false)
    }

    pub(crate) fn start_background_poll(&self) -> Result<Value, VitralError> {
        self.spawn_transfer(None, true)
    }

    fn spawn_transfer(
        &self,
        send: Option<(&str, &str, bool)>,
        background_poll: bool,
    ) -> Result<Value, VitralError> {
        let mut transfer = Transfer::new(&self.offline_guard);
        transfer.progress.get_mut().background_auto = background_poll;
        transfer.check()?;
        let send = if let Some((device, data, is_file)) = send {
            let (source, name) = Source::parse(device, data, is_file)?;
            transfer.direction = "upload";
            transfer.receiving(device, name);
            transfer.begin("", source.size()?, 0);
            Some((device.to_owned(), data.to_owned(), is_file))
        } else {
            transfer.direction = "download";
            None
        };
        let mut tasks = self.relay_tasks.0.lock();
        if send.is_none() {
            let retry_deferred =
                !background_poll && !self.relay_inbox.lock().deferred_auto_downloads.is_empty();
            for t in tasks.iter().rev().filter(|t| t.direction == "download") {
                let mut p = t.progress.lock();
                if p.state != "running" {
                    continue;
                }
                if !background_poll {
                    // A cancelling poll or one that skipped deferred files needs a fresh retry.
                    if t.is_user_cancelled() || (p.background_auto && retry_deferred) {
                        continue;
                    }
                    p.background_auto = false;
                }
                return Ok(t.started());
            }
        }
        let mut random = [0; 16];
        getrandom::getrandom(&mut random).map_err(|e| VitralError::Internal(e.to_string()))?;
        transfer.id = format!("tr_{:032x}", u128::from_be_bytes(random));
        let task = Arc::new(transfer);
        let worker = task.clone();
        let core = Self {
            shared: self.shared.clone(),
            worker: true,
        };
        std::thread::Builder::new()
            .name("vitral-relay".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some((device, data, file)) = send {
                        core.send_tracked(&worker, &device, &data, file)
                            .map(|r| Some(r.transfer_status))
                    } else {
                        core.receive_staged(&worker).map(|_| None)
                    }
                }))
                .unwrap_or_else(|_| Err(VitralError::Internal("relay worker panicked".into())));
                core.relay_tasks.finish(&worker, result);
            })
            .map_err(super::io)?;
        let started = task.started();
        tasks.push_back(task);
        Ok(started)
    }
}
