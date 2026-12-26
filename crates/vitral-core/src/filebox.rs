mod transfer;

use crate::dav::{chunks, DavConfig, KoofrDavClient};
use crate::{local, sync, VitralCore, VitralError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};
pub(crate) use transfer::Transfer;

const CACHE: &str = "filebox-cache.json";
const META_LIMIT: usize = 64 * 1024;
const MAX_SIZE: u64 = 8 * 1024 * 1024 * 1024;
pub(crate) const CHUNK_SIZE: usize = 8 * 1024 * 1024;

pub(crate) fn io(error: std::io::Error) -> VitralError {
    VitralError::Io(error.to_string())
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn scope(cfg: Option<&DavConfig>) -> String {
    cfg.map_or_else(String::new, |cfg| {
        let key = sync::normalized_sync_key(cfg.sync_key.as_deref());
        sync::sha256_hex(
            json!([cfg.endpoint, cfg.root, cfg.username, key])
                .to_string()
                .as_bytes(),
        )
    })
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Meta {
    version: u8,
    pub id: String,
    file_name: String,
    pub size_bytes: u64,
    pub sha256: String,
    sender_device_id: String,
    sender_device_name: String,
    created_at_ms: u64,
}

impl Meta {
    pub fn chunk_count(&self) -> u32 {
        self.size_bytes.div_ceil(CHUNK_SIZE as u64).max(1) as u32
    }

    pub fn path(&self) -> String {
        format!("filebox/{}.meta.enc", self.id)
    }

    fn valid(&self, id: &str) -> bool {
        self.version == 1
            && valid_id(id)
            && self.id == id
            && !self.file_name.trim().is_empty()
            && self.size_bytes <= MAX_SIZE
            && crate::clip_media::is_valid_sha256(&self.sha256)
    }

    pub fn encode(&self, key: Option<&str>) -> Result<Vec<u8>, VitralError> {
        let data = serde_json::to_vec(self).map_err(|e| VitralError::Parse(e.to_string()))?;
        let blob = sync::encrypt_envelope_v2(&data, key, "filebox_meta", &self.id)?;
        if blob.len() > META_LIMIT {
            return Err(VitralError::InvalidArgument("文件信息超过 64 KiB".into()));
        }
        Ok(blob)
    }

    fn fetch(
        client: &KoofrDavClient,
        key: Option<&str>,
        id: &str,
    ) -> Result<Option<Self>, VitralError> {
        let path = format!("filebox/{id}.meta.enc");
        let Some(blob) = client.read_bytes_opt_bounded(&path, META_LIMIT)? else {
            return Ok(None);
        };
        let data = sync::decrypt_envelope_v2(&blob, key, "filebox_meta", id)?;
        let meta: Self =
            serde_json::from_slice(&data).map_err(|e| VitralError::Parse(e.to_string()))?;
        if !meta.valid(id) {
            return Err(VitralError::Integrity("无效的文件盒元信息".into()));
        }
        Ok(Some(meta))
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Item {
    meta: Meta,
    local_path: Option<String>,
    local_uri: Option<String>,
}

impl Item {
    fn view(self, device_id: &str) -> Value {
        let meta = self.meta;
        json!({
            "id": meta.id, "file_name": meta.file_name, "size_bytes": meta.size_bytes,
            "sha256": meta.sha256, "sender_device_id": meta.sender_device_id,
            "sender_device_name": meta.sender_device_name, "created_at_ms": meta.created_at_ms,
            "is_own": meta.sender_device_id == device_id,
            "local_path": self.local_path.filter(|p| Path::new(p).is_file()),
            "local_uri": self.local_uri,
        })
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Cache {
    scope: String,
    items: BTreeMap<String, Item>,
    #[serde(default)]
    initialized: bool,
    // Only historical IDs whose metadata could not be loaded need extra storage.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pending_baseline: HashSet<String>,
    #[serde(skip)]
    invalid: HashSet<String>,
    #[serde(skip)]
    arrivals: HashSet<String>,
    #[serde(skip)]
    last_cleanup: Option<Instant>,
}

impl Cache {
    fn item(&self, id: &str) -> Result<&Item, VitralError> {
        self.items
            .get(id)
            .ok_or_else(|| VitralError::NotFound("文件已移除，请刷新文件盒".into()))
    }
}

#[derive(Default)]
pub(crate) struct FileBox {
    cache: Mutex<Cache>,
    // Serialize remote listings with deletion. Local reads and transfers do not wait for DAV.
    listing: Mutex<()>,
    pub tasks: transfer::Tasks,
}

impl FileBox {
    pub fn load(dir: Option<&Path>, cfg: Option<&DavConfig>) -> Result<Self, VitralError> {
        let mut cache = match dir.map(|dir| local::load::<Cache>(dir, CACHE)).transpose() {
            Ok(cache) => cache.flatten().unwrap_or_default(),
            Err(VitralError::Parse(e)) => {
                eprintln!("Vitral: rebuilding filebox cache: {e}");
                Cache::default()
            }
            Err(e) => return Err(e),
        };
        cache.items.retain(|id, item| item.meta.valid(id));
        let result = Self {
            cache: Mutex::new(cache),
            ..Default::default()
        };
        result.reset(dir, cfg)?;
        Ok(result)
    }

    pub fn reset(&self, dir: Option<&Path>, cfg: Option<&DavConfig>) -> Result<(), VitralError> {
        let scope = scope(cfg);
        let mut cache = self.cache.lock();
        if scope != cache.scope {
            let empty = Cache {
                scope,
                ..Default::default()
            };
            if let Some(dir) = dir {
                local::save(dir, CACHE, &empty).map_err(io)?;
            }
            self.tasks.reset();
            *cache = empty;
        }
        Ok(())
    }
}

impl VitralCore {
    fn filebox_config(&self) -> Result<DavConfig, VitralError> {
        self.offline_guard.require_online("filebox")?;
        self.sync
            .lock()
            .dav_config
            .clone()
            .ok_or_else(|| VitralError::InvalidArgument("请先配置 WebDAV 地址".into()))
    }

    // Same lock order as apply_preferences. Never hold the sync lock across network or disk I/O here.
    fn filebox_cache(
        &self,
        cfg: &DavConfig,
    ) -> Result<parking_lot::MutexGuard<'_, Cache>, VitralError> {
        let sync = self.sync.lock();
        if scope(sync.dav_config.as_ref()) != scope(Some(cfg)) {
            return Err(VitralError::InvalidArgument(
                "同步配置已变更，请重试".into(),
            ));
        }
        Ok(self.filebox.cache.lock())
    }

    fn persist_committed_filebox(&self, cache: &Cache) {
        if let Err(e) = self.persist(CACHE, cache) {
            eprintln!("Vitral: failed to persist filebox cache after commit: {e}");
        }
    }

    pub(crate) fn filebox_list(&self) -> Vec<Value> {
        self.filebox_items(false)
    }

    pub(crate) fn filebox_items(&self, arrivals_only: bool) -> Vec<Value> {
        let device_id = self.sync.lock().device_id.clone();
        let mut items: Vec<_> = {
            let cache = self.filebox.cache.lock();
            cache
                .items
                .values()
                .filter(|item| !arrivals_only || cache.arrivals.contains(&item.meta.id))
                .cloned()
                .collect()
        };
        items.sort_by_key(|i| std::cmp::Reverse(i.meta.created_at_ms));
        items
            .into_iter()
            .map(|item| item.view(&device_id))
            .collect()
    }

    pub(crate) fn filebox_refresh(&self, background: bool) -> Result<Value, VitralError> {
        let _listing = self.filebox.listing.lock();
        let cfg = self.filebox_config()?;
        let device_id = self.sync.lock().device_id.clone();
        let (cached, mut invalid) = {
            let mut cache = self.filebox_cache(&cfg)?;
            if !background {
                cache.invalid.clear();
            }
            (
                cache.items.keys().cloned().collect::<BTreeSet<_>>(),
                cache.invalid.clone(),
            )
        };
        let client = KoofrDavClient::connect(&self.offline_guard, &cfg)?;
        let entries = client.list_dir("filebox/")?;
        let remote: BTreeSet<_> = entries
            .iter()
            .filter_map(|e| e.path().strip_prefix("filebox/")?.strip_suffix(".meta.enc"))
            .filter(|id| valid_id(id))
            .map(str::to_owned)
            .collect();
        let removed: Vec<_> = cached.difference(&remote).cloned().collect();
        let mut additions = Vec::new();
        let mut failed_count = 0usize;
        invalid.retain(|id| remote.contains(id));
        for id in remote.difference(&cached) {
            if invalid.contains(id) {
                continue;
            }
            match Meta::fetch(&client, cfg.sync_key.as_deref(), id) {
                Ok(Some(meta)) => additions.push(meta),
                Ok(None) => {}
                Err(e @ VitralError::PureOfflineViolation(_)) => return Err(e),
                Err(e) => {
                    if matches!(
                        e,
                        VitralError::Integrity(_)
                            | VitralError::Parse(_)
                            | VitralError::InvalidArgument(_)
                    ) {
                        invalid.insert(id.clone());
                    }
                    failed_count += 1;
                }
            }
        }
        let mut cache = self.filebox_cache(&cfg)?;
        cache.invalid = invalid;
        let pending_before = cache.pending_baseline.len();
        if !cache.initialized {
            cache
                .pending_baseline
                .extend(remote.difference(&cached).cloned());
        }
        cache.pending_baseline.retain(|id| remote.contains(id));
        let mut notify = false;
        let mut added = Vec::new();
        for meta in additions {
            let historical = cache.pending_baseline.remove(&meta.id);
            // A concurrent upload can already have installed its local path.
            if !cache.items.contains_key(&meta.id) {
                if !historical && meta.sender_device_id != device_id {
                    cache.arrivals.insert(meta.id.clone());
                    notify = true;
                }
                added.push(meta.id.clone());
                cache.items.insert(
                    meta.id.clone(),
                    Item {
                        meta,
                        local_path: None,
                        local_uri: None,
                    },
                );
            }
        }
        for id in &removed {
            cache.items.remove(id);
            cache.arrivals.remove(id);
        }
        if !cache.initialized
            || pending_before != cache.pending_baseline.len()
            || !added.is_empty()
            || !removed.is_empty()
        {
            cache.initialized = true;
            self.persist(CACHE, &*cache)?;
        }
        let cleanup = background
            && cache
                .last_cleanup
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(3600));
        if cleanup {
            cache.last_cleanup = Some(Instant::now());
        }
        drop(cache);
        if notify {
            self.events.notify();
        }
        if cleanup {
            cleanup_orphans(&client, &entries, &remote, &self.filebox.tasks)?;
        }
        if background {
            return Ok(Value::Null);
        }
        Ok(json!({"files": self.filebox_list(), "added_ids": added,
            "removed_ids": removed, "failed_count": failed_count}))
    }

    pub(crate) fn filebox_delete(&self, id: &str) -> Result<Value, VitralError> {
        let _listing = self.filebox.listing.lock();
        let cfg = self.filebox_config()?;
        let Some(meta) = self
            .filebox_cache(&cfg)?
            .items
            .get(id)
            .map(|i| i.meta.clone())
        else {
            return Ok(json!({"deleted":false, "cleanup_pending":false}));
        };
        let client = KoofrDavClient::connect(&self.offline_guard, &cfg)?;
        chunks::remove(&client, &meta.path(), std::iter::empty())?;
        let pending = chunks::remove_body(&client, &meta).is_err();
        let mut cache = self.filebox_cache(&cfg)?;
        cache.items.remove(id);
        cache.arrivals.remove(id);
        self.persist_committed_filebox(&cache);
        Ok(json!({"deleted":true, "cleanup_pending":pending}))
    }

    pub(crate) fn filebox_record_local(
        &self,
        id: &str,
        path: Option<String>,
        uri: Option<String>,
    ) -> Result<(), VitralError> {
        let mut cache = self.filebox.cache.lock();
        let item = cache
            .items
            .get_mut(id)
            .ok_or_else(|| VitralError::NotFound("文件已移除".into()))?;
        item.local_path.clone_from(&path);
        item.local_uri.clone_from(&uri);
        self.persist_committed_filebox(&cache);
        self.filebox.tasks.record_local(id, path, uri);
        Ok(())
    }
}

fn cleanup_orphans(
    client: &KoofrDavClient,
    entries: &[opendal::Entry],
    published: &BTreeSet<String>,
    tasks: &transfer::Tasks,
) -> Result<(), VitralError> {
    for entry in entries {
        let Some(name) = entry.path().strip_prefix("filebox/") else {
            continue;
        };
        let id = if entry.metadata().is_dir() {
            name.strip_suffix('/')
        } else {
            name.strip_suffix(".bin.enc")
        };
        let Some(id) = id.filter(|id| valid_id(id) && !published.contains(*id)) else {
            continue;
        };
        let old = |entry: &opendal::Entry| {
            entry
                .metadata()
                .last_modified()
                .map(SystemTime::from)
                .and_then(|time| time.elapsed().ok())
                .is_some_and(|d| d > Duration::from_secs(86400))
        };
        if !old(entry) || tasks.uploading(id) {
            continue;
        }
        let path = entry.path();
        let children = if entry.metadata().is_dir() {
            let children = client.list_dir(path)?;
            if children.iter().any(|child| !old(child)) {
                continue;
            }
            children
        } else {
            Vec::new()
        };
        // Recheck only old candidates: a publisher may have finished since PROPFIND.
        if !client.filebox_meta_absent(id)? {
            continue;
        }
        let chunks = children.iter().filter_map(|child| {
            let number = child.path().strip_prefix(path)?.strip_suffix(".enc")?;
            (number.len() == 6 && number.bytes().all(|c| c.is_ascii_digit()))
                .then(|| child.path().to_owned())
        });
        chunks::remove(client, path, chunks)?;
    }
    Ok(())
}

#[test]
fn cache_scope_matches_sync_key_normalization() {
    let mut cfg = DavConfig::default();
    let default_scope = scope(Some(&cfg));
    for key in ["", "  "] {
        cfg.sync_key = Some(key.into());
        assert_eq!(scope(Some(&cfg)), default_scope);
    }
    cfg.sync_key = Some("new key".into());
    let new_scope = scope(Some(&cfg));
    assert_ne!(new_scope, default_scope);
    cfg.sync_key = Some(" new key ".into());
    assert_eq!(scope(Some(&cfg)), new_scope);
}
