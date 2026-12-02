//! One event-driven system clipboard bridge per engine host.
use crate::{
    clip::{ClipboardEntry, ClipboardKind, ClipboardPayload},
    clip_media::{self, MAX_CLIPBOARD_IMAGE_BYTES},
    ret::RetentionEngine,
    sync::sha256_hex,
    windows_dib, VitralCore,
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*, Threading::*},
    UI::{Shell::DragQueryFileW, WindowsAndMessaging::*},
};

pub(super) type SelfWrites = Arc<Mutex<VecDeque<String>>>;

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const MAX_GLOBAL_BYTES: usize = 128 * 1024 * 1024 + 1024 * 1024;
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn win_error(operation: &str) -> String {
    format!("{operation}: {}", std::io::Error::last_os_error())
}

// Clipboard and untransferred HGLOBAL ownership are scoped, including partial writes.
struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}
unsafe fn open_clipboard_with_retry(hwnd: HWND) -> Result<Clipboard, String> {
    for attempt in 0..5 {
        if OpenClipboard(hwnd) != 0 {
            return Ok(Clipboard);
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    Err(win_error("OpenClipboard"))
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
impl Global {
    unsafe fn allocate(bytes: &[u8]) -> Result<Self, String> {
        let handle = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len()));
        if handle.0.is_null() {
            return Err(win_error("GlobalAlloc"));
        }
        let data = GlobalLock(handle.0).cast::<u8>();
        if data.is_null() {
            return Err(win_error("GlobalLock"));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        GlobalUnlock(handle.0);
        Ok(handle)
    }
    unsafe fn transfer(&mut self, format: u32) -> Result<(), String> {
        if SetClipboardData(format, self.0).is_null() {
            return Err(win_error("SetClipboardData"));
        }
        self.0 = null_mut();
        Ok(())
    }
}
fn text_bytes(text: &str) -> Vec<u8> {
    wide(text).into_iter().flat_map(u16::to_le_bytes).collect()
}
unsafe fn read_bytes(format: u32) -> Result<Option<Vec<u8>>, String> {
    if IsClipboardFormatAvailable(format) == 0 {
        return Ok(None);
    }
    let handle = GetClipboardData(format);
    if handle.is_null() {
        return Err(win_error("GetClipboardData"));
    }
    let size = GlobalSize(handle);
    if size == 0 || size > MAX_GLOBAL_BYTES {
        return Err("clipboard allocation exceeds limit or is empty".into());
    }
    let data = GlobalLock(handle).cast::<u8>();
    if data.is_null() {
        return Err(win_error("GlobalLock"));
    }
    let result = std::slice::from_raw_parts(data, size).to_vec();
    GlobalUnlock(handle);
    Ok(Some(result))
}
unsafe fn read_text(format: u32) -> Result<Option<String>, String> {
    let Some(bytes) = read_bytes(format)? else {
        return Ok(None);
    };
    let words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&word| word != 0)
        .collect();
    Ok(Some(String::from_utf16_lossy(&words)))
}
struct Formats {
    png: u32,
    html: u32,
    marker: u32,
    exclude: u32,
    history: u32,
}
impl Formats {
    unsafe fn register() -> Result<Self, String> {
        unsafe fn format(name: &str) -> Result<u32, String> {
            let value = RegisterClipboardFormatW(wide(name).as_ptr());
            if value == 0 {
                Err(win_error("RegisterClipboardFormatW"))
            } else {
                Ok(value)
            }
        }
        Ok(Self {
            png: format("PNG")?,
            html: format("HTML Format")?,
            marker: format("Vitral.CopyId")?,
            exclude: format("ExcludeClipboardContentFromMonitorProcessing")?,
            history: format("CanIncludeInClipboardHistory")?,
        })
    }
}
unsafe fn excluded_owner(excluded: &[String]) -> Result<bool, String> {
    if excluded.is_empty() {
        return Ok(false);
    }
    let owner = GetClipboardOwner();
    if owner.is_null() {
        return Err("cannot identify clipboard owner".into());
    }
    let mut pid = 0;
    GetWindowThreadProcessId(owner, &mut pid);
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return Err(win_error("OpenProcess clipboard owner"));
    }
    let mut path = vec![0u16; 32768];
    let mut size = path.len() as u32;
    let success = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size);
    let error = if success == 0 {
        Some(win_error("QueryFullProcessImageNameW"))
    } else {
        None
    };
    CloseHandle(process);
    if let Some(error) = error {
        return Err(error);
    }
    let path = String::from_utf16_lossy(&path[..size as usize]);
    let name = path.rsplit('\\').next().unwrap_or(&path);
    Ok(excluded
        .iter()
        .any(|app| app.eq_ignore_ascii_case(&path) || app.eq_ignore_ascii_case(name)))
}

enum Capture {
    Image(Vec<u8>, Option<String>),
    Bitmap(Vec<u8>, Option<String>),
    File(PathBuf),
    Text(String),
    Html(String, String),
    Empty,
}
fn entry_sha256(entry: &ClipboardEntry) -> String {
    if entry.kind == ClipboardKind::Image {
        entry
            .media
            .as_ref()
            .map(|media| media.sha256.clone())
            .or_else(|| entry.content_sha256.clone())
            .unwrap_or_default()
    } else if let Some(html) = entry.html_content.as_ref().filter(|_| entry.kind == ClipboardKind::Html) {
        sha256_hex(format!("{}\0{html}", entry.content).as_bytes())
    } else {
        sha256_hex(entry.content.as_bytes())
    }
}
struct Bridge {
    formats: Formats,
    self_writes: SelfWrites,
    applied_id: String,
    applied_content_sha256: String,
    applied_text_sha256: String,
    applied_at: Instant,
    local_changed_at: u64,
    last_sequence: u32,
    last_checked_copy_id: String,
    last_lan_revision: u64,
    pending_capture: bool,
    pending_sequence: u32,
    pending_changed_at: u64,
    capture_retry_at: Instant,
    capture_retry_delay: Duration,
    initial_capture: bool,
    initial_copy: Option<ClipboardEntry>,
}
impl Bridge {
    fn remember(&mut self, entry: &ClipboardEntry, sha: String) {
        self.applied_id.clone_from(&entry.id);
        if entry.kind != ClipboardKind::Image {
            self.applied_text_sha256 = sha256_hex(entry.content.as_bytes());
        } else {
            self.applied_text_sha256.clear();
        }
        self.applied_content_sha256 = sha;
        self.applied_at = Instant::now();
    }
    fn duplicate(&self, sha: &str) -> bool {
        sha == self.applied_content_sha256
            && self.applied_at.elapsed() < Duration::from_millis(1500)
    }
    unsafe fn read_capture(&self) -> Result<Capture, String> {
        // A present but malformed preferred image is an error; never quietly sync its URL text.
        let image = if let Some(png) = read_bytes(self.formats.png)? {
            Some((png, false))
        } else if let Some(dib) = read_bytes(CF_DIBV5)? {
            Some((dib, true))
        } else {
            read_bytes(CF_DIB)?.map(|dib| (dib, true))
        };
        if let Some((bytes, is_dib)) = image {
            let url = match read_bytes(self.formats.html) {
                Ok(html) => html
                    .as_deref()
                    .and_then(windows_dib::extract_html_source_url),
                Err(error) => {
                    eprintln!("Vitral: Windows clipboard HTML metadata: {error}");
                    None
                }
            };
            return Ok(if is_dib {
                Capture::Bitmap(bytes, url)
            } else {
                Capture::Image(bytes, url)
            });
        }
        if IsClipboardFormatAvailable(CF_HDROP) != 0 {
            let drop = GetClipboardData(CF_HDROP);
            if drop.is_null() {
                return Err(win_error("GetClipboardData CF_HDROP"));
            }
            if DragQueryFileW(drop, u32::MAX, null_mut(), 0) == 1 {
                let length = DragQueryFileW(drop, 0, null_mut(), 0);
                if length == 0 || length > 32767 {
                    return Err("invalid clipboard file path".into());
                }
                let mut path = vec![0u16; length as usize + 1];
                if DragQueryFileW(drop, 0, path.as_mut_ptr(), length + 1) != length {
                    return Err(win_error("DragQueryFileW"));
                }
                use std::os::windows::ffi::OsStringExt;
                let path = PathBuf::from(std::ffi::OsString::from_wide(&path[..length as usize]));
                if clip_media::is_supported_image_extension(&path) {
                    return Ok(Capture::File(path));
                }
            }
        }
        Ok(match read_text(CF_UNICODETEXT)? {
            Some(text) if !text.trim().is_empty() => {
                let html = match read_bytes(self.formats.html) {
                    Ok(bytes) => bytes.as_deref().and_then(windows_dib::extract_cf_html_fragment),
                    Err(error) => { eprintln!("Vitral: Windows clipboard HTML: {error}"); None }
                };
                match html { Some(html) => Capture::Html(text, html), None => Capture::Text(text) }
            },
            _ => Capture::Empty,
        })
    }
    unsafe fn request_capture(&mut self) {
        let sequence = GetClipboardSequenceNumber();
        if sequence == self.last_sequence && !self.initial_capture {
            return;
        }
        if !self.pending_capture || sequence != self.pending_sequence {
            self.pending_capture = true;
            self.pending_sequence = sequence;
            self.pending_changed_at = RetentionEngine::now_epoch_ms();
            self.capture_retry_at = Instant::now();
            self.capture_retry_delay = Duration::from_millis(100);
        }
    }
    unsafe fn retry_capture(&mut self, core: &VitralCore, hwnd: HWND) -> Result<(), String> {
        if !self.pending_capture {
            return Ok(());
        }
        // A fresh copy supersedes a failed capture and resets its backoff.
        self.request_capture();
        if Instant::now() < self.capture_retry_at {
            return Ok(());
        }
        let result = self.capture(core, hwnd);
        if self.pending_capture {
            self.capture_retry_at = Instant::now() + self.capture_retry_delay;
            self.capture_retry_delay = (self.capture_retry_delay * 2).min(Duration::from_secs(2));
        }
        result
    }
    unsafe fn capture(&mut self, core: &VitralCore, hwnd: HWND) -> Result<(), String> {
        if core.clipboard_bridge_policy().0 {
            self.last_sequence = GetClipboardSequenceNumber();
            self.pending_capture = false;
            self.initial_capture = false;
            self.initial_copy = None;
            self.local_changed_at = self.pending_changed_at;
            self.applied_content_sha256.clear();
            self.applied_text_sha256.clear();
            return Ok(());
        }
        // On OpenClipboard failure pending_capture stays set for a timed retry.
        let clipboard = open_clipboard_with_retry(hwnd)?;
        self.pending_capture = false;
        self.last_sequence = GetClipboardSequenceNumber();
        if self.last_sequence != self.pending_sequence {
            self.pending_changed_at = RetentionEngine::now_epoch_ms();
        }
        let previous_changed_at = self.local_changed_at;
        // Unsupported/private local copies still protect the clipboard from older remote data.
        self.local_changed_at = self.pending_changed_at;
        let (paused, sensitive, excluded) = core.clipboard_bridge_policy();
        // Resolve the owner only while holding the clipboard lock: it cannot be replaced now.
        if paused || excluded_owner(&excluded)? {
            self.initial_capture = false;
            self.initial_copy = None;
            self.applied_content_sha256.clear();
            self.applied_text_sha256.clear();
            return Ok(());
        }
        let marker = read_text(self.formats.marker)?.filter(|id| !id.is_empty());
        let current = core.sync.lock().clipboard.current().current_copy.clone();
        let transformed = marker.as_deref()
            .and_then(|id| id.strip_prefix(crate::windows_quick_paste::TRANSFORMED_COPY_PREFIX))
            .filter(|id| !id.is_empty());
        let promoted = current.as_ref().filter(|entry| marker.as_deref() == Some(entry.id.as_str()));
        let recent = marker.as_ref().filter(|id| {
            self.self_writes.lock().is_ok_and(|recent| recent.contains(id))
        });
        let applied = marker.as_ref().filter(|id| **id == self.applied_id);
        if let Some(id) = transformed.or_else(|| promoted.map(|entry| entry.id.as_str()))
            .or_else(|| recent.or(applied).map(String::as_str)) {
            // Quick Paste registers its marker before writing. Match it even if a
            // concurrent remote copy has already replaced the core's current ID.
            let image = transformed.is_none() && IsClipboardFormatAvailable(self.formats.png) != 0;
            let sha = if image {
                sha256_hex(&read_bytes(self.formats.png)?.ok_or("Quick Paste PNG missing")?)
            } else {
                sha256_hex(read_text(CF_UNICODETEXT)?.unwrap_or_default().as_bytes())
            };
            self.applied_id = id.to_owned();
            self.applied_content_sha256.clone_from(&sha);
            self.applied_text_sha256 = if image { String::new() } else { sha };
            self.applied_at = Instant::now();
            self.last_checked_copy_id = id.to_owned();
            self.last_sequence = GetClipboardSequenceNumber();
            self.initial_capture = false;
            self.initial_copy = None;
            if transformed.is_some() {
                // A local text transform lasts until a genuinely newer copy arrives.
                if let Some(entry) = &current {
                    self.local_changed_at = self.local_changed_at.max(entry.timestamp_ms.saturating_add(1));
                }
            } else {
                self.local_changed_at = previous_changed_at;
            }
            return Ok(());
        }
        let startup_marker = marker.clone().filter(|_| self.initial_capture);
        if let Some(id) = &startup_marker {
            // This is an old Vitral write even if the persisted current copy is already newer.
            self.applied_id.clone_from(id);
            self.applied_content_sha256.clear();
            self.applied_text_sha256.clear();
            self.local_changed_at = previous_changed_at;
        }
        let initial_copy = if self.initial_capture {
            self.initial_capture = false;
            self.initial_copy.take()
        } else {
            None
        };
        if sensitive
            && (IsClipboardFormatAvailable(self.formats.exclude) != 0
                || read_bytes(self.formats.history)?
                    .is_some_and(|v| v.get(..4) == Some(&[0, 0, 0, 0])))
        {
            self.applied_content_sha256.clear();
            self.applied_text_sha256.clear();
            self.last_sequence = GetClipboardSequenceNumber();
            return Ok(());
        }
        let capture = self.read_capture()?;
        // Snapshot the sequence under the same lock as the content, never after CloseClipboard.
        self.last_sequence = GetClipboardSequenceNumber();
        drop(clipboard);
        // Decoding bitmaps and all file-system access happen outside the system clipboard lock.
        let capture = match capture {
            Capture::Bitmap(dib, url) => Capture::Image(
                windows_dib::dib_to_png(&dib).map_err(|e| e.to_string())?,
                url,
            ),
            other => other,
        };
        if let Capture::File(path) = &capture {
            let metadata = path.metadata().map_err(|e| e.to_string())?;
            if !metadata.is_file() || metadata.len() > MAX_CLIPBOARD_IMAGE_BYTES as u64 {
                return Ok(());
            }
        }
        let ts = self.local_changed_at;
        let sha = match &capture {
            Capture::Image(png, _) => sha256_hex(png),
            Capture::Text(text) => sha256_hex(text.as_bytes()),
            Capture::Html(text, html) => sha256_hex(format!("{text}\0{html}").as_bytes()),
            Capture::File(path)
                if initial_copy
                    .as_ref()
                    .is_some_and(|entry| entry.kind == ClipboardKind::Image) =>
            {
                let (png, _, _, _) =
                    clip_media::normalize_image_file_to_png(path).map_err(|e| e.to_string())?;
                sha256_hex(&png)
            }
            _ => String::new(),
        };
        if startup_marker.is_some() {
            self.applied_text_sha256 = if matches!(&capture, Capture::Text(_)) {
                sha.clone()
            } else {
                String::new()
            };
            self.applied_content_sha256 = sha;
            self.applied_at = Instant::now();
            return Ok(());
        }
        if let Some(entry) = initial_copy.filter(|entry| {
            let same_kind = match &capture {
                Capture::Image(_, _) | Capture::File(_) => entry.kind == ClipboardKind::Image,
                Capture::Text(_) => entry.kind == ClipboardKind::Text,
                Capture::Html(_, _) => entry.kind == ClipboardKind::Html,
                _ => false,
            };
            same_kind && !sha.is_empty() && sha == entry_sha256(entry)
        }) {
            self.remember(&entry, sha);
            self.local_changed_at = previous_changed_at;
            return Ok(());
        }
        if !sha.is_empty()
            && (self.duplicate(&sha)
                || (self.applied_at.elapsed() < Duration::from_millis(1500)
                    && matches!(&capture, Capture::Text(_) if sha == self.applied_text_sha256)))
        {
            self.local_changed_at = previous_changed_at;
            return Ok(());
        }
        // A different local copy ends the previous content-deduplication window.
        self.applied_content_sha256.clear();
        self.applied_text_sha256.clear();
        match capture {
            Capture::Image(png, url) => {
                core.clipboard_push_image_local(None, Some(&png), None, url, Some(ts), false)
                    .map_err(|e| e.to_string())?;
            }
            Capture::File(path) => {
                core.clipboard_push_image_local(Some(&path), None, None, None, Some(ts), true)
                    .map_err(|e| e.to_string())?;
            }
            Capture::Html(text, html) => {
                core.clipboard_push_local(ClipboardPayload {
                    kind: ClipboardKind::Html,
                    content: text,
                    mime_type: "text/html".into(),
                    html_content: Some(html),
                    timestamp_ms: ts,
                    ..Default::default()
                });
            }
            Capture::Text(text) => {
                core.clipboard_push_local(ClipboardPayload {
                    content: text,
                    mime_type: "text/plain".into(),
                    timestamp_ms: ts,
                    ..Default::default()
                });
            }
            Capture::Empty => return Ok(()),
            Capture::Bitmap(_, _) => unreachable!("bitmap decoded before capture processing"),
        }
        if let Some(entry) = core
            .quick_paste_state()
            .current_copy
            .filter(|e| e.timestamp_ms == ts)
        {
            self.remember(&entry, entry_sha256(&entry));
        }
        Ok(()) // Captures never rewrite the source clipboard, including Explorer file copies.
    }
    unsafe fn apply_remote(&mut self, core: &VitralCore, hwnd: HWND) -> Result<(), String> {
        if self.pending_capture || core.clipboard_bridge_policy().0 {
            return Ok(());
        }
        let revision = core.clipboard_lan_revision();
        let current = core.quick_paste_state().current_copy;
        let Some(entry) = current else {
            return Ok(());
        };
        if entry.id == self.last_checked_copy_id && revision == self.last_lan_revision {
            return Ok(());
        }
        if entry.id == self.applied_id || entry.timestamp_ms < self.local_changed_at {
            self.last_checked_copy_id = entry.id;
            self.last_lan_revision = revision;
            return Ok(());
        }
        // Do not race a queued WM_CLIPBOARDUPDATE, or a new copy while encoding/locking.
        if GetClipboardSequenceNumber() != self.last_sequence {
            return Ok(());
        }
        let mut data = Vec::new();
        let sha;
        if entry.kind == ClipboardKind::Image {
            let media = entry.media.as_ref().ok_or("image metadata missing")?;
            let png = core
                .clipboard_blob_store()
                .map_err(|e| e.to_string())?
                .read_blob(&media.sha256)
                .map_err(|e| e.to_string())?
                .ok_or("clipboard image blob missing")?;
            let v5 = windows_dib::png_to_dibv5(&png).map_err(|e| e.to_string())?;
            let dib = windows_dib::png_to_dib_opaque(&png).map_err(|e| e.to_string())?;
            sha = sha256_hex(&png);
            data.push((self.formats.png, Global::allocate(&png)?));
            data.push((CF_DIBV5, Global::allocate(&v5)?));
            data.push((CF_DIB, Global::allocate(&dib)?));
        } else {
            sha = entry_sha256(&entry);
            if let Some(html) = entry.html_content.as_deref().filter(|_| entry.kind == ClipboardKind::Html) {
                data.push((self.formats.html, Global::allocate(&windows_dib::build_cf_html(html, None))?));
            }
            data.push((
                CF_UNICODETEXT,
                Global::allocate(&text_bytes(&entry.content))?,
            ));
        }
        data.push((
            self.formats.marker,
            Global::allocate(&text_bytes(&entry.id))?,
        ));
        if core.clipboard_bridge_policy().0 {
            return Ok(());
        }
        let clipboard = open_clipboard_with_retry(hwnd)?;
        if GetClipboardSequenceNumber() != self.last_sequence {
            return Ok(());
        }
        if EmptyClipboard() == 0 {
            return Err(win_error("EmptyClipboard"));
        }
        // Record partial changes too: a failed later format must not be recaptured as local.
        let result = data
            .iter_mut()
            .try_for_each(|(format, handle)| handle.transfer(*format));
        self.last_sequence = GetClipboardSequenceNumber();
        drop(clipboard);
        if let Err(error) = result {
            self.applied_text_sha256.clear();
            self.applied_content_sha256 = sha;
            self.applied_at = Instant::now();
            return Err(error);
        }
        self.remember(&entry, sha);
        self.last_checked_copy_id = entry.id;
        self.last_lan_revision = revision;
        Ok(())
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLIPBOARDUPDATE | WM_TIMER => 0, // Consumed by the owning message loop; no reentrant state borrows.
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}
unsafe fn run(core: std::sync::Weak<VitralCore>, self_writes: SelfWrites) -> Result<(), String> {
    let class_name = wide("Vitral.ClipboardBridge");
    let instance = GetModuleHandleW(null());
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        ..Default::default()
    };
    if RegisterClassExW(&class) == 0 {
        return Err(win_error("RegisterClassExW"));
    }
    let window = CreateWindowExW(
        0,
        class_name.as_ptr(),
        wide("Vitral Clipboard").as_ptr(),
        0,
        0,
        0,
        0,
        0,
        HWND_MESSAGE,
        null_mut(),
        instance,
        null(),
    );
    let result = (|| {
        if window.is_null() {
            return Err(win_error("CreateWindowExW"));
        }
        let formats = Formats::register()?;
        if AddClipboardFormatListener(window) == 0 {
            return Err(win_error("AddClipboardFormatListener"));
        }
        if SetTimer(window, 1, 100, None) == 0 {
            return Err(win_error("SetTimer"));
        }
        let initial_copy = match core.upgrade() {
            Some(core) => core.quick_paste_state().current_copy,
            None => return Ok(()),
        };
        let mut bridge = Bridge {
            formats,
            self_writes,
            applied_id: String::new(),
            applied_content_sha256: String::new(),
            applied_text_sha256: String::new(),
            applied_at: Instant::now(),
            local_changed_at: 0,
            last_sequence: GetClipboardSequenceNumber().wrapping_sub(1),
            last_checked_copy_id: String::new(),
            last_lan_revision: 0,
            pending_capture: false,
            pending_sequence: 0,
            pending_changed_at: 0,
            capture_retry_at: Instant::now(),
            capture_retry_delay: Duration::from_millis(100),
            initial_capture: true,
            initial_copy,
        };
        if PostMessageW(window, WM_CLIPBOARDUPDATE, 0, 0) == 0 {
            return Err(win_error("PostMessageW"));
        }
        loop {
            let mut message = MSG::default();
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                -1 => return Err(win_error("GetMessageW")),
                0 => break,
                _ => {}
            }
            let Some(core) = core.upgrade() else {
                break;
            };
            let outcome = match message.message {
                WM_CLIPBOARDUPDATE => {
                    bridge.request_capture();
                    bridge.retry_capture(&core, window)
                }
                WM_TIMER if message.wParam == 1 => bridge
                    .retry_capture(&core, window)
                    .and_then(|()| bridge.apply_remote(&core, window)),
                _ => Ok(()),
            };
            if let Err(error) = outcome {
                eprintln!("Vitral: Windows clipboard: {error}");
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        Ok(())
    })();
    if !window.is_null() {
        KillTimer(window, 1);
        RemoveClipboardFormatListener(window);
        DestroyWindow(window);
    }
    UnregisterClassW(class_name.as_ptr(), instance);
    result
}
pub(super) fn start(core: Arc<VitralCore>, self_writes: SelfWrites) {
    let core = Arc::downgrade(&core);
    std::thread::spawn(move || unsafe {
        if let Err(error) = run(core, self_writes) {
            eprintln!("Vitral: Windows clipboard bridge stopped: {error}");
        }
    });
}
