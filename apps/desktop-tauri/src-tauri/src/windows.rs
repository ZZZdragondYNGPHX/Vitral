use super::*;
use base64::prelude::*;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Media::Multimedia::{mciGetErrorStringW, mciSendStringW},
    UI::Controls::Dialogs::*,
};

pub(super) fn call_engine(command: &str, payload: &Value) -> Result<Value, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    vitral_host_win::windows_host::request(&exe, "", command, payload).map_err(|e| e.to_string())
}
pub(super) fn probe_engine_raw(command: &str, payload: &Value) -> Result<Value, String> {
    vitral_host_win::windows_host::probe(command, payload).map_err(|e| e.to_string())
}
#[tauri::command]
pub(super) fn choose_file(lexicon: bool) -> Option<String> {
    let filter = if lexicon {
        "词库\0*.scel;*.dict.yaml;*.tsv;*.txt\0所有文件\0*.*\0\0"
    } else {
        "所有文件\0*.*\0\0"
    };
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let mut file = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as _,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as _,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return None;
    }
    String::from_utf16(&file[..file.iter().position(|&c| c == 0)?]).ok()
}

pub(super) fn choose_save_image_path(default_name: &str) -> Option<String> {
    let filter: Vec<u16> = "PNG 图片\0*.png\0所有文件\0*.*\0\0".encode_utf16().collect();
    let def_ext: Vec<u16> = "png\0".encode_utf16().collect();
    let mut file = vec![0u16; 32768];
    let initial: Vec<u16> = default_name.encode_utf16().collect();
    let copy_len = initial.len().min(file.len().saturating_sub(1));
    file[..copy_len].copy_from_slice(&initial[..copy_len]);
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as _,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as _,
        lpstrDefExt: def_ext.as_ptr(),
        Flags: OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    if unsafe { GetSaveFileNameW(&mut dialog) } == 0 {
        return None;
    }
    String::from_utf16(&file[..file.iter().position(|&c| c == 0)?]).ok()
}

pub(super) fn choose_save_file_path(default_name: &str) -> Result<Option<String>, String> {
    let filter: Vec<u16> = "所有文件\0*.*\0\0".encode_utf16().collect();
    let mut file = vec![0u16; 32768];
    let initial: Vec<u16> = default_name.encode_utf16().collect();
    let copy_len = initial.len().min(file.len().saturating_sub(1));
    file[..copy_len].copy_from_slice(&initial[..copy_len]);
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as _,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as _,
        Flags: OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    if unsafe { GetSaveFileNameW(&mut dialog) } == 0 {
        dialog_result()?;
        return Ok(None);
    }
    String::from_utf16(file.split(|&c| c == 0).next().unwrap())
        .map(Some)
        .map_err(|e| e.to_string())
}

fn dialog_result() -> Result<(), String> {
    let code = unsafe { CommDlgExtendedError() };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("文件对话框错误 {code}"))
    }
}

pub(super) fn pick_files() -> Result<Vec<String>, String> {
    let mut buffer = vec![0u16; 65536];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as _,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as _,
        Flags: OFN_FILEMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_ALLOWMULTISELECT
            | OFN_EXPLORER,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        dialog_result()?;
        return Ok(Vec::new());
    }
    let mut paths = buffer
        .split(|&c| c == 0)
        .take_while(|part| !part.is_empty())
        .map(|part| String::from_utf16(part).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    if paths.len() > 1 {
        let parent = PathBuf::from(paths.remove(0));
        for name in &mut paths {
            *name = parent.join(&*name).display().to_string();
        }
    }
    Ok(paths)
}

pub(super) fn open_path(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let status = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::w!("open"),
            name.as_ptr(),
            null_mut(),
            null_mut(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if status <= 32 {
        Err(format!("打开文件失败 {status}"))
    } else {
        Ok(())
    }
}

pub(super) fn reveal_file(path: &Path) -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg("/select,")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn mci(command: &str) -> Result<(), String> {
    let cmd: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
    let rc = unsafe { mciSendStringW(cmd.as_ptr(), null_mut(), 0, null_mut()) };
    if rc == 0 {
        return Ok(());
    }
    let mut buf = [0u16; 256];
    unsafe {
        mciGetErrorStringW(rc, buf.as_mut_ptr(), buf.len() as _);
    }
    Err(String::from_utf16_lossy(
        &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
    ))
}
const MAX_RECORDING_SECS: u64 = 300;
#[derive(Default)]
pub(super) struct Microphone {
    active_session: Mutex<Option<u64>>,
    started_at: Mutex<Option<std::time::Instant>>,
    rms_bits: AtomicU32,
}
impl Drop for Microphone {
    fn drop(&mut self) {
        if self
            .active_session
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            let _ = mci("close VitralCapture");
        }
    }
}
#[tauri::command]
pub(super) fn start_recording(microphone: State<Microphone>) -> Result<Value, String> {
    let mut active = microphone.active_session.lock().map_err(|e| e.to_string())?;
    if active.is_some() {
        return Err("正在录音".into());
    }
    let started = call_engine("voice-start", &json!({"owner_id": RECORDER_OWNER_ID}))?;
    let session_id = started
        .get("session_id")
        .and_then(Value::as_u64)
        .filter(|&id| id > 0)
        .ok_or("语音会话初始化失败")?;
    if let Err(err) = mci("open new type waveaudio alias VitralCapture") {
        let _ = call_engine(
            "voice-cancel",
            &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
        );
        return Err(err);
    }
    let run = mci("set VitralCapture time format milliseconds format tag pcm channels 1 samplespersec 16000 bitspersample 16 alignment 2 bytespersec 32000")
        .and_then(|_| mci("record VitralCapture"));
    if let Err(err) = run {
        let _ = mci("close VitralCapture");
        let _ = call_engine(
            "voice-cancel",
            &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
        );
        return Err(err);
    }
    microphone.rms_bits.store(0.0f32.to_bits(), Ordering::Release);
    if let Ok(mut started) = microphone.started_at.lock() {
        *started = Some(std::time::Instant::now());
    }
    *active = Some(session_id);
    Ok(json!({ "ok": true, "session_id": session_id }))
}
#[tauri::command]
pub(super) fn get_recording_rms(microphone: State<Microphone>) -> Result<Value, String> {
    let active = *microphone.active_session.lock().map_err(|e| e.to_string())?;
    let rms_level = if active.is_some() {
        f32::from_bits(microphone.rms_bits.load(Ordering::Acquire))
    } else {
        0.0f32
    };
    let limit_reached = active.is_some()
        && microphone
            .started_at
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(MAX_RECORDING_SECS));
    Ok(json!({
        "recording": active.is_some(),
        "rms_level": rms_level,
        "limit_reached": limit_reached,
        "session_id": active,
    }))
}
#[tauri::command]
pub(super) async fn cancel_recording(app: tauri::AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mic = app.state::<Microphone>();
        let mut active = mic.active_session.lock().map_err(|e| e.to_string())?;
        let cancelled_session = active.take();
        if let Ok(mut started) = mic.started_at.lock() {
            *started = None;
        }
        if cancelled_session.is_some() {
            let _ = mci("stop VitralCapture");
            let _ = mci("close VitralCapture");
        }
        mic.rms_bits.store(0.0f32.to_bits(), Ordering::Release);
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
#[tauri::command]
pub(super) async fn stop_recording(app: tauri::AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mic = app.state::<Microphone>();
        let mut active = mic.active_session.lock().map_err(|e| e.to_string())?;
        let session_id = active.take().ok_or("尚未开始录音")?;
        if let Ok(mut started) = mic.started_at.lock() {
            *started = None;
        }
        let dir = tempfile::tempdir().map_err(|e| e.to_string());
        let result = dir.and_then(|dir| {
            let path = dir.path().join("capture.wav");
            mci("stop VitralCapture")?;
            mci(&format!("save VitralCapture \"{}\"", path.display()))?;
            fs::read(path).map_err(|e| e.to_string())
        });
        let _ = mci("close VitralCapture");
        mic.rms_bits.store(0.0f32.to_bits(), Ordering::Release);
        let wav = match result {
            Ok(wav) => wav,
            Err(err) => {
                let _ = call_engine(
                    "voice-cancel",
                    &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
                );
                return Err(err);
            }
        };
        if wav.get(..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
            let _ = call_engine(
                "voice-cancel",
                &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
            );
            return Err("录音格式错误".into());
        }
        let mut at = 12usize;
        while let Some(h) = wav.get(at..at + 8) {
            let n = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
            let data = wav.get(at + 8..at + 8 + n).ok_or("录音文件不完整")?;
            if &h[..4] == b"data" {
                let mut limit_reached = false;
                let mut truncated = false;
                let total_chunks = data.chunks(3200).len();
                for (idx, frame) in data.chunks(3200).enumerate() {
                    let res = call_engine(
                        "voice-push-rms",
                        &json!({
                            "schema_version": 1,
                            "owner_id": RECORDER_OWNER_ID,
                            "session_id": session_id,
                            "pcm_i16_b64": BASE64_STANDARD.encode(frame)
                        }),
                    )?;
                    let rms = res
                        .get("rms_level")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0) as f32;
                    mic.rms_bits.store(rms.to_bits(), Ordering::Release);
                    if res.get("limit_reached").and_then(Value::as_bool) == Some(true) {
                        limit_reached = true;
                        truncated = idx + 1 < total_chunks;
                        break;
                    }
                }
                let mut res = call_engine(
                    "voice-stop",
                    &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
                )?;
                if let Some(obj) = res.as_object_mut() {
                    if limit_reached || !obj.contains_key("limit_reached") {
                        obj.insert("limit_reached".into(), json!(limit_reached));
                    }
                    if truncated {
                        obj.insert("truncated".into(), json!(true));
                    }
                }
                return Ok(res);
            }
            at += 8 + n + (n % 2);
        }
        let _ = call_engine(
            "voice-cancel",
            &json!({"owner_id": RECORDER_OWNER_ID, "session_id": session_id}),
        );
        Err("录音缺少音频数据".into())
    })
    .await
    .map_err(|e| e.to_string())?
}
