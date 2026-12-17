use crate::error::VitralError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardKind {
    #[default]
    Text,
    Image,
    Html,
}

impl ClipboardKind {
    pub fn is_text(&self) -> bool {
        *self == Self::Text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardMedia {
    pub sha256: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub byte_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_cloud_blob")]
    pub cloud_blob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_ocr_text")]
    pub ocr_text: Option<String>,
}

pub const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_OCR_BYTES: usize = 16 * 1024;

pub(crate) fn normalize_ocr_text(text: &str) -> Option<String> {
    let text = text.trim();
    let mut end = text.len().min(MAX_OCR_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = text[..end].trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn deserialize_ocr_text<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .as_deref()
        .and_then(normalize_ocr_text))
}

pub(crate) fn validate_html(
    kind: ClipboardKind,
    content: &str,
    html: Option<&str>,
) -> Result<(), VitralError> {
    if kind == ClipboardKind::Html {
        if content.trim().is_empty()
            || html.is_none_or(|html| html.trim().is_empty() || html.len() > MAX_HTML_BYTES)
        {
            return Err(VitralError::InvalidArgument(
                "HTML requires plain text and a nonempty fragment within 2 MiB".into(),
            ));
        }
    } else if html.is_some() {
        return Err(VitralError::InvalidArgument(
            "only HTML entries may contain html_content".into(),
        ));
    }
    Ok(())
}

fn deserialize_cloud_blob<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let name = Option::<String>::deserialize(deserializer)?;
    if name
        .as_deref()
        .is_some_and(|name| !crate::clip_media::is_valid_cloud_blob(name))
    {
        return Err(serde::de::Error::custom(
            "invalid clipboard cloud object name",
        ));
    }
    Ok(name)
}

pub(crate) fn validate_clipboard_shape(
    kind: ClipboardKind,
    mime_type: &str,
    media: Option<&ClipboardMedia>,
) -> Result<(), VitralError> {
    if kind != ClipboardKind::Image
        && (mime_type.trim().to_ascii_lowercase().starts_with("image/") || media.is_some())
    {
        return Err(VitralError::InvalidArgument(
            "non-image clipboard entries cannot contain image MIME or media".into(),
        ));
    }
    if kind == ClipboardKind::Image {
        media
            .ok_or_else(|| VitralError::InvalidArgument("image metadata missing".into()))?
            .cloud_object_name()?;
    }
    Ok(())
}

impl ClipboardMedia {
    pub fn cloud_object_name(&self) -> Result<&str, VitralError> {
        let name = self.cloud_blob.as_deref().unwrap_or(&self.sha256);
        if !crate::clip_media::is_valid_sha256(&self.sha256)
            || !crate::clip_media::is_valid_cloud_blob(name)
            || name.split('_').next() != Some(self.sha256.as_str())
        {
            return Err(VitralError::InvalidArgument(
                "invalid clipboard cloud object name or SHA-256".into(),
            ));
        }
        Ok(name)
    }

    pub(crate) fn sanitize_sources(&mut self) {
        self.ocr_text = self.ocr_text.as_deref().and_then(normalize_ocr_text);
        self.source_name = self.source_name.take().and_then(|name| {
            name.rsplit(['/', '\\'])
                .next()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
        self.source_url = self.source_url.take().filter(|url| {
            reqwest::Url::parse(url).is_ok_and(|url| {
                url.scheme() != "file"
                    && !(url.scheme().len() == 1 && url.path().starts_with(['/', '\\']))
            })
        });
    }
}

static INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClipboardPayload {
    #[serde(default, skip_serializing_if = "ClipboardKind::is_text")]
    pub kind: ClipboardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<ClipboardMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_content: Option<String>,

    #[serde(default)]
    pub id: Option<String>,
    pub content: String,
    #[serde(default = "default_mime")]
    pub mime_type: String,
    #[serde(default)]
    pub source_device: String,
    #[serde(default)]
    pub timestamp_ms: u64,
}

fn default_mime() -> String {
    "text/plain".to_string()
}

pub(crate) fn validate_timestamp(timestamp_ms: u64) -> Result<(), VitralError> {
    if timestamp_ms == u64::MAX {
        return Err(VitralError::InvalidArgument(
            "clipboard timestamp overflow".into(),
        ));
    }
    Ok(())
}

// Allow normal network/clock jitter and the logical +1 ms used by promote().
const MAX_CLOCK_SKEW_MS: u64 = 5_000;

pub(crate) fn clamp_future_timestamp(entry: &mut ClipboardEntry) -> bool {
    let now = crate::ret::RetentionEngine::now_epoch_ms();
    if entry.timestamp_ms > now.saturating_add(MAX_CLOCK_SKEW_MS) {
        entry.timestamp_ms = now;
        true
    } else {
        false
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardEntry {
    #[serde(default, skip_serializing_if = "ClipboardKind::is_text")]
    pub kind: ClipboardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<ClipboardMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_content: Option<String>,

    pub id: String,
    pub content: String,
    pub mime_type: String,
    pub source_device: String,
    pub timestamp_ms: u64,
    pub pinned: bool,
    #[serde(default, deserialize_with = "deserialize_shortcut")]
    pub shortcut_code: Option<String>,
}

impl ClipboardEntry {
    pub(crate) fn validate_shape(&self) -> Result<(), VitralError> {
        validate_timestamp(self.timestamp_ms)?;
        validate_html(self.kind, &self.content, self.html_content.as_deref())?;
        validate_clipboard_shape(self.kind, &self.mime_type, self.media.as_ref())
    }

    pub(crate) fn is_legacy_text(&self) -> bool {
        self.kind == ClipboardKind::Text && !self.content.is_empty() && self.validate_shape().is_ok()
    }

    pub(crate) fn same_content_as(&self, other: &Self) -> bool {
        self.kind == other.kind
            && if self.kind == ClipboardKind::Image {
                self.media
                    .as_ref()
                    .zip(other.media.as_ref())
                    .is_some_and(|(a, b)| a.sha256 == b.sha256)
            } else {
                self.content == other.content && self.html_content == other.html_content
            }
    }
}

/// Persistent clipboard history, independent of the current system clipboard value.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardState {
    pub capacity: usize,
    pub pinned_count: usize,
    pub ring: Vec<ClipboardEntry>,
}

/// Entry IDs changed on this device since its last successful WebDAV write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RingChanges {
    changed: std::collections::BTreeSet<String>,
    removed: std::collections::BTreeSet<String>,
    #[serde(default)]
    fresh_images: std::collections::BTreeSet<String>,
    #[serde(default)]
    fresh_text: Option<BTreeSet<String>>,
    #[serde(default)]
    pub(crate) deleted_tombstones: BTreeMap<String, u64>,
}

#[test]
fn legacy_offline_text_survives_first_merge_but_metadata_edits_do_not_revive_it() {
    let mut changes: RingChanges = serde_json::from_str(r#"{"changed":["a"],"removed":[]}"#).unwrap();
    let original = ClipboardEntry { id:"a".into(), content:"offline".into(), ..Default::default() };
    let local = std::slice::from_ref(&original);
    assert_eq!(changes.merge(vec![], local, 10, &Default::default()), local);
    changes.record(local, local);
    assert_eq!(changes.merge(vec![], local, 10, &Default::default()), local);
    let mut current = RingChanges::default();
    let edited = [ClipboardEntry { pinned:true, ..original.clone() }];
    current.record(local, &edited);
    assert!(current.merge(vec![], &edited, 10, &Default::default()).is_empty());
}

impl Default for RingChanges {
    fn default() -> Self {
        Self {
            changed: BTreeSet::new(), removed: BTreeSet::new(), fresh_images: BTreeSet::new(),
            fresh_text: Some(BTreeSet::new()), deleted_tombstones: BTreeMap::new(),
        }
    }
}

impl RingChanges {
    pub fn record(&mut self, before: &[ClipboardEntry], after: &[ClipboardEntry]) {
        // Pre-v2 journals only tracked changed IDs. Preserve them through the first merge.
        let fresh_text = self.fresh_text.get_or_insert_with(|| self.changed.clone());
        for previous in before {
            if !after.iter().any(|e| e.id == previous.id) {
                self.changed.remove(&previous.id);
                self.fresh_images.remove(&previous.id);
                fresh_text.remove(&previous.id);
                if previous.kind != ClipboardKind::Image {
                    self.deleted_tombstones.insert(previous.id.clone(), crate::ret::RetentionEngine::now_epoch_ms());
                }
                self.removed.insert(previous.id.clone());
            }
        }
        for current in after {
            if !before.iter().any(|entry| entry.id == current.id) {
                if current.kind == ClipboardKind::Image {
                    self.fresh_images.insert(current.id.clone());
                } else {
                    fresh_text.insert(current.id.clone());
                }
            }
            if !before.contains(current) {
                self.removed.remove(&current.id);
                self.changed.insert(current.id.clone());
            }
        }
    }

    pub(crate) fn is_changed(&self, id: &str) -> bool {
        self.changed.contains(id)
    }

    pub(crate) fn is_fresh_image(&self, id: &str) -> bool {
        self.fresh_images.contains(id)
    }

    pub(crate) fn mark_image_published(&mut self, id: &str) -> bool {
        self.fresh_images.remove(id)
    }

    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty() && self.deleted_tombstones.is_empty()
    }

    pub fn merge(
        &self,
        cloud: Vec<ClipboardEntry>,
        local: &[ClipboardEntry],
        capacity: usize,
        fresh_image_ids: &std::collections::BTreeSet<String>,
    ) -> Vec<ClipboardEntry> {
        let mut result: Vec<_> = local
            .iter()
            .filter(|e| self.changed.contains(&e.id) && !self.deleted_tombstones.contains_key(&e.id))
            .filter_map(|entry| {
                if entry.kind != ClipboardKind::Image {
                    // Metadata edits and promotions never recreate a missing history ID.
                    return (self.fresh_text.as_ref().is_none_or(|ids| ids.contains(&entry.id))
                        || cloud.iter().any(|remote| remote.id == entry.id && remote.kind == entry.kind))
                        .then(|| entry.clone());
                }
                if fresh_image_ids.contains(&entry.id) {
                    return Some(entry.clone());
                }
                let mut remote = cloud.iter().find(|remote| remote.id == entry.id)?.clone();
                if remote.kind != ClipboardKind::Image
                    || !remote
                        .media
                        .as_ref()
                        .zip(entry.media.as_ref())
                        .is_some_and(|(remote, local)| remote.sha256 == local.sha256)
                {
                    return Some(remote);
                }
                remote.timestamp_ms = remote.timestamp_ms.max(entry.timestamp_ms);
                remote.pinned = entry.pinned;
                remote.shortcut_code.clone_from(&entry.shortcut_code);
                remote.group.clone_from(&entry.group);
                Some(remote)
            })
            .collect();
        result.extend(
            cloud
                .into_iter()
                .filter(|e| !self.removed.contains(&e.id) && !self.changed.contains(&e.id)
                    && !self.deleted_tombstones.contains_key(&e.id)),
        );
        // OCR is portable metadata keyed by image content. Overlay only onto
        // objects still present remotely; a metadata edit cannot revive a deletion.
        for remote in &mut result {
            if remote.kind != ClipboardKind::Image { continue; }
            if let Some(media) = remote.media.as_mut() {
                if let Some(text) = local.iter().filter(|entry| self.changed.contains(&entry.id))
                    .filter(|entry| entry.kind == ClipboardKind::Image)
                    .filter_map(|entry| entry.media.as_ref())
                    .find(|local| local.sha256 == media.sha256 && local.ocr_text.is_some())
                    .and_then(|local| local.ocr_text.as_deref()) {
                    media.ocr_text = normalize_ocr_text(text);
                }
            }
        }
        result.sort_by_key(|e| std::cmp::Reverse(e.timestamp_ms));
        while result.len() > capacity {
            let Some(oldest) = result.iter().rposition(|e| !e.pinned) else {
                break;
            };
            result.remove(oldest);
        }
        result
    }

}

/// Current system clipboard value and independently dismissible mobile suggestion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardCurrent {
    pub current_copy: Option<ClipboardEntry>,
    pub dismissed_copy_id: Option<String>,
}

fn normalize_shortcut(code: Option<&str>) -> Result<Option<String>, VitralError> {
    let code = code.unwrap_or("").trim().to_ascii_lowercase();
    if code.is_empty() {
        return Ok(None);
    }
    if code.len() > 16 || !code.bytes().all(|b| b.is_ascii_lowercase()) {
        return Err(VitralError::InvalidArgument(
            "shortcut_code must contain 1..=16 ASCII letters".into(),
        ));
    }
    Ok(Some(code))
}

fn deserialize_shortcut<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let code = Option::<String>::deserialize(deserializer)?;
    Ok(normalize_shortcut(code.as_deref()).ok().flatten())
}

pub fn copy_order(entry: &ClipboardEntry) -> (u64, &str) {
    (entry.timestamp_ms, &entry.id)
}

/// UI visibility is local to this keyboard session; dismissal survives restarts.
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickPasteState {
    pub current_copy: Option<ClipboardEntry>,
    pub candidate_visible: bool,
    pub quick_paste: Option<ClipboardEntry>,
    pub seen_while_ime_open: bool,
    pub ime_open: bool,
    pub last_seen_copy_id: Option<String>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickPasteConsumeResult {
    pub consumed: Option<ClipboardEntry>,
    pub state: QuickPasteState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardManager {
    capacity: usize,
    device_id: String,
    instance_seq: u64,
    next_id: u64,
    ring: VecDeque<ClipboardEntry>,
    quick_paste: Option<ClipboardEntry>,
    #[serde(default)]
    current: ClipboardCurrent,
    #[serde(default)]
    hidden_for_session: bool,
    seen_while_ime_open: bool,
    ime_open: bool,
    last_seen_copy_id: Option<String>,
}

impl ClipboardManager {
    pub fn new(capacity: usize) -> Self {
        Self::with_device(capacity, "vitral-local-device")
    }

    pub fn with_device(capacity: usize, device_id: &str) -> Self {
        let instance_seq = INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);
        let trimmed = device_id.trim();
        let effective_device_id = if trimmed.is_empty() {
            format!("vitral-device-{instance_seq}")
        } else {
            trimmed.to_string()
        };
        Self {
            capacity: capacity.max(1),
            device_id: effective_device_id,
            instance_seq,
            next_id: 1,
            ring: VecDeque::new(),
            quick_paste: None,
            current: ClipboardCurrent::default(),
            hidden_for_session: false,
            seen_while_ime_open: false,
            ime_open: false,
            last_seen_copy_id: None,
        }
    }

    fn alloc_id(&mut self, timestamp_ms: u64) -> String {
        loop {
            let seq = self.next_id;
            self.next_id += 1;
            let id = format!(
                "{}-p{}i{}-{}-{}",
                self.device_id,
                std::process::id(),
                self.instance_seq,
                timestamp_ms,
                seq
            );
            if self.ring.iter().all(|entry| entry.id != id)
                && self
                    .current
                    .current_copy
                    .as_ref()
                    .is_none_or(|entry| entry.id != id)
            {
                return id;
            }
        }
    }

    pub(crate) fn alloc_entry(&mut self, mut payload: ClipboardPayload) -> ClipboardEntry {
        if let Some(media) = &mut payload.media {
            media.sanitize_sources();
        }
        let explicit_id = payload.id.and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        let id = explicit_id.unwrap_or_else(|| self.alloc_id(payload.timestamp_ms));
        ClipboardEntry {
            id,
            content: payload.content,
            mime_type: payload.mime_type,
            source_device: payload.source_device,
            timestamp_ms: payload.timestamp_ms,
            pinned: false,
            shortcut_code: None,
            kind: payload.kind,
            content_sha256: payload.content_sha256,
            media: payload.media,
            group: payload.group,
            html_content: payload.html_content,
        }
    }

    pub(crate) fn push_ring_entry(&mut self, mut entry: ClipboardEntry) {
        clamp_future_timestamp(&mut entry);
        if let Some(media) = &mut entry.media { media.sanitize_sources(); }
        entry.shortcut_code = normalize_shortcut(entry.shortcut_code.as_deref()).ok().flatten();
        if self.ring.iter().any(|e| e.id == entry.id) {
            return;
        }
        while self.ring.len() >= self.capacity {
            if let Some(pos) = self.ring.iter().rposition(|e| !e.pinned) {
                self.ring.remove(pos);
            } else {
                break;
            }
        }
        if self.ring.len() < self.capacity {
            self.ring.push_front(entry);
        }
    }

    pub fn current(&self) -> &ClipboardCurrent { &self.current }

    pub fn restore_current(&mut self, mut state: ClipboardCurrent) {
        if let Some(entry) = &mut state.current_copy {
            clamp_future_timestamp(entry);
        }
        self.current = state;
        self.refresh_quick_paste();
    }

    fn refresh_quick_paste(&mut self) {
        self.last_seen_copy_id = self.current.current_copy.as_ref().map(|e| e.id.clone());
        self.quick_paste = self.current.current_copy.as_ref().filter(|e|
            self.current.dismissed_copy_id.as_deref() != Some(e.id.as_str())).cloned();
    }

    fn install_current(&mut self, entry: ClipboardEntry) {
        self.current.current_copy = Some(entry);
        self.current.dismissed_copy_id = None;
        self.refresh_quick_paste();
    }

    pub fn observe_current(&mut self, mut entry: ClipboardEntry) -> bool {
        if clamp_future_timestamp(&mut entry) && self.current.current_copy.is_some() {
            return false;
        }
        if let Some(media) = &mut entry.media { media.sanitize_sources(); }
        entry.shortcut_code = normalize_shortcut(entry.shortcut_code.as_deref()).ok().flatten();
        if self.current.current_copy.as_ref().is_none_or(|old| copy_order(&entry) > copy_order(old)) {
            self.install_current(entry);
            return true;
        }
        false
    }

    pub fn push(&mut self, payload: ClipboardPayload) -> ClipboardState {
        let entry = self.alloc_entry(payload);
        let entry = self.push_deduplicated_entry(entry);
        self.observe_current(entry);
        self.state()
    }

    pub(crate) fn push_deduplicated_entry(&mut self, mut entry: ClipboardEntry) -> ClipboardEntry {
        if let Some(pos) = self.ring.iter().position(|old| old.same_content_as(&entry)) {
            let old = self.ring.remove(pos).expect("matching clipboard entry");
            entry.pinned = old.pinned;
            entry.shortcut_code = old.shortcut_code;
            entry.group = old.group;
            if let Some(media) = entry.media.as_mut() {
                if media.ocr_text.is_none() {
                    media.ocr_text = old.media.and_then(|media| media.ocr_text);
                }
            }
        }
        self.push_ring_entry(entry.clone());
        entry
    }

    pub fn ingest_remote(&mut self, payload: ClipboardPayload, _is_cold_boot: bool) -> QuickPasteState {
        let entry = self.alloc_entry(payload);
        self.observe_current(entry.clone());
        self.push_ring_entry(entry);
        self.quick_paste_state()
    }

    pub fn quick_paste_state(&self) -> QuickPasteState {
        QuickPasteState {
            current_copy: self.current.current_copy.clone(),
            candidate_visible: self.visible_quick_paste().is_some(),
            quick_paste: self
                .quick_paste
                .as_ref()
                .filter(|entry| entry.kind != ClipboardKind::Image && !entry.content.is_empty())
                .cloned(),
            seen_while_ime_open: self.seen_while_ime_open,
            ime_open: self.ime_open,
            last_seen_copy_id: self.last_seen_copy_id.clone(),
        }
    }

    pub(crate) fn visible_quick_paste(&self) -> Option<&ClipboardEntry> {
        self.quick_paste.as_ref().filter(|entry| {
            self.ime_open
                && !self.hidden_for_session
                && entry.kind != ClipboardKind::Image
                && !entry.content.is_empty()
        })
    }

    pub(crate) fn matches_quick_paste(&self, expected_id: Option<&str>) -> bool {
        expected_id.is_none_or(|id| self.quick_paste.as_ref().is_some_and(|entry| entry.id == id))
    }

    pub fn consume_quick_paste(&mut self) -> QuickPasteConsumeResult {
        let consumed = self.quick_paste_state().quick_paste;
        self.dismiss_quick_paste();
        QuickPasteConsumeResult {
            consumed,
            state: self.quick_paste_state(),
        }
    }

    pub fn hide_for_input(&mut self) { self.hidden_for_session = true; }

    pub fn on_ime_open(&mut self) -> QuickPasteState {
        if !self.ime_open { self.hidden_for_session = false; }
        self.ime_open = true;
        self.seen_while_ime_open = self.quick_paste.is_some();
        self.quick_paste_state()
    }

    pub fn on_ime_close(&mut self) -> QuickPasteState {
        self.ime_open = false;
        self.seen_while_ime_open = false;
        self.hidden_for_session = false;
        self.quick_paste_state()
    }

    pub fn dismiss_quick_paste(&mut self) -> QuickPasteState {
        self.current.dismissed_copy_id = self.current.current_copy.as_ref().map(|e| e.id.clone());
        self.refresh_quick_paste();
        self.seen_while_ime_open = false;
        self.quick_paste_state()
    }

    pub fn pin(
        &mut self,
        item_id: &str,
        shortcut_code: Option<&str>,
    ) -> Result<ClipboardState, VitralError> {
        let normalized_code = normalize_shortcut(shortcut_code)?;
        let item = self
            .ring
            .iter_mut()
            .find(|e| e.id == item_id)
            .ok_or_else(|| {
                VitralError::NotFound(format!("clipboard item '{item_id}' not found"))
            })?;
        item.pinned = true;
        item.shortcut_code = normalized_code;
        Ok(self.state())
    }

    pub fn unpin(&mut self, item_id: &str) -> Result<ClipboardState, VitralError> {
        let item = self
            .ring
            .iter_mut()
            .find(|e| e.id == item_id)
            .ok_or_else(|| {
                VitralError::NotFound(format!("clipboard item '{item_id}' not found"))
            })?;
        item.pinned = false;
        item.shortcut_code = None;
        Ok(self.state())
    }

    pub fn entry_by_id(&self, item_id: &str) -> Option<&ClipboardEntry> {
        self.ring.iter().find(|e| e.id == item_id)
    }

    fn entry_mut(&mut self, item_id: &str) -> Result<&mut ClipboardEntry, VitralError> {
        self.ring
            .iter_mut()
            .find(|e| e.id == item_id)
            .ok_or_else(|| VitralError::NotFound(format!("clipboard item '{item_id}' not found")))
    }

    pub fn delete(&mut self, item_id: &str) -> Result<ClipboardState, VitralError> {
        self.entry_mut(item_id)?;
        self.ring.retain(|e| e.id != item_id);
        Ok(self.state())
    }

    pub fn edit_text(
        &mut self,
        item_id: &str,
        content: String,
    ) -> Result<ClipboardState, VitralError> {
        let entry = self.entry_mut(item_id)?;
        if entry.kind != ClipboardKind::Text {
            return Err(VitralError::InvalidArgument(
                "only text entries can be edited".into(),
            ));
        }
        entry.content_sha256 = Some(crate::sync::sha256_hex(content.as_bytes()));
        entry.content = content;
        Ok(self.state())
    }

    pub fn set_group(
        &mut self,
        item_id: &str,
        group: Option<&str>,
    ) -> Result<ClipboardState, VitralError> {
        let group = group.map(str::trim).filter(|g| !g.is_empty());
        if group.is_some_and(|g| g.chars().count() > 32) {
            return Err(VitralError::InvalidArgument(
                "group exceeds 32 characters".into(),
            ));
        }
        self.entry_mut(item_id)?.group = group.map(str::to_owned);
        Ok(self.state())
    }

    pub fn promote(
        &mut self,
        item_id: &str,
        timestamp_ms: u64,
    ) -> Result<ClipboardEntry, VitralError> {
        self.promote_with_plain_text(item_id, timestamp_ms, false)
    }

    pub fn promote_with_plain_text(
        &mut self,
        item_id: &str,
        timestamp_ms: u64,
        as_plain_text: bool,
    ) -> Result<ClipboardEntry, VitralError> {
        self.entry_mut(item_id)?;
        let pos = self
            .ring
            .iter()
            .position(|e| e.id == item_id)
            .expect("existing clipboard entry");
        let mut ring_ts = timestamp_ms.max(self.ring[pos].timestamp_ms);
        let previous_ts = self
            .current
            .current_copy
            .as_ref()
            .map_or(0, |entry| entry.timestamp_ms);
        let event_base = ring_ts.max(previous_ts);
        validate_timestamp(event_base)?;
        validate_timestamp(event_base + 1)?;
        let now = crate::ret::RetentionEngine::now_epoch_ms();
        if ring_ts > now.saturating_add(MAX_CLOCK_SKEW_MS) {
            ring_ts = now;
        }
        let event_ts = ring_ts.max(previous_ts).saturating_add(1);
        let mut entry = self.ring.remove(pos).expect("existing clipboard entry");
        entry.timestamp_ms = ring_ts;
        self.ring.push_front(entry.clone());
        entry.id = self.alloc_id(event_ts);
        entry.timestamp_ms = event_ts;
        if as_plain_text && entry.kind == ClipboardKind::Html {
            entry.kind = ClipboardKind::Text;
            entry.mime_type = "text/plain".into();
            entry.html_content = None;
            entry.content_sha256 = Some(crate::sync::sha256_hex(entry.content.as_bytes()));
        }
        self.install_current(entry.clone());
        Ok(entry)
    }

    pub(crate) fn receive_ring_entry(&mut self, mut entry: ClipboardEntry) {
        if let Some(pos) = self.ring.iter().position(|old| old.same_content_as(&entry)) {
            let old = self.ring.remove(pos).expect("matching history entry");
            // A reused history ID precedes the new copy event, even after later text edits.
            if old.id != entry.id { entry.timestamp_ms = entry.timestamp_ms.saturating_sub(1); }
            entry.id = old.id;
            entry.pinned = old.pinned;
            entry.shortcut_code = old.shortcut_code;
            entry.group = old.group;
            if let Some(media) = entry.media.as_mut() {
                if media.ocr_text.is_none() {
                    media.ocr_text = old.media.and_then(|media| media.ocr_text);
                }
            }
        }
        self.push_ring_entry(entry);
    }

    pub(crate) fn set_ocr_text(&mut self, sha256: &str, text: &str) {
        let text = normalize_ocr_text(text);
        for entry in self
            .ring
            .iter_mut()
            .chain(self.current.current_copy.iter_mut())
        {
            if entry.kind == ClipboardKind::Image {
                if let Some(media) = entry.media.as_mut().filter(|media| media.sha256 == sha256) {
                    media.ocr_text.clone_from(&text);
                }
            }
        }
        self.refresh_quick_paste();
    }

    /// Only attach a published object's reference; never change the copy event or history identity.
    pub(crate) fn apply_cloud_reference(&mut self, published: &ClipboardEntry) -> bool {
        if published.kind != ClipboardKind::Image { return false; }
        let Some(media) = published.media.as_ref().filter(|media| media.cloud_blob.is_some()) else { return false; };
        let mut changed = false;
        if let Some(current) = self.current.current_copy.as_mut().filter(|entry| entry.id == published.id && entry.timestamp_ms == published.timestamp_ms && entry.same_content_as(published)) {
            if current.media.as_ref().and_then(|media|media.cloud_blob.as_ref()) != media.cloud_blob.as_ref() {
                current.media.as_mut().expect("matching image").cloud_blob.clone_from(&media.cloud_blob);
                changed = true;
            }
        }
        if let Some(entry) = self.ring.iter_mut().find(|entry| entry.same_content_as(published) && entry.timestamp_ms <= published.timestamp_ms) {
            if entry.media.as_ref().and_then(|media|media.cloud_blob.as_ref()) != media.cloud_blob.as_ref() {
                entry.media.as_mut().expect("matching image").cloud_blob.clone_from(&media.cloud_blob);
                changed = true;
            }
        }
        if changed { self.refresh_quick_paste(); }
        changed
    }

    pub(crate) fn referenced_cloud_blobs(&self) -> Result<HashSet<String>, VitralError> {
        let mut names = HashSet::new();
        for media in self.ring.iter().chain(self.current.current_copy.iter()).filter_map(|entry|entry.media.as_ref()) {
            names.insert(media.sha256.clone());
            names.insert(media.cloud_object_name()?.to_owned());
        }
        Ok(names)
    }

    pub fn referenced_media_shas(&self) -> (HashSet<String>, HashSet<String>) {
        let mut all = HashSet::new();
        let mut protected = HashSet::new();
        for entry in &self.ring {
            if let Some(media) = &entry.media {
                all.insert(media.sha256.clone());
                if entry.pinned {
                    protected.insert(media.sha256.clone());
                }
            }
        }
        if let Some(media) = self
            .current
            .current_copy
            .as_ref()
            .and_then(|e| e.media.as_ref())
        {
            all.insert(media.sha256.clone());
            protected.insert(media.sha256.clone());
        }
        (all, protected)
    }

    pub fn clear_unpinned(&mut self) -> ClipboardState {
        self.ring.retain(|e| e.pinned);
        self.state()
    }

    pub fn find_shortcut(&self, code: &str) -> Option<&ClipboardEntry> {
        self.ring.iter().find(|e| {
            e.pinned
                && e.kind != ClipboardKind::Image
                && !e.content.is_empty()
                && e.shortcut_code.as_deref() == Some(code)
        })
    }

    pub fn state(&self) -> ClipboardState {
        let mut ring: Vec<ClipboardEntry> = self.ring.iter().cloned().collect();
        ring.sort_by_key(|a| std::cmp::Reverse(a.pinned));
        let pinned_count = ring.iter().filter(|e| e.pinned).count();
        ClipboardState {
            capacity: self.capacity,
            pinned_count,
            ring,
        }
    }

    pub fn export_ring(&self) -> Vec<ClipboardEntry> {
        self.ring.iter().cloned().collect()
    }

    pub(crate) fn ring_matches(&self, entries: &[ClipboardEntry]) -> bool {
        self.ring.iter().eq(entries)
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.max(1);
        while self.ring.len() > self.capacity {
            if let Some(pos) = self.ring.iter().rposition(|e| !e.pinned) {
                self.ring.remove(pos);
            } else {
                break;
            }
        }
    }

    /// History edits never consume or replace the separately persisted current copy.
    pub fn observe_cloud_ring(&mut self, entries: Vec<ClipboardEntry>, _first_read: bool) -> bool {
        let current_changed = entries.iter().max_by_key(|e| copy_order(e))
            .is_some_and(|newest| self.observe_current(newest.clone()));
        self.replace_ring(entries);
        current_changed
    }

    pub(crate) fn replace_ring(&mut self, entries: Vec<ClipboardEntry>) {
        self.ring.clear();
        for entry in entries.into_iter().rev() {
            self.push_ring_entry(entry);
        }
    }

    pub fn restore_ring_cold_boot(&mut self, entries: Vec<ClipboardEntry>) {
        self.observe_cloud_ring(entries, true);
        self.seen_while_ime_open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clipboard_text_deletions_win_over_offline_metadata_edits() {
        let original = ClipboardEntry {
            id: "old".into(), content: "original".into(), timestamp_ms: 10, ..Default::default()
        };
        let mut offline = original.clone();
        offline.group = Some("offline".into());
        offline.pinned = true;
        offline.timestamp_ms = 123;
        let before = std::slice::from_ref(&original);
        let after = std::slice::from_ref(&offline);
        let mut a = RingChanges::default();
        a.record(before, &[]);
        let a = serde_json::from_value::<RingChanges>(serde_json::to_value(a).unwrap()).unwrap();
        assert!(a.deleted_tombstones.contains_key("old"));
        assert!(a.merge(after.to_vec(), &[], 10, &Default::default()).is_empty());
        let mut b = RingChanges::default();
        b.record(before, after);
        assert!(b.merge(vec![], after, 10, &Default::default()).is_empty());
        assert_eq!(b.merge(before.to_vec(), after, 10, &Default::default()), after);
        let mut fresh = RingChanges::default();
        fresh.record(&[], before);
        fresh.record(before, after);
        assert_eq!(fresh.merge(vec![], after, 10, &Default::default()), after);
    }

    #[test]
    fn clipboard_future_clock_cannot_prevent_a_new_local_copy() {
        let mut manager = ClipboardManager::new(10);
        let now = crate::ret::RetentionEngine::now_epoch_ms();
        let drifted = ClipboardEntry {
            id: "remote".into(), content: "future".into(),
            timestamp_ms: now + 3_600_000, ..Default::default()
        };
        manager.restore_current(ClipboardCurrent {
            current_copy: Some(drifted.clone()), ..Default::default()
        });
        let accepted = manager.current().current_copy.as_ref().unwrap().timestamp_ms;
        assert!(accepted <= crate::ret::RetentionEngine::now_epoch_ms());
        manager.push(ClipboardPayload {
            id: Some("local".into()), content:"new".into(), timestamp_ms:accepted+1, ..Default::default()
        });
        assert!(!manager.observe_current(drifted));
        assert_eq!(manager.current().current_copy.as_ref().unwrap().id, "local");
    }

    #[test]
    fn clipboard_promoted_synced_image_keeps_order_without_reviving_deletions() {
        let media: ClipboardMedia = serde_json::from_value(json!({
            "sha256":"a".repeat(64),"mime":"image/png","width":1,"height":1,"byte_len":10
        }))
        .unwrap();
        let image = ClipboardEntry {
            id: "image".into(),
            kind: ClipboardKind::Image,
            media: Some(media),
            timestamp_ms: 10,
            ..Default::default()
        };
        let text = ClipboardEntry {
            id: "text".into(),
            content: "newer text".into(),
            timestamp_ms: 30,
            ..Default::default()
        };
        let before = vec![text.clone(), image.clone()];
        let mut manager = ClipboardManager::new(10);
        manager.replace_ring(before.clone());
        manager.promote("image", 40).unwrap();
        let after = manager.export_ring();
        let mut changes = RingChanges::default();
        changes.record(&before, &after);
        assert!(!changes.is_fresh_image("image"));
        let merged = changes.merge(before, &after, 10, &Default::default());
        assert_eq!(merged[0].id, "image");
        assert_eq!(merged[0].timestamp_ms, 40);
        assert_eq!(
            changes.merge(vec![text.clone()], &after, 10, &Default::default()),
            vec![text]
        );
        changes.record(&[], std::slice::from_ref(&image));
        assert!(changes.mark_image_published("image"));
        assert!(!changes.mark_image_published("image"));
        assert!(changes.is_changed("image"));
        assert!(!changes.is_fresh_image("image"));
    }

    #[test]
    fn clipboard_fresh_images_only_track_new_local_image_ids() {
        let image = ClipboardEntry {
            id: "image".into(),
            kind: ClipboardKind::Image,
            ..Default::default()
        };
        let mut metadata = image.clone();
        metadata.group = Some("group".into());
        let mut changes = RingChanges::default();
        changes.record(
            std::slice::from_ref(&image),
            std::slice::from_ref(&metadata),
        );
        assert!(changes.is_changed(&image.id));
        assert!(!changes.is_fresh_image(&image.id));
        changes.record(&[], std::slice::from_ref(&image));
        assert!(changes.is_fresh_image(&image.id));
        changes.record(
            std::slice::from_ref(&image),
            std::slice::from_ref(&metadata),
        );
        assert!(changes.is_fresh_image(&image.id));
        let persisted = serde_json::to_value(&changes).unwrap();
        assert!(serde_json::from_value::<RingChanges>(persisted)
            .unwrap()
            .is_fresh_image(&image.id));
        let legacy: RingChanges =
            serde_json::from_value(json!({"changed":["image"],"removed":[]})).unwrap();
        assert!(!legacy.is_fresh_image(&image.id));
        changes.record(&[metadata], &[]);
        assert!(!changes.is_fresh_image(&image.id));
    }

    #[test]
    fn clipboard_html_shape_and_plain_promote_preserve_original() {
        let mut entry = ClipboardEntry {
            kind: ClipboardKind::Html,
            content: "hello".into(),
            html_content: Some("<b>hello</b>".into()),
            mime_type: "text/html".into(),
            ..Default::default()
        };
        assert!(entry.validate_shape().is_ok());
        let original = entry.clone();
        entry.content.clear();
        assert!(entry.validate_shape().is_err());
        entry = original.clone();
        entry.html_content = None;
        assert!(entry.validate_shape().is_err());
        entry = original.clone();
        entry.html_content = Some(" ".into());
        assert!(entry.validate_shape().is_err());
        entry = original.clone();
        entry.html_content = Some("x".repeat(MAX_HTML_BYTES + 1));
        assert!(entry.validate_shape().is_err());
        entry = original.clone();
        entry.mime_type = "image/png".into();
        assert!(entry.validate_shape().is_err());
        entry = original.clone();
        entry.kind = ClipboardKind::Text;
        assert!(entry.validate_shape().is_err());
        entry = original.clone();
        entry.html_content = Some("<i>hello</i>".into());
        assert!(!entry.same_content_as(&original));
        let mut manager = ClipboardManager::new(10);
        manager.push_ring_entry(ClipboardEntry {
            id: "html".into(),
            ..original.clone()
        });
        let event = manager.promote_with_plain_text("html", 10, true).unwrap();
        assert_eq!(event.kind, ClipboardKind::Text);
        assert_eq!(event.mime_type, "text/plain");
        assert!(event.html_content.is_none());
        assert_eq!(
            manager.entry_by_id("html").unwrap().html_content,
            original.html_content
        );
        assert_eq!(
            manager.promote("html", 20).unwrap().html_content,
            original.html_content
        );
    }

    #[test]
    fn clipboard_ocr_metadata_merge_keeps_remote_objects_and_normalizes_text() {
        let media = ClipboardMedia {
            sha256: "a".repeat(64),
            mime: "image/png".into(),
            width: 1,
            height: 1,
            byte_len: 10,
            cloud_blob: None,
            source_name: None,
            source_url: None,
            ocr_text: None,
        };
        let original = ClipboardEntry {
            id: "local".into(),
            kind: ClipboardKind::Image,
            media: Some(media),
            ..Default::default()
        };
        let mut local = original.clone();
        local.media.as_mut().unwrap().ocr_text = Some("recognized".into());
        let mut changes = RingChanges::default();
        changes.record(std::slice::from_ref(&original), std::slice::from_ref(&local));
        assert!(changes
            .merge(vec![], &[local.clone()], 10, &Default::default())
            .is_empty());
        let mut cloud = original.clone();
        cloud.id = "remote".into();
        cloud.media.as_mut().unwrap().cloud_blob =
            Some(format!("{}_{}", "a".repeat(64), "1".repeat(32)));
        let merged = changes.merge(
            vec![cloud.clone()],
            &[local.clone()],
            10,
            &Default::default(),
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, cloud.id);
        assert_eq!(
            merged[0].media.as_ref().unwrap().cloud_blob,
            cloud.media.as_ref().unwrap().cloud_blob
        );
        assert_eq!(
            merged[0].media.as_ref().unwrap().ocr_text.as_deref(),
            Some("recognized")
        );
        assert_eq!(
            changes.merge(vec![original], &[local], 10, &Default::default())[0]
                .media
                .as_ref()
                .unwrap()
                .ocr_text
                .as_deref(),
            Some("recognized")
        );
        let mut value = serde_json::to_value(cloud.media.unwrap()).unwrap();
        assert!(value.get("ocr_text").is_none());
        value["ocr_text"] = json!(" ");
        assert!(serde_json::from_value::<ClipboardMedia>(value.clone())
            .unwrap()
            .ocr_text
            .is_none());
        value["ocr_text"] = json!(format!("  {}  ", "中".repeat(MAX_OCR_BYTES)));
        let text = serde_json::from_value::<ClipboardMedia>(value)
            .unwrap()
            .ocr_text
            .unwrap();
        assert!(text.len() <= MAX_OCR_BYTES);
        assert!(text.ends_with('中'));
    }

    #[test]
    fn clipboard_metadata_changes_cannot_resurrect_unfresh_image_objects() {
        let media = ClipboardMedia {
            sha256: "a".repeat(64),
            mime: "image/png".into(),
            width: 1,
            height: 1,
            byte_len: 100,
            cloud_blob: Some(format!("{}_{}", "a".repeat(64), "1".repeat(32))),
            source_name: None,
            source_url: None,
            ocr_text: None,
        };
        let original = ClipboardEntry {
            id: "image".into(),
            kind: ClipboardKind::Image,
            media: Some(media),
            timestamp_ms: 10,
            ..Default::default()
        };
        let mut local = original.clone();
        local.pinned = true;
        local.shortcut_code = Some("img".into());
        local.group = Some("local group".into());
        local.timestamp_ms = 99;
        let mut changes = RingChanges::default();
        changes.record(std::slice::from_ref(&original), std::slice::from_ref(&local));
        assert!(changes
            .merge(vec![], &[local.clone()], 10, &Default::default())
            .is_empty());
        let mut cloud = original;
        cloud.media.as_mut().unwrap().cloud_blob =
            Some(format!("{}_{}", "a".repeat(64), "2".repeat(32)));
        let merged = changes.merge(
            vec![cloud.clone()],
            &[local.clone()],
            10,
            &Default::default(),
        );
        assert_eq!(merged[0].media, cloud.media);
        assert_eq!(merged[0].timestamp_ms, cloud.timestamp_ms.max(local.timestamp_ms));
        assert!(merged[0].pinned);
        assert_eq!(merged[0].shortcut_code, local.shortcut_code);
        assert_eq!(merged[0].group, local.group);
        assert_eq!(
            changes.merge(
                vec![],
                &[local.clone()],
                10,
                &std::collections::BTreeSet::from([local.id.clone()])
            ),
            vec![local]
        );
    }

    #[test]
    fn clipboard_promote_rejects_timestamp_overflow_without_mutating_history() {
        let mut manager = ClipboardManager::new(10);
        manager.push(ClipboardPayload {
            id: Some("history".into()),
            content: "text".into(),
            timestamp_ms: 10,
            ..Default::default()
        });
        let before = manager.export_ring();
        let current = manager.current().clone();
        for timestamp in [u64::MAX, u64::MAX - 1] {
            assert!(matches!(
                manager.promote("history", timestamp),
                Err(VitralError::InvalidArgument(_))
            ));
            assert_eq!(manager.export_ring(), before);
            assert_eq!(manager.current(), &current);
        }
        manager.current.current_copy.as_mut().unwrap().timestamp_ms = u64::MAX;
        assert!(manager
            .promote("history", 20)
            .unwrap_err()
            .to_string()
            .contains("timestamp overflow"));
        assert_eq!(manager.export_ring(), before);
        let mut entry = before[0].clone();
        entry.timestamp_ms = u64::MAX;
        assert!(entry.validate_shape().is_err());
    }

    #[test]
    fn legacy_clipboard_json_preserves_copy_data() {
        let expected = json!({
            "id": "old-copy",
            "content": "旧剪贴板内容\nOpenAI",
            "mime_type": "text/plain",
            "source_device": "phone",
            "timestamp_ms": 42,
            "pinned": true,
            "shortcut_code": "copy",
        });
        let mut legacy = expected.clone();
        legacy["source_app"] = json!("editor");
        legacy["from_privacy_app"] = json!(true);

        let history: Vec<ClipboardEntry> = serde_json::from_value(json!([legacy])).unwrap();
        let current: ClipboardCurrent =
            serde_json::from_value(json!({"current_copy": legacy})).unwrap();
        assert_eq!(current.current_copy.as_ref(), history.first());
        assert_eq!(serde_json::to_value(&history).unwrap(), json!([expected]));

        let payload: ClipboardPayload = serde_json::from_value(legacy).unwrap();
        assert_eq!(payload.content, history[0].content);
        assert_eq!(payload.source_device, history[0].source_device);
    }
    #[test]
    fn dedup_and_history_operations_keep_current_independent() {
        let mut manager = ClipboardManager::with_device(10, "test");
        let payload = |content: &str, timestamp_ms| ClipboardPayload {
            content: content.into(),
            mime_type: "text/plain".into(),
            timestamp_ms,
            ..Default::default()
        };
        let first = manager.push(payload("one", 1)).ring[0].id.clone();
        manager.pin(&first, Some("keep")).unwrap();
        manager.set_group(&first, Some("  分组  ")).unwrap();
        let next = manager.push(payload("one", 2));
        assert_eq!(next.ring.len(), 1);
        assert!(next.ring[0].pinned);
        assert_eq!(next.ring[0].shortcut_code.as_deref(), Some("keep"));
        assert_eq!(next.ring[0].group.as_deref(), Some("分组"));
        let id = next.ring[0].id.clone();
        manager.edit_text(&id, "edited".into()).unwrap();
        assert_eq!(
            manager.entry_by_id(&id).unwrap().content_sha256.as_deref(),
            Some(crate::sync::sha256_hex(b"edited").as_str())
        );
        assert_eq!(
            manager.current().current_copy.as_ref().unwrap().content,
            "one"
        );
        manager.push(payload("two", 3));
        let promoted = manager.promote(&id, 4).unwrap();
        assert_eq!(promoted.content, "edited");
        assert_ne!(promoted.id, id);
        assert_ne!(manager.promote(&id,5).unwrap().id, promoted.id);
        let promoted = manager.current().current_copy.clone().unwrap();
        assert_eq!(manager.export_ring()[0].id, id);
        assert_eq!(manager.export_ring().len(), 2);
        manager.set_group(&id, Some(" ")).unwrap();
        assert!(manager.entry_by_id(&id).unwrap().group.is_none());
        assert!(manager.set_group(&id, Some(&"界".repeat(33))).is_err());
        manager.delete(&id).unwrap();
        assert_eq!(manager.current().current_copy.as_ref(), Some(&promoted));
        assert!(manager.delete("missing").is_err());
    }

    #[test]
    fn image_dedup_and_media_references_protect_current_and_pins() {
        let mut manager = ClipboardManager::new(10);
        let media = ClipboardMedia {
            sha256: "a".repeat(64),
            mime: "image/png".into(),
            width: 1,
            height: 1,
            byte_len: 10,
            cloud_blob: None,
            source_name: None,
            source_url: None,
            ocr_text: None,
        };
        let payload = |timestamp_ms| ClipboardPayload {
            kind: ClipboardKind::Image,
            media: Some(media.clone()),
            timestamp_ms,
            ..Default::default()
        };
        let first = manager.push(payload(1)).ring[0].id.clone();
        manager.pin(&first, None).unwrap();
        manager.push(payload(2));
        manager.on_ime_open();
        assert!(manager.visible_quick_paste().is_none());
        assert!(manager.quick_paste_state().quick_paste.is_none());
        assert!(manager.consume_quick_paste().consumed.is_none());
        assert_eq!(manager.export_ring().len(), 1);
        assert!(manager
            .edit_text(&manager.export_ring()[0].id, "bad".into())
            .is_err());
        let (all, protected) = manager.referenced_media_shas();
        assert!(all.contains(&media.sha256));
        assert!(protected.contains(&media.sha256));
        manager.clear_unpinned();
        assert_eq!(manager.export_ring().len(), 1);
    }
}
