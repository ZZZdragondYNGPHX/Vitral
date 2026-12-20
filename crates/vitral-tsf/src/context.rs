use super::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Job {
    Prediction,
    Context,
    Assist,
    Refine,
    Finish,
}

thread_local! {
    static JOBS: RefCell<BTreeMap<usize, (Weak<Editor>, Job)>> = const { RefCell::new(BTreeMap::new()) };
}

unsafe extern "system" fn tick(_: HWND, _: u32, timer: usize, _: u32) {
    let _ = KillTimer(None, timer);
    let Some((owner, job)) = JOBS.with(|jobs| jobs.borrow_mut().remove(&timer)) else {
        return;
    };
    let Some(ed) = owner.upgrade() else { return };
    ed.timers.borrow_mut().remove(&job);
    if !ed.view.borrow().active || ed.needs_refocus.get() {
        return;
    }
    match job {
        Job::Prediction => ed.poll_prediction(),
        Job::Context => ed.selection_changed(),
        Job::Assist => ed.poll_assist(),
        Job::Refine => ed.refine(),
        Job::Finish => ed.finish_edit(),
    }
}

pub(super) struct Subscription(ITfSource, u32);
impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.UnadviseSink(self.1);
        }
    }
}

#[implement(ITfTextEditSink)]
struct SelectionSink {
    editor: Weak<Editor>,
    _live: Live,
}
impl ITfTextEditSink_Impl for SelectionSink_Impl {
    fn OnEndEdit(
        &self,
        ctx: Option<&ITfContext>,
        ec: u32,
        record: Option<&ITfEditRecord>,
    ) -> Result<()> {
        let (Some(ed), Some(ctx), Some(record)) = (self.editor.upgrade(), ctx, record) else {
            return Ok(());
        };
        if !unsafe { record.GetSelectionStatus()? }.as_bool() {
            return Ok(());
        }
        if let Some(own) = ed.own_selection.take() {
            if selection(ctx, ec).is_ok_and(|r| same_range(ec, &r, &own)) {
                return Ok(());
            }
        }
        // A TSF notification owns a read cookie. Defer IPC and new sessions until it returns.
        ed.defer(Job::Context, 1);
        Ok(())
    }
}

pub(super) fn selection(ctx: &ITfContext, ec: u32) -> Result<ITfRange> {
    let mut selections = [TF_SELECTION::default()];
    let mut fetched = 0;
    unsafe {
        let result = ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut selections, &mut fetched);
        let range = ManuallyDrop::take(&mut selections[0].range);
        result?;
        range
            .filter(|_| fetched == 1 && !selections[0].style.fInterimChar.as_bool())
            .ok_or_else(|| E_FAIL.into())
    }
}

pub(super) fn same_range(ec: u32, current: &ITfRange, anchor: &ITfRange) -> bool {
    unsafe {
        current
            .IsEqualStart(ec, anchor, TF_ANCHOR_START)
            .is_ok_and(|v| v.as_bool())
            && current
                .IsEqualEnd(ec, anchor, TF_ANCHOR_END)
                .is_ok_and(|v| v.as_bool())
    }
}

pub(super) fn exact_text(range: &ITfRange, ec: u32, limit: usize) -> Result<String> {
    unsafe {
        let probe = range.Clone()?;
        let mut units = Vec::new();
        let mut buf = [0; 4096];
        while !probe.IsEmpty(ec)?.as_bool() {
            let mut n = 0;
            probe.GetText(ec, TF_TF_MOVESTART, &mut buf, &mut n)?;
            if n == 0 || units.len() + n as usize > limit {
                return Err(E_FAIL.into());
            }
            units.extend_from_slice(&buf[..n as usize]);
        }
        String::from_utf16(&units).map_err(|_| E_FAIL.into())
    }
}

pub(super) fn surrounding(range: &ITfRange, ec: u32, before: bool) -> Result<String> {
    unsafe {
        let probe = range.Clone()?;
        let mut moved = 0;
        if before {
            probe.Collapse(ec, TF_ANCHOR_START)?;
            probe.ShiftStart(ec, -400, &mut moved, ptr::null())?;
        } else {
            probe.Collapse(ec, TF_ANCHOR_END)?;
            probe.ShiftEnd(ec, 400, &mut moved, ptr::null())?;
        }
        let mut buf = [0; 400];
        let mut n = 0;
        probe.GetText(ec, 0, &mut buf, &mut n)?;
        let mut units = &buf[..n as usize];
        if before && units.first().is_some_and(|u| (0xdc00..=0xdfff).contains(u)) {
            units = &units[1..];
        }
        if !before && units.last().is_some_and(|u| (0xd800..=0xdbff).contains(u)) {
            units = &units[..units.len() - 1];
        }
        let text = String::from_utf16(units).map_err(|_| Error::from(E_FAIL))?;
        Ok(if before {
            text[text.char_indices().rev().nth(199).map_or(0, |(i, _)| i)..].to_owned()
        } else {
            text.chars().take(200).collect()
        })
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub ctx: ITfContext,
    pub epoch: u64,
    pub anchor: ITfRange,
    pub before: String,
    pub after: String,
    pub text: String,
    pub empty: bool,
    field: &'static str,
    caret: RECT,
}

impl Snapshot {
    pub fn current(&self, editor: &Editor) -> bool {
        editor.view.borrow().active
            && editor.epoch.get() == self.epoch
            && editor.current_context().as_ref() == Some(&self.ctx)
    }
    pub fn matches(&self, ec: u32, range: &ITfRange) -> Result<bool> {
        Ok(same_range(ec, range, &self.anchor)
            && self.empty == unsafe { range.IsEmpty(ec)?.as_bool() }
            && surrounding(range, ec, true)? == self.before
            && surrounding(range, ec, false)? == self.after
            && (self.empty
                || exact_text(range, ec, self.text.encode_utf16().count())? == self.text))
    }
}

#[implement(ITfEditSession)]
struct ReadContext {
    ctx: ITfContext,
    capture: bool,
    epoch: u64,
    expected: Option<ITfRange>,
    out: Rc<RefCell<Option<Snapshot>>>,
    _live: Live,
}
impl ITfEditSession_Impl for ReadContext_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let mut field = "general";
        if input_disabled(&self.ctx)
            || scope_details(&self.ctx, ec, &mut field)? != InputAccess::Allowed
        {
            return Ok(());
        }
        let anchor = selection(&self.ctx, ec)?;
        if self
            .expected
            .as_ref()
            .is_some_and(|old| !same_range(ec, &anchor, old))
        {
            return Err(E_FAIL.into());
        }
        unsafe {
            let empty = anchor.IsEmpty(ec)?.as_bool();
            let text = if self.capture && !empty {
                // A selection larger than the pipe frame cannot be sent. Never use a prefix.
                exact_text(&anchor, ec, 32 * 1024 * 1024)?
            } else {
                String::new()
            };
            let mut caret = RECT::default();
            if let Ok(view) = self.ctx.GetActiveView() {
                let end = anchor.Clone()?;
                end.Collapse(ec, TF_ANCHOR_END)?;
                if view.GetTextExt(ec, &end, &mut caret, &mut BOOL(0)).is_ok() {
                    if let Ok(hwnd) = view.GetWnd() {
                        vitral_physical_caret(hwnd, &mut caret);
                    }
                }
            }
            anchor.SetGravity(ec, TF_GRAVITY_BACKWARD, TF_GRAVITY_BACKWARD)?;
            self.out.replace(Some(Snapshot {
                ctx: self.ctx.clone(),
                epoch: self.epoch,
                before: surrounding(&anchor, ec, true)?,
                after: surrounding(&anchor, ec, false)?,
                anchor,
                empty,
                text,
                field,
                caret,
            }));
        }
        Ok(())
    }
}

impl Editor {
    pub(super) fn subscribe(self: &Rc<Self>, ctx: &ITfContext) {
        self.subscription.take();
        let Ok(source) = ctx.cast::<ITfSource>() else {
            return;
        };
        let sink: ITfTextEditSink = SelectionSink {
            editor: Rc::downgrade(self),
            _live: Live::new(),
        }
        .into();
        unsafe {
            if let Ok(cookie) = source.AdviseSink(&ITfTextEditSink::IID, &sink) {
                self.subscription
                    .replace(Some(Subscription(source, cookie)));
            }
        }
    }
    pub(super) fn defer(self: &Rc<Self>, job: Job, delay: u32) {
        self.stop_job(job);
        let id = unsafe { SetTimer(None, 0, delay, Some(tick)) };
        if id != 0 {
            self.timers.borrow_mut().insert(job, id);
            JOBS.with(|jobs| jobs.borrow_mut().insert(id, (Rc::downgrade(self), job)));
        }
    }
    pub(super) fn stop_job(&self, job: Job) {
        if let Some(timer) = self.timers.borrow_mut().remove(&job) {
            unsafe {
                let _ = KillTimer(None, timer);
            }
            let _ = JOBS.try_with(|jobs| jobs.borrow_mut().remove(&timer));
        }
    }
    pub(super) fn stop_jobs(&self) {
        for job in [
            Job::Prediction,
            Job::Context,
            Job::Assist,
            Job::Refine,
            Job::Finish,
        ] {
            self.stop_job(job);
        }
    }
    pub(super) fn snapshot(&self, capture: bool) -> Result<Snapshot> {
        self.snapshot_at(capture, None)
    }
    pub(super) fn snapshot_at(
        &self,
        capture: bool,
        expected: Option<&Snapshot>,
    ) -> Result<Snapshot> {
        if expected.is_some_and(|s| !s.current(self)) {
            return Err(E_FAIL.into());
        }
        let epoch = self.epoch.get();
        let ctx = self.current_context().ok_or(E_FAIL)?;
        let out = Rc::new(RefCell::new(None));
        let session: ITfEditSession = ReadContext {
            ctx: ctx.clone(),
            capture,
            epoch,
            expected: expected.map(|s| s.anchor.clone()),
            out: out.clone(),
            _live: Live::new(),
        }
        .into();
        unsafe {
            ctx.RequestEditSession(self.tid.get(), &session, TF_ES_SYNC | TF_ES_READ)?
                .ok()?;
        }
        if self.epoch.get() != epoch || self.current_context().as_ref() != Some(&ctx) {
            return Err(E_FAIL.into());
        }
        out.take().ok_or_else(|| E_FAIL.into())
    }
    pub(super) fn sync_snapshot(&self, snapshot: Option<&Snapshot>) -> Result<()> {
        let private = snapshot.is_none();
        let mut v = self.view.borrow_mut();
        v.context_before = snapshot.map_or_else(String::new, |s| s.before.clone());
        v.context_after = snapshot.map_or_else(String::new, |s| s.after.clone());
        if let Some(s) = snapshot {
            v.caret = s.caret;
        }
        let args = json!({"app_id":std::env::current_exe().unwrap_or_default(), "editor_id":self.id,
            "editor_epoch":self.epoch.get(), "field_kind":snapshot.map_or("password", |s| s.field),
            "is_password":private, "no_personalized_learning":private,
            "context_before":v.context_before, "context_after":v.context_after});
        drop(v);
        self.call("editor-context", args)?;
        self.no_learning.set(private);
        Ok(())
    }
    pub(super) fn selection_changed(self: &Rc<Self>) {
        self.stop_job(Job::Context);
        self.pending_function.take();
        self.cancel_assist();
        self.cancel_prediction(false);
        self.flush_receipts();
        self.commit_end.take();
        self.view.borrow_mut().invalidate_candidates();
        if self.composition.borrow().is_none() && self.view.borrow().mode == 0 {
            self.epoch.set(self.epoch.get().wrapping_add(1));
        }
        self.refresh_context(PredictTrigger::CatchUp);
    }
    pub(super) fn refresh_context(self: &Rc<Self>, trigger: PredictTrigger) {
        let snapshot = self.snapshot(false).ok();
        if self.sync_snapshot(snapshot.as_ref()).is_err() {
            return;
        }
        if let Some(s) = snapshot.filter(|s| s.empty && self.assist.borrow().is_none()) {
            self.schedule_prediction(trigger, Some((s.ctx, s.anchor)));
        }
    }
    pub(super) fn flush_receipts(&self) {
        for args in self.receipts.take() {
            if self.call("commit-receipt", args).is_err() {
                trace_failure("commit-receipt", E_FAIL);
            }
        }
    }
    pub(super) fn finish_edit(self: &Rc<Self>) {
        self.stop_job(Job::Finish);
        self.flush_receipts();
        if let Some((cmd, args)) = self.prediction_feedback.take() {
            let _ = self.call(cmd, args);
        }
        if self.pending_prediction.take() {
            self.refresh_context(PredictTrigger::Live);
        }
        if let Some(cmd) = self.pending_function.take() {
            if self.timers.borrow().contains_key(&Job::Context) || self.needs_refocus.get() {
                return;
            }
            match cmd.as_str() {
                Some("settings") => {
                    let _ = std::process::Command::new(&self.host).spawn();
                }
                Some("clipboard") => {
                    let caret = self.view.borrow().caret;
                    let shown = self
                        .pipe
                        .borrow_mut()
                        .request_with_timeout(
                            &self.host,
                            &self.id,
                            "show-quick-paste",
                            &json!({"x":caret.left,"y":caret.bottom}),
                            INTERACTIVE_IPC_TIMEOUT,
                        )
                        .is_ok_and(|reply| reply["ok"] == true);
                    if !shown {
                        let _ = std::process::Command::new(&self.host)
                            .arg("--clipboard")
                            .spawn();
                    }
                }
                Some(function @ ("lookup" | "handwriting")) => {
                    let mode = if function == "lookup" {
                        "PhoneticLookup"
                    } else {
                        "ContinuousLattice"
                    };
                    if self.call("hw-begin", json!({"mode":mode})).is_err() {
                        self.view.borrow_mut().set_mode(0);
                        self.draw(false, true);
                    }
                }
                Some(function @ ("retroactive_fix" | "continuum_assist")) => {
                    self.open_assist(function, None)
                }
                None if cmd["type"] == "ai_transform" => self.open_assist("ai", Some(&cmd)),
                _ => {}
            }
        }
    }
    pub(super) fn style(&self, state: &Value) {
        // Desktop persists candidate_font_px. The host may also supply these two
        // public preferences in shortcuts-state when settings.json is inaccessible.
        let saved;
        let state = if state["theme"].is_string() || !self.full_commands.get() {
            state
        } else {
            saved = vitral_host_win::windows_host::settings_path()
                .ok()
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .unwrap_or_default();
            &saved
        };
        let mut v = self.view.borrow_mut();
        let tokens = vitral_tokens::TOKENS.typography;
        let [min, max] = tokens.candidate_font_size_range_px;
        v.font_size = state["candidate_font_px"]
            .as_f64()
            .or_else(|| state["candidate_font_size"].as_f64())
            .unwrap_or(f64::from(tokens.candidate_font_size_default_px))
            .clamp(f64::from(min), f64::from(max)) as f32;
        v.theme = match state["theme"].as_str() {
            Some("light") => 1,
            Some("dark") => 2,
            _ => 0,
        };
    }
}

impl View {
    pub(super) fn set_slots(&mut self, slots: &[Value], page: usize) {
        self.slots = slots.to_vec();
        self.words = slots
            .iter()
            .map(|s| s["char"].as_str().unwrap_or_default().to_owned())
            .collect();
        self.page = candidate_navigation::slot_page(slots.len(), page, 0) as u64;
        self.has_prev = self.page > 0;
        self.has_next = (self.page as usize + 1) * PAGE < slots.len();
        self.invalidate_candidates();
    }
}
impl Editor {
    pub(super) fn slot_page(&self, direction: i32) {
        let mut view = self.view.borrow_mut();
        let page = candidate_navigation::slot_page(view.slots.len(), view.page as usize, direction);
        view.slot = None;
        view.page = page as u64;
        view.has_prev = page > 0;
        view.has_next = (page + 1) * PAGE < view.slots.len();
        drop(view);
        self.draw(false, true);
    }
    pub(super) fn set_caret(&self, ctx: &ITfContext, ec: u32, caret: ITfRange) -> Result<()> {
        unsafe {
            self.own_selection.replace(Some(caret.Clone()?));
            let mut item = TF_SELECTION {
                range: ManuallyDrop::new(Some(caret)),
                style: TF_SELECTIONSTYLE {
                    ase: TF_AE_NONE,
                    fInterimChar: false.into(),
                },
            };
            let result = ctx.SetSelection(ec, std::slice::from_ref(&item));
            ManuallyDrop::drop(&mut item.range);
            if result.is_err() {
                self.own_selection.take();
            }
            result
        }
    }
    fn refine(self: &Rc<Self>) {
        let Some((ctx, comp)) = self.composition.borrow().clone() else {
            return;
        };
        if self.view.borrow().mode != 2
            || self.current_context().as_ref() != Some(&ctx)
            || self.input_access(Some(&ctx)) != InputAccess::Allowed
        {
            return;
        }
        let previous = self.refining.get();
        let Ok(r) = self.call("hw-disambiguate-async", json!({"poll":previous.is_some()})) else {
            return;
        };
        let Some(revision) = r["revision"].as_u64() else {
            return;
        };
        if previous.is_some_and(|id| id != revision) {
            return;
        }
        if r["running"] == true {
            self.refining.set(Some(revision));
            self.defer(Job::Refine, 120);
            return;
        }
        self.refining.take();
        let result = &r["result"];
        let Some(text) = result["composing_text"].as_str() else {
            return;
        };
        let Some(slots) = result["slots"].as_array() else {
            return;
        };
        let old = self.view.borrow().preedit.clone();
        if text == old || slots.len() != self.view.borrow().slots.len() {
            return;
        }
        let session: ITfEditSession = RefinedInk {
            editor: self.clone(),
            ctx: ctx.clone(),
            comp,
            old,
            text: text.into(),
            slots: slots.clone(),
            _live: Live::new(),
        }
        .into();
        unsafe {
            let _ = ctx.RequestEditSession(self.tid.get(), &session, TF_ES_SYNC | TF_ES_READWRITE);
        }
    }
}

#[implement(ITfEditSession)]
struct RefinedInk {
    editor: Rc<Editor>,
    ctx: ITfContext,
    comp: ITfComposition,
    old: String,
    text: String,
    slots: Vec<Value>,
    _live: Live,
}

impl ITfEditSession_Impl for RefinedInk_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        if input_disabled(&self.ctx)
            || read_input_scope(&self.ctx, ec)? != InputAccess::Allowed
            || self.editor.current_context().as_ref() != Some(&self.ctx)
            || !self
                .editor
                .composition
                .borrow()
                .as_ref()
                .is_some_and(|(_, c)| *c == self.comp)
        {
            return Ok(());
        }
        unsafe {
            let range = self.comp.GetRange()?;
            let caret = selection(&self.ctx, ec)?;
            if !caret.IsEmpty(ec)?.as_bool()
                || !caret.IsEqualStart(ec, &range, TF_ANCHOR_END)?.as_bool()
                || exact_text(&range, ec, self.old.encode_utf16().count())? != self.old
            {
                return Ok(());
            }
            range.SetText(ec, 0, &self.text.encode_utf16().collect::<Vec<_>>())?;
            range.Collapse(ec, TF_ANCHOR_END)?;
            self.editor.set_caret(&self.ctx, ec, range)?;
        }
        let mut view = self.editor.view.borrow_mut();
        let page = view.page as usize;
        view.set_slots(&self.slots, page);
        view.preedit.clone_from(&self.text);
        drop(view);
        self.editor.draw(true, false);
        Ok(())
    }
}
