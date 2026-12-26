use super::*;
use crate::download_path::{default_dir, safe_name};
use crate::offline_guard::OfflineGuard;
use crate::ret::RetentionEngine;
use parking_lot::Condvar;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

fn random_id() -> Result<String, VitralError> {
    let mut bytes = [0; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| VitralError::Internal(e.to_string()))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

#[derive(PartialEq, Eq)]
enum Target {
    Upload,
    Directory(PathBuf),
    SaveAs(PathBuf),
    Descriptor,
}

#[derive(Default)]
struct Progress {
    state: &'static str,
    bytes_done: u64,
    error_code: Option<&'static str>,
    error: Option<String>,
    local_path: Option<String>,
    local_uri: Option<String>,
    in_flight: Option<Arc<AtomicU64>>,
    committing: bool,
}

pub(crate) struct Transfer {
    task_id: String,
    id: String,
    file_name: String,
    bytes_total: u64,
    target: Target,
    pub guard: OfflineGuard,
    pub cleanup_guard: OfflineGuard,
    cancelled: Arc<AtomicBool>,
    progress: Mutex<Progress>,
}

impl Transfer {
    pub fn new(guard: &OfflineGuard) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        Self {
            task_id: String::new(),
            id: String::new(),
            file_name: String::new(),
            bytes_total: 0,
            target: Target::Upload,
            guard: guard.scoped(cancelled.clone()),
            cleanup_guard: guard.clone(),
            cancelled,
            progress: Mutex::new(Progress {
                state: "running",
                ..Default::default()
            }),
        }
    }

    pub fn check(&self) -> Result<(), VitralError> {
        self.guard.require_online("filebox transfer")
    }

    // Do not acknowledge cancellation after the final rename or publication has begun.
    pub fn begin_commit(&self) -> Result<(), VitralError> {
        let mut progress = self.progress.lock();
        self.check()?;
        progress.committing = true;
        Ok(())
    }

    pub fn track_chunk(&self) -> Arc<AtomicU64> {
        let counter = Arc::new(AtomicU64::new(0));
        self.progress.lock().in_flight = Some(counter.clone());
        counter
    }

    pub fn advance(&self, done: u64) {
        let mut p = self.progress.lock();
        p.in_flight = None;
        p.bytes_done = done;
    }

    fn direction(&self) -> &'static str {
        if self.target == Target::Upload {
            "upload"
        } else {
            "download"
        }
    }

    fn started(&self) -> Value {
        json!({"task_id":self.task_id,"id":self.id,"direction":self.direction(),"state":"running"})
    }

    fn status(&self) -> Value {
        let p = self.progress.lock();
        let sent = p.in_flight.as_ref().map_or(0, |counter| {
            counter.load(Ordering::Relaxed).min(CHUNK_SIZE as u64)
        });
        json!({
            "task_id":self.task_id, "id":self.id, "direction":self.direction(), "state":p.state,
            "file_name":self.file_name, "bytes_total":self.bytes_total,
            "bytes_done":(p.bytes_done + sent).min(self.bytes_total),
            "error_code":p.error_code, "error":p.error,
            "local_path":p.local_path, "local_uri":p.local_uri,
        })
    }

    fn finish(&self, result: Result<Option<String>, VitralError>) {
        let mut p = self.progress.lock();
        p.in_flight = None;
        match result {
            Ok(path) => {
                p.state = "completed";
                p.local_path = path;
            }
            Err(error) => {
                let cancelled = self.cancelled.load(Ordering::Acquire);
                p.state = if cancelled || matches!(error, VitralError::PureOfflineViolation(_)) {
                    "cancelled"
                } else {
                    "failed"
                };
                p.error_code = Some(match error {
                    _ if cancelled => "cancelled",
                    VitralError::PureOfflineViolation(_) => "offline",
                    VitralError::Io(_) => "io",
                    VitralError::Integrity(_) => "integrity",
                    VitralError::NotFound(_) => "not_found",
                    VitralError::InvalidArgument(_) => "invalid_argument",
                    _ => "internal",
                });
                p.error = Some(error.to_string());
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Tasks {
    entries: Mutex<VecDeque<Arc<Transfer>>>,
    active: Mutex<usize>,
    available: Condvar,
}

struct Slot<'a>(&'a Tasks);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.active.lock() -= 1;
        self.0.available.notify_all();
    }
}

impl Tasks {
    fn acquire(&self, task: &Transfer) -> Result<Slot<'_>, VitralError> {
        let mut active = self.active.lock();
        loop {
            task.check()?;
            if *active < 3 {
                *active += 1;
                return Ok(Slot(self));
            }
            self.available.wait(&mut active);
        }
    }

    pub(super) fn uploading(&self, id: &str) -> bool {
        self.entries.lock().iter().any(|t| {
            t.id == id && t.target == Target::Upload && t.progress.lock().state == "running"
        })
    }

    fn wake_cancelled(&self) {
        // Synchronize with the check immediately before wait.
        let _active = self.active.lock();
        self.available.notify_all();
    }

    pub fn status(&self, id: Option<&str>) -> Value {
        let tasks: Vec<_> = self
            .entries
            .lock()
            .iter()
            .rev()
            .filter(|task| id.is_none_or(|id| task.task_id == id))
            .map(|task| task.status())
            .collect();
        json!({"tasks": tasks})
    }

    pub fn cancel(&self, task_id: &str) -> bool {
        let cancelled = self
            .entries
            .lock()
            .iter()
            .filter(|t| t.task_id == task_id)
            .any(|t| {
                let p = t.progress.lock();
                p.state == "running" && !p.committing && !t.cancelled.swap(true, Ordering::AcqRel)
            });
        if cancelled {
            self.wake_cancelled();
        }
        cancelled
    }

    pub(super) fn reset(&self) {
        for t in self.entries.lock().drain(..) {
            if !t.progress.lock().committing {
                t.cancelled.store(true, Ordering::Release);
            }
        }
        self.wake_cancelled();
    }

    pub(super) fn record_local(&self, id: &str, path: Option<String>, uri: Option<String>) {
        for t in self.entries.lock().iter().rev().filter(|t| t.id == id) {
            let mut p = t.progress.lock();
            if p.state == "completed" {
                p.local_path = path;
                p.local_uri = uri;
                break;
            }
        }
    }

    fn finish(&self, task: &Arc<Transfer>, result: Result<Option<String>, VitralError>) {
        let mut tasks = self.entries.lock();
        let Some(index) = tasks.iter().position(|t| Arc::ptr_eq(t, task)) else {
            return;
        };
        tasks.remove(index);
        task.finish(result);
        tasks.push_back(task.clone());
        let mut done = tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.progress.lock().state != "running");
        if done.clone().count() > 32 {
            let oldest = done.next().unwrap().0;
            tasks.remove(oldest);
        }
    }
}

impl VitralCore {
    fn start_filebox_task(
        &self,
        cfg: DavConfig,
        meta: Meta,
        target: Target,
        run: impl FnOnce(&VitralCore, &Transfer, &DavConfig, Meta) -> Result<Option<String>, VitralError>
            + Send
            + 'static,
    ) -> Result<Value, VitralError> {
        let _cache = self.filebox_cache(&cfg)?;
        let mut tasks = self.filebox.tasks.entries.lock();
        if matches!(target, Target::Directory(_) | Target::SaveAs(_)) {
            if let Some(task) = tasks.iter().find(|t| {
                t.id == meta.id
                    && t.target == target
                    && t.progress.lock().state == "running"
                    && !t.cancelled.load(Ordering::Acquire)
            }) {
                return Ok(task.started());
            }
        }
        let task = Arc::new(Transfer {
            task_id: random_id()?,
            id: meta.id.clone(),
            file_name: meta.file_name.clone(),
            bytes_total: meta.size_bytes,
            target,
            ..Transfer::new(&self.offline_guard)
        });
        task.check()?;
        let worker = task.clone();
        let core = Self {
            shared: self.shared.clone(),
            worker: true,
        };
        std::thread::Builder::new()
            .name("vitral-filebox".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _slot = core.filebox.tasks.acquire(&worker)?;
                    run(&core, &worker, &cfg, meta)
                }))
                .unwrap_or_else(|_| Err(VitralError::Internal("filebox worker panicked".into())));
                core.filebox.tasks.finish(&worker, result);
            })
            .map_err(io)?;
        let started = task.started();
        tasks.push_back(task);
        Ok(started)
    }

    pub(crate) fn filebox_upload_path(&self, path: &str) -> Result<Value, VitralError> {
        let path = Path::new(path);
        let stat = path.metadata().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => VitralError::NotFound("找不到要上传的文件".into()),
            _ => io(e),
        })?;
        if !stat.is_file() {
            return Err(VitralError::InvalidArgument("请选择普通文件".into()));
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned();
        self.upload_file(
            File::open(path).map_err(io)?,
            name,
            stat.len(),
            Some(path.display().to_string()),
        )
    }

    pub fn filebox_upload_file(
        &self,
        file: File,
        name: String,
        size: u64,
    ) -> Result<Value, VitralError> {
        self.upload_file(file, name, size, None)
    }

    fn upload_file(
        &self,
        file: File,
        name: String,
        size: u64,
        path: Option<String>,
    ) -> Result<Value, VitralError> {
        let cfg = self.filebox_config()?;
        if size > MAX_SIZE || name.trim().is_empty() || name.len() > META_LIMIT {
            return Err(VitralError::InvalidArgument(
                "文件名无效或文件超过 8 GiB".into(),
            ));
        }
        let sync = self.sync.lock();
        let meta = Meta {
            version: 1,
            id: random_id()?,
            file_name: name,
            size_bytes: size,
            sha256: String::new(),
            sender_device_id: sync.device_id.clone(),
            sender_device_name: sync.device_name.clone(),
            created_at_ms: RetentionEngine::now_epoch_ms(),
        };
        drop(sync);
        self.start_filebox_task(
            cfg,
            meta,
            Target::Upload,
            move |core, task, cfg, mut meta| {
                let client = KoofrDavClient::connect(&task.guard, cfg)?;
                chunks::upload_from_reader(task, &client, file, &mut meta)?;
                let mut cache = core.filebox_cache(cfg)?;
                cache.items.insert(
                    meta.id.clone(),
                    Item {
                        meta,
                        local_path: path.clone(),
                        local_uri: None,
                    },
                );
                core.persist_committed_filebox(&cache);
                Ok(path)
            },
        )
    }

    pub(crate) fn filebox_download_path(
        &self,
        id: &str,
        dir: Option<PathBuf>,
        save_as: Option<PathBuf>,
    ) -> Result<Value, VitralError> {
        let target = match (dir, save_as) {
            (None, None) => Target::Directory(default_dir().map_err(VitralError::Io)?),
            (Some(dir), None) if !dir.as_os_str().is_empty() => Target::Directory(dir),
            (None, Some(path)) if path.file_name().is_some() => Target::SaveAs(path),
            _ => {
                return Err(VitralError::InvalidArgument(
                    "请选择一个有效的下载位置".into(),
                ))
            }
        };
        self.download_file(id, target, None)
    }

    pub fn filebox_download_file(&self, id: &str, file: File) -> Result<Value, VitralError> {
        self.download_file(id, Target::Descriptor, Some(file))
    }

    fn download_file(
        &self,
        id: &str,
        target: Target,
        file: Option<File>,
    ) -> Result<Value, VitralError> {
        let cfg = self.filebox_config()?;
        let meta = self.filebox_cache(&cfg)?.item(id)?.meta.clone();
        self.start_filebox_task(cfg, meta, target, move |core, task, cfg, meta| {
            let client = KoofrDavClient::connect(&task.guard, cfg)?;
            if let Some(mut file) = file {
                let regular = file.metadata().map_err(io)?.is_file();
                if regular {
                    file.seek(SeekFrom::Start(0)).map_err(io)?;
                    file.set_len(0).map_err(io)?;
                }
                chunks::download_to_writer(task, &client, &meta, &mut file)?;
                if regular {
                    file.sync_all().map_err(io)?;
                }
                task.begin_commit()?;
                return Ok(None);
            }
            let path = download_to_path(task, &client, &meta)?;
            let mut cache = core.filebox_cache(cfg)?;
            if let Some(item) = cache.items.get_mut(&meta.id) {
                item.local_path = Some(path.clone());
                item.local_uri = None;
                core.persist_committed_filebox(&cache);
            }
            Ok(Some(path))
        })
    }
}

// Only constructed after create_new has succeeded; never unlink another writer's part.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn download_to_path(
    task: &Transfer,
    client: &KoofrDavClient,
    meta: &Meta,
) -> Result<String, VitralError> {
    let dir = match &task.target {
        Target::Directory(dir) => dir.as_path(),
        Target::SaveAs(path) => path
            .parent()
            .ok_or_else(|| VitralError::InvalidArgument("无效的保存路径".into()))?,
        _ => unreachable!(),
    };
    fs::create_dir_all(dir).map_err(io)?;
    let suffix = if matches!(task.target, Target::SaveAs(_)) {
        &task.task_id
    } else {
        &meta.id
    };
    let mut temp = dir.join(format!(".{suffix}.vitral.part"));
    let options = exclusive_options();
    let file = match options.open(&temp) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // A crashed process or a cancelling task may still own the usual path.
            temp = dir.join(format!(".{}.vitral.part", random_id()?));
            options.open(&temp).map_err(io)?
        }
        result => result.map_err(io)?,
    };
    let part = Part(temp);
    let mut file = file;
    chunks::download_to_writer(task, client, meta, &mut file)?;
    file.sync_all().map_err(io)?;
    drop(file);
    task.begin_commit()?;
    if let Target::SaveAs(path) = &task.target {
        fs::rename(&part.0, path).map_err(io)?;
        return Ok(path.display().to_string());
    }
    commit_unique(&part.0, dir, &safe_name(&meta.file_name))
        .map(|path| path.display().to_string())
        .map_err(io)
}

fn commit_unique(source: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    let (stem, extension) = name.rfind('.').map_or((name, ""), |i| name.split_at(i));
    for n in 0u64.. {
        let path = if n == 0 {
            dir.join(name)
        } else {
            dir.join(format!("{stem} ({n}){extension}"))
        };
        // Linking the verified inode fails atomically if another writer claimed this name.
        match fs::hard_link(source, &path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {}
        }
        // FAT and some remote filesystems lack links. Claim the name before copying.
        let mut output = match exclusive_options().open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let result = File::open(source)
            .and_then(|mut input| std::io::copy(&mut input, &mut output))
            .and_then(|_| output.sync_all());
        if let Err(e) = result {
            drop(output);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    unreachable!()
}

fn exclusive_options() -> fs::OpenOptions {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn linkless_source_is_copied_without_overwriting_or_leaving_partial_files() {
        let dir = std::env::temp_dir().join(random_id().unwrap());
        fs::create_dir(&dir).unwrap();
        let original = dir.join("name.txt");
        fs::write(&original, "original").unwrap();
        // procfs cannot be hard-linked to a normal download directory.
        let source = Path::new("/proc/self/status");
        let path = commit_unique(source, &dir, "name.txt").unwrap();
        assert_eq!(path, dir.join("name (1).txt"));
        assert!(fs::read(&path).unwrap().starts_with(b"Name:"));
        assert_eq!(fs::read(&original).unwrap(), b"original");
        assert!(commit_unique(&dir.join("missing"), &dir, "failure").is_err());
        assert!(!dir.join("failure").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn queued_transfer_can_cancel_while_all_slots_remain_occupied() {
        let tasks = Tasks::default();
        let task = Arc::new(Transfer::new(&OfflineGuard::new(false)));
        tasks.entries.lock().push_back(task.clone());
        let slots: Vec<_> = (0..3).map(|_| tasks.acquire(&task).unwrap()).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                tx.send(tasks.acquire(&task).is_err()).unwrap();
            });
            assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
            assert!(tasks.cancel(&task.task_id));
            assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
            drop(slots);
        });
    }
}
