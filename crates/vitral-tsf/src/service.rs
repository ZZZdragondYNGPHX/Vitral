use crate::contract::{ai_transform, commit_receipt};
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::c_void,
    mem::ManuallyDrop,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr,
    rc::{Rc, Weak},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};
use vitral_core::predict::PredictTrigger;
use vitral_host_win::windows_host::PipeClient;
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        System::Com::*,
        UI::{
            Input::KeyboardAndMouse::*,
            TextServices::*,
            WindowsAndMessaging::{GetClassNameW, GetWindowLongW, IsChild, KillTimer, SendMessageW, SetTimer, ES_PASSWORD, GWL_STYLE},
        },
    },
};

#[path = "langbar.rs"]
mod langbar;

const CLASS: GUID = GUID::from_u128(0x7c9e6679_7425_40de_944b_e07fc1f90ae7);
const INTERACTIVE_IPC_TIMEOUT: Duration = Duration::from_millis(150);
const IPC_BACKOFF: Duration = Duration::from_millis(1500);

// Opt-in diagnostics contain only operation names and HRESULTs, never input text.
// Place vitral-tsf.diagnostics beside the DLL before starting a test application.
fn trace_failure(operation: &str, hr: HRESULT) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if !*ENABLED.get_or_init(|| {
        let mut buf = vec![0u16; 32768];
        let n = unsafe { vitral_module_path(buf.as_mut_ptr(), buf.len() as _) };
        if n == 0 || n as usize >= buf.len() { return false; }
        PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize]))
            .with_file_name("vitral-tsf.diagnostics").is_file()
    }) || COUNT.fetch_add(1, Ordering::Relaxed) >= 2048 { return; }
    let mut buf = vec![0u16; 32768];
    let n = unsafe { vitral_module_path(buf.as_mut_ptr(), buf.len() as _) };
    if n == 0 || n as usize >= buf.len() { return; }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize]))
        .with_file_name("vitral-tsf-search-diagnostics.log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write;
        let line = format!("pid={} operation={} hr={:08X}\n", std::process::id(), operation, hr.0 as u32);
        let _ = file.write_all(line.as_bytes());
    }
}

fn ipc_in_backoff(until: Option<Instant>, now: Instant) -> bool {
    until.is_some_and(|until| now < until)
}

fn should_update_focus(active: bool, open: bool, needs_refocus: bool) -> bool {
    active != open || (open && needs_refocus)
}

static OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT: AtomicU32 = AtomicU32::new(0);
struct Live;
impl Live {
    fn new() -> Self {
        OBJECTS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, Ordering::Release);
    }
}
#[derive(Clone, Copy)]
#[repr(C)]
struct PanelText {
    data: *const u8,
    len: usize,
}
impl From<&str> for PanelText {
    fn from(text: &str) -> Self {
        Self {
            data: text.as_ptr(),
            len: text.len(),
        }
    }
}
extern "C" {
    fn vitral_physical_caret(hwnd: HWND, caret: *mut RECT);
    fn vitral_register(install: bool) -> HRESULT;
    fn vitral_module_path(path: *mut u16, size: u32) -> u32;
    fn vitral_panel_open(
        owner: *const c_void,
        callback: unsafe extern "C" fn(*const c_void, i32, i32, *const u16, *const f32, usize),
    ) -> *mut c_void;
    fn vitral_panel_close(panel: *mut c_void);
    fn vitral_panel_set_host(panel: *mut c_void, host: HWND) -> HRESULT;
    fn vitral_panel_update(
        panel: *mut c_void,
        active: bool,
        english: bool,
        mode: i32,
        preedit: PanelText,
        page: u64,
        caret: *const RECT,
        words: *const PanelText,
        count: i32,
        selected: i32,
        glow: u32,
        activity: bool,
        font_size: f32,
        theme: i32,
        chips: *const PanelText,
        chip_count: i32,
        preview: PanelText,
        previous: bool,
        next: bool,
    );
}
#[no_mangle]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    unsafe { vitral_register(true) }
}
#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    unsafe { vitral_register(false) }
}
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    trace_failure("get-class-object", S_OK);
    if out.is_null() {
        return E_POINTER;
    }
    *out = ptr::null_mut();
    if clsid.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if *clsid != CLASS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let f: IClassFactory = Factory(Live::new()).into();
    f.query(iid, out)
}
#[implement(IClassFactory)]
struct Factory(Live);
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Option<&IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        trace_failure("create-instance", S_OK);
        if out.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = ptr::null_mut() }
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let tip: ITfTextInputProcessorEx = Service::new()?.into();
        unsafe { tip.query(iid, out).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            OBJECTS.fetch_add(1, Ordering::Relaxed);
        } else {
            OBJECTS.fetch_sub(1, Ordering::Release);
        }
        Ok(())
    }
}
#[path = "navigation.rs"]
mod candidate_navigation;
use candidate_navigation::PAGE;
#[path = "context.rs"]
mod context;
use context::*;
#[path = "assist.rs"]
mod assist;
use assist::*;

#[derive(Clone, Copy, PartialEq)]
enum EditSource {
    Key,
    Panel,
}
impl EditSource {
    fn flags(self) -> TF_CONTEXT_EDIT_CONTEXT_FLAGS {
        match self {
            Self::Key => TF_ES_SYNC | TF_ES_READWRITE,
            Self::Panel => TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
        }
    }
}

struct PanelState {
    candidate_generation: u64,
    handwriting_generation: u64,
    mode: i32,
}
impl PanelState {
    fn matches(&self, view: &View, handwriting: bool) -> bool {
        view.active && self.mode == view.mode && if handwriting {
            view.mode != 0 && self.handwriting_generation == view.handwriting_generation
        } else {
            self.candidate_generation == view.candidate_generation
        }
    }
}

#[derive(Default)]
struct View {
    candidate_generation: u64,
    handwriting_generation: u64,
    active: bool,
    english: bool,
    prediction_id: u64,
    predictions: Vec<String>,
    prediction_index: usize,
    context_after: String,
    candidates: Vec<Value>,
    clues: Vec<Value>,
    slot: Option<usize>,
    theme: i32,
    font_size: f32,
    context_before: String,
    mode: i32,
    preedit: String,
    page: u64,
    has_prev: bool,
    has_next: bool,
    caret: RECT,
    selected: usize,
    words: Vec<String>,
    values: Vec<String>,
    slots: Vec<Value>,
}
impl View {
    fn prediction(&self) -> Option<&str> {
        self.predictions.get(self.prediction_index).map(String::as_str)
    }
    fn candidate(&self, index: usize) -> Option<Action> {
        let c = self.candidates.get(index)?;
        let mut action = Action::new("select-candidate-checked", json!({
            "idx":index, "candidate_id":c["candidate_id"].as_u64()?,
            "snapshot_revision":c["snapshot_revision"].as_u64()?
        }));
        action.text_allowed = c["kind"] != "function_action" && c["function_action"].is_null() && (c["effect"].is_null() ||
            matches!(c["effect"]["type"].as_str(),
                Some("commit_text" | "insert_entity" | "insert_template" | "eval_result")));
        Some(action)
    }
    fn panel_state(&self) -> PanelState {
        PanelState {
            candidate_generation: self.candidate_generation,
            handwriting_generation: self.handwriting_generation,
            mode: self.mode,
        }
    }
    fn invalidate_candidates(&mut self) {
        self.candidate_generation += 1;
    }
    fn reset_handwriting(&mut self) {
        self.handwriting_generation += 1;
        self.invalidate_candidates();
    }
    fn set_mode(&mut self, mode: i32) {
        self.reset_handwriting();
        self.slot = None;
        self.mode = mode;
    }
}

fn prediction_delay(state: &Value, trigger: PredictTrigger) -> Option<u32> {
    if state["prediction_enabled"] != true
        || (trigger != PredictTrigger::Manual && state["prediction_trigger_mode"] != "auto")
    {
        return None;
    }
    Some(match trigger {
        PredictTrigger::Live => state["prediction_delay_ms"].as_u64().unwrap_or(380).clamp(150, 2000) as u32,
        PredictTrigger::CatchUp | PredictTrigger::Manual => 1,
    })
}

struct Editor {
    id: String,
    host: PathBuf,
    pipe: RefCell<PipeClient>,
    mgr: RefCell<Option<ITfThreadMgr>>,
    tid: Cell<u32>,
    cookie: Cell<Option<u32>>,
    composition: RefCell<Option<(ITfContext, ITfComposition)>>,
    commit_end: RefCell<Option<(ITfContext, ITfRange)>>,
    prediction_anchor: RefCell<Option<(ITfContext, ITfRange)>>,
    panel: Cell<*mut c_void>,
    view: RefCell<View>,
    shift_held: Cell<bool>,
    shortcuts: RefCell<Vec<String>>,
    prediction_shortcut: RefCell<String>,
    ipc_failed: Cell<bool>,
    ipc_backoff_until: Cell<Option<Instant>>,
    needs_refocus: Cell<bool>,
    no_learning: Cell<bool>,
    full_commands: Cell<bool>,
    prediction_polls: Cell<u32>,
    prediction_trigger: Cell<PredictTrigger>,
    language_bar: RefCell<Option<langbar::LanguageBar>>,
    epoch: Cell<u64>,
    subscription: RefCell<Option<Subscription>>,
    timers: RefCell<BTreeMap<Job, usize>>,
    assist: RefCell<Option<Assist>>,
    receipts: RefCell<Vec<Value>>,
    pending_function: Cell<Option<Value>>,
    palette_selection: Cell<Option<String>>,
    refining: Cell<Option<u64>>,
    own_selection: RefCell<Option<ITfRange>>,
    pending_prediction: Cell<bool>,
    prediction_feedback: RefCell<Option<(&'static str, Value)>>,
}
impl Drop for Editor {
    fn drop(&mut self) {
        self.stop_jobs();
    }
}
impl Editor {
    fn bypass_keys(&self) -> bool {
        let bypass = ipc_in_backoff(self.ipc_backoff_until.get(), Instant::now());
        if bypass {
            self.shift_held.set(false);
        } else {
            self.ipc_failed.set(false);
        }
        bypass
    }

    fn call(&self, name: &str, v: Value) -> Result<Value> {
        if ipc_in_backoff(self.ipc_backoff_until.get(), Instant::now()) {
            self.ipc_failed.set(true);
            return Err(Error::new(E_FAIL, "Vitral IPC is cooling down"));
        }
        self.ipc_backoff_until.set(None);
        let timeout = match name {
            "hw-push-stroke" => Duration::from_millis(1500),
            _ => INTERACTIVE_IPC_TIMEOUT,
        };
        let result = self.pipe.borrow_mut().request_with_timeout(
            &self.host, &self.id, name, &v, timeout,
        );
        result.map_err(|error| {
            trace_failure("engine-request", E_FAIL);
            self.ipc_failed.set(true);
            if error.is::<std::io::Error>() {
                self.ipc_backoff_until.set(Some(Instant::now() + IPC_BACKOFF));
                self.needs_refocus.set(true);
            }
            let message = error.to_string();
            trace_failure(match message.as_str() {
                "input client is not focused" => "engine-focus-denied",
                "editor focus changed" => "engine-editor-changed",
                "command is not available to a sandboxed input client" => "engine-command-denied",
                _ => "engine-other-error",
            }, E_FAIL);
            // PipeClient may reconnect before the host has registered this editor.
            if message == "editor focus changed" {
                self.needs_refocus.set(true);
            }
            Error::new(E_FAIL, message)
        })
    }
    fn draw(&self, glow: bool, activity: bool) {
        if self.view.borrow().active {
            unsafe {
                if let Some(host) = self.current_context()
                    .and_then(|ctx| ctx.GetActiveView().ok())
                    .and_then(|view| view.GetWnd().ok())
                    .filter(|hwnd| !hwnd.is_invalid()) {
                    let hr = vitral_panel_set_host(self.panel.get(), host);
                    if hr.is_err() { trace_failure("panel-owner", hr); }
                } else {
                    trace_failure("panel-view-window-missing", E_FAIL);
                }
            }
        }
        let v = self.view.borrow();
        if let Some(bar) = self.language_bar.borrow().as_ref() { bar.update(v.english); }
        let assist = self.assist.borrow();
        let mut mode = v.mode;
        let mut selected = v.selected as i32;
        let mut preview = String::new();
        let mut chips = Vec::new();
        let mut mask = 0;
        let labels;
        let words = if let Some(ui) = assist.as_ref() {
            mode = 3;
            (labels, preview) = ui.display();
            selected = ui.selected as i32;
            &labels[..]
        } else if let Some(current) = v.prediction() {
            mode = 4;
            selected = v.prediction_index as i32;
            labels = v.predictions.iter().map(|p| p.chars().take(5).collect()).collect::<Vec<_>>();
            preview = format!("↑↓ 切换 · Tab 补全 · Ctrl+→ 接受一词\n{current}");
            &labels[..]
        } else if mode == 2 {
            let start = v.page as usize * PAGE;
            if let Some(i) = v.slot.filter(|&i| i < v.slots.len()) {
                selected = i as i32 - start as i32;
                chips = v.slots[i]["top8"].as_array().into_iter().flatten()
                    .map(|alt| alt["char"].as_str().unwrap_or_default().to_owned()).collect();
            } else {
                selected = -1;
                chips = if v.slots.is_empty() { vec!["关闭".into()] }
                    else { vec!["确认上屏".into(), "关闭".into()] };
            }
            if glow {
                for (i, slot) in v.slots.iter().skip(start).take(PAGE).enumerate() {
                    if slot["changed_retroactively"] == true { mask |= 1 << i; }
                }
            }
            v.words.get(start..).unwrap_or_default()
        } else {
            chips = v.clues.iter().filter_map(|c| c["label"].as_str().map(str::to_owned)).collect();
            &v.words[..]
        };
        let text: Vec<_> = words.iter().take(PAGE).map(|s| PanelText::from(s.as_str())).collect();
        let chips: Vec<_> = chips.iter().map(|s| PanelText::from(s.as_str())).collect();
        unsafe {
            vitral_panel_update(
                self.panel.get(),
                v.active,
                v.english,
                mode,
                PanelText::from(v.preedit.as_str()),
                v.page,
                &v.caret,
                text.as_ptr(),
                text.len() as _,
                selected,
                mask,
                activity,
                v.font_size,
                v.theme,
                chips.as_ptr(),
                chips.len() as _,
                PanelText::from(preview.as_str()),
                v.has_prev,
                v.has_next,
            )
        }
    }
    fn clear_prediction(&self) -> (u64, String) {
        self.prediction_anchor.replace(None);
        self.stop_job(Job::Prediction);
        let mut v = self.view.borrow_mut();
        let id = std::mem::take(&mut v.prediction_id);
        let text = v.prediction().unwrap_or_default().to_owned();
        v.predictions.clear();
        v.prediction_index = 0;
        if id != 0 || !text.is_empty() {
            v.invalidate_candidates();
        }
        (id, text)
    }
    fn cancel_prediction(&self, dismissed: bool) {
        let (id, text) = self.clear_prediction();
        let visible = !text.is_empty();
        if id != 0 {
            let payload = if dismissed && visible {
                json!({"id": id, "text": text})
            } else {
                json!({"id": id})
            };
            let _ = self.call(
                if dismissed {
                    "predict-dismiss"
                } else {
                    "predict-cancel"
                },
                payload,
            );
        }
        if self.ipc_failed.get() {
            self.recover_ipc_failure();
        } else if visible {
            self.draw(false, true);
        }
    }
    fn recover_ipc_failure(&self) {
        self.commit_end.take();
        if self.composition.borrow().is_none() {
            self.reset_local();
            return;
        }
        self.clear_prediction();
        self.pipe.take();
        self.shift_held.set(false);
    }
    fn reset_local(&self) {
        self.subscription.take();
        self.stop_jobs();
        self.own_selection.take();
        self.assist.take();
        self.receipts.take();
        self.pending_function.take();
        self.palette_selection.take();
        self.refining.take();
        self.pending_prediction.set(false);
        self.prediction_feedback.take();
        self.commit_end.take();
        self.clear_prediction();
        self.pipe.take();
        self.shift_held.set(false);
        let mut view = self.view.borrow_mut();
        view.reset_handwriting();
        *view = View {
            candidate_generation: view.candidate_generation,
            handwriting_generation: view.handwriting_generation,
            ..View::default()
        };
        drop(view);
        self.shortcuts.borrow_mut().clear();
        self.prediction_shortcut.borrow_mut().clear();
        let old = self.composition.borrow_mut().take();
        if let Some((ctx, comp)) = old {
            let session: ITfEditSession = Finish {
                comp,
                clear_text: true,
                _live: Live::new(),
            }
            .into();
            unsafe {
                let _ = ctx.RequestEditSession(
                    self.tid.get(),
                    &session,
                    TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
                );
            }
        }
        self.draw(false, true);
    }
    fn finish_composition_after_reconnect(&self) -> Result<()> {
        let Some((ctx, comp)) = self.composition.take() else {
            return Ok(());
        };
        self.palette_selection.take();
        let session: ITfEditSession = Finish {
            comp: comp.clone(),
            clear_text: false,
            _live: Live::new(),
        }
        .into();
        let result = unsafe {
            ctx.RequestEditSession(self.tid.get(), &session, TF_ES_SYNC | TF_ES_READWRITE)
                .and_then(|hr| hr.ok())
        };
        if result.is_err() {
            self.composition.replace(Some((ctx, comp)));
        }
        result
    }
    fn current_context(&self) -> Option<ITfContext> {
        unsafe { self.mgr.borrow().as_ref()?.GetFocus().ok()?.GetTop().ok() }
    }
    fn input_access(&self, ctx: Option<&ITfContext>) -> InputAccess {
        let Some(ctx) = ctx else {
            trace_failure("input-context-missing", E_POINTER);
            return InputAccess::Blocked;
        };
        if input_disabled(ctx) {
            trace_failure("input-context-disabled", S_FALSE);
            return InputAccess::Blocked;
        }
        let access = Rc::new(Cell::new(InputAccess::Unknown));
        let session: ITfEditSession = InputScopeCheck {
            ctx: ctx.clone(),
            access: access.clone(),
            _live: Live::new(),
        }
        .into();
        let result = unsafe { ctx.RequestEditSession(self.tid.get(), &session, TF_ES_SYNC | TF_ES_READ) };
        match result {
            Ok(hr) if hr.is_ok() => access.get(),
            Ok(hr) => { trace_failure("input-scope-session", hr); InputAccess::Unknown }
            Err(error) => { trace_failure("request-input-scope-session", error.code()); InputAccess::Unknown }
        }
    }
    fn clear_input(&self, edit: Option<(&ITfContext, u32)>) {
        let composing = self.composition.borrow().is_some();
        if let Some((ctx, ec)) = edit {
            if self.composition.borrow().as_ref().is_some_and(|(owner, _)| owner == ctx) {
                let composition = self.composition.borrow_mut().take();
                if let Some((_, comp)) = composition {
                    unsafe {
                        let _ = comp.GetRange().and_then(|range| range.SetText(ec, 0, &[]));
                        let _ = comp.EndComposition(ec);
                    }
                }
            }
        }
        self.cancel_assist();
        self.cancel_prediction(false);
        if composing && !self.ipc_failed.get() {
            let _ = self.call("process-key", json!({"keycode":"Escape"}));
        }
        self.reset_local();
    }
    fn protect_input(&self, ctx: Option<&ITfContext>) -> bool {
        let access = self.input_access(ctx);
        if access != InputAccess::Allowed {
            self.cancel_assist();
            self.stop_job(Job::Refine);
            self.refining.take();
        }
        if access.permits_key() { return true; }
        self.clear_input(None);
        false
    }
    fn sync_input_privacy(&self, access: InputAccess) -> Result<()> {
        let private = access != InputAccess::Allowed;
        if private != self.no_learning.get() {
            self.cancel_prediction(false);
            self.commit_end.take();
            self.view.borrow_mut().context_before.clear();
            self.view.borrow_mut().context_after.clear();
            self.call("on-app-focus", json!({
                "app_id": std::env::current_exe().unwrap_or_default(),
                "no_personalized_learning": private,
            }))?;
            self.call("editor-context", json!({"editor_id":self.id,"editor_epoch":self.epoch.get(),
                "is_password":private,"no_personalized_learning":private,
                "field_kind":if private {"password"} else {"general"},"context_before":"","context_after":""}))?;
            self.no_learning.set(private);
        }
        Ok(())
    }
    fn schedule_prediction(
        self: &Rc<Self>,
        trigger: PredictTrigger,
        anchor: Option<(ITfContext, ITfRange)>,
    ) {
        self.cancel_prediction(false);
        if self.no_learning.get() || !self.view.borrow().active
            || self.composition.borrow().is_some()
            || self.view.borrow().mode != 0
            || self.view.borrow().context_before.trim().is_empty()
        {
            return;
        }
        let Ok(state) = self.call("profile-state", json!({})) else {
            self.recover_ipc_failure();
            return;
        };
        let Some(delay) = prediction_delay(&state, trigger) else { return };
        self.prediction_anchor.replace(anchor);
        self.prediction_polls.set(0);
        self.prediction_trigger.set(trigger);
        self.defer(Job::Prediction, delay);
    }
    fn poll_prediction(self: &Rc<Self>) {
        if self.input_access(self.current_context().as_ref()) != InputAccess::Allowed {
            self.cancel_prediction(false);
            return;
        }
        if self.bypass_keys() || !self.protect_input(self.current_context().as_ref()) {
            return;
        }
        if !self.view.borrow().active
            || self.composition.borrow().is_some()
            || self.view.borrow().mode != 0
            || self.view.borrow().context_before.trim().is_empty()
        {
            return;
        }
        let polls = self.prediction_polls.get();
        let r = if polls == 0 {
            let app = std::env::current_exe()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let view = self.view.borrow();
            let context = &view.context_before;
            self.call("predict-request", json!({"app_id":app,"context_before":context,"context_after":view.context_after,"trigger":self.prediction_trigger.get(),"is_composing":false,"is_password":false}))
        } else {
            self.call(
                "predict-poll",
                json!({"id":self.view.borrow().prediction_id}),
            )
        };
        let Ok(r) = r else {
            self.recover_ipc_failure();
            return;
        };
        {
            let mut view = self.view.borrow_mut();
            let id = r["id"].as_u64().unwrap_or(0);
            if view.prediction_id != id {
                view.invalidate_candidates();
                view.prediction_id = id;
            }
        }
        let upgrading = r["upgrading"].as_bool().unwrap_or(false);
        if r["status"] == "pending" {
            if polls >= 6 {
                self.cancel_prediction(false);
                return;
            }
            self.prediction_polls.set(polls + 1);
            self.defer(Job::Prediction, 100);
        } else if r["status"] == "ready" {
            {
                let mut view = self.view.borrow_mut();
                view.invalidate_candidates();
                let selected = view.prediction().map(str::to_owned);
                view.predictions.clear();
                for text in std::iter::once(&r["text"]).chain(r["candidates"].as_array().into_iter().flatten())
                    .filter_map(Value::as_str).filter(|s| !s.is_empty()) {
                    if !view.predictions.iter().any(|p| p == text) { view.predictions.push(text.into()); }
                }
                view.prediction_index = view.predictions.iter().position(|p| Some(p) == selected.as_ref()).unwrap_or(0);
            }
            self.draw(false, false);
            if upgrading && polls < 5 {
                self.prediction_polls.set(polls + 1);
                self.defer(Job::Prediction, 100);
            }
        } else {
            self.cancel_prediction(false);
        }
    }
    fn refresh_shortcuts(&self) -> Result<()> {
        let state = self.call("shortcuts-state", json!({}))?;
        self.shortcuts.replace(shortcut_bindings(&state));
        self.prediction_shortcut.replace(state["prediction_shortcut"].as_str().unwrap_or_default().to_owned());
        if !self.view.borrow().active || state["theme"].is_string() {
            self.style(&state);
        }
        Ok(())
    }
    fn on_ime_open(&self) -> Result<Value> {
        let app = std::env::current_exe().unwrap_or_default();
        let private = self.input_access(self.current_context().as_ref()) != InputAccess::Allowed;
        let result = self.call("on-ime-open", json!({"app_id":app,"no_personalized_learning":private,"is_password":private}))?;
        // The host omits QuickPasteState for sandboxed clients. Do not query
        // the paired-device list or the settings file in that case.
        self.full_commands.set(result["ime_open"] == true);
        self.no_learning.set(private);
        Ok(result)
    }
    fn on_ime_close(&self) {
        let _ = self.call("on-ime-close", json!({}));
    }
    fn focus(self: &Rc<Self>, open: bool) {
        if !should_update_focus(self.view.borrow().active, open, self.needs_refocus.get()) {
            return;
        }
        self.view.borrow_mut().reset_handwriting();
        if open {
            self.epoch.set(self.epoch.get().wrapping_add(1));
            if self.bypass_keys() || !self.protect_input(self.current_context().as_ref()) {
                return;
            }
            self.commit_end.take();
            let opened = self.on_ime_open().and_then(|r| {
                self.call("process-key", json!({"keycode":"Escape"}))?;
                self.call("hw-clear", json!({}))?;
                self.finish_composition_after_reconnect()?;
                self.refresh_shortcuts()?;
                Ok(r)
            });
            self.needs_refocus.set(opened.is_err());
            let mut v = self.view.borrow_mut();
            v.active = opened.is_ok();
            if let Ok(r) = opened {
                v.set_mode(0);
                if let Ok(action) = self.call("candidate-state", json!({})) {
                    v.preedit = action["preedit"]["text"].as_str().unwrap_or("").into();
                    v.page = action["page"]["page_index"].as_u64().unwrap_or(0);
                    v.has_prev = action["page"]["has_prev"].as_bool().unwrap_or(false);
                    v.has_next = action["page"]["has_next"].as_bool().unwrap_or(false);
                    v.selected = 0;
                    v.candidates = action["candidates"].as_array().cloned().unwrap_or_default();
                    v.clues = action["clue_chips"].as_array().cloned().unwrap_or_default();
                    v.words = action["candidates"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| c["text"].as_str().unwrap_or("").into())
                        .collect();
                }
                v.english = r["lang_mode"] == "en";
            }
            drop(v);
            if self.ipc_failed.get() {
                self.recover_ipc_failure();
                return;
            }
            if let Some(ctx) = self.current_context() {
                self.subscribe(&ctx);
                self.refresh_context(PredictTrigger::CatchUp);
            }
        } else {
            self.cancel_assist();
            self.flush_receipts();
            self.cancel_prediction(false);
            self.on_ime_close();
            self.reset_local();
        }
        self.draw(false, true);
    }
}
fn shortcut_bindings(state: &Value) -> Vec<String> {
    state["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|binding| binding["key"].as_str())
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputAccess {
    Allowed,
    Sensitive,
    Blocked,
    Unknown,
}
impl InputAccess {
    fn permits_key(self) -> bool {
        // InputScope describes purpose/privacy, not whether Chinese is allowed.
        // Some shell/XAML hosts do not expose it at all.
        self != Self::Blocked
    }
}
fn input_disabled(ctx: &ITfContext) -> bool {
    let Ok(mgr) = ctx.cast::<ITfCompartmentMgr>() else {
        return false;
    };
    [
        GUID_COMPARTMENT_KEYBOARD_DISABLED,
        GUID_COMPARTMENT_EMPTYCONTEXT,
    ]
    .iter()
    .any(|guid| unsafe {
        mgr.GetCompartment(guid)
            .and_then(|c| c.GetValue())
            .ok()
            .and_then(|v| i32::try_from(&v).ok())
            .is_some_and(|v| v != 0)
    })
}
fn classify_scopes(scopes: &[InputScope]) -> InputAccess {
    if scopes.iter().any(|s| matches!(*s, IS_PASSWORD | IS_LOGINNAME | IS_NUMERIC_PASSWORD | IS_NUMERIC_PIN | IS_ALPHANUMERIC_PIN | IS_ALPHANUMERIC_PIN_SET | IS_PRIVATE)) {
        InputAccess::Sensitive
    } else {
        InputAccess::Allowed
    }
}
// Some native RichEdit hosts expose no InputScope attribute and return E_FAIL.
// Only fall back for a verified native editor belonging to this TSF view;
// unknown hosts and password controls use non-learning input instead.
fn native_edit_access(hwnd: HWND) -> InputAccess {
    const EM_GETPASSWORDCHAR: u32 = 0x00d2;
    unsafe {
        let mut class = [0u16; 256];
        let n = GetClassNameW(hwnd, &mut class);
        if n == 0 { return InputAccess::Unknown; }
        let class = String::from_utf16_lossy(&class[..n as usize]).to_ascii_lowercase();
        if !matches!(class.as_str(), "edit" | "richedit" | "richedit20a" | "richedit20w" |
            "richedit50w" | "richeditd2d" | "richeditd2dpt") {
            return InputAccess::Unknown;
        }
        if GetWindowLongW(hwnd, GWL_STYLE) & ES_PASSWORD != 0 ||
            SendMessageW(hwnd, EM_GETPASSWORDCHAR, WPARAM(0), LPARAM(0)).0 != 0 {
            InputAccess::Sensitive
        } else {
            InputAccess::Allowed
        }
    }
}
fn native_scope_fallback(ctx: &ITfContext) -> InputAccess {
    unsafe {
        let Ok(view) = ctx.GetActiveView().and_then(|v| v.GetWnd()) else {
            return InputAccess::Unknown;
        };
        let focus = GetFocus();
        if focus.is_invalid() || (focus != view && !IsChild(view, focus).as_bool()) {
            return InputAccess::Unknown;
        }
        native_edit_access(focus)
    }
}
// App input-scope properties require a read edit cookie for the current selection.
fn read_input_scope(ctx: &ITfContext, ec: u32) -> Result<InputAccess> {
    scope_details(ctx, ec, &mut "general")
}
fn scope_details(ctx: &ITfContext, ec: u32, kind: &mut &'static str) -> Result<InputAccess> {
    if native_scope_fallback(ctx) == InputAccess::Sensitive { return Ok(InputAccess::Sensitive); }
    unsafe {
        let property = ctx.GetAppProperty(&GUID_PROP_INPUTSCOPE)
            .inspect_err(|e| trace_failure("scope-get-property", e.code()))?;
        let mut selection = [TF_SELECTION::default()];
        let mut fetched = 0;
        let selected = ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut selection, &mut fetched);
        let range = ManuallyDrop::take(&mut selection[0].range);
        selected.inspect_err(|e| trace_failure("scope-get-selection", e.code()))?;
        let Some(range) = range.filter(|_| fetched != 0) else {
            trace_failure("scope-no-selection", S_FALSE);
            return Ok(InputAccess::Unknown);
        };
        let value = match property.GetValue(ec, &range) {
            Ok(value) => value,
            Err(error) if matches!(error.code(), E_FAIL | E_NOTIMPL) => {
                let access = native_scope_fallback(ctx);
                trace_failure("scope-native-fallback", HRESULT(match access {
                    InputAccess::Allowed => 1, InputAccess::Sensitive => 2,
                    InputAccess::Blocked => 0, InputAccess::Unknown => -1,
                }));
                return Ok(access);
            }
            Err(error) => return Err(error),
        };
        if value.is_empty() {
            return Ok(InputAccess::Allowed);
        }
        let scope = IUnknown::try_from(&value)
            .inspect_err(|e| trace_failure("scope-variant-unknown", e.code()))?
            .cast::<ITfInputScope>()
            .inspect_err(|e| trace_failure("scope-query-interface", e.code()))?;
        let mut scopes = ptr::null_mut();
        let mut count = 0;
        let result = scope.GetInputScopes(&mut scopes, &mut count);
        let access = if result.is_err() || (count != 0 && scopes.is_null()) {
            InputAccess::Unknown
        } else if count == 0 {
            InputAccess::Allowed
        } else {
            let list = std::slice::from_raw_parts(scopes, count as usize);
            *kind = list.iter().find_map(|scope| match *scope {
                IS_EMAIL_SMTPEMAILADDRESS | IS_EMAILNAME_OR_ADDRESS => Some("email"),
                IS_URL => Some("url"),
                IS_SEARCH | IS_SEARCH_INCREMENTAL => Some("search"),
                IS_NUMBER | IS_DIGITS | IS_NUMBER_FULLWIDTH => Some("number"),
                IS_ADDRESS_FULLPOSTALADDRESS | IS_ADDRESS_STREET => Some("address"),
                IS_TELEPHONE_FULLTELEPHONENUMBER | IS_TELEPHONE_LOCALNUMBER => Some("phone"),
                _ => None,
            }).unwrap_or("general");
            classify_scopes(list)
        };
        CoTaskMemFree(Some(scopes.cast()));
        result.inspect_err(|e| trace_failure("scope-get-input-scopes", e.code()))?;
        Ok(access)
    }
}
#[implement(ITfEditSession)]
struct InputScopeCheck {
    ctx: ITfContext,
    access: Rc<Cell<InputAccess>>,
    _live: Live,
}
impl ITfEditSession_Impl for InputScopeCheck_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        self.access.set(read_input_scope(&self.ctx, ec).inspect_err(|e| trace_failure("read-input-scope", e.code()))?);
        Ok(())
    }
}
#[implement(ITfEditSession)]
struct Finish {
    comp: ITfComposition,
    clear_text: bool,
    _live: Live,
}
impl ITfEditSession_Impl for Finish_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        unsafe {
            if self.clear_text {
                self.comp.GetRange()?.SetText(ec, 0, &[])?;
            }
            self.comp.EndComposition(ec)
        }
    }
}
#[implement(
    ITfTextInputProcessorEx,
    ITfKeyEventSink,
    ITfCompositionSink,
    ITfThreadMgrEventSink
)]
struct Service {
    editor: Rc<Editor>,
    _live: Live,
}
impl Service {
    fn new() -> Result<Self> {
        let mut buf = vec![0u16; 32768];
        let n = unsafe { vitral_module_path(buf.as_mut_ptr(), buf.len() as _) };
        if n == 0 || n as usize >= buf.len() {
            return Err(Error::from_win32());
        }
        let mut host = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize]));
        host.set_file_name("vitral-desktop.exe");
        Ok(Self {
            editor: Rc::new(Editor {
                id: format!(
                    "{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ),
                host,
                pipe: Default::default(),
                mgr: Default::default(),
                tid: Cell::new(0),
                cookie: Cell::new(None),
                composition: Default::default(),
                commit_end: Default::default(),
                prediction_anchor: Default::default(),
                panel: Cell::new(ptr::null_mut()),
                view: Default::default(),
                shift_held: Cell::new(false),
                shortcuts: Default::default(),
                prediction_shortcut: Default::default(),
                ipc_failed: Cell::new(false),
                ipc_backoff_until: Cell::new(None),
                needs_refocus: Cell::new(false),
                prediction_polls: Cell::new(0),
                prediction_trigger: Cell::default(),
                language_bar: RefCell::new(None),
                epoch: Default::default(),
                subscription: Default::default(),
                timers: Default::default(),
                assist: Default::default(),
                receipts: Default::default(),
                pending_function: Default::default(),
                palette_selection: Default::default(),
                refining: Default::default(),
                own_selection: Default::default(),
                pending_prediction: Default::default(),
                prediction_feedback: Default::default(),
                no_learning: Cell::new(true),
                full_commands: Cell::new(false),
            }),
            _live: Live::new(),
        })
    }
}
impl ITfTextInputProcessorEx_Impl for Service_Impl {
    fn ActivateEx(&self, mgr: Option<&ITfThreadMgr>, tid: u32, flags: u32) -> Result<()> {
        trace_failure("activate-ex-flags", HRESULT(flags as i32));
        self.Activate(mgr, tid)
    }
}
impl ITfTextInputProcessor_Impl for Service_Impl {
    fn Activate(&self, mgr: Option<&ITfThreadMgr>, tid: u32) -> Result<()> {
        trace_failure("activate", S_OK);
        self.Deactivate()?;
        let mgr = mgr.ok_or(E_POINTER)?;
        let keys: ITfKeystrokeMgr = mgr.cast()?;
        let source: ITfSource = mgr.cast()?;
        unsafe {
            if let Ok(compartments) = mgr.cast::<ITfCompartmentMgr>() {
                let value = compartments.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)
                    .and_then(|c| c.GetValue());
                match value {
                    Ok(value) => trace_failure("keyboard-open", HRESULT(i32::try_from(&value).unwrap_or(-1))),
                    Err(error) => trace_failure("keyboard-open-error", error.code()),
                }
            }
            // Selecting this TIP opens its keyboard. Its own language mode handles
            // ASCII pass-through; a closed TSF keyboard can bypass the key sink.
            mgr.cast::<ITfCompartmentMgr>()?
                .GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)?
                .SetValue(tid, &VARIANT::from(1i32))?;
            keys.AdviseKeyEventSink(tid, &self.to_interface::<ITfKeyEventSink>(), true)?;
            let sink = self.to_interface::<ITfThreadMgrEventSink>();
            match source.AdviseSink(&ITfThreadMgrEventSink::IID, &sink.cast::<IUnknown>()?) {
                Ok(c) => self.editor.cookie.set(Some(c)),
                Err(e) => {
                    let _ = keys.UnadviseKeyEventSink(tid);
                    return Err(e);
                }
            }
            self.editor.tid.set(tid);
            self.editor.mgr.replace(Some(mgr.clone()));
            let bar = langbar::LanguageBar::new(mgr, (self as *const Self).cast(),
                mode_button_toggle, &self.editor.host, tid);
            match bar {
                Ok(bar) => { self.editor.language_bar.replace(Some(bar)); }
                Err(error) => trace_failure("language-bar-add", error.code()),
            }
            self.editor
                .panel
                .set(vitral_panel_open((self as *const Self).cast(), panel_event));
            if mgr.GetFocus().and_then(|d| d.GetTop()).is_ok() {
                self.editor.focus(true);
            }
        }
        Ok(())
    }
    fn Deactivate(&self) -> Result<()> {
        self.editor.language_bar.take();
        self.editor.focus(false);
        let mgr = self.editor.mgr.borrow_mut().take();
        if let Some(mgr) = mgr {
            unsafe {
                if let (Ok(s), Some(c)) = (mgr.cast::<ITfSource>(), self.editor.cookie.take()) {
                    let _ = s.UnadviseSink(c);
                }
                if let Ok(k) = mgr.cast::<ITfKeystrokeMgr>() {
                    let _ = k.UnadviseKeyEventSink(self.editor.tid.get());
                }
            }
        }
        unsafe {
            vitral_panel_close(self.editor.panel.replace(ptr::null_mut()));
        }
        Ok(())
    }
}
impl ITfThreadMgrEventSink_Impl for Service_Impl {
    fn OnInitDocumentMgr(&self, _: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnUninitDocumentMgr(&self, _: Option<&ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnSetFocus(&self, doc: Option<&ITfDocumentMgr>, _: Option<&ITfDocumentMgr>) -> Result<()> {
        self.editor.focus(false);
        if doc.is_some() {
            self.editor.focus(true)
        }
        Ok(())
    }
    fn OnPushContext(&self, _: Option<&ITfContext>) -> Result<()> {
        self.editor.focus(false);
        self.editor.focus(true);
        Ok(())
    }
    fn OnPopContext(&self, _: Option<&ITfContext>) -> Result<()> {
        self.editor.focus(false);
        Ok(())
    }
}
impl ITfCompositionSink_Impl for Service_Impl {
    fn OnCompositionTerminated(&self, _: u32, comp: Option<&ITfComposition>) -> Result<()> {
        let matches = self
            .editor
            .composition
            .borrow()
            .as_ref()
            .is_some_and(|(_, c)| Some(c) == comp);
        if matches {
            self.editor.composition.replace(None);
            self.editor.palette_selection.take();
            if self
                .editor
                .call("process-key", json!({"keycode":"Escape"}))
                .is_err()
            {
                self.editor.reset_local();
                return Ok(());
            }
            let mut view = self.editor.view.borrow_mut();
            view.set_mode(0);
            view.clues.clear();
            view.candidates.clear();
            view.slots.clear();
            view.preedit.clear();
            view.page = 0;
            view.has_prev = false;
            view.has_next = false;
            view.selected = 0;
            view.words.clear();
            drop(view);
            self.editor.draw(false, true);
        }
        Ok(())
    }
}
struct Action {
    cmd: &'static str,
    args: Value,
    anchor_commit: bool,
    select_last: bool,
    text_allowed: bool,
    prepared: Option<Value>,
}
impl Action {
    fn new(cmd: &'static str, args: Value) -> Self {
        Self { cmd, args, anchor_commit: cmd == "select-candidate-checked", select_last: false, text_allowed: true, prepared: None }
    }

    fn composing_digit(code: u32, composing: bool, shift: bool) -> Option<Self> {
        let digit = char::from_u32(code)?;
        if !composing || shift || !('1'..='5').contains(&digit) {
            return None;
        }
        let mut action = Self::new("process-key", json!({"keycode":digit.to_string()}));
        action.anchor_commit = true;
        Some(action)
    }
}
impl Service_Impl {
    fn shortcut_name(code: u32) -> Option<String> {
        let down = |key| unsafe { GetKeyState(key) < 0 };
        if down(0x5b) || down(0x5c) {
            return None;
        }
        if matches!(code, 0x10 | 0xa0 | 0xa1) {
            return (!down(0x11) && !down(0x12)).then(|| "Shift".into());
        }
        let base = if (0x70..=0x7b).contains(&code) {
            format!("F{}", code - 0x70 + 1)
        } else if down(0x11) || down(0x12) {
            match code {
                0x30..=0x39 | 0x41..=0x5a => char::from_u32(code)?.to_string(),
                32 => "Space".into(),
                13 => "Enter".into(),
                _ => return None,
            }
        } else {
            return None;
        };
        let mut parts = Vec::new();
        if down(0x11) {
            parts.push("Ctrl".to_string());
        }
        if down(0x12) {
            parts.push("Alt".to_string());
        }
        if down(0x10) {
            parts.push("Shift".to_string());
        }
        parts.push(base);
        Some(parts.join("+"))
    }
    fn key(&self, w: WPARAM, l: LPARAM) -> Option<Action> {
        let code = w.0 as u32;
        let down = |key| unsafe { GetKeyState(key) < 0 };
        let composing = self.editor.composition.borrow().is_some();
        let view = self.editor.view.borrow();
        if !view.active {
            trace_failure("key-inactive", S_FALSE);
            return None;
        }
        let ctrl = down(0x11);
        let plain = !down(0x10) && !down(0x12) && !down(0x5b) && !down(0x5c);
        if let Some(ui) = self.editor.assist.borrow().as_ref() {
            if ui.accepts_key(code) && !ctrl && !down(0x12) {
                if code == 13 && (l.0 & (1 << 30)) != 0 {
                    return Some(Action::new("assist-repeat", json!({})));
                }
                return Some(Action::new("assist-event", json!({"code":code})));
            }
        }
        if !composing && plain && view.prediction().is_some() && !self.editor.no_learning.get() {
            if (code == 9 && !ctrl) || (code == 39 && ctrl) {
                return Some(Action::new("prediction-accept",
                    json!({"id":view.prediction_id,"text":view.prediction(),"word":ctrl})));
            }
            if code == 27 { return Some(Action::new("prediction-dismiss", json!({}))); }
            if !ctrl {
                if let Some(i) = candidate_navigation::prediction_index(code, view.prediction_index, view.predictions.len()) {
                    return Some(Action::new("prediction-move", json!({"idx":i})));
                }
            }
        }
        if view.mode != 0 && !ctrl && plain {
            return match code {
                27 => Some(Action::new("hw-clear", json!({}))),
                13 if view.mode == 2 && !view.slots.is_empty() => Some(Action::new("hw-confirm", json!({}))),
                33 | 34 if view.mode == 2 => Some(Action::new("slot-page", json!({"dir":if code == 33 {-1} else {1}}))),
                _ => None,
            };
        }
        if let Some(key) = Self::shortcut_name(code) {
            if !composing && view.mode == 0 && !self.editor.no_learning.get()
                && self.editor.prediction_shortcut.borrow().as_str() == key
            {
                return Some(Action::new("prediction-request", json!({})));
            }
            if self.editor.shortcuts.borrow().contains(&key) {
                return Some(Action::new(
                    if (l.0 & (1 << 30)) != 0 {
                        "shortcut-repeat"
                    } else {
                        "shortcut-key"
                    },
                    json!({"key":key}),
                ));
            }
        }
        if composing && (49..=53).contains(&code) && ((code - 49) as usize) < view.words.len() {
            let op = if down(0x11) {
                Some("pin-candidate")
            } else if down(0x12) {
                Some("erase-candidate")
            } else {
                None
            };
            if let Some(cmd) = op {
                return Some(Action::new(cmd, json!({"idx":code-49})));
            }
        }
        if view.english || down(0x11) || down(0x12) || down(0x5b) || down(0x5c) {
            trace_failure("key-language-or-modifier", HRESULT(view.english as i32));
            return None;
        }
        if !composing && code == u32::from(VK_BACK.0) {
            return Some(Action::new("process-key", json!({"keycode":"BackSpace"})));
        }
        if let Some(action) = Action::composing_digit(code, composing, down(0x10)) {
            return Some(action);
        }
        if view.mode == 0 {
            if let Some(navigation) = candidate_navigation::navigate(
                code, view.words.len(), view.selected, view.has_prev, view.has_next,
                composing, down(0x10),
            ) {
                use candidate_navigation::Navigation;
                return Some(match navigation {
                    Navigation::Select(index) => Action::new("move-candidate", json!({"idx":index})),
                    Navigation::Stay => Action::new("candidate-stay", json!({})),
                    Navigation::Page { previous, select_last } => {
                        let mut action = Action::new("process-key",
                            json!({"keycode":if previous {"PageUp"} else {"PageDown"}}));
                        action.select_last = select_last;
                        action
                    }
                });
            }
            let palette_arg_space = view.preedit.starts_with('/') && view.preedit.contains(' ');
            if code == 32 && !view.words.is_empty() && !down(0x10) && !palette_arg_space {
                return view.candidate(view.selected);
            }
        }
        let key = match code {
            32 if !composing => "space".into(),
            8 | 13 | 27 | 32..=36 | 46 if composing => match code {
                8 => "BackSpace",
                13 => "Return",
                27 => "Escape",
                32 => "space",
                33 => "PageUp",
                34 => "PageDown",
                35 => "End",
                36 => "Home",
                _ => "Delete",
            }
            .into(),
            0x30..=0x5a | 0xba..=0xe2 => {
                let mut state = [0; 256];
                let mut text = [0; 8];
                unsafe {
                    GetKeyboardState(&mut state).inspect_err(|e| trace_failure("key-keyboard-state", e.code())).ok()?;
                    let n = ToUnicodeEx(
                        code,
                        ((l.0 >> 16) & 255) as u32,
                        &state,
                        &mut text,
                        4,
                        GetKeyboardLayout(0),
                    );
                    if n != 1 {
                        trace_failure("key-unicode-count", HRESULT(n));
                        return None;
                    }
                }
                let c = char::from_u32(text[0] as u32)?;
                if !c.is_ascii_graphic() {
                    return None;
                }
                c.to_string()
            }
            _ => return None,
        };
        Some(Action::new("process-key", json!({"keycode":key})))
    }
    fn edit(&self, ctx: &ITfContext, mut action: Action, source: EditSource) -> Result<bool> {
        let ed = &self.editor;
        match action.cmd {
            "assist-repeat" => return Ok(true),
            "assist-event" => {
                ed.assist_event(action.args["code"].as_u64().unwrap_or(0) as u32, None, self.to_interface());
                return Ok(true);
            }
            "prediction-move" => {
                ed.view.borrow_mut().prediction_index = action.args["idx"].as_u64().unwrap_or(0) as usize;
                ed.draw(false, true);
                return Ok(true);
            }
            "slot-page" => {
                ed.slot_page(action.args["dir"].as_i64().unwrap_or(0) as i32);
                return Ok(true);
            }
            "shortcut-key" | "pin-candidate" | "erase-candidate" | "toggle-language" => {
                if action.cmd == "toggle-language" { action.cmd = "process-key"; }
                // These commands can persist settings. Only apply their result under the edit lock.
                if ed.input_access(Some(ctx)) != InputAccess::Allowed { return Ok(false); }
                ed.sync_input_privacy(InputAccess::Allowed)?;
                let reply = ed.call(action.cmd, action.args.clone())?;
                if reply.is_null() { return Ok(false); }
                action.prepared = Some(reply);
            }
            "hw-push-stroke" | "hw-confirm" | "hw-override-slot" | "hw-clear" | "hw-begin" => {
                if ed.input_access(Some(ctx)) != InputAccess::Allowed { return Ok(false); }
                ed.stop_job(Job::Refine);
                ed.refining.take();
                action.prepared = Some(ed.call(action.cmd, action.args.clone())?);
            }
            _ => {}
        }
        let handled = Rc::new(Cell::new(false));
        let session: ITfEditSession = Edit {
            ctx: ctx.clone(),
            editor: self.editor.clone(),
            sink: self.to_interface::<ITfCompositionSink>(),
            action,
            panel_state: (source == EditSource::Panel).then(|| self.editor.view.borrow().panel_state()),
            handled: handled.clone(),
            _live: Live::new(),
        }
        .into();
        let result = unsafe {
            ctx.RequestEditSession(
                self.editor.tid.get(),
                &session,
                source.flags(),
            )
            // TF_S_ASYNC is successful acceptance; handled is set by the callback.
            .and_then(|hr| hr.ok())
        };
        if handled.get() || !ed.receipts.borrow().is_empty() { ed.finish_edit(); }
        if self.editor.ipc_failed.get() {
            // A later prediction/settings call may fail after text was inserted.
            // Only pass the key through when the edit session did not handle it.
            return Ok(handled.get());
        }
        if handled.get() {
            return Ok(true);
        }
        result.inspect_err(|e| trace_failure("request-edit-session", e.code()))?;
        Ok(false)
    }
}
impl ITfKeyEventSink_Impl for Service_Impl {
    fn OnSetFocus(&self, fg: BOOL) -> Result<()> {
        self.editor.focus(fg.as_bool());
        Ok(())
    }
    fn OnTestKeyDown(&self, ctx: Option<&ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        trace_failure("test-key-down", S_OK);
        if self.editor.bypass_keys() || !self.editor.protect_input(ctx) {
            return Ok(false.into());
        }
        if !matches!(w.0 as u32, 0x10 | 0xa0 | 0xa1) {
            self.editor.shift_held.set(false);
        }
        self.editor.focus(true);
        if self.editor.ipc_failed.get() || self.editor.needs_refocus.get() {
            return Ok(false.into());
        }
        let shortcut = Self::shortcut_name(w.0 as u32);
        if shortcut.is_some() && self.editor.view.borrow().active && self.editor.refresh_shortcuts().is_err() {
            self.editor.recover_ipc_failure();
            return Ok(false.into());
        }
        if self.editor.timers.borrow().contains_key(&Job::Context) {
            self.editor.selection_changed();
        }
        let action = self.key(w, l);
        if !matches!(w.0, 0x10..=0x12 | 0xa0..=0xa5)
            && !action.as_ref().is_some_and(|a| a.cmd.starts_with("assist-")) {
            self.editor.cancel_assist();
        }
        let shift_shortcut = shortcut.as_deref() == Some("Shift")
            && self.editor.shortcuts.borrow().iter().any(|key| key == "Shift");
        if !action
            .as_ref()
            .is_some_and(|a| a.cmd.starts_with("prediction-"))
            && !matches!(w.0, 0x11 | 0xa2 | 0xa3)
        {
            self.editor.cancel_prediction(false);
        }
        Ok((ctx.is_some() && (action.is_some() || shift_shortcut) && !self.editor.ipc_failed.get()).into())
    }
    fn OnKeyDown(&self, ctx: Option<&ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        trace_failure("key-down", S_OK);
        if self.editor.bypass_keys() || !self.editor.protect_input(ctx) {
            return Ok(false.into());
        }
        self.editor.focus(true);
        if self.editor.ipc_failed.get() || self.editor.needs_refocus.get() {
            return Ok(false.into());
        }
        if matches!(w.0 as u32, 0x10 | 0xa0 | 0xa1) {
            if self.editor.assist.borrow().is_some() { return Ok(false.into()); }
            self.editor.shift_held.set(
                Self::shortcut_name(w.0 as u32).is_some()
                    && self
                        .editor
                        .shortcuts
                        .borrow()
                        .iter()
                        .any(|key| key == "Shift"),
            );
            return Ok(false.into());
        }
        self.editor.shift_held.set(false);
        let action = self.key(w, l);
        if ctx.is_some() && action.as_ref().is_some_and(|a| a.cmd == "prediction-request") {
            if l.0 & (1 << 30) == 0 {
                self.editor.refresh_context(PredictTrigger::Manual);
            }
            return Ok(true.into());
        }
        Ok(ctx
            .zip(action)
            .is_some_and(|(c, a)| self.edit(c, a, EditSource::Key).unwrap_or(false))
            .into())
    }
    fn OnTestKeyUp(&self, ctx: Option<&ITfContext>, w: WPARAM, _: LPARAM) -> Result<BOOL> {
        Ok((!self.editor.bypass_keys()
            && ctx.is_some()
            && self.editor.view.borrow().active
            && matches!(w.0 as u32, 0x10 | 0xa0 | 0xa1)
            && self.editor.shift_held.get())
        .into())
    }
    fn OnKeyUp(&self, ctx: Option<&ITfContext>, w: WPARAM, _: LPARAM) -> Result<BOOL> {
        if self.editor.bypass_keys() || !self.editor.view.borrow().active {
            self.editor.shift_held.set(false);
            return Ok(false.into());
        }
        if matches!(w.0 as u32, 0x10 | 0xa0 | 0xa1)
            && self.editor.shift_held.replace(false)
            && Self::shortcut_name(w.0 as u32).is_some()
        {
            if !self.editor.protect_input(ctx) {
                return Ok(false.into());
            }
            if self.editor.refresh_shortcuts().is_err() {
                self.editor.recover_ipc_failure();
                return Ok(false.into());
            }
            if !self.editor.shortcuts.borrow().iter().any(|key| key == "Shift") {
                return Ok(false.into());
            }
            return Ok(ctx
                .is_some_and(|c| {
                    self.edit(c, Action::new("shortcut-key", json!({"key":"Shift"})), EditSource::Key)
                        .unwrap_or(false)
                })
                .into());
        }
        Ok(false.into())
    }
    fn OnPreservedKey(&self, _: Option<&ITfContext>, _: *const GUID) -> Result<BOOL> {
        Ok(false.into())
    }
}
unsafe fn verified_commit_range(
    ctx: &ITfContext,
    ec: u32,
    end: &(ITfContext, ITfRange),
    text: &str,
) -> Result<Option<ITfRange>> {
    if &end.0 != ctx {
        return Ok(None);
    }
    let mut selection = [TF_SELECTION::default()];
    let mut fetched = 0;
    let selected = ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut selection, &mut fetched);
    let range = ManuallyDrop::take(&mut selection[0].range);
    selected?;
    let Some(range) = range.filter(|_| fetched == 1) else {
        return Ok(None);
    };
    if selection[0].style.fInterimChar.as_bool()
        || !range.IsEmpty(ec)?.as_bool()
        || !range.IsEqualStart(ec, &end.1, TF_ANCHOR_END)?.as_bool()
    {
        return Ok(None);
    }
    let expected: Vec<u16> = text.encode_utf16().collect();
    let Ok(length) = i32::try_from(expected.len()) else {
        return Ok(None);
    };
    let mut shifted = 0;
    range.ShiftStart(ec, -length, &mut shifted, ptr::null())?;
    if shifted != -length {
        return Ok(None);
    }
    let mut actual = vec![0; expected.len() + 1];
    let mut read = 0;
    range.GetText(ec, 0, &mut actual, &mut read)?;
    Ok((read as usize == expected.len() && actual[..expected.len()] == expected).then_some(range))
}

fn verified_prediction_caret(ctx: &ITfContext, ec: u32, editor: &Editor) -> Result<ITfRange> {
    let range = selection(ctx, ec)?;
    let anchor = editor.prediction_anchor.borrow();
    let (owner, anchor) = anchor.as_ref().ok_or(E_FAIL)?;
    let view = editor.view.borrow();
    if owner != ctx || !unsafe { range.IsEmpty(ec)? }.as_bool() || !same_range(ec, &range, anchor)
        || surrounding(&range, ec, true)? != view.context_before
        || surrounding(&range, ec, false)? != view.context_after {
        return Err(E_FAIL.into());
    }
    Ok(range)
}

fn prediction_contains_candidate(current: &Value, expected: &str) -> bool {
    if current["status"] != "ready" {
        return false;
    }
    current["text"].as_str() == Some(expected)
        || current["previous_candidate"].as_str() == Some(expected)
        || current["candidates"]
            .as_array()
            .is_some_and(|list| list.iter().any(|item| item.as_str() == Some(expected)))
}

#[implement(ITfEditSession)]
struct Edit {
    ctx: ITfContext,
    editor: Rc<Editor>,
    sink: ITfCompositionSink,
    action: Action,
    panel_state: Option<PanelState>,
    handled: Rc<Cell<bool>>,
    _live: Live,
}
impl ITfEditSession_Impl for Edit_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let mut receipt = None;
        let result = self.run(ec, &mut receipt);
        if let Some(args) = receipt {
            self.editor.receipts.borrow_mut().push(args);
            self.editor.defer(Job::Finish, 1);
        }
        if let Err(error) = &result {
            trace_failure("edit-session", error.code());
        }
        // Deferred sessions finish after RequestEditSession has returned.
        if self.editor.ipc_failed.get() {
            self.editor.recover_ipc_failure();
        }
        result
    }
}
impl Edit_Impl {
    fn run(&self, ec: u32, receipt: &mut Option<Value>) -> Result<()> {
        trace_failure("edit-enter", S_OK);
        let ed = &self.editor;
        let handwriting = matches!(self.action.cmd, "hw-push-stroke" | "hw-confirm" | "hw-clear" | "hw-override-slot");
        if let Some(expected) = &self.panel_state {
            if ed.bypass_keys() {
                trace_failure("panel-ipc-backoff", S_FALSE);
                return Ok(());
            }
            if ed.current_context().as_ref() != Some(&self.ctx)
                || ed.needs_refocus.get()
                || ed.timers.borrow().contains_key(&Job::Context)
                || !expected.matches(&ed.view.borrow(), handwriting)
            {
                trace_failure("panel-event-stale", S_FALSE);
                return Ok(());
            }
        }
        let access = if input_disabled(&self.ctx) {
            InputAccess::Blocked
        } else {
            read_input_scope(&self.ctx, ec).unwrap_or(InputAccess::Unknown)
        };
        if !access.permits_key() {
            ed.clear_input(Some((&self.ctx, ec)));
            return Ok(());
        }
        ed.sync_input_privacy(access)?;
        // Privacy changes can cancel a prediction while this session starts.
        if self.panel_state.as_ref().is_some_and(|expected| !expected.matches(&ed.view.borrow(), handwriting)) {
            trace_failure("panel-event-invalidated", S_FALSE);
            return Ok(());
        }
        let a = &self.action;
        if access != InputAccess::Allowed && (a.prepared.is_some() || matches!(a.cmd, "insert" | "prediction-accept")) {
            return Ok(());
        }
        if a.cmd == "shortcut-repeat" || a.cmd == "candidate-stay" {
            self.handled.set(true);
            return Ok(());
        }
        if a.cmd == "move-candidate" {
            let mut view = ed.view.borrow_mut();
            view.selected = (a.args["idx"].as_u64().unwrap_or(0) as usize)
                .min(view.words.len().saturating_sub(1));
            drop(view);
            ed.draw(false, true);
            self.handled.set(true);
            return Ok(());
        }
        if a.cmd == "prediction-dismiss" {
            let (id, text) = ed.clear_prediction();
            let visible = !text.is_empty();
            if id != 0 {
                let payload = if visible {
                    json!({"id": id, "text": text})
                } else {
                    json!({"id": id})
                };
                ed.prediction_feedback.replace(Some(("predict-dismiss", payload)));
                ed.defer(Job::Finish, 1);
            }
            if visible {
                ed.draw(false, true);
            }
            self.handled.set(true);
            return Ok(());
        }
        {
            let mut view = ed.view.borrow_mut();
            view.invalidate_candidates();
            if a.cmd == "process-key" && a.args["keycode"] == "Escape" {
                view.reset_handwriting();
            }
        }
        let commit_end = ed.commit_end.take();
        let mut prediction_caret: Option<ITfRange> = None;
        let r = if a.cmd == "prediction-accept" {
            let expected = a.args["text"].as_str().unwrap_or("");
            let Ok(caret_range) = verified_prediction_caret(&self.ctx, ec, ed) else {
                ed.cancel_prediction(false);
                return Ok(());
            };
            let current = ed.call("predict-poll", json!({"id":a.args["id"]}))?;
            if expected.is_empty() || !prediction_contains_candidate(&current, expected) {
                ed.cancel_prediction(false);
                return Ok(());
            }
            prediction_caret = Some(caret_range);
            let text = if a.args["word"] == true { vitral_core::predict::extract_word_prefix(expected) }
                       else { expected.to_owned() };
            if text.is_empty() { return Ok(()); }
            json!({"commit_text":text})
        } else if let Some(prepared) = &a.prepared {
            prepared.clone()
        } else if a.cmd == "insert" {
            a.args.clone()
        } else {
            ed.call(a.cmd, a.args.clone())?
        };
        let commit = r["commit_text"].as_str()
            .filter(|text| a.text_allowed && r["function_action"].is_null() && !text.is_empty());
        *receipt = commit_receipt(&r, &ed.id, ed.epoch.get());
        let transform = ai_transform(&r);
        let clipboard_commit = r["clipboard_commit"] == true;
        if clipboard_commit {
            ed.pending_prediction.set(false);
            ed.cancel_prediction(false);
        }
        let pre = r["preedit"]["text"]
            .as_str()
            .or(r["composing_text"].as_str())
            .unwrap_or("");
        trace_failure("edit-result", HRESULT((!pre.is_empty() as i32) | ((commit.is_some() as i32) << 1)));
        let old = ed.composition.borrow().clone();
        let backspace = a.cmd == "process-key" && a.args["keycode"] == "BackSpace";
        let undo_text = r["undo_commit_text"].as_str().filter(|text| !text.is_empty());
        let undo_requested = undo_text.is_some() || r["undo_commit_chars"].as_u64().unwrap_or(0) > 0;
        let undo_range = if undo_requested {
            let verified = undo_text
                .filter(|_| backspace && old.is_none() && commit.is_none() && !pre.is_empty())
                .zip(commit_end.as_ref())
                .and_then(|(text, end)| unsafe {
                    verified_commit_range(&self.ctx, ec, end, text).ok().flatten()
                });
            let Some(range) = verified else {
                let _ = ed.call("process-key", json!({"keycode":"Escape"}));
                return Ok(());
            };
            Some(range)
        } else {
            None
        };
        if old.as_ref().is_some_and(|(ctx, _)| ctx != &self.ctx) {
            return Err(E_UNEXPECTED.into());
        }
        let edits_text = old.is_some() || !pre.is_empty() || commit.is_some();
        let toggle = a.args["modifiers"]
            .as_array()
            .is_some_and(|m| m.iter().any(|v| v == "lang_toggle"));
        let paging_candidates = a.cmd == "process-key"
            && matches!(a.args["keycode"].as_str(), Some("PageUp" | "PageDown"))
            && !ed.view.borrow().words.is_empty();
        if (a.cmd == "process-key" || a.cmd == "shortcut-key")
            && transform.is_none()
            && !paging_candidates
            && !edits_text
            && !toggle
            && !r["function_action"].is_string()
        {
            return Ok(());
        }
        if edits_text {
            unsafe {
                let (range, composition) = if let Some(range) = undo_range {
                    let restored = (|| -> Result<ITfComposition> {
                        let owner: ITfContextComposition = self.ctx.cast()?;
                        let comp = owner.StartComposition(ec, &range, &self.sink)?;
                        let wide: Vec<u16> = pre.encode_utf16().collect();
                        if let Err(error) = range.SetText(ec, 0, &wide) {
                            let _ = comp.EndComposition(ec);
                            return Err(error);
                        }
                        Ok(comp)
                    })();
                    let Ok(comp) = restored else {
                        let _ = ed.call("process-key", json!({"keycode":"Escape"}));
                        return Ok(());
                    };
                    ed.composition.replace(Some((self.ctx.clone(), comp.clone())));
                    self.handled.set(true);
                    (range, Some(comp))
                } else if let Some((_, comp)) = old {
                    (comp.GetRange()?, Some(comp))
                } else if let Some(range) = prediction_caret {
                    (range, None)
                } else {
                    let insert: ITfInsertAtSelection = self.ctx.cast()?;
                    let range = insert.InsertTextAtSelection(ec, TF_IAS_QUERYONLY, &[])
                        .inspect_err(|e| trace_failure("edit-insert-range", e.code()))?;
                    ed.palette_selection.take();
                    if access == InputAccess::Allowed && pre.starts_with('/') && !range.IsEmpty(ec)?.as_bool() {
                        ed.palette_selection.set(Some(exact_text(&range, ec, 32 * 1024 * 1024)?));
                    }
                    let comp = if commit.is_none() {
                        let owner: ITfContextComposition = self.ctx.cast()?;
                        let comp = owner.StartComposition(ec, &range, &self.sink)
                            .inspect_err(|e| trace_failure("edit-start-composition", e.code()))?;
                        ed.composition.replace(Some((self.ctx.clone(), comp.clone())));
                        Some(comp)
                    } else {
                        None
                    };
                    (range, comp)
                };
                // A slash preedit temporarily occupies the original selection.
                let cancel_palette = a.cmd == "process-key" && a.args["keycode"] == "Escape";
                let restore = if (transform.is_some() || cancel_palette) && access == InputAccess::Allowed {
                    ed.palette_selection.take()
                } else {
                    if pre.is_empty() || commit.is_some() { ed.palette_selection.take(); }
                    None
                };
                if !undo_requested {
                    let wide: Vec<u16> = restore.as_deref().or(commit).unwrap_or(pre).encode_utf16().collect();
                    range.SetText(ec, 0, &wide).inspect_err(|e| trace_failure("edit-set-text", e.code()))?;
                }
                if commit.is_some() {
                    self.handled.set(true);
                    if let Some(args) = receipt {
                        args["status"] = json!("Applied");
                    }
                }
                let mut caret = range.Clone()?;
                if restore.is_none() { caret.Collapse(ec, TF_ANCHOR_END)?; }
                if let Some(comp) = composition.filter(|_| commit.is_some() || pre.is_empty()) {
                    ed.composition.replace(None);
                    comp.EndComposition(ec)?;
                }
                if commit.is_some() && !pre.is_empty() {
                    let owner: ITfContextComposition = self.ctx.cast()?;
                    let next_comp = owner.StartComposition(ec, &caret, &self.sink)?;
                    let pre_range = next_comp.GetRange()?;
                    let pre_wide: Vec<u16> = pre.encode_utf16().collect();
                    pre_range.SetText(ec, 0, &pre_wide)?;
                    ed.composition
                        .replace(Some((self.ctx.clone(), next_comp)));
                    caret = pre_range.Clone()?;
                    caret.Collapse(ec, TF_ANCHOR_END)?;
                }
                let mut delta = r["cursor_delta"].as_i64().unwrap_or(0) as i32;
                if !pre.is_empty() {
                    if let Some(cursor) = r["preedit"]["cursor_utf8"].as_u64() {
                        let mut cursor = cursor.min(pre.len() as u64) as usize;
                        while !pre.is_char_boundary(cursor) {
                            cursor -= 1;
                        }
                        delta -= pre[cursor..].encode_utf16().count() as i32;
                    }
                }
                if delta < 0 {
                    let mut moved = 0;
                    caret.ShiftStart(ec, delta, &mut moved, ptr::null())?;
                    caret.Collapse(ec, TF_ANCHOR_START)?;
                }
                if let Ok(view) = self.ctx.GetActiveView() {
                    let mut rect = RECT::default();
                    let mut clipped = BOOL(0);
                    if view.GetTextExt(ec, &caret, &mut rect, &mut clipped).is_ok() {
                        if let Ok(hwnd) = view.GetWnd() {
                            vitral_physical_caret(hwnd, &mut rect);
                        }
                        ed.view.borrow_mut().caret = rect;
                    }
                }
                ed.set_caret(&self.ctx, ec, caret.clone())?;
                if a.anchor_commit
                    && !ed.no_learning.get()
                    && !clipboard_commit
                    && commit.is_some()
                    && pre.is_empty()
                    && delta == 0
                {
                    // Keep the anchor at the original end when text is inserted there.
                    if let Ok(end) = caret.Clone() {
                        if end.SetGravity(ec, TF_GRAVITY_BACKWARD, TF_GRAVITY_BACKWARD).is_ok() {
                            ed.commit_end.replace(Some((self.ctx.clone(), end)));
                        }
                    }
                }
            }
        }
        if commit.is_some() {
            ed.pending_prediction.set(!clipboard_commit && ed.composition.borrow().is_none());
        }
        if a.cmd == "prediction-accept" && commit.is_some() {
            ed.prediction_feedback.replace(Some((
                if a.args["word"] == true {
                    "predict-accept-word"
                } else {
                    "predict-accept"
                },
                json!({"id":a.args["id"],"text":a.args["text"]}),
            )));
            ed.clear_prediction();
        }
        let mut v = ed.view.borrow_mut();
        if let Some(lang) = r["lang_mode"].as_str() {
            v.english = lang == "en";
        }
        if a.cmd == "hw-begin" {
            v.set_mode(if a.args["mode"] == "PhoneticLookup" { 1 } else { 2 });
        } else if matches!(a.cmd, "hw-confirm" | "hw-clear" | "insert") { v.set_mode(0); }
        v.candidates = if transform.is_some() { Vec::new() } else {
            r["candidates"].as_array().cloned().unwrap_or_default()
        };
        v.clues = r["clue_chips"].as_array().cloned().unwrap_or_default();
        let old_page = v.page;
        v.slot = None;
        v.preedit.clear();
        v.preedit.push_str(pre);
        v.page = r["page"]["page_index"].as_u64().unwrap_or(0);
        v.has_prev = r["page"]["has_prev"].as_bool().unwrap_or(false);
        v.has_next = r["page"]["has_next"].as_bool().unwrap_or(false);
        v.selected = 0;
        v.words.clear();
        v.values.clear();
        v.slots.clear();
        if let Some(candidates) = r["candidates"].as_array().filter(|_| transform.is_none()) {
            for c in candidates.iter().take(5) {
                let text = c["text"].as_str().or(c["char"].as_str()).unwrap_or("");
                v.values.push(text.into());
                v.words.push(if let Some(py) = c["toned_pinyin"].as_str() {
                    format!(
                        "{} {} {}",
                        text,
                        py,
                        c["xiaohe_code"].as_str().unwrap_or("")
                    )
                } else if let Some(comment) = c["comment"].as_str().filter(|s| s.contains(" · ")) {
                    format!("{text} {comment}")
                } else {
                    text.into()
                });
            }
        }
        let mut glow = false;
        if let Some(slots) = r["slots"].as_array() {
            let page = if a.cmd == "hw-override-slot" { old_page as usize } else { usize::MAX };
            v.set_slots(slots, page);
            glow = slots.iter().any(|s| s["changed_retroactively"] == true);
            if a.cmd == "hw-push-stroke" { ed.defer(Job::Refine, 420); }
        }
        if a.select_last {
            v.selected = v.words.len().saturating_sub(1);
        }
        let function = r["function_action"].as_str().unwrap_or("");
        if function == "lookup" || function == "handwriting" {
            v.set_mode(if function == "lookup" { 1 } else { 2 });
        }
        drop(v);
        if transform.is_some() || !function.is_empty() {
            ed.pending_function.set(Some(transform.cloned().unwrap_or_else(|| json!(function))));
            ed.defer(Job::Finish, 1);
        }
        ed.draw(glow, true);
        self.handled.set(true);
        Ok(())
    }
}
unsafe fn mode_button_toggle(owner: *const c_void) {
    panel_event(owner, 1, 0, ptr::null(), ptr::null(), 0);
}
unsafe extern "C" fn panel_event(
    owner: *const c_void,
    op: i32,
    index: i32,
    _text: *const u16,
    points: *const f32,
    n: usize,
) {
    let service = &*owner.cast::<Service_Impl>();
    let _live: ITfTextInputProcessorEx = service.to_interface();
    let ed = &service.editor;
    let Some(ctx) = ed.current_context() else { return };
    // Recover before requesting the panel edit lock: focus recovery uses its
    // own TSF sessions. It may reset composition, invalidating this old event.
    if ed.bypass_keys() {
        trace_failure("panel-ipc-backoff", S_FALSE);
        return;
    }
    if ed.needs_refocus.get() {
        let generation = ed.view.borrow().candidate_generation;
        ed.focus(true);
        if ed.needs_refocus.get() || ed.ipc_failed.get() {
            trace_failure("panel-refocus", E_FAIL);
            return;
        }
        if ed.view.borrow().candidate_generation != generation
            || ed.current_context().as_ref() != Some(&ctx)
        {
            trace_failure("panel-event-stale", S_FALSE);
            return;
        }
    }
    if !ed.view.borrow().active { return; }
    if op != 10 && ed.timers.borrow().contains_key(&Job::Context) {
        let stale = ed.assist.borrow().is_some() || ed.view.borrow().prediction().is_some();
        ed.selection_changed();
        if stale && op == 0 { return; }
    }
    if op == 3 && (6..=8).contains(&index) {
        ed.open_assist(match index { 6 => "retroactive_fix", 7 => "continuum_assist", _ => "ai" }, None);
        return;
    }
    if op == 10 {
        if input_disabled(&ctx) || index < 0 { return; }
        let i = index as usize;
        if let Some(ui) = ed.assist.borrow_mut().as_mut() {
            ui.selected = i;
        } else {
            let mut view = ed.view.borrow_mut();
            if i < view.predictions.len() { view.prediction_index = i; }
            else if i < view.words.len() { view.selected = i; }
        }
        ed.draw(false, false);
        return;
    }
    if ed.assist.borrow().is_some() {
        if op == 0 {
            ed.assist_event(0, usize::try_from(index).ok(), service.to_interface());
            return;
        }
        ed.cancel_assist();
    }
    let mode = ed.view.borrow().mode;
    let i = index as usize;
    let action = match op {
        0 if mode == 1 => {
            let Some(word) = ed.view.borrow().values.get(i).cloned() else { return };
            if ed.call("hw-clear", json!({})).is_err() { return; }
            Action::new("insert", json!({"commit_text":word}))
        }
        0 if mode == 2 => {
            let mut view = ed.view.borrow_mut();
            let slot = view.page as usize * PAGE + i;
            if slot < view.slots.len() { view.slot = (view.slot != Some(slot)).then_some(slot); }
            drop(view);
            ed.draw(false, true);
            return;
        }
        0 if ed.view.borrow().prediction().is_some() => {
            let v = ed.view.borrow();
            let Some(word) = v.predictions.get(i) else { return };
            Action::new("prediction-accept", json!({"id":v.prediction_id,"text":word}))
        }
        0 => {
            let Some(action) = ed.view.borrow().candidate(i) else { return };
            action
        }
        1 => Action::new("toggle-language", json!({"keycode":"","modifiers":["lang_toggle"]})),
        3 if index == 9 => { let _ = std::process::Command::new(&ed.host).arg("--filebox").spawn(); return; }
        3 if index == 5 => { let _ = std::process::Command::new(&ed.host).spawn(); return; }
        3 if index == 1 || index == 2 => Action::new("hw-begin",
              json!({"mode":if index == 1 {"PhoneticLookup"} else {"ContinuousLattice"}})),
        3 if index == 3 && mode == 2 => Action::new("hw-confirm", json!({})),
        3 if index == 4 && mode != 0 => Action::new("hw-clear", json!({})),
        4 if !points.is_null() && mode != 0 => {
            let points: Vec<_> = std::slice::from_raw_parts(points, n * 3).chunks_exact(3)
                .map(|p| json!({"x":p[0],"y":p[1],"timestamp_ms":p[2] as u64})).collect();
            Action::new("hw-push-stroke", json!({"points":points,"pen_up":true}))
        }
        5 if mode == 2 => {
            let view = ed.view.borrow();
            if let Some(slot) = view.slot {
                if view.slots.get(slot).and_then(|s| s["top8"].get(i)).is_none() { return; }
                Action::new("hw-override-slot", json!({"slot_idx":slot,"candidate_idx":i}))
            } else if i == 0 && !view.slots.is_empty() {
                Action::new("hw-confirm", json!({}))
            } else { Action::new("hw-clear", json!({})) }
        }
        5 if mode == 0 => {
            let view = ed.view.borrow();
            let Some(chip) = view.clues.get(i) else { return };
            let clue = if chip["kind"]["Tone"].is_number() { &chip["hint"] } else { &chip["label"] };
            Action::new("apply-clue-chip", json!({"clue":clue}))
        }
        6 if mode == 2 => { ed.slot_page(index); return; }
        _ => return,
    };
    if action.cmd != "prediction-accept" { ed.cancel_prediction(false); }
    if let Err(error) = service.edit(&ctx, action, EditSource::Panel) {
        trace_failure("panel-edit-request", error.code());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prediction_requires_shortcut_unless_auto_is_explicit() {
        use PredictTrigger::*;
        let mut state = json!({"prediction_enabled":true});
        for mode in [Value::Null, json!("manual_only"), json!("unknown")] {
            state["prediction_trigger_mode"] = mode;
            assert_eq!(prediction_delay(&state, Live), None);
            assert_eq!(prediction_delay(&state, CatchUp), None);
            assert_eq!(prediction_delay(&state, Manual), Some(1));
        }
        state["prediction_trigger_mode"] = json!("auto");
        assert_eq!(prediction_delay(&state, Live), Some(380));
        assert_eq!(prediction_delay(&state, CatchUp), Some(1));
        assert_eq!(prediction_delay(&state, Manual), Some(1));
        state["prediction_enabled"] = json!(false);
        for trigger in [Live, CatchUp, Manual] {
            assert_eq!(prediction_delay(&state, trigger), None);
        }
    }

    #[test]
    fn panel_requests_allow_deferred_sessions_and_keys_remain_synchronous() {
        assert_eq!(EditSource::Key.flags(), TF_ES_SYNC | TF_ES_READWRITE);
        assert_eq!(EditSource::Panel.flags(), TF_ES_ASYNCDONTCARE | TF_ES_READWRITE);
        assert_eq!(EditSource::Panel.flags() & TF_ES_SYNC, TF_CONTEXT_EDIT_CONTEXT_FLAGS(0));
    }

    #[test]
    fn candidate_generation_rejects_a_new_round_with_identical_text() {
        let mut view = View { active: true, preedit: "ni".into(),
            words: vec!["你".into(), "尼".into()], ..View::default() };
        let expected = view.panel_state();
        view.selected = 1;
        assert!(expected.matches(&view, false));
        view.invalidate_candidates(); // Escape and typing the same preedit again.
        assert!(!expected.matches(&view, false));
        view.reset_handwriting();
        let generation = view.candidate_generation;
        assert!(generation > expected.candidate_generation);
    }

    #[test]
    fn checked_selection_requires_identity_and_never_commits_action_labels() {
        let view = View { candidates: vec![
            json!({"text":"管理中心","snapshot_revision":3,"candidate_id":17,
                   "effect":{"type":"run_shortcut","action":"settings"}}),
            json!({"text":"妍","snapshot_revision":3,"candidate_id":18}),
            json!({"text":"缺失版本","candidate_id":19}),
        ], ..Default::default() };
        let action = view.candidate(0).unwrap();
        assert_eq!(action.cmd, "select-candidate-checked");
        assert_eq!(action.args, json!({"idx":0,"snapshot_revision":3,"candidate_id":17}));
        assert!(!action.text_allowed);
        assert!(view.candidate(1).unwrap().text_allowed);
        assert!(view.candidate(2).is_none());
        assert!(view.candidate(3).is_none());
    }

    #[test]
    fn handwriting_keeps_the_whole_lattice_across_pages() {
        let slots = (0..12).map(|i| json!({"char":i.to_string(),"slot_idx":i})).collect::<Vec<_>>();
        let mut view = View::default();
        view.set_slots(&slots, usize::MAX);
        assert_eq!(view.page, 2);
        assert_eq!(view.words[11], "11");
        assert!(!view.has_next && view.has_prev);
        view.set_slots(&slots, 1);
        assert!(view.has_next && view.has_prev);
        assert_eq!(view.words.len(), 12);
    }

    #[test]
    fn queued_strokes_and_confirmation_survive_candidate_updates() {
        let mut view = View { active: true, ..View::default() };
        view.set_mode(2);
        let expected = view.panel_state();
        view.invalidate_candidates();
        view.words.push("你".into());
        view.slots.push(json!({"char":"你"}));
        assert!(expected.matches(&view, true));
        assert!(!expected.matches(&view, false));
        view.reset_handwriting();
        assert!(!expected.matches(&view, true));
        let expected = view.panel_state();
        view.active = false;
        assert!(!expected.matches(&view, true));
        view.active = true;
        view.set_mode(0);
        assert!(!expected.matches(&view, true));
    }

    #[test]
    fn candidate_windows_follow_the_text_view_and_recreate_after_its_destruction() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe extern "C" fn event(_: *const c_void, _: i32, _: i32, _: *const u16, _: *const f32, _: usize) {}
        struct Panel(*mut c_void);
        impl Drop for Panel {
            fn drop(&mut self) { unsafe { vitral_panel_close(self.0); } }
        }
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.0); } }
        }
        unsafe fn windows_owned_by(host: HWND) -> Vec<HWND> {
            let mut found = Vec::new();
            let mut after = HWND::default();
            while let Ok(window) = FindWindowExW(None, after, w!("Vitral.Tsf.Panel"), None) {
                after = window;
                if GetWindow(window, GW_OWNER).ok() == Some(host) { found.push(window); }
            }
            found
        }
        unsafe {
            let first = Window(CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""),
                WS_POPUP, 0, 0, 100, 30, None, None, None, None).unwrap());
            let second = Window(CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""),
                WS_POPUP, 0, 0, 100, 30, None, None, None, None).unwrap());
            let panel = Panel(vitral_panel_open(ptr::null(), event));
            assert!(!panel.0.is_null());
            vitral_panel_set_host(panel.0, first.0).ok().unwrap();
            let original = windows_owned_by(first.0);
            assert_eq!(original.len(), 2);
            for hwnd in &original {
                assert_ne!(GetClassLongPtrW(*hwnd, GCL_STYLE) & CS_IME.0 as usize, 0);
                assert!(!IsWindowVisible(*hwnd).as_bool());
            }
            vitral_panel_set_host(panel.0, second.0).ok().unwrap();
            assert!(windows_owned_by(first.0).is_empty());
            assert_eq!(windows_owned_by(second.0).len(), 2);
            drop(second);
            assert!(original.iter().all(|hwnd| !IsWindow(*hwnd).as_bool()));
            vitral_panel_set_host(panel.0, first.0).ok().unwrap();
            assert_eq!(windows_owned_by(first.0).len(), 2);
            drop(panel);
            assert!(windows_owned_by(first.0).is_empty());
        }
    }

    #[test]
    fn native_scope_fallback_classifies_privacy_without_locking_language() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let module = windows::Win32::System::LibraryLoader::LoadLibraryW(w!("Msftedit.dll")).unwrap();
            struct Window(HWND);
            impl Drop for Window {
                fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.0); } }
            }
            for class in [w!("EDIT"), w!("RICHEDIT50W")] {
                let plain = Window(CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""),
                    WS_POPUP, 0, 0, 100, 30, None, None, None, None).unwrap());
                assert_eq!(native_edit_access(plain.0), InputAccess::Allowed);
                SendMessageW(plain.0, 0x00cc, WPARAM('*' as usize), LPARAM(0));
                assert_eq!(native_edit_access(plain.0), InputAccess::Sensitive);
                SendMessageW(plain.0, 0x00cc, WPARAM(0), LPARAM(0));
                assert_eq!(native_edit_access(plain.0), InputAccess::Allowed);
                let password = Window(CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""),
                    WS_POPUP | WINDOW_STYLE(ES_PASSWORD as u32), 0, 0, 100, 30,
                    None, None, None, None).unwrap());
                assert_eq!(native_edit_access(password.0), InputAccess::Sensitive);
            }
            let unknown = Window(CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""),
                WS_POPUP, 0, 0, 100, 30, None, None, None, None).unwrap());
            assert_eq!(native_edit_access(unknown.0), InputAccess::Unknown);
            assert_eq!(native_edit_access(HWND::default()), InputAccess::Unknown);
            let _ = FreeLibrary(module);
        }
    }

    #[test]
    fn exported_factory_supports_comless_activation() {
        unsafe {
            let mut factory = ptr::null_mut();
            DllGetClassObject(&CLASS, &IClassFactory::IID, &mut factory).ok().unwrap();
            let factory = IClassFactory::from_raw(factory);
            let service: ITfTextInputProcessorEx = factory.CreateInstance(None).unwrap();
            assert!(service.cast::<ITfKeyEventSink>().is_ok());
            assert!(service.cast::<ITfTextInputProcessor>().is_ok());
        }
    }

    #[test]
    fn service_exposes_both_activation_interfaces() {
        let service: ITfTextInputProcessorEx = Service::new().unwrap().into();
        let legacy = service.cast::<ITfTextInputProcessor>().unwrap();
        assert!(legacy.cast::<ITfTextInputProcessorEx>().is_ok());
        assert!(legacy.cast::<ITfKeyEventSink>().is_ok());
    }

    #[test]
    fn composing_digits_are_routed_to_process_key() {
        for digit in '1'..='5' {
            let action = Action::composing_digit(u32::from(digit), true, false).unwrap();
            assert_eq!(action.cmd, "process-key");
            assert_eq!(action.args, json!({"keycode": digit.to_string()}));
            assert!(action.anchor_commit);
            assert!(Action::composing_digit(u32::from(digit), false, false).is_none());
            assert!(Action::composing_digit(u32::from(digit), true, true).is_none());
        }
        assert!(Action::composing_digit(u32::from('6'), true, false).is_none());
    }

    #[implement(ITfComposition)]
    struct ReconnectComposition {
        ended_at: Rc<Cell<Option<u32>>>,
    }
    impl ITfComposition_Impl for ReconnectComposition_Impl {
        fn GetRange(&self) -> Result<ITfRange> {
            Err(E_NOTIMPL.into())
        }
        fn ShiftStart(&self, _: u32, _: Option<&ITfRange>) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn ShiftEnd(&self, _: u32, _: Option<&ITfRange>) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn EndComposition(&self, ec: u32) -> Result<()> {
            self.ended_at.set(Some(ec));
            Ok(())
        }
    }

    #[test]
    fn reconnect_ends_composition_without_opening_its_text_range() {
        let ended_at = Rc::new(Cell::new(None));
        let session: ITfEditSession = Finish {
            comp: ReconnectComposition { ended_at: ended_at.clone() }.into(),
            clear_text: false,
            _live: Live::new(),
        }
        .into();
        unsafe { session.DoEditSession(42) }.unwrap();
        assert_eq!(ended_at.get(), Some(42));
    }

    #[test]
    fn ipc_backoff_allows_probe_at_deadline() {
        let start = Instant::now();
        let until = Some(start + IPC_BACKOFF);
        assert!(!ipc_in_backoff(None, start));
        assert!(ipc_in_backoff(until, start));
        assert!(ipc_in_backoff(until, start + IPC_BACKOFF - Duration::from_millis(1)));
        assert!(!ipc_in_backoff(until, start + IPC_BACKOFF));
    }

    #[test]
    fn active_editor_registers_focus_again_after_ipc_backoff() {
        let start = Instant::now();
        let until = Some(start + IPC_BACKOFF);
        assert!(!should_update_focus(true, true, false));
        assert!(should_update_focus(true, true, true));
        assert!(ipc_in_backoff(until, start));
        assert!(!ipc_in_backoff(until, start + IPC_BACKOFF));
        assert!(should_update_focus(true, false, true));
        assert!(!should_update_focus(false, false, true));
    }

    #[test]
    fn refreshed_shortcut_bindings_drop_removed_and_empty_keys() {
        let shortcuts = RefCell::new(shortcut_bindings(&json!({"bindings":[{"key":"F1"}]})));
        shortcuts.replace(shortcut_bindings(&json!({"bindings":[{"key":""},{"key":"Ctrl+F2"}]})));
        assert_eq!(&*shortcuts.borrow(), &["Ctrl+F2"]);
    }

    #[test]
    fn input_scopes_do_not_lock_language() {
        for scope in [IS_PASSWORD, IS_LOGINNAME, IS_NUMERIC_PASSWORD, IS_NUMERIC_PIN, IS_ALPHANUMERIC_PIN, IS_ALPHANUMERIC_PIN_SET, IS_PRIVATE] {
            let access = classify_scopes(&[IS_DEFAULT, scope]);
            assert_eq!(access, InputAccess::Sensitive);
            assert!(access.permits_key());
        }
        for scope in [IS_DEFAULT, IS_SEARCH, IS_URL, IS_EMAIL_SMTPEMAILADDRESS, IS_NUMBER] {
            assert_eq!(classify_scopes(&[scope]), InputAccess::Allowed);
            assert!(classify_scopes(&[scope]).permits_key());
        }
        assert!(InputAccess::Unknown.permits_key());
        assert!(!InputAccess::Blocked.permits_key());
    }
}
