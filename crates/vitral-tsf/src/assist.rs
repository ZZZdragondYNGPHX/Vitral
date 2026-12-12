use super::*;

const OWNER: &str = "windows_tsf";
const MODES: [&str; 5] = ["polish", "concise", "formal", "translate", "fix_grammar"];
const CAPABILITIES: [(&str, &str); 4] = [
    ("voice_mic", "语音"),
    ("handwriting_pad", "手写"),
    ("clue_assist", "线索"),
    ("draft_handoff", "草稿"),
];

struct Replacement {
    args: Value,
    preview: String,
}

enum Stage {
    AiMenu,
    Inline(u64),
    Undo(String),
    Query {
        code: String,
        items: Vec<Replacement>,
        page: usize,
    },
    Peer(String),
    Devices {
        options: Vec<(String, String, String)>,
        page: usize,
    },
    Phone(String),
    Notice,
}

pub(super) struct Assist {
    snapshot: Snapshot,
    stage: Stage,
    pub selected: usize,
    body: String,
    output: String,
    commit_id: String,
}

impl Assist {
    fn choices(&self) -> Vec<String> {
        match &self.stage {
            Stage::AiMenu => ["润色", "精简", "正式", "翻译", "纠错"]
                .map(String::from)
                .to_vec(),
            Stage::Peer(_) => CAPABILITIES.map(|(_, label)| label.to_owned()).to_vec(),
            Stage::Devices { options, page } => options
                .iter()
                .skip(page * PAGE)
                .take(PAGE)
                .map(|(_, _, label)| label.chars().take(5).collect())
                .collect(),
            Stage::Undo(_) => vec!["撤回替换".into(), "完成".into()],
            Stage::Query { items, page, .. } if !items.is_empty() => items
                .iter()
                .skip(page * PAGE)
                .take(PAGE)
                .map(|item| item.args["replacement"].as_str().unwrap_or_default().into())
                .collect(),
            Stage::Inline(_) | Stage::Phone(_) if !self.output.is_empty() => {
                vec!["确认写入".into(), "取消".into()]
            }
            _ => vec!["取消".into()],
        }
    }
    pub fn display(&self) -> (Vec<String>, String) {
        let body = match &self.stage {
            Stage::Query { code, items, page } => {
                let i = page * PAGE + self.selected;
                if let Some(item) = items.get(i) {
                    format!(
                        "纠错 · {code}    {}/{}    ← → 选择 · PgUp/PgDn 翻页\n{}",
                        i + 1,
                        items.len(),
                        item.preview
                    )
                } else if code.is_empty() {
                    "句尾纠错 · 输入要修改的字词拼音，例如 yan".into()
                } else {
                    format!("{code} · 没有可替换的位置")
                }
            }
            Stage::Peer(id) => format!("输入已配对手机的设备 ID，选择接力方式后按 Enter\n{id}"),
            Stage::Devices { options, page } => {
                let i = page * PAGE + self.selected;
                format!(
                    "手机接力 · {}/{} · PgUp/PgDn 翻页\n{}",
                    i + 1,
                    options.len(),
                    options[i].2
                )
            }
            _ => self.body.clone(),
        };
        (self.choices(), body)
    }
    pub fn accepts_key(&self, code: u32) -> bool {
        matches!(code, 13 | 27 | 37..=40)
            || (matches!(self.stage, Stage::Devices { .. }) && matches!(code, 33 | 34))
            || (matches!(self.stage, Stage::Query { .. } | Stage::Peer(_))
                && matches!(code, 8 | 33 | 34 | 48..=57 | 65..=90 | 189 | 190))
    }
    fn inline(&mut self, reply: &Value) -> bool {
        let text = reply["output_text"].as_str().unwrap_or_default();
        let status = reply["status"].as_str().unwrap_or_default();
        let title = match status {
            "running" => "正在处理…",
            "done" if reply["truncated"] == true => "结果已截断，请核对后再写入",
            "done"
                if reply["fact_warnings"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty()) =>
            {
                "内容可能有变化，请核对"
            }
            "done" => "确认后替换选区",
            _ => "处理已停止",
        };
        self.body = format!("{title}\n{text}");
        if status == "done" {
            self.output = text.into();
        }
        status == "running"
    }
    fn phone(&mut self, result: &Value, sid: &str) -> Result<Option<(String, u64)>> {
        let session = &result["session"];
        if session["session_id"] != sid
            || !matches!(
                session["state"].as_str(),
                Some("pending" | "active" | "offer_ready")
            )
        {
            return Err(E_FAIL.into());
        }
        let mut draft_ref = None;
        for event in result["events"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["session_id"] == sid)
        {
            if event["type"] == "draft" {
                if let (Some(draft_id), Some(rev)) =
                    (event["draft_id"].as_str(), event["revision"].as_u64())
                {
                    draft_ref = Some((draft_id.to_owned(), rev));
                }
                continue;
            }
            let data = &event["payload"];
            if let Some(clue) = data["clue_text"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| data["radical"].as_str().filter(|s| !s.is_empty()))
            {
                self.body = format!("手机线索 · {clue}");
            } else if let Some(text) = data["full_text"].as_str().or_else(|| data["text"].as_str()) {
                self.body = format!("手机预览\n{text}");
            }
        }
        if let Some(text) = session["latest_preview"].as_str().filter(|s| !s.is_empty()) {
            self.body = format!("手机预览\n{text}");
        }
        if let Some(id) = session["pending_offer"][0].as_str() {
            self.commit_id = id.into();
            self.output = session["pending_offer"][1]
                .as_str()
                .unwrap_or_default()
                .into();
            self.body = format!("手机接力 · 等待确认\n{}", self.output);
        }
        Ok(draft_ref)
    }
}

impl Editor {
    pub(super) fn cancel_assist(&self) {
        self.stop_job(Job::Assist);
        let Some(ui) = self.assist.take() else { return };
        self.cancel_task(&ui.stage, ui.snapshot.epoch);
        self.draw(false, true);
    }
    fn cancel_task(&self, stage: &Stage, epoch: u64) {
        match stage {
            Stage::Inline(id) => {
                let _ = self.call(
                    "ai-inline-cancel",
                    json!({"owner_id":OWNER,"id":id,"editor_id":self.id,"editor_epoch":epoch}),
                );
            }
            Stage::Phone(id) => {
                let _ = self.call(
                    "continuum-cancel",
                    json!({"session_id":id,"editor_epoch":epoch}),
                );
            }
            _ => {}
        }
    }
    pub(super) fn open_assist(self: &Rc<Self>, name: &str, transform: Option<&Value>) {
        self.cancel_assist();
        self.cancel_prediction(false);
        if self.composition.borrow().is_some() || self.view.borrow().mode != 0 {
            return;
        }
        let Ok(snapshot) = self.snapshot(name == "ai") else {
            return;
        };
        if self.sync_snapshot(Some(&snapshot)).is_err() {
            return;
        }
        let (stage, body) = match name {
            "ai" if !snapshot.empty => (Stage::AiMenu, "选择对选中文字执行的操作"),
            "ai" => (Stage::Notice, "请先选中要处理的文字"),
            _ if !snapshot.empty => (Stage::Notice, "请先取消选区，保留插入光标"),
            "retroactive_fix" => (
                Stage::Query {
                    code: String::new(),
                    items: vec![],
                    page: 0,
                },
                "",
            ),
            "continuum_assist" if self.full_commands.get() => {
                let state = self.call("continuum-state", json!({})).unwrap_or_default();
                let mut options = Vec::new();
                for grant in state["grants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|g| g["revoked"] == false)
                {
                    let Some(id) = grant["device_id"].as_str() else {
                        continue;
                    };
                    let name = grant["device_name"].as_str().unwrap_or(id);
                    for (cap, label) in CAPABILITIES {
                        if grant["capabilities"]
                            .as_array()
                            .is_some_and(|list| list.iter().any(|v| v == cap))
                        {
                            options.push((
                                id.to_owned(),
                                cap.to_owned(),
                                format!("{label} · {name}"),
                            ));
                        }
                    }
                }
                if state["available"] != true {
                    (Stage::Notice, "当前编辑器或离线设置不允许接力")
                } else if options.is_empty() {
                    (Stage::Notice, "请先配对手机并授权语音、手写、线索或草稿")
                } else {
                    (Stage::Devices { options, page: 0 }, "")
                }
            }
            "continuum_assist" => (Stage::Peer(String::new()), ""),
            _ => return,
        };
        let mut ui = Assist {
            snapshot,
            stage,
            selected: 0,
            body: body.into(),
            output: String::new(),
            commit_id: String::new(),
        };
        if let Some(effect) = transform.filter(|_| !ui.snapshot.empty) {
            let mode = effect["mode"].as_str().unwrap_or_default();
            if self
                .start_inline(&mut ui, mode, effect["instruction"].as_str())
                .is_err()
            {
                ui.stage = Stage::Notice;
                ui.body = "无法启动 AI，请检查指令和模型设置".into();
            }
        }
        self.assist.replace(Some(ui));
        self.draw(false, true);
    }
    fn start_inline(
        self: &Rc<Self>,
        ui: &mut Assist,
        mode: &str,
        instruction: Option<&str>,
    ) -> Result<()> {
        let r = self.call(
            "ai-inline-start",
            json!({"owner_id":OWNER,"mode":mode,"custom_instruction":instruction,
                "editor_id":self.id,"editor_epoch":ui.snapshot.epoch,
                "text":ui.snapshot.text,"target_lang":"English","is_password":false,
                "app_id":std::env::current_exe().unwrap_or_default()}),
        )?;
        ui.stage = Stage::Inline(r["id"].as_u64().ok_or(E_FAIL)?);
        if ui.inline(&r) {
            self.defer(Job::Assist, 80);
        }
        Ok(())
    }
    pub(super) fn poll_assist(self: &Rc<Self>) {
        if self.input_access(self.current_context().as_ref()) != InputAccess::Allowed {
            self.cancel_assist();
            return;
        }
        let Some(mut ui) = self.assist.take() else {
            return;
        };
        if !ui.snapshot.current(self) || self.timers.borrow().contains_key(&Job::Context) {
            self.cancel_task(&ui.stage, ui.snapshot.epoch);
            self.draw(false, false);
            return;
        }
        let poll = match &ui.stage {
            Stage::Inline(id) => self
                .call("ai-inline-poll", json!({"owner_id":OWNER,"id":id,"editor_id":self.id,"editor_epoch":ui.snapshot.epoch}))
                .map(|r| ui.inline(&r)),
            Stage::Phone(id) => {
                let id = id.clone();
                self.call(
                    "continuum-poll",
                    json!({"session_id":id,"editor_epoch":ui.snapshot.epoch}),
                )
                .and_then(|r| {
                    let draft_ref = ui.phone(&r, &id)?;
                    if let Some((draft_id, revision)) = draft_ref {
                        if let Ok(taken) = self.call(
                            "continuum-handoff-take",
                            json!({
                                "session_id": id,
                                "editor_id": self.id,
                                "editor_epoch": ui.snapshot.epoch,
                                "draft_id": draft_id,
                                "expected_revision": revision
                            }),
                        ) {
                            if let Some(text) = taken["draft"]["text"].as_str().filter(|s| !s.is_empty()) {
                                ui.commit_id.clear();
                                ui.output = text.to_owned();
                                ui.body = format!("活句草稿接力 · 等待确认\n{text}");
                            }
                        }
                    }
                    Ok(true)
                })
            }
            _ => Ok(false),
        };
        if !ui.snapshot.current(self) {
            return;
        }
        match poll {
            Ok(true) => self.defer(Job::Assist, 100),
            Ok(false) => {}
            Err(_) => {
                self.cancel_task(&ui.stage, ui.snapshot.epoch);
                ui.stage = Stage::Notice;
                ui.body = "会话已结束".into();
            }
        }
        self.assist.replace(Some(ui));
        self.draw(false, false);
    }
    pub(super) fn assist_event(
        self: &Rc<Self>,
        code: u32,
        click: Option<usize>,
        sink: ITfCompositionSink,
    ) {
        if code == 27 || self.input_access(self.current_context().as_ref()) != InputAccess::Allowed
        {
            self.cancel_assist();
            return;
        }
        let Some(mut ui) = self.assist.take() else {
            return;
        };
        if !ui.snapshot.current(self) {
            self.cancel_task(&ui.stage, ui.snapshot.epoch);
            self.draw(false, false);
            return;
        }
        let count = ui.choices().len();
        let result = if let Some(i) = click.filter(|&i| i < count) {
            ui.selected = i;
            self.assist_confirm(&mut ui, sink)
        } else if code == 13 {
            self.assist_confirm(&mut ui, sink)
        } else if matches!(code, 37..=40) {
            ui.selected = if code < 39 {
                (ui.selected + count - 1) % count
            } else {
                (ui.selected + 1) % count
            };
            Ok(true)
        } else {
            self.assist_type(&mut ui, code)
        };
        match result {
            Ok(true) => {
                self.assist.replace(Some(ui));
            }
            Ok(false) => {
                self.stop_job(Job::Assist);
                self.cancel_task(&ui.stage, ui.snapshot.epoch);
            }
            Err(_) => {
                self.stop_job(Job::Assist);
                self.cancel_task(&ui.stage, ui.snapshot.epoch);
                ui.stage = Stage::Notice;
                ui.body = "操作未完成，请检查选区、模型或设备授权".into();
                ui.selected = 0;
                self.assist.replace(Some(ui));
            }
        }
        self.draw(false, true);
    }
    fn assist_type(&self, ui: &mut Assist, key: u32) -> Result<bool> {
        let text = match &mut ui.stage {
            Stage::Query { code, items, page } => {
                if matches!(key, 33 | 34) {
                    *page = candidate_navigation::slot_page(
                        items.len(),
                        *page,
                        if key == 33 { -1 } else { 1 },
                    );
                    ui.selected = 0;
                    return Ok(true);
                }
                code
            }
            Stage::Devices { options, page } => {
                *page = candidate_navigation::slot_page(
                    options.len(),
                    *page,
                    if key == 33 { -1 } else { 1 },
                );
                ui.selected = 0;
                return Ok(true);
            }
            Stage::Peer(id) => id,
            _ => return Ok(true),
        };
        match key {
            8 => {
                text.pop();
            }
            48..=57 | 65..=90 if text.len() < 128 => {
                let c = char::from_u32(key).ok_or(E_FAIL)?;
                text.push(if unsafe { GetKeyState(0x10) } < 0 {
                    c
                } else {
                    c.to_ascii_lowercase()
                });
            }
            189 if text.len() < 128 => text.push(if unsafe { GetKeyState(0x10) } < 0 {
                '_'
            } else {
                '-'
            }),
            190 if text.len() < 128 => text.push('.'),
            _ => return Ok(true),
        }
        if let Stage::Query { code, items, page } = &mut ui.stage {
            *page = 0;
            ui.selected = 0;
            items.clear();
            if code.is_empty() {
                return Ok(true);
            }
            let r = self.call(
                "retroactive-query",
                json!({"query":code,"editor_epoch":self.epoch.get()}),
            )?;
            if !r["active"].is_null() {
                return Err(E_FAIL.into());
            }
            for t in r["targets"].as_array().into_iter().flatten() {
                for word in t["candidates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    items.push(Replacement {
                        args:json!({"editor_epoch":self.epoch.get(),"expected_revision":r["revision"],
                            "composition_id":r["composition_id"],"span_id":t["span_id"],"replacement":word}),
                        preview:format!("{}【{} → {}】{}", t["before_preview"].as_str().unwrap_or_default(),
                            t["target_text"].as_str().unwrap_or_default(), word, t["after_preview"].as_str().unwrap_or_default()),
                    });
                }
            }
        }
        Ok(true)
    }
    fn assist_confirm(self: &Rc<Self>, ui: &mut Assist, sink: ITfCompositionSink) -> Result<bool> {
        let i = ui.selected;
        if i >= ui.choices().len() {
            return Err(E_FAIL.into());
        }
        match &ui.stage {
            Stage::AiMenu => {
                let now = self.snapshot_at(true, Some(&ui.snapshot))?;
                if now.ctx != ui.snapshot.ctx
                    || now.text != ui.snapshot.text
                    || now.before != ui.snapshot.before
                    || now.after != ui.snapshot.after
                {
                    return Err(E_FAIL.into());
                }
                self.start_inline(ui, MODES[i], None)?;
            }
            Stage::Peer(_) | Stage::Devices { .. } => {
                let (peer, capability) = match &ui.stage {
                    Stage::Peer(peer) => (peer.as_str(), CAPABILITIES[i].0),
                    Stage::Devices { options, page } => {
                        let (peer, capability, _) = &options[page * PAGE + i];
                        (peer.as_str(), capability.as_str())
                    }
                    _ => return Err(E_FAIL.into()),
                };
                let r = self.call(
                    "continuum-open",
                    json!({"peer_device_id":peer,"capability":capability,
                    "editor_id":self.id,"editor_epoch":self.epoch.get()}),
                )?;
                let sid = r["session_id"].as_str().ok_or(E_FAIL)?.to_owned();
                ui.stage = Stage::Phone(sid.clone());
                let ticket = &r["ticket"];
                if ticket["session_id"] != sid {
                    return Err(E_FAIL.into());
                }
                ui.body = format!("手机接力 · 一次性票据 · Esc 取消\n{ticket}");
                self.defer(Job::Assist, 100);
            }
            Stage::Inline(_) if i == 0 && !ui.output.is_empty() => {
                self.replace(&ui.snapshot, &ui.output, None, None)?;
                let original = ui.snapshot.text.clone();
                ui.snapshot = self.snapshot(false)?;
                ui.stage = Stage::Undo(original);
                ui.body = "已替换 · 可撤回本次修改".into();
                ui.selected = 1;
                return Ok(true);
            }
            Stage::Undo(original) if i == 0 => {
                self.replace(&ui.snapshot, original, Some(json!({"expected_full_text":ui.output,
                    "utf16_range":[0,ui.output.encode_utf16().count()],"expected_span_text":ui.output})), None)?;
                return Ok(false);
            }
            Stage::Query { items, page, .. } => {
                let Some(item) = items.get(page * PAGE + i) else {
                    return Ok(false);
                };
                let observed = self.snapshot_at(false, Some(&ui.snapshot))?;
                if !observed.empty
                    || observed.before != ui.snapshot.before
                    || observed.after != ui.snapshot.after
                {
                    return Err(E_FAIL.into());
                }
                let mut args = item.args.clone();
                args["observed_editor_text"] = json!(observed.before);
                let result = self.call("retroactive-apply", args)?;
                let patch = &result["patch"];
                let word = item.args["replacement"].as_str().ok_or(E_FAIL)?;
                if patch["expected_full_text"] != observed.before || patch["replacement"] != word {
                    return Err(E_FAIL.into());
                }
                let mut patch = patch.clone();
                patch["surface"] = result["surface"].clone();
                self.replace(&ui.snapshot, word, Some(patch), None)?;
                return Ok(false);
            }
            Stage::Phone(id) if i == 0 && !ui.output.is_empty() => {
                let now = self.snapshot_at(false, Some(&ui.snapshot))?;
                if !now.empty || now.before != ui.snapshot.before || now.after != ui.snapshot.after
                {
                    return Err(E_FAIL.into());
                }
                if ui.commit_id.is_empty() {
                    // Draft handoff already transferred ownership via continuum-handoff-take.
                    let applied = self
                        .replace(&ui.snapshot, &ui.output, None, Some(sink))
                        .is_ok();
                    if !applied {
                        self.stop_job(Job::Assist);
                        ui.body = format!("写入失败 · 按 Enter 重试或 Esc 取消\n{}", ui.output);
                        return Ok(true);
                    }
                    ui.stage = Stage::Notice;
                    self.sync_after_write();
                    return Ok(false);
                }
                let mut args = json!({"session_id":id,"commit_id":ui.commit_id,
                    "editor_id":self.id,"editor_epoch":ui.snapshot.epoch});
                let r = self.call("continuum-accept-offer", args.clone())?;
                let matches = r["session_id"] == *id
                    && r["commit_id"] == ui.commit_id
                    && r["commit_text"] == ui.output;
                let applied = matches
                    && self
                        .replace(&ui.snapshot, &ui.output, None, Some(sink))
                        .is_ok();
                args["applied"] = json!(applied);
                self.call("continuum-commit-ack", args)?;
                if !matches {
                    return Err(E_FAIL.into());
                }
                if !applied {
                    self.stop_job(Job::Assist);
                    ui.body = format!("写入失败 · 按 Enter 重试或 Esc 取消\n{}", ui.output);
                    return Ok(true);
                }
                ui.stage = Stage::Notice;
                self.sync_after_write();
                return Ok(false);
            }
            _ => return Ok(false),
        }
        ui.selected = 0;
        Ok(true)
    }
    fn sync_after_write(&self) {
        if let Ok(snapshot) = self.snapshot(false) {
            let _ = self.sync_snapshot(Some(&snapshot));
        }
    }
    fn replace(
        self: &Rc<Self>,
        snapshot: &Snapshot,
        text: &str,
        patch: Option<Value>,
        sink: Option<ITfCompositionSink>,
    ) -> Result<()> {
        if text.is_empty() {
            return Err(E_FAIL.into());
        }
        let ctx = &snapshot.ctx;
        let done = Rc::new(Cell::new(false));
        let phone = sink.is_some();
        let retroactive = patch.as_ref().is_some_and(|p| p["surface"].is_string());
        let session: ITfEditSession = VerifiedWrite {
            editor: self.clone(),
            snapshot: Snapshot::clone(snapshot),
            patch,
            sink,
            text: text.into(),
            done: done.clone(),
            _live: Live::new(),
        }
        .into();
        let result = unsafe {
            ctx.RequestEditSession(self.tid.get(), &session, TF_ES_SYNC | TF_ES_READWRITE)
                .and_then(|hr| hr.ok())
        };
        if done.get() {
            // SetText is irreversible even when EndComposition or SetSelection fails.
            if let Err(error) = result {
                trace_failure("post-write", error.code());
            }
            self.commit_end.take();
            // A phone offer must be acknowledged before any further IPC.
            if !phone {
                self.sync_after_write();
            }
            return Ok(());
        }
        if retroactive && snapshot.current(self) {
            // retroactive-apply changed the in-memory revision; discard a failed patch.
            self.epoch.set(self.epoch.get().wrapping_add(1));
            let _ = self.sync_snapshot(self.snapshot(false).ok().as_ref());
        }
        result?;
        Err(E_FAIL.into())
    }
}

#[implement(ITfEditSession)]
struct VerifiedWrite {
    editor: Rc<Editor>,
    snapshot: Snapshot,
    text: String,
    patch: Option<Value>,
    sink: Option<ITfCompositionSink>,
    done: Rc<Cell<bool>>,
    _live: Live,
}

impl ITfEditSession_Impl for VerifiedWrite_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let ctx = &self.snapshot.ctx;
        if !self.snapshot.current(&self.editor)
            || input_disabled(ctx)
            || read_input_scope(ctx, ec)? != InputAccess::Allowed
        {
            return Err(E_FAIL.into());
        }
        let current = selection(ctx, ec)?;
        if !self.snapshot.matches(ec, &current)? {
            return Err(E_FAIL.into());
        }
        unsafe {
            let range = if let Some(patch) = &self.patch {
                let full = patch["expected_full_text"].as_str().ok_or(E_FAIL)?;
                let expected = patch["expected_span_text"].as_str().ok_or(E_FAIL)?;
                let (start, tail) = candidate_navigation::patch_offsets(
                    full,
                    patch["utf16_range"][0].as_u64().ok_or(E_FAIL)? as usize,
                    patch["utf16_range"][1].as_u64().ok_or(E_FAIL)? as usize,
                    expected,
                )
                .ok_or(E_FAIL)?;
                let range = verified_commit_range(
                    ctx,
                    ec,
                    &(ctx.clone(), self.snapshot.anchor.clone()),
                    full,
                )?
                .ok_or(E_FAIL)?;
                let mut moved = 0;
                range.ShiftStart(ec, start, &mut moved, ptr::null())?;
                if moved != start {
                    return Err(E_FAIL.into());
                }
                range.ShiftEnd(ec, -tail, &mut moved, ptr::null())?;
                if moved != -tail
                    || exact_text(&range, ec, expected.encode_utf16().count())? != expected
                {
                    return Err(E_FAIL.into());
                }
                range
            } else {
                current.Clone()?
            };
            let caret = current.Clone()?;
            caret.Collapse(ec, TF_ANCHOR_END)?;
            caret.SetGravity(ec, TF_GRAVITY_FORWARD, TF_GRAVITY_FORWARD)?;
            let comp = if let Some(sink) = &self.sink {
                if !current.IsEmpty(ec)?.as_bool() {
                    return Err(E_FAIL.into());
                }
                Some(
                    ctx.cast::<ITfContextComposition>()?
                        .StartComposition(ec, &range, sink)?,
                )
            } else {
                None
            };
            let write = range.SetText(ec, 0, &self.text.encode_utf16().collect::<Vec<_>>());
            self.done.set(write.is_ok());
            if let Some(comp) = comp {
                comp.EndComposition(ec)?;
            }
            write?;
            self.editor.set_caret(ctx, ec, caret)
        }
    }
}
