//! Prewarmed, engine-owned clipboard picker. No history crosses the TSF pipe.
use crate::windows_dib;
use vitral_core::{
    clip::{ClipboardEntry, ClipboardKind},
    VitralCore,
};
use std::{
    collections::{HashSet, VecDeque},
    io::{Cursor, Read},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
};
use vitral_tokens::{RgbaColor, TOKENS};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*, Registry::*},
    UI::{
        Controls::*,
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const SHOW: u32 = WM_APP + 1;
const KEY: u32 = WM_APP + 2;
const FILTER: u32 = WM_APP + 3;
const HIDE: u32 = WM_APP + 4;
const CLICK: u32 = WM_APP + 5;
const MENU: u32 = WM_APP + 6;
const WHEEL: u32 = WM_APP + 7;
const THEME: u32 = WM_APP + 8;
const RESULT: u32 = WM_APP + 9;
const RENDER: u32 = WM_APP + 10;
const FILEBOX: u32 = WM_APP + 11;
const TOP: i32 = 88;
const FOOTER: i32 = 78;
const CHIP_HEIGHT: i32 = 32;
const CHIP_PAGE: usize = 3;
const ROW: i32 = 52;
const CACHE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const TRANSFORMED_COPY_PREFIX: &str = "vitral-qp:";
const MAX_IMAGE_BYTES: usize = vitral_core::clip_media::MAX_CLIPBOARD_IMAGE_BYTES;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn error(operation: &str) -> String {
    format!("{operation}: {}", std::io::Error::last_os_error())
}

/// Only the authenticated pipe thread supplies a target; window messages carry no pointers.
pub(super) struct ShowRequest {
    pub position: Option<(i32, i32)>,
    pub previous_hwnd: usize,
    pub previous_pid: u32,
    pub editor_id: String,
    pub editor_epoch: u64,
    pub is_sensitive: bool,
}
impl ShowRequest {
    fn allows_entities(&self, core: &VitralCore) -> bool {
        if self.is_sensitive { return false; }
        let (id, epoch, allowed) = core.editor_context_access();
        allowed && id == self.editor_id && epoch == self.editor_epoch
    }
}
#[derive(Clone)]
pub(super) struct QuickPasteHandle {
    hwnd: usize,
    pending: Arc<Mutex<Option<ShowRequest>>>,
}
impl QuickPasteHandle {
    // Reuse the existing engine window solely for shell callback delivery.
    pub(super) fn notify_files(&self, body: &str) {
        use windows_sys::Win32::UI::Shell::*;
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd as HWND,
            uID: 1,
            uFlags: NIF_ICON | NIF_INFO | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: FILEBOX,
            hIcon: unsafe { LoadIconW(null_mut(), IDI_INFORMATION) },
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        for (dest, text) in [(icon.szTip.as_mut_slice(), "Vitral"),
                             (icon.szInfoTitle.as_mut_slice(), "文件盒收到新文件"),
                             (icon.szInfo.as_mut_slice(), body)] {
            let len = dest.len() - 1;
            for (slot, c) in dest[..len].iter_mut().zip(text.encode_utf16()) {
                *slot = c;
            }
        }
        unsafe {
            if Shell_NotifyIconW(NIM_MODIFY, &icon) == 0 {
                Shell_NotifyIconW(NIM_ADD, &icon);
            }
        }
    }

    pub(super) fn show(&self, request: ShowRequest) -> Result<(), String> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| "Quick Paste request lock")?;
        *pending = Some(request);
        if unsafe { PostMessageW(self.hwnd as HWND, SHOW, 0, 0) } == 0 {
            pending.take();
            return Err(error("PostMessageW Quick Paste"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum PasteMode {
    Normal,
    Plain,
    SingleLine,
    Trim,
    Copy,
    LocalPaste,
    LocalCopy,
}
enum Work {
    Entities {
        id: String,
        text: String,
        editor_id: String,
        editor_epoch: u64,
        generation: u64,
    },
    Merge {
        ids: Vec<String>,
        generation: u64,
    },
    Ocr {
        id: String,
        generation: u64,
    },
    Image {
        sha: String,
        preview: bool,
        generation: u64,
    },
    Paste {
        entry: ClipboardEntry,
        mode: PasteMode,
        generation: u64,
    },
    Pin {
        entry: ClipboardEntry,
        generation: u64,
    },
    Delete {
        id: String,
        generation: u64,
    },
}
struct PreparedImagePaste {
    sha256: String,
    png: Arc<Vec<u8>>,
    data: Vec<(u32, Arc<Vec<u8>>)>,
}

#[derive(serde::Deserialize)]
struct EntityChip {
    label: String,
    original: String,
}

enum Completed {
    Entities {
        id: String,
        chips: Vec<EntityChip>,
        generation: u64,
    },
    Ocr {
        id: String,
        generation: u64,
        result: Result<String, String>,
    },
    Image {
        sha: String,
        preview: bool,
        generation: u64,
        result: Result<Vec<u8>, String>,
    },
    Paste {
        generation: u64,
        entry: ClipboardEntry,
        mode: PasteMode,
        result: Result<Option<PreparedImagePaste>, String>,
    },
    Changed {
        generation: u64,
        result: Result<(), String>,
    },
}

fn image_bytes(core: &VitralCore, sha: &str, preview: bool) -> Result<Vec<u8>, String> {
    let store = core.clipboard_blob_store().map_err(|e| e.to_string())?;
    if preview {
        if store.blob_path(sha).is_none() {
            core.clipboard_fetch_blob(sha).map_err(|e| e.to_string())?;
        }
        return store
            .read_blob(sha)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "图片尚未下载".into());
    }
    let path = store
        .thumb_path(sha)
        .or_else(|| store.blob_path(sha))
        .ok_or("Enter 下载图片")?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("图片超过大小限制".into());
    }
    // Bound decoding before resizing a missing-thumbnail fallback to cache size.
    let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|e| e.to_string())?
        .thumbnail(160, 96);
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(png.into_inner())
}

fn text_bytes(s: &str) -> Vec<u8> {
    wide(s).into_iter().flat_map(u16::to_le_bytes).collect()
}
fn prepare_image_paste(
    core: &VitralCore,
    entry: &ClipboardEntry,
    mode: PasteMode,
) -> Result<PreparedImagePaste, String> {
    if !matches!(mode, PasteMode::Normal | PasteMode::Copy) {
        return Err("图片没有可粘贴的纯文本".into());
    }
    let sha256 = entry.media.as_ref().ok_or("图片元数据缺失")?.sha256.clone();
    let png = Arc::new(
        core.clipboard_blob_store()
            .map_err(|error| error.to_string())?
            .read_blob(&sha256)
            .map_err(|error| error.to_string())?
            .ok_or("图片尚未下载")?,
    );
    let v5 = windows_dib::png_to_dibv5(&png).map_err(|error| error.to_string())?;
    let dib = windows_dib::png_to_dib_opaque(&png).map_err(|error| error.to_string())?;
    let png_format = unsafe { RegisterClipboardFormatW(wide("PNG").as_ptr()) };
    if png_format == 0 {
        return Err(error("RegisterClipboardFormatW"));
    }
    Ok(PreparedImagePaste {
        sha256,
        data: vec![
            (png_format, Arc::clone(&png)),
            (17, Arc::new(v5)),
            (8, Arc::new(dib)),
        ],
        png,
    })
}

fn prepare_paste(
    entry: &ClipboardEntry,
    mode: PasteMode,
) -> Result<Vec<(u32, Arc<Vec<u8>>)>, String> {
    if entry.kind == ClipboardKind::Image {
        return Err("图片尚未在后台准备完成".into());
    }
    let content = match mode {
        PasteMode::SingleLine => entry
            .content
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        PasteMode::Trim => entry.content.trim().to_owned(),
        _ => entry.content.clone(),
    };
    let mut data = Vec::new();
    if matches!(mode, PasteMode::Normal | PasteMode::Copy) {
        if let Some(html) = entry
            .html_content
            .as_deref()
            .filter(|_| entry.kind == ClipboardKind::Html)
        {
            let html_format = unsafe { RegisterClipboardFormatW(wide("HTML Format").as_ptr()) };
            if html_format == 0 {
                return Err(error("RegisterClipboardFormatW"));
            }
            data.push((
                html_format,
                Arc::new(windows_dib::build_cf_html(html, None)),
            ));
        }
    }
    data.push((13, Arc::new(text_bytes(&content))));
    Ok(data)
}

fn worker(
    core: Arc<VitralCore>,
    hwnd: usize,
    epoch: Arc<AtomicU64>,
    tasks: mpsc::Receiver<Work>,
    results: mpsc::Sender<Completed>,
) {
    for task in tasks {
        let completed = match task {
            Work::Entities {
                id,
                text, editor_id, editor_epoch,
                generation,
            } => {
                if epoch.load(Ordering::Acquire) != generation {
                    continue;
                }
                let chips = vitral_core::commands::execute(
                    &core,
                    "clipboard-entities",
                    &serde_json::json!({"text":text, "editor_id":editor_id,"editor_epoch":editor_epoch}),
                )
                .ok()
                .and_then(|mut r| serde_json::from_value(r["entities"].take()).ok())
                .unwrap_or_default();
                Completed::Entities {
                    id,
                    chips,
                    generation,
                }
            }
            Work::Ocr { id, generation } => {
                if epoch.load(Ordering::Acquire) != generation {
                    continue;
                }
                let result = core
                    .clipboard_ocr_image(Some(&id), None)
                    .map(|value| value["text"].as_str().unwrap_or_default().to_owned())
                    .map_err(|error| error.to_string());
                Completed::Ocr {
                    id,
                    generation,
                    result,
                }
            }
            Work::Merge { ids, generation } => {
                if epoch.load(Ordering::Acquire) != generation {
                    continue;
                }
                let mut entry = ClipboardEntry {
                    id: "merged".into(),
                    mime_type: "text/plain".into(),
                    ..Default::default()
                };
                let result = core
                    .clipboard_merge_paste(&ids, "\n")
                    .map(|text| entry.content = text)
                    .map_err(|error| error.to_string());
                Completed::Paste {
                    generation,
                    entry,
                    mode: PasteMode::LocalPaste,
                    result: result.map(|()| None),
                }
            }
            Work::Image {
                sha,
                preview,
                generation,
            } => {
                if preview && epoch.load(Ordering::Acquire) != generation {
                    continue;
                }
                let result = image_bytes(&core, &sha, preview).and_then(|png| {
                    windows_dib::png_to_dib_opaque(&png).map_err(|e| e.to_string())
                });
                Completed::Image {
                    sha,
                    preview,
                    generation,
                    result,
                }
            }
            Work::Paste {
                entry,
                mode,
                generation,
            } => {
                if epoch.load(Ordering::Acquire) != generation {
                    continue;
                }
                // Cancellation may happen during a download. The worker never
                // promotes a copy or writes the system clipboard.
                let result = if entry.kind == ClipboardKind::Image {
                    entry
                        .media
                        .as_ref()
                        .ok_or_else(|| "图片元数据缺失".to_owned())
                        .and_then(|media| {
                            let store = core.clipboard_blob_store().map_err(|e| e.to_string())?;
                            if store.blob_path(&media.sha256).is_none() {
                                core.clipboard_fetch_blob(&media.sha256)
                                    .map_err(|e| e.to_string())?;
                            }
                            prepare_image_paste(&core, &entry, mode).map(Some)
                        })
                } else {
                    Ok(None)
                };
                Completed::Paste {
                    generation,
                    entry,
                    mode,
                    result,
                }
            }
            Work::Pin { entry, generation } => {
                if epoch.load(Ordering::Acquire) != generation {
                    continue;
                }
                let result = if entry.pinned {
                    core.clipboard_unpin(&entry.id)
                } else {
                    core.clipboard_pin(&entry.id, entry.shortcut_code.as_deref())
                };
                Completed::Changed {
                    generation,
                    result: result.map(|_| ()).map_err(|e| e.to_string()),
                }
            }
            Work::Delete { id, generation } => {
                if epoch.load(Ordering::Acquire) != generation {
                    continue;
                }
                Completed::Changed {
                    generation,
                    result: core
                        .clipboard_delete(&id)
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                }
            }
        };
        if results.send(completed).is_err() {
            break;
        }
        unsafe {
            PostMessageW(hwnd as HWND, RESULT, 0, 0);
        }
    }
}

struct Global(HGLOBAL);
impl Drop for Global {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                GlobalFree(self.0);
            }
        }
    }
}
struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}
unsafe fn write_clipboard(
    hwnd: HWND,
    data: &[(u32, Arc<Vec<u8>>)],
    copy_id: &str,
    self_writes: &crate::windows_clipboard::SelfWrites,
) -> Result<u32, String> {
    let mut handles = Vec::new();
    for (format, bytes) in data {
        let handle = Global(GlobalAlloc(GMEM_MOVEABLE, bytes.len()));
        if handle.0.is_null() {
            return Err(error("GlobalAlloc"));
        }
        let ptr = GlobalLock(handle.0);
        if ptr.is_null() {
            return Err(error("GlobalLock"));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
        GlobalUnlock(handle.0);
        handles.push((*format, handle));
    }
    if OpenClipboard(hwnd) == 0 {
        return Err(error("OpenClipboard"));
    }
    let _clipboard = Clipboard;
    {
        let mut recent = self_writes.lock().map_err(|_| "Quick Paste copy ID lock")?;
        if recent.len() == 16 {
            recent.pop_front();
        }
        recent.push_back(copy_id.to_owned());
    }
    if EmptyClipboard() == 0 {
        return Err(error("EmptyClipboard"));
    }
    // Publish the self-copy marker first, including on a later partial failure.
    handles.rotate_right(1);
    for (format, mut handle) in handles {
        if SetClipboardData(format, handle.0).is_null() {
            return Err(error("SetClipboardData"));
        }
        handle.0 = null_mut();
    }
    // Snapshot while the clipboard is still locked; another writer cannot race it.
    Ok(GetClipboardSequenceNumber())
}

unsafe fn send_paste() -> Result<(), String> {
    fn key(vk: u16, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        }
    }
    let mut inputs = Vec::new();
    for vk in [
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_RMENU,
        VK_LWIN,
        VK_RWIN,
    ] {
        if GetAsyncKeyState(vk as i32) < 0 {
            inputs.push(key(vk, KEYEVENTF_KEYUP));
        }
    }
    inputs.extend([
        key(VK_CONTROL, 0),
        key(VK_V, 0),
        key(VK_V, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ]);
    let sent = SendInput(
        inputs.len() as u32,
        inputs.as_ptr(),
        size_of::<INPUT>() as i32,
    );
    if sent != inputs.len() as u32 {
        // A partial injection must not leave our Ctrl or V pressed.
        let release = [key(VK_V, KEYEVENTF_KEYUP), key(VK_CONTROL, KEYEVENTF_KEYUP)];
        SendInput(
            release.len() as u32,
            release.as_ptr(),
            size_of::<INPUT>() as i32,
        );
        return Err(error("SendInput (目标可能具有更高权限)"));
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Palette {
    background: u32,
    text: u32,
    muted: u32,
    selected: u32,
    accent: u32,
}
// Control-color callbacks can run synchronously inside UI mutations. Keep their
// copied palette separate from State, without exposing a reentrant State reference.
thread_local! {
    // TrackPopupMenu runs a nested message loop. Preserve actions delivered by
    // that loop until the outer owner can process them without borrowing State.
    static DEFERRED: std::cell::RefCell<VecDeque<MSG>> = const { std::cell::RefCell::new(VecDeque::new()) };
    static PREVIEW_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CONTROL_COLORS: std::cell::Cell<(Palette, HBRUSH)> = const {
        std::cell::Cell::new((Palette { background: 0, text: 0, muted: 0, selected: 0, accent: 0 }, null_mut()))
    };
}
fn color(c: RgbaColor) -> u32 {
    c.r as u32 | ((c.g as u32) << 8) | ((c.b as u32) << 16)
}
unsafe fn palette() -> (Palette, bool) {
    let mut light = 1u32;
    let mut size = 4;
    RegGetValueW(
        HKEY_CURRENT_USER,
        wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
        wide("AppsUseLightTheme").as_ptr(),
        RRF_RT_REG_DWORD,
        null_mut(),
        (&mut light as *mut u32).cast(),
        &mut size,
    );
    let p = if light == 0 {
        TOKENS.dark
    } else {
        TOKENS.light
    };
    let blend = |c: RgbaColor| {
        let bg = p.surface_popover;
        let mix = |fg: u8, bg: u8| {
            ((fg as u32 * c.a as u32 + bg as u32 * (255 - c.a as u32)) / 255) as u8
        };
        mix(c.r, bg.r) as u32 | ((mix(c.g, bg.g) as u32) << 8) | ((mix(c.b, bg.b) as u32) << 16)
    };
    (
        Palette {
            background: color(p.surface_popover),
            text: color(p.text_primary),
            muted: color(p.text_secondary),
            selected: blend(p.accent_soft),
            accent: color(p.accent_text),
        },
        light == 0,
    )
}

struct State {
    core: Arc<VitralCore>,
    hwnd: HWND,
    search: HWND,
    preview_edit: HWND,
    previous: HWND,
    previous_pid: u32,
    target: Option<ShowRequest>,
    paste_target: Option<(usize, u32, u32)>,
    self_writes: crate::windows_clipboard::SelfWrites,
    visible: bool,
    preview: bool,
    menu_open: bool,
    entries: Vec<ClipboardEntry>,
    filtered: Vec<usize>,
    query: String,
    category: usize,
    selected: usize,
    selected_ids: Vec<String>,
    entity_id: Option<String>,
    chips: Vec<EntityChip>,
    chip_offset: usize,
    preview_ocr: bool,
    offset: usize,
    width: i32,
    height: i32,
    paused: bool,
    busy: bool,
    status: String,
    palette: Palette,
    brush: HBRUSH,
    font: HFONT,
    small_font: HFONT,
    cache: VecDeque<(String, Vec<u8>)>,
    requested: HashSet<String>,
    preview_dib: Option<(String, Vec<u8>)>,
    epoch: Arc<AtomicU64>,
    tasks: mpsc::Sender<Work>,
    results: mpsc::Receiver<Completed>,
}
impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.brush);
            DeleteObject(self.font);
            DeleteObject(self.small_font);
        }
    }
}
fn visible_offset(offset: usize, selected: usize, count: usize, rows: usize) -> usize {
    offset
        .min(count.saturating_sub(rows))
        .min(selected)
        .max((selected + 1).saturating_sub(rows))
}

fn shortcut_index(key: u16, count: usize) -> Option<usize> {
    let index = usize::from(key.checked_sub(VK_1)?);
    (index < count.min(9)).then_some(index)
}

impl State {
    fn generation(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    fn cancel(&mut self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.busy = false;
        self.entity_id = None;
        self.chips.clear();
        self.preview_dib = None;
    }
    fn rows(&self) -> usize {
        ((self.height - TOP - FOOTER).max(ROW) / ROW) as usize
    }
    fn entry(&self) -> Option<&ClipboardEntry> {
        self.filtered.get(self.selected).map(|&i| &self.entries[i])
    }
    unsafe fn invalidate(&self) {
        InvalidateRect(self.hwnd, null(), 0);
    }
    unsafe fn refresh(&mut self) {
        let id = self.entry().map(|e| e.id.clone());
        self.entries = self.core.clipboard_state().ring;
        self.selected_ids
            .retain(|id| self.entries.iter().any(|entry| &entry.id == id));
        self.paused = self.core.clipboard_bridge_policy().0;
        self.filter(false);
        if let Some(index) = self
            .filtered
            .iter()
            .position(|&i| Some(&self.entries[i].id) == id.as_ref())
        {
            self.selected = index;
        }
        self.ensure_visible();
    }
    unsafe fn filter(&mut self, reset: bool) {
        self.filtered = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let link = is_link(&e.content);
                let category = match self.category {
                    1 => e.pinned,
                    2 => e.kind == ClipboardKind::Image,
                    3 => link,
                    4 => e.kind != ClipboardKind::Image && !link,
                    _ => true,
                };
                category
                    && (self.query.is_empty()
                        || [
                            e.content.as_str(),
                            e.shortcut_code.as_deref().unwrap_or(""),
                            e.group.as_deref().unwrap_or(""),
                            &e.source_device,
                            e.media
                                .as_ref()
                                .and_then(|media| media.ocr_text.as_deref())
                                .unwrap_or(""),
                            e.media
                                .as_ref()
                                .and_then(|m| m.source_name.as_deref())
                                .unwrap_or(""),
                        ]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&self.query)))
            })
            .map(|(i, _)| i)
            .collect();
        if reset {
            self.selected_ids.clear();
            self.selected = 0;
            self.offset = 0;
        }
        self.selected = self.selected.min(self.filtered.len().saturating_sub(1));
        if reset {
            self.ensure_visible();
        }
    }
    unsafe fn ensure_visible(&mut self) {
        let rows = self.rows();
        self.offset = visible_offset(self.offset, self.selected, self.filtered.len(), rows);
        self.load_entities();
        self.thumbnails();
        self.invalidate();
    }
    fn load_entities(&mut self) {
        if !self.visible || self.entry().map(|e| &e.id) == self.entity_id.as_ref() {
            return;
        }
        self.chips.clear();
        self.chip_offset = 0;
        self.entity_id = self.entry().map(|e| e.id.clone());
        let Some(target) = self.target.as_ref().filter(|t| t.allows_entities(&self.core)) else { return };
        if let Some(entry) = self.entry() {
            let text = entry
                .media
                .as_ref()
                .and_then(|m| m.ocr_text.as_ref())
                .unwrap_or(&entry.content);
            if !text.is_empty() {
                let _ = self.tasks.send(Work::Entities {
                    id: entry.id.clone(),
                    text: text.clone(),
                    editor_id: target.editor_id.clone(), editor_epoch: target.editor_epoch,
                    generation: self.generation(),
                });
            }
        }
    }
    unsafe fn paste_entity(&mut self, index: usize) {
        if self.busy || index >= CHIP_PAGE {
            return;
        }
        let Some(entity) = self.chips.get(self.chip_offset + index) else {
            return;
        };
        let Some(entry) = self
            .entry()
            .filter(|e| Some(&e.id) == self.entity_id.as_ref())
        else {
            return;
        };
        let entry = ClipboardEntry {
            id: entry.id.clone(),
            content: entity.original.clone(),
            mime_type: "text/plain".into(),
            ..Default::default()
        };
        self.queue_paste(entry, PasteMode::LocalPaste);
    }
    fn thumbnails(&mut self) {
        for &i in self.filtered.iter().skip(self.offset).take(self.rows()) {
            if let Some(m) = &self.entries[i].media {
                if !self.cache.iter().any(|(sha, _)| sha == &m.sha256)
                    && self.requested.insert(m.sha256.clone())
                {
                    let _ = self.tasks.send(Work::Image {
                        sha: m.sha256.clone(),
                        preview: false,
                        generation: self.generation(),
                    });
                }
            }
        }
    }
    unsafe fn show(&mut self, request: ShowRequest) {
        let target = request.previous_hwnd as HWND;
        if !valid_target(target, request.previous_pid) || GetForegroundWindow() != target {
            return;
        }
        self.previous = target;
        self.previous_pid = request.previous_pid;
        self.cancel();
        let position = request.position;
        self.target = Some(request);
        self.entity_id = None;
        self.chips.clear();
        self.paste_target = None;
        KillTimer(self.hwnd, 2);
        self.status.clear();
        self.selected_ids.clear();
        self.preview = false;
        PREVIEW_ACTIVE.with(|active| active.set(false));
        self.category = 0;
        self.query.clear();
        self.selected = 0;
        self.offset = 0;
        ShowWindow(self.preview_edit, SW_HIDE);
        SetWindowTextW(self.search, wide("").as_ptr());
        let mut point = POINT::default();
        if let Some((x, y)) = position {
            point = POINT { x, y };
        } else {
            GetCursorPos(&mut point);
        }
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            self.status = error("GetMonitorInfoW");
            return;
        }
        let (x, y, width, height) = placement(point, info.rcWork);
        SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);
        let mut client = RECT::default();
        GetClientRect(self.hwnd, &mut client);
        self.width = client.right;
        self.height = client.bottom;
        MoveWindow(self.search, 14, 14, (self.width - 28).max(1), 28, 1);
        MoveWindow(
            self.preview_edit,
            14,
            TOP + 32,
            (self.width - 28).max(1),
            (self.height - TOP - FOOTER - 40).max(1),
            1,
        );
        self.visible = true;
        self.refresh();
        self.update_theme();
        ShowWindow(self.hwnd, SW_SHOW);
        SetForegroundWindow(self.hwnd);
        SetFocus(self.search);
    }
    unsafe fn hide(&mut self) {
        self.cancel();
        self.visible = false;
        self.preview = false;
        PREVIEW_ACTIVE.with(|active| active.set(false));
        self.status.clear();
        KillTimer(self.hwnd, 2);
        self.paste_target = None;
        ShowWindow(self.preview_edit, SW_HIDE);
        ShowWindow(self.hwnd, SW_HIDE);
    }
    unsafe fn update_theme(&mut self) {
        let (p, dark) = palette();
        self.palette = p;
        let brush = CreateSolidBrush(p.background);
        if !brush.is_null() {
            let old = std::mem::replace(&mut self.brush, brush);
            DeleteObject(old);
        }
        CONTROL_COLORS.with(|colors| colors.set((self.palette, self.brush)));
        let dark = i32::from(dark);
        DwmSetWindowAttribute(
            self.hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(),
            4,
        );
        self.invalidate();
        InvalidateRect(self.search, null(), 1);
        InvalidateRect(self.preview_edit, null(), 1);
    }
    unsafe fn move_selection(&mut self, delta: isize) {
        if self.filtered.is_empty() {
            return;
        }
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.filtered.len() - 1);
        self.ensure_visible();
        if self.preview {
            self.preview = false;
            self.toggle_preview();
        }
    }
    unsafe fn toggle_preview(&mut self) {
        if self.preview {
            self.preview = false;
            PREVIEW_ACTIVE.with(|active| active.set(false));
            self.preview_dib = None;
            ShowWindow(self.preview_edit, SW_HIDE);
            SetFocus(self.search);
            self.invalidate();
            return;
        }
        let Some(entry) = self.entry().cloned() else {
            return;
        };
        self.preview = true;
        PREVIEW_ACTIVE.with(|active| active.set(true));
        self.preview_dib = None;
        self.preview_ocr = false;
        self.status.clear();
        if let Some(media) = &entry.media {
            self.status = "正在加载预览…".into();
            let _ = self.tasks.send(Work::Image {
                sha: media.sha256.clone(),
                preview: true,
                generation: self.generation(),
            });
        } else {
            SetWindowTextW(self.preview_edit, wide(&entry.content).as_ptr());
            ShowWindow(self.preview_edit, SW_SHOW);
            SetFocus(self.preview_edit);
        }
        self.invalidate();
    }
    unsafe fn paste(&mut self, mode: PasteMode) {
        if self.busy {
            return;
        }
        let Some(entry) = self.entry().cloned() else {
            return;
        };
        self.queue_paste(entry, mode);
    }
    unsafe fn queue_paste(&mut self, entry: ClipboardEntry, mode: PasteMode) {
        self.busy = true;
        self.status = "正在准备剪贴板…".into();
        let _ = self.tasks.send(Work::Paste {
            entry,
            mode,
            generation: self.generation(),
        });
        self.invalidate();
    }
    unsafe fn merge_paste(&mut self) {
        if self.busy || self.selected_ids.len() < 2 {
            return;
        }
        self.busy = true;
        self.status = "正在合并选中项…".into();
        let _ = self.tasks.send(Work::Merge {
            ids: self.selected_ids.clone(),
            generation: self.generation(),
        });
        self.invalidate();
    }
    unsafe fn ocr(&mut self) {
        if self.busy {
            return;
        }
        let Some(entry) = self
            .entry()
            .filter(|entry| entry.kind == ClipboardKind::Image)
        else {
            return;
        };
        let id = entry.id.clone();
        self.busy = true;
        self.status = "正在本机识字…".into();
        let _ = self.tasks.send(Work::Ocr {
            id,
            generation: self.generation(),
        });
        self.invalidate();
    }
    unsafe fn copy_ocr(&mut self) {
        if self.busy {
            return;
        }
        let Some(entry) = self.entry().cloned() else {
            return;
        };
        let Some(text) = entry
            .media
            .as_ref()
            .and_then(|media| media.ocr_text.clone())
        else {
            return;
        };
        self.busy = true;
        let _ = self.tasks.send(Work::Paste {
            entry: ClipboardEntry {
                id: entry.id,
                content: text,
                mime_type: "text/plain".into(),
                ..Default::default()
            },
            mode: PasteMode::LocalCopy,
            generation: self.generation(),
        });
    }
    unsafe fn change_entry(&mut self, delete: bool) {
        if self.busy {
            return;
        }
        let Some(entry) = self.entry().cloned() else {
            return;
        };
        self.busy = true;
        self.status = "正在更新…".into();
        let generation = self.generation();
        let _ = self.tasks.send(if delete {
            Work::Delete {
                id: entry.id,
                generation,
            }
        } else {
            Work::Pin { entry, generation }
        });
        self.invalidate();
    }
    unsafe fn key(&mut self, key: u16, modifiers: isize) {
        let ctrl = modifiers & 1 != 0;
        let shift = modifiers & 2 != 0;
        if ctrl && (VK_1..=VK_9).contains(&key) {
            if shift {
                self.paste_entity((key - VK_1) as usize);
            } else if let Some(index) =
                shortcut_index(key, self.filtered.len()).filter(|_| !self.busy)
            {
                if self.preview {
                    self.toggle_preview();
                }
                self.selected_ids.clear();
                self.selected = index;
                self.ensure_visible();
                self.paste(PasteMode::Normal);
            }
            return;
        }
        match key {
            VK_ESCAPE if self.busy => self.hide(),
            VK_ESCAPE if self.preview => self.toggle_preview(),
            VK_ESCAPE => self.hide(),
            VK_F3 | VK_SPACE => self.toggle_preview(),
            VK_UP => self.move_selection(-1),
            VK_DOWN => self.move_selection(1),
            VK_PRIOR => self.move_selection(-(self.rows() as isize)),
            VK_NEXT => self.move_selection(self.rows() as isize),
            VK_TAB => {
                if self.preview {
                    self.toggle_preview();
                }
                self.category = (self.category + if shift { 4 } else { 1 }) % 5;
                self.filter(true);
            }
            VK_RETURN if self.selected_ids.len() >= 2 => self.merge_paste(),
            VK_O if ctrl => self.ocr(),
            VK_C if ctrl && self.preview_ocr && self.preview => self.copy_ocr(),
            VK_RETURN => self.paste(if shift {
                PasteMode::Plain
            } else {
                PasteMode::Normal
            }),
            VK_C if ctrl => self.paste(PasteMode::Copy),
            VK_P if ctrl => self.change_entry(false),
            VK_DELETE => self.change_entry(true),
            _ => {}
        }
    }
    unsafe fn can_commit(&self, generation: u64) -> bool {
        generation == self.generation()
            && self.visible
            && GetForegroundWindow() == self.hwnd
            && valid_target(self.previous, self.previous_pid)
    }
    unsafe fn results(&mut self) {
        while let Ok(result) = self.results.try_recv() {
            match result {
                Completed::Entities {
                    id,
                    generation,
                    chips,
                } => {
                    if generation == self.generation() && self.entity_id.as_ref() == Some(&id)
                        && self.target.as_ref().is_some_and(|t| t.allows_entities(&self.core))
                        && valid_target(self.previous, self.previous_pid) {
                        self.chips = chips;
                        self.invalidate();
                    }
                }
                Completed::Ocr {
                    id,
                    generation,
                    result,
                } => {
                    if generation != self.generation() {
                        continue;
                    }
                    self.busy = false;
                    self.entity_id = None;
                    self.refresh();
                    match result {
                        Ok(text) if self.entry().is_some_and(|entry| entry.id == id) => {
                            self.preview = true;
                            self.preview_ocr = true;
                            PREVIEW_ACTIVE.with(|active| active.set(true));
                            self.preview_dib = None;
                            SetWindowTextW(self.preview_edit, wide(&text).as_ptr());
                            ShowWindow(self.preview_edit, SW_SHOW);
                            SetFocus(self.preview_edit);
                            self.status = "识字完成 · 点击此处复制文字 · Ctrl+C 复制".into();
                        }
                        Ok(_) => self.status = "识字完成，可搜索图片内文字".into(),
                        Err(error) => self.status = error,
                    }
                    self.invalidate();
                }
                Completed::Image {
                    sha,
                    preview,
                    generation,
                    result,
                } => {
                    if preview {
                        if generation != self.generation()
                            || !self.preview
                            || self.preview_ocr
                            || !self
                                .entry()
                                .and_then(|e| e.media.as_ref())
                                .is_some_and(|m| m.sha256 == sha)
                        {
                            continue;
                        }
                        match result {
                            Ok(dib) => {
                                self.preview_dib = Some((sha, dib));
                                self.status.clear();
                            }
                            Err(e) => self.status = e,
                        }
                    } else {
                        self.requested.remove(&sha);
                        if let Ok(dib) = result {
                            while self.cache.len() >= 64
                                || self.cache.iter().map(|(_, b)| b.len()).sum::<usize>()
                                    + dib.len()
                                    > CACHE_BYTES
                            {
                                if self.cache.pop_front().is_none() {
                                    break;
                                }
                            }
                            if dib.len() <= CACHE_BYTES {
                                self.cache.push_back((sha, dib));
                            }
                        }
                    }
                    self.invalidate();
                }
                Completed::Changed { generation, result } => {
                    if generation != self.generation() {
                        continue;
                    }
                    self.busy = false;
                    self.status = result.err().unwrap_or_default();
                    self.refresh();
                    if self.preview {
                        self.toggle_preview();
                    }
                }
                Completed::Paste {
                    generation,
                    entry,
                    mode,
                    result,
                } => {
                    if generation != self.generation() {
                        continue;
                    }
                    self.busy = false;
                    if !self.can_commit(generation) {
                        self.status = "粘贴目标已不可用".into();
                        self.invalidate();
                        continue;
                    }
                    let result = result.and_then(|prepared| {
                        let marker_format =
                            RegisterClipboardFormatW(wide("Vitral.CopyId").as_ptr());
                        if marker_format == 0 {
                            return Err(error("RegisterClipboardFormatW"));
                        }
                        if !self.can_commit(generation) {
                            return Err("操作已取消".into());
                        }
                        let (copy_id, mut data) = if matches!(
                            mode,
                            PasteMode::SingleLine
                                | PasteMode::Trim
                                | PasteMode::LocalPaste
                                | PasteMode::LocalCopy
                        ) {
                            (
                                format!("{TRANSFORMED_COPY_PREFIX}{}:{generation}", entry.id),
                                prepare_paste(&entry, mode)?,
                            )
                        } else {
                            // Promotion reads the latest history entry. Both the clipboard
                            // bytes and LAN/current copy must describe that same event.
                            let promoted = self
                                .core
                                .clipboard_promote_local_verified(
                                    &entry.id,
                                    matches!(mode, PasteMode::Plain),
                                    prepared.as_ref().map(|image| {
                                        (image.sha256.as_str(), Arc::clone(&image.png))
                                    }),
                                )
                                .map_err(|error| error.to_string())?;
                            let data = if promoted.kind == ClipboardKind::Image {
                                let prepared = prepared.ok_or("图片已变化，请重试")?;
                                if !promoted
                                    .media
                                    .as_ref()
                                    .is_some_and(|media| media.sha256 == prepared.sha256)
                                {
                                    return Err("图片已变化，请重试".into());
                                }
                                prepared.data
                            } else {
                                prepare_paste(&promoted, mode)?
                            };
                            (promoted.id, data)
                        };
                        if !self.can_commit(generation) {
                            return Err("操作已取消".into());
                        }
                        data.push((marker_format, Arc::new(text_bytes(&copy_id))));
                        write_clipboard(self.hwnd, &data, &copy_id, &self.self_writes)
                    });
                    match result {
                        Ok(expected_seq) => {
                            let target = self.previous;
                            let pid = self.previous_pid;
                            self.hide();
                            if valid_target(target, pid)
                                && SetForegroundWindow(target) != 0
                                && !matches!(mode, PasteMode::Copy | PasteMode::LocalCopy)
                            {
                                self.paste_target = Some((target as usize, pid, expected_seq));
                                SetTimer(self.hwnd, 2, 45, None);
                            }
                        }
                        Err(e) => {
                            self.status = e;
                            self.invalidate();
                        }
                    }
                }
            }
        }
    }
    unsafe fn click(&mut self, packed: isize, double: bool, ctrl: bool) {
        let x = packed as i16 as i32;
        let y = (packed >> 16) as i16 as i32;
        if (self.height - FOOTER..self.height - FOOTER + CHIP_HEIGHT).contains(&y) {
            for i in 0..=CHIP_PAGE {
                let bounds = chip_rect(self.width, self.height, i);
                if !(bounds.left..bounds.right).contains(&x) {
                    continue;
                }
                if i == CHIP_PAGE && self.chips.len() > CHIP_PAGE {
                    self.chip_offset += CHIP_PAGE;
                    if self.chip_offset >= self.chips.len() {
                        self.chip_offset = 0;
                    }
                    self.invalidate();
                } else {
                    self.paste_entity(i);
                }
                return;
            }
        } else if self.preview && self.preview_ocr && y >= self.height - FOOTER + CHIP_HEIGHT {
            self.copy_ocr();
        } else if (50..80).contains(&y) {
            if x >= self.width - 82 {
                self.core.clipboard_set_paused(!self.paused);
                self.paused = !self.paused;
                self.invalidate();
            } else if x >= 12 {
                let category = ((x - 12) / 58) as usize;
                if category < 5 {
                    if self.preview {
                        self.toggle_preview();
                    }
                    self.category = category;
                    self.filter(true);
                }
            }
        } else if !self.preview && (TOP..TOP + self.rows() as i32 * ROW).contains(&y) {
            let index = self.offset + ((y - TOP) / ROW) as usize;
            if index < self.filtered.len() {
                self.selected = index;
                self.load_entities();
                if !self.busy {
                    self.status.clear();
                }
                let id = self.entries[self.filtered[index]].id.clone();
                if ctrl {
                    if self.selected_ids.contains(&id) {
                        self.selected_ids.retain(|selected| selected != &id);
                    } else if self.selected_ids.len() < 64 {
                        self.selected_ids.push(id);
                    }
                } else {
                    self.selected_ids.clear();
                }
                self.invalidate();
                if double && !ctrl {
                    self.paste(PasteMode::Normal);
                }
            }
        }
        if !self.preview {
            SetFocus(self.search);
        }
    }
    unsafe fn context_menu(&mut self, packed: isize) {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        if packed != -1 && !self.preview {
            let mut point = POINT {
                x: packed as i16 as i32,
                y: (packed >> 16) as i16 as i32,
            };
            ScreenToClient(self.hwnd, &mut point);
            if (TOP..TOP + self.rows() as i32 * ROW).contains(&point.y) {
                let index = self.offset + ((point.y - TOP) / ROW) as usize;
                if index < self.filtered.len() {
                    self.selected = index;
                    self.load_entities();
                    self.invalidate();
                }
            }
        }
        let pinned = self.entry().is_some_and(|e| e.pinned);
        let image = self.entry().is_some_and(|e| e.kind == ClipboardKind::Image);
        for (id, label) in [
            (1, "粘贴纯文本"),
            (2, "合并为单行粘贴"),
            (3, "去除首尾空白粘贴"),
            (4, "仅复制"),
            (5, if pinned { "取消置顶" } else { "置顶" }),
            (6, "删除此条"),
            (
                7,
                if self.paused {
                    "恢复监听"
                } else {
                    "暂停监听"
                },
            ),
            (8, "在管理中心打开"),
            (9, "合并粘贴选中项"),
            (10, "OCR 提取文字"),
            (11, "复制提取文字"),
        ] {
            let disabled = if (id <= 6 && self.entry().is_none())
                || (id <= 3 && image)
                || (id == 9 && self.selected_ids.len() < 2)
                || (id == 10 && !image)
                || (id == 11
                    && self
                        .entry()
                        .and_then(|entry| entry.media.as_ref())
                        .and_then(|media| media.ocr_text.as_ref())
                        .is_none())
            {
                MF_GRAYED
            } else {
                0
            };
            AppendMenuW(menu, MF_STRING | disabled, id, wide(label).as_ptr());
        }
        let mut point = POINT {
            x: packed as i16 as i32,
            y: (packed >> 16) as i16 as i32,
        };
        if packed == -1 {
            point = POINT {
                x: 24,
                y: TOP + ((self.selected.saturating_sub(self.offset)) as i32) * ROW,
            };
            ClientToScreen(self.hwnd, &mut point);
        }
        self.menu_open = true;
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            self.hwnd,
            null(),
        );
        self.menu_open = false;
        DestroyMenu(menu);
        match command {
            1 => self.paste(PasteMode::Plain),
            2 => self.paste(PasteMode::SingleLine),
            3 => self.paste(PasteMode::Trim),
            4 => self.paste(PasteMode::Copy),
            5 => self.change_entry(false),
            6 => self.change_entry(true),
            7 => {
                self.core.clipboard_set_paused(!self.paused);
                self.paused = !self.paused;
                self.invalidate();
            }
            9 => self.merge_paste(),
            10 => self.ocr(),
            11 => self.copy_ocr(),
            8 => {
                self.hide();
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(e) = std::process::Command::new(exe).arg("--clipboard").spawn() {
                        eprintln!("Vitral: clipboard management: {e}");
                    }
                }
            }
            _ => {}
        }
        if GetForegroundWindow() != self.hwnd && self.visible {
            self.hide();
        }
    }
}

unsafe fn valid_target(hwnd: HWND, expected_pid: u32) -> bool {
    let mut pid = 0;
    !hwnd.is_null()
        && IsWindow(hwnd) != 0
        && GetWindowThreadProcessId(hwnd, &mut pid) != 0
        && pid == expected_pid
}

fn is_link(text: &str) -> bool {
    let text = text.trim_start();
    text.get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
        || text
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
}
fn placement(point: POINT, work: RECT) -> (i32, i32, i32, i32) {
    let width = 420.min((work.right - work.left).max(1));
    let height = 460.min((work.bottom - work.top).max(1));
    (
        point
            .x
            .saturating_add(10)
            .clamp(work.left, work.right - width),
        point
            .y
            .saturating_add(14)
            .clamp(work.top, work.bottom - height),
        width,
        height,
    )
}

unsafe fn fill(dc: HDC, rect: RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(dc, &rect, brush);
    DeleteObject(brush);
}
unsafe fn text(dc: HDC, value: &str, mut rect: RECT, color: u32, flags: u32) {
    SetTextColor(dc, color);
    // Row previews are bounded; full content lives in the scrollable native EDIT.
    let value: String = value.chars().take(320).collect();
    let value = wide(&value);
    DrawTextW(
        dc,
        value.as_ptr(),
        value.len() as i32 - 1,
        &mut rect,
        flags | DT_NOPREFIX,
    );
}
unsafe fn draw_dib(dc: HDC, dib: &[u8], rect: RECT) {
    if dib.len() < 40 {
        return;
    }
    let width = i32::from_le_bytes(dib[4..8].try_into().unwrap());
    let height = i32::from_le_bytes(dib[8..12].try_into().unwrap()).abs();
    if width <= 0 || height <= 0 {
        return;
    }
    let scale = ((rect.right - rect.left) as f64 / width as f64)
        .min((rect.bottom - rect.top) as f64 / height as f64);
    let w = (width as f64 * scale).max(1.0) as i32;
    let h = (height as f64 * scale).max(1.0) as i32;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: width,
            biHeight: i32::from_le_bytes(dib[8..12].try_into().unwrap()),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let old = SetStretchBltMode(dc, HALFTONE);
    SetBrushOrgEx(dc, 0, 0, null_mut());
    StretchDIBits(
        dc,
        rect.left + (rect.right - rect.left - w) / 2,
        rect.top + (rect.bottom - rect.top - h) / 2,
        w,
        h,
        0,
        0,
        width,
        height,
        dib[40..].as_ptr().cast(),
        &info,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
    SetStretchBltMode(dc, old);
}
fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}
fn chip_rect(width: i32, height: i32, index: usize) -> RECT {
    let step = ((width - 60) / CHIP_PAGE as i32).max(1);
    let x = 12 + step * index as i32;
    let y = height - FOOTER;
    rect(
        x,
        y,
        if index == CHIP_PAGE {
            width - 12
        } else {
            x + step - 4
        },
        y + CHIP_HEIGHT - 4,
    )
}
unsafe fn paint(state: &State, dc: HDC) {
    let p = state.palette;
    let w = state.width;
    let h = state.height;
    fill(dc, rect(0, 0, w, h), p.background);
    SetBkMode(dc, TRANSPARENT as i32);
    let old = SelectObject(dc, state.font);
    for (i, label) in ["全部", "置顶", "图片", "链接", "文本"].iter().enumerate() {
        let x = 12 + i as i32 * 58;
        if i == state.category {
            fill(dc, rect(x, 50, x + 54, 80), p.selected);
        }
        text(
            dc,
            label,
            rect(x, 50, x + 54, 80),
            if i == state.category {
                p.accent
            } else {
                p.muted
            },
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
    text(
        dc,
        if state.paused { "恢复" } else { "暂停" },
        rect(w - 80, 50, w - 12, 80),
        p.accent,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    if state.preview {
        if let Some(entry) = state.entry() {
            SelectObject(dc, state.small_font);
            let info = if let Some(media) = &entry.media {
                format!(
                    "{}×{} · {:.1} KiB · {}",
                    media.width,
                    media.height,
                    media.byte_len as f64 / 1024.0,
                    entry.source_device
                )
            } else {
                format!(
                    "{} 字符 · {}",
                    entry.content.chars().count(),
                    entry.source_device
                )
            };
            text(
                dc,
                &info,
                rect(14, TOP, w - 14, TOP + 28),
                p.muted,
                DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            if let Some((_, dib)) = &state.preview_dib {
                draw_dib(dc, dib, rect(14, TOP + 32, w - 14, h - FOOTER - 8));
            }
        }
    } else {
        for (n, &index) in state
            .filtered
            .iter()
            .skip(state.offset)
            .take(state.rows())
            .enumerate()
        {
            let entry = &state.entries[index];
            let y = TOP + n as i32 * ROW;
            if (state.selected_ids.len() >= 2 && state.selected_ids.contains(&entry.id))
                || (state.selected_ids.len() < 2 && state.selected == state.offset + n)
            {
                fill(dc, rect(8, y, w - 8, y + ROW - 2), p.selected);
            }
            SelectObject(dc, state.small_font);
            if state.offset + n < 9 {
                text(
                    dc,
                    &(state.offset + n + 1).to_string(),
                    rect(12, y + 5, 32, y + ROW),
                    p.muted,
                    DT_CENTER,
                );
            }
            let mut x = 40;
            if let Some(media) = &entry.media {
                if let Some((_, dib)) = state.cache.iter().find(|(sha, _)| sha == &media.sha256) {
                    draw_dib(dc, dib, rect(40, y + 5, 100, y + ROW - 7));
                } else {
                    text(
                        dc,
                        "图片",
                        rect(40, y + 10, 100, y + ROW),
                        p.muted,
                        DT_SINGLELINE,
                    );
                }
                x = 110;
            }
            SelectObject(dc, state.font);
            let title = if let Some(media) = &entry.media {
                media
                    .source_name
                    .clone()
                    .unwrap_or_else(|| format!("{}×{} 图片", media.width, media.height))
            } else {
                entry.content.replace(['\r', '\n', '\t'], " ")
            };
            text(
                dc,
                &title,
                rect(x, y + 3, w - 18, y + 27),
                p.text,
                DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            let mut tags = Vec::new();
            if entry.pinned {
                tags.push("置顶".to_owned());
            }
            if let Some(code) = &entry.shortcut_code {
                tags.push(code.clone());
            }
            if let Some(group) = &entry.group {
                tags.push(group.clone());
            }
            if let Some(media) = &entry.media {
                tags.push(format!("{}×{}", media.width, media.height));
            } else {
                tags.push(format!("{} 字符", entry.content.chars().count()));
            }
            tags.push(entry.source_device.clone());
            SelectObject(dc, state.small_font);
            text(
                dc,
                &tags.join(" · "),
                rect(x, y + 29, w - 18, y + ROW - 2),
                p.muted,
                DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
        if state.filtered.is_empty() {
            text(
                dc,
                "没有匹配的剪贴板记录",
                rect(20, TOP + 24, w - 20, h - FOOTER),
                p.muted,
                DT_CENTER | DT_SINGLELINE,
            );
        }
    }
    SelectObject(dc, state.small_font);
    for (i, entity) in state
        .chips
        .iter()
        .skip(state.chip_offset)
        .take(CHIP_PAGE)
        .enumerate()
    {
        let bounds = chip_rect(w, h, i);
        fill(dc, bounds, p.selected);
        let label = format!(
            "{} [{}] {}",
            i + 1,
            entity.label,
            entity.original.chars().take(16).collect::<String>()
        );
        text(
            dc,
            &label,
            bounds,
            p.accent,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }
    if state.chips.len() > CHIP_PAGE {
        text(
            dc,
            "更多",
            chip_rect(w, h, CHIP_PAGE),
            p.accent,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
    let footer = h - FOOTER + CHIP_HEIGHT;
    if state.status.is_empty() && state.selected_ids.len() >= 2 {
        text(
            dc,
            &format!("已选 {} 条 · Enter 合并粘贴", state.selected_ids.len()),
            rect(14, footer + 4, w - 14, h - 4),
            p.accent,
            DT_SINGLELINE,
        );
    } else if state.status.is_empty() {
        text(
            dc,
            "Enter 粘贴 · Shift+Enter 纯文本 · Ctrl+1~9 前九项",
            rect(14, footer + 3, w - 14, h - 23),
            p.muted,
            DT_SINGLELINE,
        );
        text(
            dc,
            if state.chips.is_empty() {
                "F3 预览 · Ctrl+O 识字 · Ctrl+点击 多选"
            } else {
                "Ctrl+Shift+1~3 粘贴上方字段 · F3 预览"
            },
            rect(14, h - 23, w - 14, h - 3),
            p.muted,
            DT_SINGLELINE,
        );
    } else {
        text(
            dc,
            &state.status,
            rect(14, footer + 4, w - 14, h - 4),
            p.accent,
            DT_WORDBREAK | DT_END_ELLIPSIS,
        );
    }
    SelectObject(dc, old);
}

unsafe fn render(state: &State) {
    let dc = GetDC(state.hwnd);
    if dc.is_null() {
        return;
    }
    let memory = CreateCompatibleDC(dc);
    let bitmap = CreateCompatibleBitmap(dc, state.width, state.height);
    if !memory.is_null() && !bitmap.is_null() {
        let old = SelectObject(memory, bitmap);
        paint(state, memory);
        BitBlt(dc, 0, 0, state.width, state.height, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old);
    } else {
        paint(state, dc);
    }
    DeleteObject(bitmap);
    DeleteDC(memory);
    ReleaseDC(state.hwnd, dc);
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    message: u32,
    w: usize,
    l: isize,
    _: usize,
    preview: usize,
) -> isize {
    match message {
        WM_IME_STARTCOMPOSITION => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1);
        }
        WM_IME_ENDCOMPOSITION => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        WM_GETDLGCODE => return DLGC_WANTALLKEYS as isize,
        WM_KEYDOWN if GetWindowLongPtrW(hwnd, GWLP_USERDATA) & 1 == 0 => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let key = w as u16;
            let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
            let shift = GetKeyState(VK_SHIFT as i32) < 0;
            let empty = GetWindowTextLengthW(hwnd) == 0;
            let mut start = 0u32;
            let mut end = 0u32;
            SendMessageW(
                hwnd,
                EM_GETSEL,
                (&mut start as *mut u32) as usize,
                (&mut end as *mut u32) as isize,
            );
            let handled = matches!(key, VK_ESCAPE | VK_F3 | VK_TAB | VK_RETURN)
                || (preview == 0 && matches!(key, VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT))
                || (ctrl && (matches!(key, VK_C | VK_P | VK_O) || (VK_1..=VK_9).contains(&key)))
                || (key == VK_SPACE && (empty || PREVIEW_ACTIVE.with(|active| active.get())))
                || (key == VK_DELETE && (preview != 0 || (start == end && (ctrl || empty))));
            if handled {
                if matches!(key, VK_RETURN | VK_TAB | VK_ESCAPE | VK_SPACE)
                    || (ctrl && (matches!(key, VK_C | VK_P | VK_O) || (VK_1..=VK_9).contains(&key)))
                {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 2);
                }
                // Process Esc before a worker result already waiting in the OS
                // queue; reposting the key would otherwise let that result win.
                DEFERRED.with(|queue| {
                    queue.borrow_mut().push_back(MSG {
                        hwnd: GetParent(hwnd),
                        message: KEY,
                        wParam: w,
                        lParam: isize::from(ctrl) | (isize::from(shift) << 1),
                        ..Default::default()
                    })
                });
                return 0;
            }
        }
        WM_CHAR if GetWindowLongPtrW(hwnd, GWLP_USERDATA) & 1 == 0 => {
            if GetWindowLongPtrW(hwnd, GWLP_USERDATA) & 2 != 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return 0;
            }
        }
        WM_MOUSEWHEEL if preview == 0 => {
            PostMessageW(GetParent(hwnd), WHEEL, w, l);
            return 0;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(edit_proc), 1);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, w, l)
}

// Procedures post actions; rendering and mutations run outside DispatchMessageW.
// Even synchronous control/focus notifications cannot reenter a State borrow.
unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, w: usize, l: isize) -> isize {
    match message {
        FILEBOX | SHOW | KEY | FILTER | HIDE | CLICK | MENU | WHEEL | THEME | RESULT | RENDER | WM_TIMER => {
            DEFERRED.with(|queue| {
                queue.borrow_mut().push_back(MSG {
                    hwnd,
                    message,
                    wParam: w,
                    lParam: l,
                    ..Default::default()
                })
            });
            return 0;
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            PostMessageW(hwnd, RENDER, 0, 0);
            return 0;
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            return CONTROL_COLORS.with(|colors| {
                let (palette, brush) = colors.get();
                SetTextColor(w as HDC, palette.text);
                SetBkColor(w as HDC, palette.background);
                brush as isize
            });
        }
        WM_ERASEBKGND => return 1,
        WM_COMMAND if (w >> 16) as u32 == EN_CHANGE && w as u16 == 1 => {
            PostMessageW(hwnd, FILTER, 0, 0);
            return 0;
        }
        WM_ACTIVATE if w as u16 == WA_INACTIVE as u16 => {
            PostMessageW(hwnd, HIDE, 0, 0);
        }
        WM_CLOSE => {
            PostMessageW(hwnd, HIDE, 1, 0);
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            PostMessageW(
                hwnd,
                CLICK,
                usize::from(message == WM_LBUTTONDBLCLK)
                    | (usize::from(GetKeyState(VK_CONTROL as i32) < 0) << 1),
                l,
            );
            return 0;
        }
        WM_CONTEXTMENU => {
            PostMessageW(hwnd, MENU, 0, l);
            return 0;
        }
        WM_MOUSEWHEEL => {
            PostMessageW(hwnd, WHEEL, w, l);
            return 0;
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            PostMessageW(hwnd, THEME, 0, 0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, message, w, l)
}

unsafe fn create_font(height: i32) -> HFONT {
    CreateFontW(
        height,
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide("Segoe UI").as_ptr(),
    )
}
unsafe fn run(
    core: Arc<VitralCore>,
    self_writes: crate::windows_clipboard::SelfWrites,
    pending: Arc<Mutex<Option<ShowRequest>>>,
    ready: mpsc::SyncSender<Result<usize, String>>,
) {
    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let instance = GetModuleHandleW(null());
    let class_name = wide("VitralQuickPaste");
    let class = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        lpszClassName: class_name.as_ptr(),
        ..Default::default()
    };
    if RegisterClassW(&class) == 0 {
        let _ = ready.send(Err(error("RegisterClassW")));
        return;
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        class_name.as_ptr(),
        wide("Vitral Quick Paste").as_ptr(),
        WS_POPUP | WS_BORDER | WS_CLIPCHILDREN,
        0,
        0,
        420,
        460,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if hwnd.is_null() {
        let _ = ready.send(Err(error("CreateWindowExW")));
        UnregisterClassW(class_name.as_ptr(), instance);
        return;
    }
    let search = CreateWindowExW(
        0,
        wide("EDIT").as_ptr(),
        wide("").as_ptr(),
        WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
        14,
        14,
        392,
        28,
        hwnd,
        1usize as HMENU,
        instance,
        null(),
    );
    let preview_edit = CreateWindowExW(
        0,
        wide("EDIT").as_ptr(),
        wide("").as_ptr(),
        WS_CHILD | WS_VSCROLL | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_READONLY as u32,
        14,
        TOP + 32,
        392,
        286,
        hwnd,
        2usize as HMENU,
        instance,
        null(),
    );
    let (palette, _) = palette();
    let brush = CreateSolidBrush(palette.background);
    let font = create_font(-15);
    let small_font = create_font(-12);
    if search.is_null()
        || preview_edit.is_null()
        || brush.is_null()
        || font.is_null()
        || small_font.is_null()
        || SetWindowSubclass(search, Some(edit_proc), 1, 0) == 0
        || SetWindowSubclass(preview_edit, Some(edit_proc), 1, 1) == 0
    {
        let _ = ready.send(Err(error("Quick Paste controls")));
        DestroyWindow(hwnd);
        DeleteObject(brush);
        DeleteObject(font);
        DeleteObject(small_font);
        UnregisterClassW(class_name.as_ptr(), instance);
        return;
    }
    SendMessageW(search, WM_SETFONT, font as usize, 0);
    SendMessageW(preview_edit, WM_SETFONT, font as usize, 0);
    SendMessageW(search, EM_LIMITTEXT, 4096, 0);
    SendMessageW(
        search,
        EM_SETCUEBANNER,
        0,
        wide("搜索正文、简码、文件名、设备或分组").as_ptr() as isize,
    );
    let rounded = 2i32;
    DwmSetWindowAttribute(hwnd, 33, (&rounded as *const i32).cast(), 4);
    let epoch = Arc::new(AtomicU64::new(0));
    let (tasks, receiver) = mpsc::channel();
    let (sender, results) = mpsc::channel();
    let worker_core = core.clone();
    let worker_epoch = epoch.clone();
    let handle = hwnd as usize;
    let worker =
        std::thread::spawn(move || worker(worker_core, handle, worker_epoch, receiver, sender));
    let mut state = Box::new(State {
        core,
        hwnd,
        search,
        preview_edit,
        previous: null_mut(),
        previous_pid: 0,
        target: None,
        paste_target: None,
        self_writes,
        visible: false,
        preview: false,
        menu_open: false,
        entries: Vec::new(),
        filtered: Vec::new(),
        query: String::new(),
        category: 0,
        selected: 0,
        selected_ids: Vec::new(),
        entity_id: None,
        chips: Vec::new(),
        chip_offset: 0,
        preview_ocr: false,
        offset: 0,
        width: 418,
        height: 458,
        paused: false,
        busy: false,
        status: String::new(),
        palette,
        brush,
        font,
        small_font,
        cache: VecDeque::new(),
        requested: HashSet::new(),
        preview_dib: None,
        epoch,
        tasks,
        results,
    });
    CONTROL_COLORS.with(|colors| colors.set((state.palette, state.brush)));
    state.refresh();
    SetTimer(hwnd, 1, 1000, None);
    if ready.send(Ok(hwnd as usize)).is_ok() {
        let mut message = MSG::default();
        loop {
            if let Some(next) = DEFERRED.with(|queue| queue.borrow_mut().pop_front()) {
                message = next;
            } else if GetMessageW(&mut message, null_mut(), 0, 0) <= 0 {
                break;
            }
            match message.message {
                FILEBOX => {
                    use windows_sys::Win32::UI::Shell::*;
                    let action = message.lParam as u32;
                    if matches!(action, NIN_BALLOONUSERCLICK | WM_LBUTTONUP) {
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe).arg("--filebox").spawn();
                        }
                    }
                    if matches!(action, NIN_BALLOONUSERCLICK | NIN_BALLOONTIMEOUT | NIN_BALLOONHIDE | WM_LBUTTONUP) {
                        Shell_NotifyIconW(NIM_DELETE, &NOTIFYICONDATAW {
                            cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default()
                        });
                    }
                }
                SHOW => {
                    let request = pending.lock().ok().and_then(|mut request| request.take());
                    if let Some(request) = request {
                        state.show(request);
                    }
                }
                KEY => state.key(message.wParam as u16, message.lParam),
                FILTER => {
                    let mut value = vec![0u16; GetWindowTextLengthW(search) as usize + 1];
                    let len = GetWindowTextW(search, value.as_mut_ptr(), value.len() as i32);
                    state.query = String::from_utf16_lossy(&value[..len as usize]).to_lowercase();
                    if state.preview {
                        state.toggle_preview();
                    }
                    state.filter(true);
                }
                HIDE => {
                    if state.visible
                        && ((!state.menu_open && GetForegroundWindow() != hwnd)
                            || message.wParam == 1)
                    {
                        state.hide();
                    }
                }
                CLICK => state.click(
                    message.lParam,
                    message.wParam & 1 != 0,
                    message.wParam & 2 != 0,
                ),
                MENU => state.context_menu(message.lParam),
                WHEEL => {
                    if !state.preview {
                        state
                            .move_selection(-3 * ((message.wParam >> 16) as i16 as isize).signum());
                    }
                }
                THEME => state.update_theme(),
                RESULT => state.results(),
                RENDER => {
                    if state.visible {
                        render(&state);
                    }
                }
                WM_TIMER if message.wParam == 1 => {
                    if !state.busy && !state.preview {
                        state.refresh();
                    }
                }
                WM_TIMER if message.wParam == 2 => {
                    KillTimer(hwnd, 2);
                    if let Some((target, pid, expected_seq)) = state.paste_target.take() {
                        let target = target as HWND;
                        if valid_target(target, pid)
                            && GetForegroundWindow() == target
                            && GetClipboardSequenceNumber() == expected_seq
                        {
                            if let Err(e) = send_paste() {
                                eprintln!("Vitral: Quick Paste: {e}");
                            }
                        }
                    }
                }
                _ => {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
    state.cancel();
    KillTimer(hwnd, 1);
    KillTimer(hwnd, 2);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    DestroyWindow(hwnd);
    CONTROL_COLORS.with(|colors| colors.set((Palette::default(), null_mut())));
    DEFERRED.with(|queue| queue.borrow_mut().clear());
    drop(state);
    let _ = worker.join();
    UnregisterClassW(class_name.as_ptr(), instance);
}

pub(super) fn start(
    core: Arc<VitralCore>,
    self_writes: crate::windows_clipboard::SelfWrites,
) -> Result<QuickPasteHandle, String> {
    let (ready, result) = mpsc::sync_channel(1);
    let pending = Arc::new(Mutex::new(None));
    let requests = pending.clone();
    std::thread::Builder::new()
        .name("vitral-quick-paste".into())
        .spawn(move || unsafe { run(core, self_writes, requests, ready) })
        .map_err(|e| e.to_string())?;
    result
        .recv()
        .map_err(|e| e.to_string())?
        .map(|hwnd| QuickPasteHandle { hwnd, pending })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entity_extraction_requires_original_non_sensitive_editor() {
        let core = VitralCore::init(r#"{"pure_offline":true}"#).unwrap();
        let mut request = ShowRequest {position:None,previous_hwnd:0,previous_pid:1,
            editor_id:String::new(),editor_epoch:0,is_sensitive:true};
        assert!(!request.allows_entities(&core));
        request.is_sensitive = false;
        assert!(request.allows_entities(&core));
        core.editor_context(vitral_core::EditorContext { editor_epoch:Some(1), ..Default::default() }).unwrap();
        assert!(!request.allows_entities(&core));
        request.editor_epoch = 1;
        core.editor_context(vitral_core::EditorContext {editor_id:Some("new".into()),editor_epoch:Some(1),
            ..Default::default()}).unwrap();
        assert!(!request.allows_entities(&core));
    }

    #[test]
    fn ctrl_digits_use_filtered_positions_even_if_offscreen() {
        for rows in 1..=6 {
            for key in VK_1..=VK_9 {
                let index = shortcut_index(key, 18).unwrap();
                assert_eq!(index, (key - VK_1) as usize);
                for old in [0, 6, 14] {
                    let offset = visible_offset(old, index, 18, rows);
                    assert!((offset..offset + rows).contains(&index));
                }
            }
        }
        assert_eq!(shortcut_index(VK_9, 8), None);
        assert_eq!(shortcut_index(VK_1, 0), None);
        assert_eq!(shortcut_index(VK_0, 12), None);
    }
    #[test]
    fn entity_buttons_stay_in_footer_and_do_not_overlap() {
        for width in [318, 418] {
            let mut right = 0;
            for index in 0..=CHIP_PAGE {
                let bounds = chip_rect(width, 458, index);
                assert!(bounds.left >= right && bounds.right < width && bounds.right > bounds.left);
                assert_eq!(bounds.top, 458 - FOOTER);
                right = bounds.right;
            }
        }
    }
    #[test]
    fn popup_stays_in_work_area_with_negative_and_small_monitors() {
        for work in [
            rect(-1920, -200, 0, 880),
            rect(0, 0, 320, 240),
            rect(0, 40, 1920, 1080),
        ] {
            for point in [
                POINT {
                    x: i32::MIN,
                    y: i32::MIN,
                },
                POINT {
                    x: i32::MAX,
                    y: i32::MAX,
                },
                POINT { x: -8, y: 1050 },
            ] {
                let (x, y, w, h) = placement(point, work);
                assert!(
                    x >= work.left && y >= work.top && x + w <= work.right && y + h <= work.bottom
                );
            }
        }
    }
}
