#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod windows;
// Share shortcut validation and defaults without loading the input engine in the Linux settings process.
#[path = "../../../../crates/vitral-core/src/shortcuts.rs"]
mod shortcuts;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        Mutex, MutexGuard,
    },
};
#[cfg(not(windows))]
use std::sync::{atomic::AtomicBool, Arc};
use tauri::{Manager, State};
#[cfg(windows)]
use windows::*;

struct Settings {
    path: PathBuf,
    lock: Mutex<()>,
}

const DEFAULT_LOCALSEND_PORT: u16 = 53317;
const MAX_CLIPBOARD_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const RECORDER_OWNER_ID: &str = "desktop_recorder";

fn normalize_lan_friend_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("直连设备地址不能为空".into());
    }
    let value = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let mut url =
        url::Url::parse(&value).map_err(|_| "请输入有效的直连地址（如 192.168.1.20:53317）".to_string())?;
    if url.scheme() != "http"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err("直连地址格式应为 host:port 或 http://host:port".into());
    }
    let authority = raw
        .split_once("://")
        .map_or(raw, |(_, rest)| rest)
        .trim_end_matches('/');
    let has_port = if authority.starts_with('[') {
        authority.contains("]:")
    } else {
        authority.contains(':')
    };
    if has_port
        && authority
            .rsplit(':')
            .next()
            .is_none_or(|port| port.is_empty())
    {
        return Err("直连地址端口格式无效".into());
    }
    if !has_port {
        url.set_port(Some(DEFAULT_LOCALSEND_PORT))
            .map_err(|_| "直连地址端口格式无效".to_string())?;
    }
    let port = url.port().unwrap_or(80);
    let host = url.host_str().ok_or("直连地址主机名无效")?;
    Ok(format!("http://{host}:{port}"))
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn sanitize_relay_filename(default_name: Option<&str>) -> String {
    let raw = default_name.unwrap_or("").trim();
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .take(120)
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    if cleaned.is_empty() {
        "vitral-file.bin".to_string()
    } else {
        cleaned.to_string()
    }
}

fn sanitize_image_filename(default_name: Option<&str>) -> String {
    let raw = default_name.unwrap_or("").trim();
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = base
        .strip_suffix(".png")
        .or_else(|| base.strip_suffix(".PNG"))
        .unwrap_or(base);
    let cleaned: String = stem
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .take(80)
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    if cleaned.is_empty() {
        "vitral-image.png".to_string()
    } else {
        format!("{cleaned}.png")
    }
}

fn vitral_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| app.path().local_data_dir().ok())
            .ok_or("无法定位本机数据目录")?;
        Ok(base.join("Vitral"))
    }
    #[cfg(target_os = "linux")]
    {
        app.path()
            .data_dir()
            .map(|dir| dir.join("vitral"))
            .map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "linux")]
#[link(name = "c")]
extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
}

#[cfg(target_os = "linux")]
fn lock_file_exclusive(file: &fs::File) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    const LOCK_EX: i32 = 2;
    loop {
        if unsafe { flock(file.as_raw_fd(), LOCK_EX) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err.to_string());
        }
    }
}

#[cfg(windows)]
#[repr(C)]
struct RawOverlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: *mut core::ffi::c_void,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LockFileEx(
        hFile: *mut core::ffi::c_void,
        dwFlags: u32,
        dwReserved: u32,
        nNumberOfBytesToLockLow: u32,
        nNumberOfBytesToLockHigh: u32,
        lpOverlapped: *mut RawOverlapped,
    ) -> i32;
}

#[cfg(windows)]
fn lock_file_exclusive(file: &fs::File) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    let mut overlapped = RawOverlapped {
        internal: 0,
        internal_high: 0,
        offset: u32::MAX,
        offset_high: u32::MAX,
        h_event: core::ptr::null_mut(),
    };
    if unsafe {
        LockFileEx(
            file.as_raw_handle() as *mut core::ffi::c_void,
            LOCKFILE_EXCLUSIVE_LOCK,
            0,
            1,
            0,
            &mut overlapped,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

struct SettingsLock<'a> {
    _mem: MutexGuard<'a, ()>,
    lock_file: fs::File,
}

impl SettingsLock<'_> {
    fn read_rev(&mut self) -> Result<u64, String> {
        self.lock_file
            .seek(SeekFrom::Start(0))
            .map_err(|e| e.to_string())?;
        let mut s = String::new();
        self.lock_file
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        Ok(s.trim().parse::<u64>().unwrap_or(0))
    }

    fn write_rev(&mut self, rev: u64) -> Result<(), String> {
        self.lock_file
            .seek(SeekFrom::Start(0))
            .map_err(|e| e.to_string())?;
        self.lock_file.set_len(0).map_err(|e| e.to_string())?;
        self.lock_file
            .write_all(rev.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        self.lock_file.sync_all().map_err(|e| e.to_string())
    }
}

fn lock_settings(settings: &Settings) -> Result<SettingsLock<'_>, String> {
    let mem = settings.lock.lock().map_err(|e| e.to_string())?;
    let dir = settings.path.parent().ok_or("配置目录无效")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lock_path = settings.path.with_extension("json.lock");
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| e.to_string())?;
    lock_file_exclusive(&lock_file)?;
    Ok(SettingsLock {
        _mem: mem,
        lock_file,
    })
}

fn merge_setting_alias(
    fields: &mut serde_json::Map<String, Value>,
    key: &str,
    alias: &str,
) -> Result<(), String> {
    if let Some(legacy) = fields.remove(alias) {
        if fields.get(key).is_some_and(|current| current != &legacy) {
            return Err(format!("配置项 {key} 与旧键 {alias} 冲突"));
        }
        fields.entry(key.to_string()).or_insert(legacy);
    }
    Ok(())
}

fn normalize_raw_settings(cfg: &mut Value) -> Result<(), String> {
    let fields = cfg.as_object_mut().ok_or("配置格式错误")?;
    fields.retain(|_, v| !v.is_null());
    merge_setting_alias(fields, "koofr_endpoint", "webdav_url")?;
    merge_setting_alias(fields, "clipboard_ring_capacity", "clipboard_capacity")?;
    if let Some(devices) = fields.get_mut("known_devices").and_then(Value::as_array_mut) {
        for device in devices {
            if let Some(dev_fields) = device.as_object_mut() {
                dev_fields.retain(|_, v| !v.is_null());
                merge_setting_alias(dev_fields, "device_id", "id")?;
                merge_setting_alias(dev_fields, "usage_count", "transfer_count")?;
            }
        }
    }
    Ok(())
}

fn read_preferences_with_hash(path: &Path) -> Result<(Value, u64), String> {
    match fs::read(path) {
        Ok(bytes) => {
            let hash = fnv1a64(&bytes);
            let mut cfg = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            normalize_raw_settings(&mut cfg)?;
            Ok((cfg, hash))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((
            json!({"adaptive_learning":true,"pure_offline":false,"schema":"double_pinyin_flypy","opencc_mode":"simplified","clipboard_ring_capacity":50,"candidate_font_px":16,"theme":"system"}),
            0,
        )),
        Err(e) => Err(e.to_string()),
    }
}

fn launch_page(args: impl IntoIterator<Item = impl AsRef<str>>) -> &'static str {
    let mut page = "input";
    for arg in args {
        match arg.as_ref() {
            "--inbox" => return "inbox",
            "--clipboard" => page = "library",
            _ => {}
        }
    }
    page
}

fn public_settings(mut cfg: Value, token: &str) -> Value {
    if cfg.get("shortcuts").is_none_or(Value::is_null) {
        cfg["shortcuts"] = json!(shortcuts::defaults());
    }
    for key in [
        "adaptive_learning",
        "prediction_enabled",
        "prediction_skip_dev_apps",
        "profile_distill_enabled",
        "ai_prefer_local",
        "auto_english_for_dev_apps",
        "disable_paired_punct_in_ide",
    ] {
        if cfg.get(key).is_none_or(Value::is_null) {
            cfg[key] = json!(true);
        }
    }
    if cfg.get("undo_commit_on_backspace").is_none_or(Value::is_null) {
        cfg["undo_commit_on_backspace"] = json!(false);
    }
    if cfg.get("auto_micro_space").is_none_or(Value::is_null) {
        cfg["auto_micro_space"] = json!(false);
    }
    if cfg.get("quote_style").is_none_or(Value::is_null) {
        cfg["quote_style"] = json!("curly");
    }
    for key in [
        "default_english_apps",
        "disable_paired_punct_apps",
        "fuzzy_pinyin_pairs",
        "privacy_apps",
    ] {
        if cfg.get(key).is_none_or(Value::is_null) {
            cfg[key] = json!([]);
        }
    }
    if cfg.get("voice_cleanup_mode").is_none_or(Value::is_null) {
        cfg["voice_cleanup_mode"] = json!("light");
    }
    if cfg.get("prediction_delay_ms").is_none_or(Value::is_null) {
        cfg["prediction_delay_ms"] = json!(380);
    }
    if cfg.get("typo_correction_level").is_none_or(Value::is_null) {
        cfg["typo_correction_level"] = json!("standard");
    }
    if cfg.get("fuzzy_pinyin").is_none_or(Value::is_null) {
        cfg["fuzzy_pinyin"] = json!(false);
    }
    if cfg.get("frecency_half_life_sec").is_none_or(Value::is_null) {
        cfg["frecency_half_life_sec"] = json!(604_800u64);
    }
    if cfg.get("schema").is_none_or(Value::is_null) {
        cfg["schema"] = json!("double_pinyin_flypy");
    }
    if cfg.get("opencc_mode").is_none_or(Value::is_null) {
        cfg["opencc_mode"] = json!("simplified");
    }
    if cfg.get("clipboard_ring_capacity").is_none_or(Value::is_null) {
        cfg["clipboard_ring_capacity"] = json!(50u64);
    }
    if cfg.get("clipboard_media_quota_mb").is_none_or(Value::is_null) {
        cfg["clipboard_media_quota_mb"] = json!(200u64);
    }
    if cfg.get("clipboard_media_ttl_days").is_none_or(Value::is_null) {
        cfg["clipboard_media_ttl_days"] = json!(14u64);
    }
    if cfg.get("clipboard_cloud_image_max_mb").is_none_or(Value::is_null) {
        cfg["clipboard_cloud_image_max_mb"] = json!(10u64);
    }
    if cfg.get("clipboard_lan_friends").is_none_or(Value::is_null) {
        cfg["clipboard_lan_friends"] = json!([]);
    }
    if cfg.get("clipboard_paused").is_none_or(Value::is_null) {
        cfg["clipboard_paused"] = json!(false);
    }
    if cfg.get("clipboard_respect_sensitive").is_none_or(Value::is_null) {
        cfg["clipboard_respect_sensitive"] = json!(false);
    }
    if cfg.get("clipboard_excluded_apps").is_none_or(Value::is_null) {
        cfg["clipboard_excluded_apps"] = json!([]);
    }
    if cfg.get("localsend_port").is_none_or(Value::is_null) {
        cfg["localsend_port"] = json!(DEFAULT_LOCALSEND_PORT);
    }
    if cfg.get("candidate_font_px").is_none_or(Value::is_null) {
        cfg["candidate_font_px"] = json!(16u64);
    }
    if cfg.get("theme").is_none_or(Value::is_null) {
        cfg["theme"] = json!("system");
    }
    if cfg.get("pure_offline").is_none_or(Value::is_null) {
        cfg["pure_offline"] = json!(false);
    }
    cfg["shortcut_defaults"] = json!(shortcuts::defaults());
    cfg["shortcut_actions"] = json!(shortcuts::ShortcutAction::ALL.map(|action| json!({"id":action,"label":action.label()})));
    cfg["launch_page"] = json!(launch_page(std::env::args().skip(1)));
    cfg["platform"] = json!(std::env::consts::OS);
    if let Some(fields) = cfg.as_object_mut() {
        fields.remove("linux_english_mode");
    }
    for key in ["ai_api_key", "koofr_password", "sync_key"] {
        let present = cfg.get(key).and_then(Value::as_str).is_some_and(|s| {
            if key == "koofr_password" {
                !s.trim_matches(['\r', '\n']).is_empty()
            } else {
                !s.is_empty()
            }
        });
        cfg[format!("has_{key}")] = json!(present);
        if let Some(fields) = cfg.as_object_mut() {
            fields.remove(key);
        }
    }
    cfg["_settings_token"] = json!(token);
    cfg
}

#[tauri::command]
fn get_settings(settings: State<Settings>) -> Result<Value, String> {
    let mut guard = lock_settings(&settings)?;
    let rev = guard.read_rev()?;
    let (cfg, hash) = read_preferences_with_hash(&settings.path)?;
    let token = format!("{rev}:{hash:016x}");
    Ok(public_settings(cfg, &token))
}

#[cfg(target_os = "linux")]
fn engine_bus_error(error: zbus::Error) -> String {
    let unavailable = match &error {
        zbus::Error::MethodError(name, message, _) if name.as_str() == "dev.vitral.IME.Error" => {
            return message.clone().unwrap_or_else(|| error.to_string());
        }
        zbus::Error::MethodError(name, _, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.Disconnected"
                | "org.freedesktop.DBus.Error.NoServer"
        ),
        zbus::Error::Connection(..) | zbus::Error::InputOutput(_) | zbus::Error::Handshake(_)
        | zbus::Error::Address(_) => true,
        _ => false,
    };
    if unavailable {
        format!("请确认已在 Fcitx5 中启用 Vitral。{error}")
    } else {
        error.to_string()
    }
}

#[cfg(target_os = "linux")]
fn call_engine(command: &str, payload: &Value) -> Result<Value, String> {
    let bus = zbus::blocking::Connection::session().map_err(engine_bus_error)?;
    let proxy =
        zbus::blocking::Proxy::new(&bus, "dev.vitral.IME", "/dev/vitral/IME", "dev.vitral.IME")
            .map_err(engine_bus_error)?;
    let reply: String = proxy
        .call("Command", &(command, payload.to_string()))
        .map_err(engine_bus_error)?;
    serde_json::from_str(&reply).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
fn probe_engine_raw(command: &str, payload: &Value) -> Result<Value, String> {
    call_engine(command, payload)
}

#[tauri::command]
async fn probe_engine(
    app: tauri::AppHandle,
    include_models: Option<bool>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = app.state::<Settings>();
        let public = {
            let mut guard = lock_settings(&settings)?;
            let rev = guard.read_rev()?;
            let (cfg, hash) = read_preferences_with_hash(&settings.path)?;
            let token = format!("{rev}:{hash:016x}");
            public_settings(cfg, &token)
        };
        match probe_engine_raw("is-pure-offline", &json!({})) {
            Ok(live) => {
                let (models_state, ai_route) = if include_models == Some(true) {
                    let models = probe_engine_raw("models-state", &json!({})).ok();
                    let route = probe_engine_raw("ai-inline-route", &json!({}))
                        .ok()
                        .and_then(|v| v.get("route").and_then(Value::as_str).map(String::from));
                    (models.unwrap_or(Value::Null), json!(route))
                } else {
                    (Value::Null, Value::Null)
                };
                Ok(json!({
                    "connected": true,
                    "live_pure_offline": live.get("pure_offline").and_then(Value::as_bool),
                    "ai_route": ai_route,
                    "models_state": models_state,
                    "settings": public,
                }))
            }
            Err(_) => Ok(json!({
                "connected": false,
                "live_pure_offline": Value::Null,
                "ai_route": Value::Null,
                "models_state": Value::Null,
                "settings": public,
            })),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

fn validate_engine_command(command: &str) -> Result<(), String> {
    if command == "clipboard-export-image" {
        return Err("请通过原生保存对话框 save_clipboard_image_as 导出图片".into());
    }
    Ok(())
}

#[tauri::command]
async fn engine(command: String, payload: Value) -> Result<Value, String> {
    validate_engine_command(&command)?;
    tauri::async_runtime::spawn_blocking(move || call_engine(&command, &payload))
        .await
        .map_err(|e| e.to_string())?
}

fn effective_engine_config(mut cfg: Value) -> Value {
    if cfg.get("frecency_half_life_sec").is_none_or(Value::is_null) {
        cfg["frecency_half_life_sec"] = json!(604_800u64);
    }
    if cfg.get("shortcuts").is_none_or(Value::is_null) {
        cfg["shortcuts"] = json!(shortcuts::defaults());
    }
    if cfg.get("schema").is_none_or(Value::is_null) {
        cfg["schema"] = json!("double_pinyin_flypy");
    }
    if cfg.get("opencc_mode").is_none_or(Value::is_null) {
        cfg["opencc_mode"] = json!("simplified");
    }
    if cfg.get("clipboard_ring_capacity").is_none_or(Value::is_null) {
        cfg["clipboard_ring_capacity"] = json!(50u64);
    }
    if cfg.get("clipboard_media_quota_mb").is_none_or(Value::is_null) {
        cfg["clipboard_media_quota_mb"] = json!(200u64);
    }
    if cfg.get("clipboard_media_ttl_days").is_none_or(Value::is_null) {
        cfg["clipboard_media_ttl_days"] = json!(14u64);
    }
    if cfg.get("clipboard_cloud_image_max_mb").is_none_or(Value::is_null) {
        cfg["clipboard_cloud_image_max_mb"] = json!(10u64);
    }
    if cfg.get("clipboard_lan_friends").is_none_or(Value::is_null) {
        cfg["clipboard_lan_friends"] = json!([]);
    }
    if cfg.get("clipboard_paused").is_none_or(Value::is_null) {
        cfg["clipboard_paused"] = json!(false);
    }
    if cfg.get("clipboard_respect_sensitive").is_none_or(Value::is_null) {
        cfg["clipboard_respect_sensitive"] = json!(false);
    }
    if cfg.get("clipboard_excluded_apps").is_none_or(Value::is_null) {
        cfg["clipboard_excluded_apps"] = json!([]);
    }
    if cfg.get("localsend_port").is_none_or(Value::is_null) {
        cfg["localsend_port"] = json!(DEFAULT_LOCALSEND_PORT);
    }
    cfg
}

fn prediction_setting(key: &str, value: &Value) -> Result<Value, String> {
    match key {
        "prediction_trigger_mode" if matches!(value.as_str(), Some("manual_only" | "auto")) =>
            Ok(value.clone()),
        "prediction_shortcut" => {
            let shortcut = shortcuts::normalize_key(value.as_str().unwrap_or_default())?;
            if shortcut.is_empty() {
                return Err("预测快捷键不能为空".into());
            }
            Ok(json!(shortcut))
        }
        _ => Err("无效的预测触发设置".into()),
    }
}

fn configure_payload(cfg: &Value) -> Value {
    let mut payload = effective_engine_config(cfg.clone());
    let has_koofr_pw = payload
        .get("koofr_password")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim_matches(['\r', '\n']).is_empty());
    if !has_koofr_pw {
        payload["clear_koofr_password"] = json!(true);
    }
    payload
}

#[tauri::command]
async fn save_settings(
    app: tauri::AppHandle,
    patch: Value,
    expected_token: Option<String>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let settings = app.state::<Settings>();
        let mut guard = lock_settings(&settings)?;
        let rev = guard.read_rev()?;
        let (mut cfg, hash) = read_preferences_with_hash(&settings.path)?;
        let current_token = format!("{rev}:{hash:016x}");
        if expected_token
            .as_deref()
            .is_some_and(|exp| exp != current_token)
        {
            let persisted_cfg = effective_engine_config(cfg.clone());
            let mut out_token = current_token;
            if cfg != persisted_cfg {
                let serialized =
                    serde_json::to_vec_pretty(&persisted_cfg).map_err(|e| e.to_string())?;
                let next_hash = fnv1a64(&serialized);
                let dir = settings.path.parent().ok_or("配置目录无效")?;
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
                file.write_all(&serialized).map_err(|e| e.to_string())?;
                file.as_file().sync_all().map_err(|e| e.to_string())?;
                file.persist(&settings.path).map_err(|e| e.to_string())?;
                out_token = format!("{rev}:{next_hash:016x}");
                cfg = persisted_cfg;
            }
            let engine_cfg = configure_payload(&cfg);
            let live = call_engine("configure", &engine_cfg);
            let active = live.is_ok();
            let message = live.err();
            return Ok(json!({
                "settings": public_settings(cfg, &out_token),
                "active": active,
                "stale": true,
                "message": message,
            }));
        }
        let patch_map = patch.as_object().ok_or("配置格式错误")?;
        let has_effective_patch = patch_map
            .keys()
            .any(|k| k != "_settings_token" && k != "_settings_version");
        if !has_effective_patch {
            let live = probe_engine_raw("is-pure-offline", &json!({}));
            let active = live.is_ok();
            let message = live.err();
            return Ok(json!({
                "settings": public_settings(cfg, &current_token),
                "active": active,
                "message": message,
            }));
        }
        let fields = cfg.as_object_mut().ok_or("配置格式错误")?;
        let was_offline = fields
            .get("pure_offline")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        for (key, value) in patch_map {
            if key == "_settings_token" || key == "_settings_version" {
                continue;
            }
            match key.as_str() {
                "prediction_trigger_mode" | "prediction_shortcut" => {
                    fields.insert(key.clone(), prediction_setting(key, value)?);
                    continue;
                }
                "shortcuts" => {
                    let mut bindings: Vec<shortcuts::ShortcutBinding> = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
                    shortcuts::normalize(&mut bindings).map_err(|e| e.to_string())?;
                    fields.insert(key.clone(), json!(bindings));
                    continue;
                }
                "adaptive_learning"
                | "prediction_enabled"
                | "prediction_skip_dev_apps"
                | "profile_distill_enabled"
                | "auto_english_for_dev_apps"
                | "disable_paired_punct_in_ide"
                | "auto_micro_space"
                | "undo_commit_on_backspace"
                | "clipboard_paused"
                | "clipboard_respect_sensitive" => {
                    if !value.is_boolean() {
                        return Err("该开关设置应为开启或关闭".into());
                    }
                }
                "fuzzy_pinyin_pairs" => {
                    const VALID_FUZZY: &[&str] = &[
                        "zh_z", "ch_c", "sh_s", "n_l", "f_h", "an_ang", "en_eng", "in_ing",
                    ];
                    if !value.as_array().is_some_and(|arr| {
                        arr.iter().all(|v| {
                            v.as_str().is_some_and(|pair| VALID_FUZZY.contains(&pair))
                        })
                    }) {
                        return Err("模糊音分组包含无效项".into());
                    }
                }
                "quote_style" => {
                    if !matches!(value.as_str(), Some("curly" | "corner")) {
                        return Err("引号风格应为弯引号或直角引号".into());
                    }
                }
                "default_english_apps" | "disable_paired_punct_apps" | "privacy_apps" => {
                    if !value
                        .as_array()
                        .is_some_and(|arr| arr.iter().all(|v| v.is_string()))
                    {
                        return Err("应用规则列表应为字符串数组".into());
                    }
                }
                "voice_cleanup_mode" => {
                    if !matches!(value.as_str(), Some("off" | "light" | "polish")) {
                        return Err("语音口语规整模式应为关闭、轻度规整或保真润色".into());
                    }
                }
                "fuzzy_pinyin" => {
                    if !value.is_boolean() {
                        return Err("模糊音设置应为开启或关闭".into());
                    }
                }
                "typo_correction_level" => {
                    if !matches!(
                        value.as_str(),
                        Some("off" | "conservative" | "standard" | "aggressive")
                    ) {
                        return Err("拼写纠错强度应为关闭、保守、标准或积极".into());
                    }
                }
                "prediction_delay_ms" if !(150..=2000).contains(&value.as_u64().unwrap_or(0)) => {
                    return Err("预测延迟应在 150–2000 ms 之间".into())
                }
                "candidate_font_px" if !(13..=22).contains(&value.as_u64().unwrap_or(0)) => {
                    return Err("候选字号应在 13–22 px 之间".into())
                }
                "clipboard_ring_capacity" => {
                    let cap = value.as_u64().unwrap_or(0);
                    let valid = if expected_token.is_some() {
                        cap >= 1
                    } else {
                        (20..=500).contains(&cap)
                    };
                    if !valid {
                        return Err("剪贴板容量应在 20–500 条之间".into());
                    }
                }
                "clipboard_media_quota_mb" => {
                    if !value.as_u64().is_some_and(|v| (10..=4096).contains(&v)) {
                        return Err("本地图片配额应在 10–4096 MiB 之间".into());
                    }
                }
                "clipboard_media_ttl_days" => {
                    if !value.as_u64().is_some_and(|v| (1..=365).contains(&v)) {
                        return Err("图片保留天数应在 1–365 天之间".into());
                    }
                }
                "clipboard_cloud_image_max_mb" => {
                    if !value.as_u64().is_some_and(|v| v <= 20) {
                        return Err("云端同步单图上限应在 0–20 MiB 之间".into());
                    }
                }
                "clipboard_lan_friends" => {
                    let arr = value
                        .as_array()
                        .ok_or_else(|| "直连设备列表应为字符串数组".to_string())?;
                    let mut normalized = Vec::with_capacity(arr.len());
                    for entry in arr {
                        let raw = entry
                            .as_str()
                            .ok_or_else(|| "直连设备地址应为字符串".to_string())?;
                        let url = normalize_lan_friend_url(raw)?;
                        if !normalized.contains(&url) {
                            normalized.push(url);
                        }
                    }
                    fields.insert(key.clone(), json!(normalized));
                    continue;
                }
                "clipboard_excluded_apps" => {
                    let arr = value
                        .as_array()
                        .ok_or_else(|| "排除应用列表应为字符串数组".to_string())?;
                    let mut normalized = Vec::with_capacity(arr.len());
                    for entry in arr {
                        let app = entry
                            .as_str()
                            .ok_or_else(|| "排除应用名称应为字符串".to_string())?
                            .trim();
                        if !app.is_empty() && !normalized.iter().any(|existing: &String| existing == app) {
                            normalized.push(app.to_string());
                        }
                    }
                    fields.insert(key.clone(), json!(normalized));
                    continue;
                }
                "localsend_port" => {
                    if value.is_null() {
                        fields.remove("localsend_port");
                        continue;
                    }
                    if !value.as_u64().is_some_and(|v| (1024..=65535).contains(&v)) {
                        return Err("局域网监听端口应在 1024–65535 之间".into());
                    }
                }
                "model_catalog_url" if !value.is_null() && !value.is_string() => {
                    return Err("模型目录地址应为 HTTP 或 HTTPS 地址".into());
                }
                "koofr_endpoint" | "ai_endpoint" | "model_catalog_url"
                    if value.as_str().is_some_and(|s| !s.is_empty()) =>
                {
                    let url = url::Url::parse(value.as_str().unwrap())
                        .map_err(|_| "请输入完整的服务地址")?;
                    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                        return Err("请输入 HTTP 或 HTTPS 地址".into());
                    }
                }
                "frecency_half_life_sec" if value.as_u64().is_none_or(|s| s == 0) => {
                    return Err("请输入正数秒".into())
                }
                "prediction_delay_ms"
                | "frecency_half_life_sec"
                | "schema"
                | "opencc_mode"
                | "theme"
                | "candidate_font_px"
                | "model_catalog_url"
                | "koofr_endpoint"
                | "koofr_username"
                | "koofr_password"
                | "sync_key"
                | "ai_endpoint"
                | "ai_api_key"
                | "ai_model"
                | "pure_offline"
                | "ai_tier3_enabled"
                | "ai_prefer_local"
                | "toolbar" => (),
                _ => return Err(format!("未知设置 {key}")),
            }
            fields.insert(key.clone(), value.clone());
        }
        normalize_raw_settings(&mut cfg)?;
        cfg = effective_engine_config(cfg);
        let serialized = serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string())?;
        let next_hash = fnv1a64(&serialized);
        let dir = settings.path.parent().ok_or("配置目录无效")?;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        file.write_all(&serialized).map_err(|e| e.to_string())?;
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        file.persist(&settings.path).map_err(|e| e.to_string())?;
        let next_rev = rev.saturating_add(1);
        guard.write_rev(next_rev)?;
        let next_token = format!("{next_rev}:{next_hash:016x}");
        let next_offline = cfg
            .get("pure_offline")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let offline_ok = if !was_offline && next_offline {
            call_engine("set-pure-offline", &json!({"enabled": true}))
        } else {
            Ok(Value::Null)
        };
        let engine_cfg = configure_payload(&cfg);
        let live = call_engine("configure", &engine_cfg);
        let active = live.is_ok() && offline_ok.is_ok();
        let message = live.err().or_else(|| offline_ok.err());
        Ok(json!({"settings":public_settings(cfg, &next_token),"active":active,"message":message}))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn choose_file(lexicon: bool) -> Option<String> {
    use gtk::prelude::*;
    let chooser = gtk::FileChooserNative::new(
        Some(if lexicon {
            "导入词库"
        } else {
            "选择要发送的文件"
        }),
        None::<&gtk::Window>,
        gtk::FileChooserAction::Open,
        Some("选择"),
        Some("取消"),
    );
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Vitral 词库"));
    for pattern in ["*.scel", "*.dict.yaml", "*.tsv", "*.txt"] {
        filter.add_pattern(pattern);
    }
    if lexicon {
        chooser.add_filter(filter);
    }
    (chooser.run() == gtk::ResponseType::Accept)
        .then(|| chooser.filename())
        .flatten()
        .and_then(|p| p.into_os_string().into_string().ok())
}

#[cfg(target_os = "linux")]
fn choose_save_image_path(default_name: &str) -> Option<String> {
    use gtk::prelude::*;
    let chooser = gtk::FileChooserNative::new(
        Some("另存图片为"),
        None::<&gtk::Window>,
        gtk::FileChooserAction::Save,
        Some("保存"),
        Some("取消"),
    );
    chooser.set_current_name(default_name);
    chooser.set_do_overwrite_confirmation(true);
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("PNG 图片"));
    filter.add_pattern("*.png");
    chooser.add_filter(filter);
    (chooser.run() == gtk::ResponseType::Accept)
        .then(|| chooser.filename())
        .flatten()
        .and_then(|p| p.into_os_string().into_string().ok())
}

#[cfg(target_os = "linux")]
fn choose_save_file_path(default_name: &str) -> Option<String> {
    use gtk::prelude::*;
    let chooser = gtk::FileChooserNative::new(
        Some("另存已接收文件"),
        None::<&gtk::Window>,
        gtk::FileChooserAction::Save,
        Some("保存"),
        Some("取消"),
    );
    chooser.set_current_name(default_name);
    chooser.set_do_overwrite_confirmation(true);
    (chooser.run() == gtk::ResponseType::Accept)
        .then(|| chooser.filename())
        .flatten()
        .and_then(|p| p.into_os_string().into_string().ok())
}

fn open_regular_file_nofollow(path: &Path, allowed_dirs: &[PathBuf]) -> Result<fs::File, String> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0o400_000;
        const O_NONBLOCK: i32 = 0o4_000;
        opts.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    }
    #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0o100_000;
        const O_NONBLOCK: i32 = 0o4_000;
        opts.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    }
    let file = opts.open(path).map_err(|_| "无法读取目标文件".to_string())?;
    let fd_meta = file.metadata().map_err(|_| "无法读取文件信息".to_string())?;
    if !fd_meta.is_file() {
        return Err("目标路径不是有效常规文件".into());
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let fd_path = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .map_err(|_| "无法校验已打开文件路径".to_string())?;
        if !allowed_dirs
            .iter()
            .any(|dir| fd_path != *dir && fd_path.starts_with(dir))
        {
            return Err("禁止读取受限目录以外的文件".into());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = allowed_dirs;
        let path_meta = fs::symlink_metadata(path).map_err(|_| "无法读取文件信息".to_string())?;
        if path_meta.file_type().is_symlink() || !path_meta.is_file() {
            return Err("目标路径不是有效常规文件".into());
        }
    }
    Ok(file)
}

fn allowed_relay_staging_dirs(data_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let data_root =
        fs::canonicalize(data_dir).map_err(|_| "无法访问本机数据根目录".to_string())?;
    let allowed_dirs: Vec<PathBuf> = ["relay-staged", "received_files"]
        .into_iter()
        .filter_map(|sub| {
            let candidate = data_root.join(sub);
            let meta = fs::symlink_metadata(&candidate).ok()?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return None;
            }
            let canon_sub = fs::canonicalize(&candidate).ok()?;
            (canon_sub != data_root && canon_sub.starts_with(&data_root)).then_some(canon_sub)
        })
        .collect();
    if allowed_dirs.is_empty() {
        return Err("文件中转暂存目录不存在或无效".into());
    }
    Ok(allowed_dirs)
}

fn copy_staged_relay_file_in(
    data_dir: &Path,
    staged_path: &str,
    dest_path: &Path,
) -> Result<u64, String> {
    let allowed_dirs = allowed_relay_staging_dirs(data_dir)?;
    let raw_meta =
        fs::symlink_metadata(Path::new(staged_path)).map_err(|_| "无法访问暂存文件".to_string())?;
    if raw_meta.file_type().is_symlink() || !raw_meta.is_file() {
        return Err("禁止读取非常规或符号链接暂存文件".into());
    }
    let canon =
        fs::canonicalize(Path::new(staged_path)).map_err(|_| "无法定位暂存文件".to_string())?;
    if !allowed_dirs
        .iter()
        .any(|dir| canon != *dir && canon.starts_with(dir))
    {
        return Err("仅允许从暂存区另存已接收文件".into());
    }
    if dest_path.as_os_str().is_empty() {
        return Err("目标保存路径不能为空".into());
    }
    if let Ok(dest_meta) = fs::symlink_metadata(dest_path) {
        if dest_meta.file_type().is_symlink() || dest_meta.is_dir() {
            return Err("目标保存路径不能为目录或符号链接".into());
        }
    }
    let dest_parent = dest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or("目标保存目录无效")?;
    let parent_meta = fs::metadata(dest_parent).map_err(|_| "目标保存目录不存在".to_string())?;
    if !parent_meta.is_dir() {
        return Err("目标保存目录无效".into());
    }
    let canon_parent =
        fs::canonicalize(dest_parent).map_err(|_| "目标保存目录无效".to_string())?;
    if allowed_dirs
        .iter()
        .any(|dir| canon_parent == *dir || canon_parent.starts_with(dir))
    {
        return Err("禁止覆盖或保存到文件中转暂存目录内".into());
    }
    let dest_file_name = dest_path.file_name().ok_or("目标保存文件名无效")?;
    let resolved_dest = canon_parent.join(dest_file_name);
    if allowed_dirs
        .iter()
        .any(|dir| resolved_dest == *dir || resolved_dest.starts_with(dir))
    {
        return Err("禁止覆盖或保存到文件中转暂存目录内".into());
    }

    let mut src = open_regular_file_nofollow(&canon, &allowed_dirs)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&canon_parent)
        .map_err(|e| format!("无法在目标目录创建临时文件：{e}"))?;
    let bytes = io::copy(&mut src, &mut tmp).map_err(|e| format!("写入目标文件失败：{e}"))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| format!("落盘目标文件失败：{e}"))?;
    tmp.persist(&resolved_dest)
        .map_err(|e| format!("保存目标文件失败：{}", e.error))?;
    Ok(bytes)
}

fn read_clipboard_image_in(data_dir: &Path, path: &str) -> Result<String, String> {
    use base64::prelude::*;
    let data_root =
        fs::canonicalize(data_dir).map_err(|_| "无法访问剪贴板媒体根目录".to_string())?;
    let allowed_dirs: Vec<PathBuf> = ["clipboard-blobs", "clipboard-thumbs"]
        .into_iter()
        .filter_map(|sub| {
            let candidate = data_root.join(sub);
            let meta = fs::symlink_metadata(&candidate).ok()?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return None;
            }
            let canon_sub = fs::canonicalize(&candidate).ok()?;
            (canon_sub != data_root && canon_sub.starts_with(&data_root)).then_some(canon_sub)
        })
        .collect();
    if allowed_dirs.is_empty() {
        return Err("剪贴板媒体目录不存在或无效".into());
    }

    let raw_meta = fs::symlink_metadata(Path::new(path)).map_err(|_| "无法访问图片文件".to_string())?;
    if raw_meta.file_type().is_symlink() || !raw_meta.is_file() {
        return Err("禁止读取非常规或符号链接文件".into());
    }
    let canon = fs::canonicalize(Path::new(path)).map_err(|_| "无法访问图片文件".to_string())?;
    if !canon
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return Err("仅允许读取 PNG 剪贴板图片".into());
    }
    let allowed = allowed_dirs
        .iter()
        .any(|dir| canon != *dir && canon.starts_with(dir));
    if !allowed {
        return Err("禁止读取剪贴板媒体目录以外的文件".into());
    }

    let file = open_regular_file_nofollow(&canon, &allowed_dirs)?;
    let meta = file.metadata().map_err(|_| "无法读取图片信息".to_string())?;
    if meta.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err("图片大小超过 20 MiB 限制".into());
    }
    let mut limited = file.take(MAX_CLIPBOARD_IMAGE_BYTES + 1);
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = limited
            .read(&mut chunk)
            .map_err(|_| "读取图片内容失败".to_string())?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > MAX_CLIPBOARD_IMAGE_BYTES {
            return Err("图片大小超过 20 MiB 限制".into());
        }
    }
    if bytes.is_empty() {
        return Err("图片大小无效或为空".into());
    }
    Ok(format!(
        "data:image/png;base64,{}",
        BASE64_STANDARD.encode(&bytes)
    ))
}

#[tauri::command]
async fn read_clipboard_image(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let data_dir = vitral_data_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || read_clipboard_image_in(&data_dir, &path))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_clipboard_image_as(
    app: tauri::AppHandle,
    sha256: String,
    default_name: Option<String>,
) -> Result<Value, String> {
    if !is_valid_sha256(&sha256) {
        return Err("无效的图片校验标识".into());
    }
    let suggested = sanitize_image_filename(default_name.as_deref());
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = tx.send(choose_save_image_path(&suggested));
    })
    .map_err(|e| e.to_string())?;
    let selected = tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten())
        .await
        .map_err(|e| e.to_string())?;
    let Some(path) = selected else {
        return Ok(json!({"saved": false}));
    };
    let dest = path.clone();
    tauri::async_runtime::spawn_blocking(move || {
        call_engine(
            "clipboard-export-image",
            &json!({"sha256": sha256, "dest_path": dest}),
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(json!({"saved": true, "path": path}))
}

#[tauri::command]
async fn save_staged_relay_file(
    app: tauri::AppHandle,
    transfer_id: String,
) -> Result<Value, String> {
    let transfer_id = transfer_id.trim().to_string();
    if transfer_id.is_empty() {
        return Err("无效的传输标识".into());
    }
    let data_dir = vitral_data_dir(&app)?;
    let lookup_id = transfer_id.clone();
    let staged = tauri::async_runtime::spawn_blocking(move || -> Result<(String, String), String> {
        let listed = call_engine("relay-list-staged", &json!({}))?;
        let files = listed
            .get("files")
            .and_then(Value::as_array)
            .ok_or("无法读取暂存文件列表")?;
        let entry = files
            .iter()
            .find(|item| item.get("transfer_id").and_then(Value::as_str) == Some(lookup_id.as_str()))
            .ok_or("未找到对应的已暂存文件，可能已被清理")?;
        let local_path = entry
            .get("local_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("暂存文件路径缺失")?
            .to_string();
        let file_name = entry
            .get("file_name")
            .and_then(Value::as_str)
            .unwrap_or("vitral-file.bin")
            .to_string();
        Ok((local_path, file_name))
    })
    .await
    .map_err(|e| e.to_string())??;

    let (local_path, file_name) = staged;
    let suggested = sanitize_relay_filename(Some(&file_name));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = tx.send(choose_save_file_path(&suggested));
    })
    .map_err(|e| e.to_string())?;
    let selected = tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten())
        .await
        .map_err(|e| e.to_string())?;
    let Some(final_dest) = selected else {
        return Ok(json!({"saved": false, "transfer_id": transfer_id}));
    };

    let dest_for_copy = final_dest.clone();
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        copy_staged_relay_file_in(&data_dir, &local_path, Path::new(&dest_for_copy))
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(json!({
        "saved": true,
        "transfer_id": transfer_id,
        "path": final_dest,
        "bytes": bytes,
    }))
}

#[cfg(target_os = "linux")]
struct Capture {
    child: std::process::Child,
    reader: Option<std::thread::JoinHandle<Result<(), String>>>,
    session_id: u64,
    rms_bits: Arc<AtomicU32>,
    cancelled: Arc<AtomicBool>,
    limit_reached: Arc<AtomicBool>,
}
#[cfg(target_os = "linux")]
impl Drop for Capture {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
#[cfg(target_os = "linux")]
type Microphone = Mutex<Option<Capture>>;

#[cfg(target_os = "linux")]
#[tauri::command]
fn start_recording(microphone: State<Microphone>) -> Result<Value, String> {
    use base64::prelude::*;
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    let mut active = microphone.lock().map_err(|e| e.to_string())?;
    if active.is_some() {
        return Err("正在录音".into());
    }
    let started = call_engine("voice-start", &json!({"owner_id": RECORDER_OWNER_ID}))?;
    let session_id = started
        .get("session_id")
        .and_then(Value::as_u64)
        .filter(|&id| id > 0)
        .ok_or("语音会话初始化失败")?;
    let mut child = Command::new("arecord")
        .args(["-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let _ = call_engine(
                "voice-cancel",
                &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
            );
            e.to_string()
        })?;
    let mut stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        let _ = call_engine(
            "voice-cancel",
            &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
        );
        "无法读取麦克风".to_string()
    })?;
    let rms_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
    let cancelled = Arc::new(AtomicBool::new(false));
    let limit_reached = Arc::new(AtomicBool::new(false));
    let rms_writer = Arc::clone(&rms_bits);
    let cancel_flag = Arc::clone(&cancelled);
    let limit_flag = Arc::clone(&limit_reached);
    let reader = std::thread::spawn(move || {
        // 100 ms frames at 16 kHz mono S16_LE (3200 bytes) for live real-RMS metering.
        let mut buf = [0u8; 3200];
        let mut used = 0;
        loop {
            if cancel_flag.load(Ordering::Acquire) || limit_flag.load(Ordering::Acquire) {
                break;
            }
            let n = match stdout.read(&mut buf[used..]) {
                Ok(n) => n,
                Err(_) if cancel_flag.load(Ordering::Acquire) => break,
                Err(e) => return Err(e.to_string()),
            };
            used += n;
            if used == buf.len() || n == 0 {
                if used >= 2 && !cancel_flag.load(Ordering::Acquire) {
                    let res = call_engine(
                        "voice-push-rms",
                        &json!({
                            "schema_version": 1,
                            "owner_id": RECORDER_OWNER_ID,
                            "session_id": session_id,
                            "pcm_i16_b64": BASE64_STANDARD.encode(&buf[..used / 2 * 2])
                        }),
                    );
                    match res {
                        Ok(val) => {
                            let rms = val
                                .get("rms_level")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                                .clamp(0.0, 1.0) as f32;
                            rms_writer.store(rms.to_bits(), Ordering::Release);
                            if val.get("limit_reached").and_then(Value::as_bool) == Some(true) {
                                limit_flag.store(true, Ordering::Release);
                                break;
                            }
                        }
                        Err(_) if cancel_flag.load(Ordering::Acquire) => break,
                        Err(e) => return Err(e),
                    }
                }
                used = 0;
            }
            if n == 0 {
                break;
            }
        }
        rms_writer.store(0.0f32.to_bits(), Ordering::Release);
        Ok(())
    });
    *active = Some(Capture {
        child,
        reader: Some(reader),
        session_id,
        rms_bits,
        cancelled,
        limit_reached,
    });
    Ok(json!({ "ok": true, "session_id": session_id }))
}

#[cfg(target_os = "linux")]
#[tauri::command]
fn get_recording_rms(microphone: State<Microphone>) -> Result<Value, String> {
    let active = microphone.lock().map_err(|e| e.to_string())?;
    let (recording, rms_level, limit_reached, session_id) = match active.as_ref() {
        Some(cap) => (
            true,
            f32::from_bits(cap.rms_bits.load(Ordering::Acquire)),
            cap.limit_reached.load(Ordering::Acquire),
            Some(cap.session_id),
        ),
        None => (false, 0.0f32, false, None),
    };
    Ok(json!({
        "recording": recording,
        "rms_level": rms_level,
        "limit_reached": limit_reached,
        "session_id": session_id,
    }))
}

#[cfg(target_os = "linux")]
#[tauri::command]
async fn cancel_recording(app: tauri::AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mic = app.state::<Microphone>();
        let mut active = mic.lock().map_err(|e| e.to_string())?;
        let cancelled_session = if let Some(mut capture) = active.take() {
            let sid = capture.session_id;
            capture.cancelled.store(true, Ordering::Release);
            let _ = capture.child.kill();
            let _ = capture.child.wait();
            if let Some(reader) = capture.reader.take() {
                let _ = reader.join();
            }
            capture.rms_bits.store(0.0f32.to_bits(), Ordering::Release);
            Some(sid)
        } else {
            None
        };
        let cancel_payload = match cancelled_session {
            Some(sid) => json!({"owner_id": RECORDER_OWNER_ID, "session_id": sid}),
            None => json!({"owner_id": RECORDER_OWNER_ID}),
        };
        let _ = call_engine("voice-cancel", &cancel_payload);
        Ok(json!({ "ok": true, "cancelled": cancelled_session.is_some() }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(target_os = "linux")]
#[tauri::command]
async fn stop_recording(app: tauri::AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mic = app.state::<Microphone>();
        let mut active = mic.lock().map_err(|e| e.to_string())?;
        let mut capture = active.take().ok_or("尚未开始录音")?;
        let session_id = capture.session_id;
        let hit_limit = capture.limit_reached.load(Ordering::Acquire);
        if hit_limit {
            let _ = capture.child.kill();
            let _ = capture.child.wait();
        } else {
            if let Some(status) = capture.child.try_wait().map_err(|e| e.to_string())? {
                if !status.success() {
                    let _ = call_engine(
                        "voice-cancel",
                        &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
                    );
                    return Err("无法从默认麦克风录音".into());
                }
            } else {
                capture.child.kill().map_err(|e| e.to_string())?;
            }
            capture.child.wait().map_err(|e| e.to_string())?;
        }
        if let Some(reader) = capture.reader.take() {
            reader.join().map_err(|_| "麦克风读取失败")??;
        }
        let limit_reached = capture.limit_reached.load(Ordering::Acquire);
        let mut res = call_engine(
            "voice-stop",
            &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
        )?;
        if let Some(obj) = res.as_object_mut() {
            if limit_reached || !obj.contains_key("limit_reached") {
                obj.insert("limit_reached".into(), json!(limit_reached));
            }
        }
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn main() {
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--engine")) {
        if vitral_host_win::windows_host::serve().is_err() {
            std::process::exit(1);
        }
        return;
    }
    tauri::Builder::default()
        .setup(|app| {
            #[cfg(windows)]
            let path = vitral_host_win::windows_host::settings_path()?;
            #[cfg(target_os = "linux")]
            let path = app.path().config_dir()?.join("vitral/settings.json");
            app.manage(Microphone::default());
            app.manage(Settings {
                path,
                lock: Mutex::new(()),
            });
            if std::env::args().any(|arg| arg == "--recorder") {
                tauri::WebviewWindowBuilder::new(
                    app,
                    "main",
                    tauri::WebviewUrl::App("recorder.html".into()),
                )
                .title("Vitral · 录音笔")
                .inner_size(380., 280.)
                .min_inner_size(300., 200.)
                .always_on_top(true)
                .build()?;
            } else {
                tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                    .build()?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            probe_engine,
            engine,
            choose_file,
            read_clipboard_image,
            save_clipboard_image_as,
            save_staged_relay_file,
            start_recording,
            stop_recording,
            cancel_recording,
            get_recording_rms
        ])
        .run(tauri::generate_context!())
        .expect("Vitral desktop failed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn engine_errors_distinguish_business_failures_from_unavailable_services() {
        let call = zbus::Message::method_call("/dev/vitral/IME", "Command").unwrap().build(&()).unwrap();
        let render = |name: &'static str| engine_bus_error(zbus::Error::MethodError(
            name.try_into().unwrap(), Some("invalid envelope".into()), call.clone(),
        ));
        assert_eq!(render("dev.vitral.IME.Error"), "invalid envelope");
        for name in ["ServiceUnknown", "NameHasNoOwner"] {
            let error = zbus::Error::MethodError(
                format!("org.freedesktop.DBus.Error.{name}").try_into().unwrap(), None, call.clone(),
            );
            assert!(engine_bus_error(error).starts_with("请确认已在 Fcitx5 中启用 Vitral。"));
        }
        assert!(!render("org.freedesktop.DBus.Error.InvalidArgs").contains("Fcitx5"));
    }

    #[test]
    fn inbox_launch_page() {
        assert_eq!(launch_page(["--inbox"]), "inbox");
        assert_eq!(launch_page(["--clipboard"]), "library");
        assert_eq!(launch_page(["--other"]), "input");
    }

    #[test]
    fn prediction_settings_validate_and_reach_engine() {
        for mode in ["manual_only", "auto"] {
            let cfg = json!({
                "prediction_trigger_mode": prediction_setting("prediction_trigger_mode", &json!(mode)).unwrap(),
                "prediction_shortcut": prediction_setting("prediction_shortcut", &json!("ctrl + k")).unwrap(),
            });
            let payload = configure_payload(&cfg);
            assert_eq!(payload["prediction_trigger_mode"], mode);
            assert_eq!(payload["prediction_shortcut"], "Ctrl+K");
        }
        for invalid in [json!("manual"), json!(" "), json!(false)] {
            assert!(prediction_setting("prediction_trigger_mode", &invalid).is_err());
            assert!(prediction_setting("prediction_shortcut", &invalid).is_err());
        }
    }

    #[test]
    fn engine_blocks_clipboard_export_image() {
        let err = validate_engine_command("clipboard-export-image").unwrap_err();
        assert!(err.contains("save_clipboard_image_as"), "unexpected err: {err}");
        assert!(validate_engine_command("clipboard-state").is_ok());
        assert!(validate_engine_command("clipboard-promote").is_ok());
    }

    #[test]
    fn read_clipboard_image_allows_valid_png_and_rejects_outside_or_non_png() {
        let root = tempfile::tempdir().unwrap();
        let blobs = root.path().join("clipboard-blobs/aa");
        let thumbs = root.path().join("clipboard-thumbs/aa");
        fs::create_dir_all(&blobs).unwrap();
        fs::create_dir_all(&thumbs).unwrap();

        let png_bytes = b"\x89PNG\r\n\x1a\nfake";
        let blob_file = blobs.join("img.png");
        let thumb_file = thumbs.join("img.png");
        let txt_file = blobs.join("note.txt");
        let outside = root.path().join("other.png");
        fs::write(&blob_file, png_bytes).unwrap();
        fs::write(&thumb_file, png_bytes).unwrap();
        fs::write(&txt_file, b"hello").unwrap();
        fs::write(&outside, png_bytes).unwrap();

        let res_blob = read_clipboard_image_in(root.path(), blob_file.to_str().unwrap()).unwrap();
        assert!(res_blob.starts_with("data:image/png;base64,"));
        let res_thumb = read_clipboard_image_in(root.path(), thumb_file.to_str().unwrap()).unwrap();
        assert!(res_thumb.starts_with("data:image/png;base64,"));

        assert!(read_clipboard_image_in(root.path(), txt_file.to_str().unwrap()).is_err());
        assert!(read_clipboard_image_in(root.path(), outside.to_str().unwrap()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn read_clipboard_image_rejects_symlink_subdir_and_file_escape() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().unwrap();
        let secret_png = outside.path().join("secret.png");
        fs::write(&secret_png, b"\x89PNG\r\n\x1a\nsecret").unwrap();

        // Case 1: clipboard-blobs subdir itself is a symlink escaping data_root
        let data_a = tempfile::tempdir().unwrap();
        symlink(outside.path(), data_a.path().join("clipboard-blobs")).unwrap();
        let via_symlink_dir = data_a.path().join("clipboard-blobs/secret.png");
        assert!(read_clipboard_image_in(data_a.path(), via_symlink_dir.to_str().unwrap()).is_err());

        // Case 2: file inside real clipboard-thumbs is a symlink to outside file
        let data_b = tempfile::tempdir().unwrap();
        let thumbs = data_b.path().join("clipboard-thumbs");
        fs::create_dir_all(&thumbs).unwrap();
        let evil_link = thumbs.join("evil.png");
        symlink(&secret_png, &evil_link).unwrap();
        assert!(read_clipboard_image_in(data_b.path(), evil_link.to_str().unwrap()).is_err());

        // Case 3: symlink inside clipboard-thumbs pointing to another file inside clipboard-thumbs
        let real_png = thumbs.join("real.png");
        fs::write(&real_png, b"\x89PNG\r\n\x1a\nreal").unwrap();
        let internal_link = thumbs.join("alias.png");
        symlink(&real_png, &internal_link).unwrap();
        assert!(read_clipboard_image_in(data_b.path(), internal_link.to_str().unwrap()).is_err());
    }

    #[test]
    fn save_staged_relay_file_copies_from_staging_and_blocks_outside() {
        let data = tempfile::tempdir().unwrap();
        let dest_dir = tempfile::tempdir().unwrap();
        let staged_dir = data.path().join("relay-staged");
        let received_dir = data.path().join("received_files");
        fs::create_dir_all(&staged_dir).unwrap();
        fs::create_dir_all(&received_dir).unwrap();

        let src_a = staged_dir.join("0123456789abcdef0123456789abcdef");
        let src_b = received_dir.join("note.txt");
        let outside = data.path().join("settings.json");
        fs::write(&src_a, b"vitral staged payload").unwrap();
        fs::write(&src_b, b"received payload").unwrap();
        fs::write(&outside, b"{}").unwrap();

        let out_a = dest_dir.path().join("out_a.bin");
        let n_a = copy_staged_relay_file_in(data.path(), src_a.to_str().unwrap(), &out_a).unwrap();
        assert_eq!(n_a, 21);
        assert_eq!(fs::read(&out_a).unwrap(), b"vitral staged payload");

        let out_b = dest_dir.path().join("out_b.txt");
        let n_b = copy_staged_relay_file_in(data.path(), src_b.to_str().unwrap(), &out_b).unwrap();
        assert_eq!(n_b, 16);
        assert_eq!(fs::read(&out_b).unwrap(), b"received payload");

        let out_bad = dest_dir.path().join("stolen.json");
        assert!(copy_staged_relay_file_in(data.path(), outside.to_str().unwrap(), &out_bad).is_err());
        assert!(!out_bad.exists());

        // Reject writing back into relay-staged/ or received_files/ staging directories
        let overwrite_staged = staged_dir.join("new_copy.bin");
        assert!(copy_staged_relay_file_in(
            data.path(),
            src_a.to_str().unwrap(),
            &overwrite_staged,
        )
        .is_err());
        assert!(!overwrite_staged.exists());

        let overwrite_self = staged_dir.join("0123456789abcdef0123456789abcdef");
        assert!(copy_staged_relay_file_in(
            data.path(),
            src_a.to_str().unwrap(),
            &overwrite_self,
        )
        .is_err());
        assert_eq!(fs::read(&src_a).unwrap(), b"vitral staged payload");

        let overwrite_received = received_dir.join("other.txt");
        assert!(copy_staged_relay_file_in(
            data.path(),
            src_a.to_str().unwrap(),
            &overwrite_received,
        )
        .is_err());
        assert!(!overwrite_received.exists());

        let nested_staged = staged_dir.join("nested");
        fs::create_dir_all(&nested_staged).unwrap();
        let nested_out = nested_staged.join("escape.bin");
        assert!(copy_staged_relay_file_in(
            data.path(),
            src_a.to_str().unwrap(),
            &nested_out,
        )
        .is_err());
        assert!(!nested_out.exists());
    }

    #[cfg(unix)]
    #[test]
    fn save_staged_relay_file_rejects_symlinks_for_source_dir_and_dest() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, b"top secret").unwrap();
        let dest_dir = tempfile::tempdir().unwrap();

        // Symlinked staging directory
        let data_a = tempfile::tempdir().unwrap();
        symlink(outside.path(), data_a.path().join("relay-staged")).unwrap();
        let via_dir = data_a.path().join("relay-staged/secret.txt");
        assert!(copy_staged_relay_file_in(
            data_a.path(),
            via_dir.to_str().unwrap(),
            &dest_dir.path().join("a.txt"),
        )
        .is_err());

        // Symlinked staged file
        let data_b = tempfile::tempdir().unwrap();
        let staged = data_b.path().join("received_files");
        fs::create_dir_all(&staged).unwrap();
        let evil = staged.join("evil.bin");
        symlink(&secret, &evil).unwrap();
        assert!(copy_staged_relay_file_in(
            data_b.path(),
            evil.to_str().unwrap(),
            &dest_dir.path().join("b.txt"),
        )
        .is_err());

        // Symlinked destination file
        let real = staged.join("real.bin");
        fs::write(&real, b"ok").unwrap();
        let dest_link = dest_dir.path().join("dest_link.txt");
        symlink(&secret, &dest_link).unwrap();
        assert!(copy_staged_relay_file_in(
            data_b.path(),
            real.to_str().unwrap(),
            &dest_link,
        )
        .is_err());
        assert_eq!(fs::read(&secret).unwrap(), b"top secret");
    }

    #[test]
    fn sanitize_relay_filename_strips_traversal_and_control_chars() {
        assert_eq!(sanitize_relay_filename(Some("../evil/report.pdf")), "report.pdf");
        assert_eq!(sanitize_relay_filename(Some("C:\\tmp\\a:b*c?.txt")), "abc.txt");
        assert_eq!(sanitize_relay_filename(Some("...")), "vitral-file.bin");
        assert_eq!(sanitize_relay_filename(None), "vitral-file.bin");
    }
}
