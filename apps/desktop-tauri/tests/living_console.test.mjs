import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const uiSrc = readFileSync(new URL("../src/ui.js", import.meta.url), "utf8");
const recorderSrc = readFileSync(new URL("../src/recorder.js", import.meta.url), "utf8");
const indexHtml = readFileSync(new URL("../src/index.html", import.meta.url), "utf8");
const styleCss = readFileSync(new URL("../src/style.css", import.meta.url), "utf8");
const recorderHtml = readFileSync(new URL("../src/recorder.html", import.meta.url), "utf8");

test("预测快捷键通过录制更新独立字段，取消和无效按键保留原值", () => {
  assert.match(indexHtml, /id="prediction-shortcut"[^>]*readonly/);
  const input = { value: "Ctrl+Alt+Space", closest: () => ({ classList: { add() {}, remove() {} } }) };
  const button = { focus() {} };
  const handlers = {};
  const changes = [];
  vm.runInNewContext(uiSrc.slice(uiSrc.indexOf("function recordPredictionShortcut("),
    uiSrc.indexOf("// ================= MODEL CENTER")), {
    window: { addEventListener: (name, fn) => { handlers[name] = fn; } },
    $: id => id === "#prediction-shortcut" ? input : button,
    recordingShortcut: null, dirty: false, setNotice() {},
    markDirty: field => changes.push(field), checkShortcutConflicts: () => [],
  });
  const press = (key, mods) => handlers.keydown({ key, ...mods, preventDefault() {}, stopPropagation() {} });
  button.onclick();
  press("a");
  press("Escape");
  assert.equal(input.value, "Ctrl+Alt+Space");
  assert.deepEqual(changes, []);
  input.onclick();
  press("F8");
  assert.equal(input.value, "F8");
  button.onclick();
  press(" ", { ctrlKey: true, altKey: true });
  assert.equal(input.value, "Ctrl+Alt+Space");
  assert.deepEqual(changes, ["prediction_shortcut", "prediction_shortcut"]);
});

test("已彻底移除全局 busy 锁死、3 字分词正则与 JSON 字节数组下载反模式", () => {
  assert.doesNotMatch(uiSrc, /\blet\s+busy\s*=/, "不应再存在全局 busy 变量");
  assert.doesNotMatch(uiSrc, /all\("main button"\)/, "不得批量禁用 main button");
  assert.doesNotMatch(uiSrc, /tokenizeClipboardText/, "不应残留脆弱的 3 字硬切正则");
  assert.doesNotMatch(uiSrc, /relay-poll-inbox/, "文件接收应改走 staged 链路");
  assert.doesNotMatch(uiSrc, /Uint8Array\.from\(item\.raw_bytes\)/, "不得用巨型 JSON 字节数组传文件");
  assert.match(uiSrc, /const pendingScopes = new Map\(\)/);
  assert.match(styleCss, /@media\s*\(prefers-reduced-motion:\s*reduce\)/);
  assert.match(recorderHtml, /@media\s*\(prefers-reduced-motion:\s*reduce\)/);
  assert.doesNotMatch(recorderHtml, /@keyframes\s+recBar/, "录音笔不应使用假正弦 CSS 声波动画");
});

test("AI 工作台具备全部 9 种模式、自由指令与独立 owner_id 隔离", () => {
  for (const mode of [
    "translate",
    "polish",
    "summary",
    "concise",
    "formal",
    "casual",
    "fix_grammar",
    "explain",
    "custom",
  ]) {
    assert.match(indexHtml, new RegExp(`data-ai="${mode}"`), `index.html 缺少 AI 模式 ${mode}`);
  }
  assert.match(uiSrc, /WORKBENCH_AI_OWNER\s*=\s*"desktop_workbench"/);
  assert.match(recorderSrc, /OWNER_ID\s*=\s*"desktop_recorder"/);
  assert.match(uiSrc, /result-truncated-warn/);
  assert.match(uiSrc, /result-fact-warnings/);
  assert.match(uiSrc, /sourceRevision/);
});

test("五大核心能力与文件盒命令契约均已接入 UI 且彻底清除旧闪传残留", () => {
  const requiredCommands = [
    "sandbox-eval",
    "clipboard-entities",
    "filebox-list",
    "filebox-refresh",
    "filebox-upload-start",
    "filebox-download-start",
    "filebox-delete",
    "filebox-transfer-status",
    "filebox-transfer-cancel",
    "filebox-record-local",
    "memory-state",
    "memory-upsert-term",
    "memory-delete-term",
    "memory-upsert-fact",
    "memory-delete-fact",
    "memory-set-active-project",
    "memory-bind-app-project",
    "memory-set-app-tone",
    "template-list",
    "template-upsert",
    "template-delete",
    "template-render",
    "continuum-state",
    "continuum-open",
    "continuum-session-ticket",
    "continuum-pair-challenge",
    "continuum-pair-accept",
    "continuum-revoke-device",
    "continuum-cancel",
    "continuum-poll",
    "continuum-handoff-take",
    "models-check-readiness",
  ];
  for (const cmd of requiredCommands) {
    assert.match(uiSrc, new RegExp(`["']${cmd}["']`), `ui.js 缺少核心命令 ${cmd}`);
  }
  for (const nativeCmd of [
    "filebox_default_download_dir",
    "filebox_pick_files",
    "filebox_pick_save_as",
    "filebox_open_local",
    "filebox_reveal_local",
  ]) {
    assert.match(uiSrc, new RegExp(`["']${nativeCmd}["']`), `ui.js 缺少原生命令 ${nativeCmd}`);
  }
  assert.doesNotMatch(uiSrc, /relay-/, "ui.js 不得残留任何 relay-* 命令引用");
  assert.doesNotMatch(uiSrc, /save_staged_relay_file/, "ui.js 不得残留旧暂存另存命令");
  assert.doesNotMatch(indexHtml, /relay-/, "index.html 不得残留任何旧闪传 DOM");
  assert.doesNotMatch(indexHtml, /id="inbox-wrap"|id="devices"|id="relay-card"/, "index.html 不得残留旧收件箱/设备名片 DOM");
  assert.doesNotMatch(styleCss, /\.relay-|\.device-card|\.device-strip|\.inbox-list|\.staged-file-/, "style.css 不得残留旧闪传样式");
  assert.match(indexHtml, /data-tab="filebox"/, "导航栏必须包含独立「文件盒」一级入口");
  assert.match(indexHtml, /<span>文件盒<\/span>/);
  assert.match(indexHtml, /data-tab="cloud"[\s\S]*?<span>云同步<\/span>/, "原同步与闪传页应更名为「云同步」");
  assert.match(indexHtml, /id="filebox-dropzone"/);
  assert.match(indexHtml, /id="filebox-transfers-wrap"/);
  assert.match(indexHtml, /id="filebox-list"/);
  assert.match(uiSrc, /filebox:\s*"文件盒"/, "云空间用量统计应改读 filebox 并展示「文件盒」");
  assert.doesNotMatch(uiSrc, /api\("continuum-cancel"\)/, "continuum-cancel 必须显式传递 session_id");
  assert.match(recorderSrc, /get_recording_rms/);
  assert.match(recorderSrc, /cancel_recording/);
  assert.match(recorderSrc, /let\s+captureState\s*=\s*"idle"/);
  assert.match(recorderSrc, /let\s+recordingToken\s*=\s*0/);
  assert.match(recorderSrc, /reconcileCaptureState/);
});

test("剪贴板实体提取调用核心 clipboard-entities 并点击芯片即复制，且 Lightbox 支持焦点恢复", async () => {
  const clipboardBlock = uiSrc.slice(
    uiSrc.indexOf("function syncClipPauseUi("),
    uiSrc.indexOf("// ================= ACTIONS ================="),
  );
  const copied = [];
  const apiCalls = [];
  const created = [];

  function makeEl(tag = "div", id = "") {
    const classes = new Set();
    const attrs = new Map();
    const el = {
      tag,
      id,
      type: "",
      value: "",
      checked: false,
      textContent: "",
      hidden: false,
      disabled: false,
      isConnected: true,
      dataset: {},
      style: {},
      children: [],
      classList: {
        add: (...cs) => cs.forEach(c => classes.add(c)),
        remove: (...cs) => cs.forEach(c => classes.delete(c)),
        toggle: (c, f) => {
          const n = f === undefined ? !classes.has(c) : Boolean(f);
          if (n) classes.add(c);
          else classes.delete(c);
          return n;
        },
        contains: c => classes.has(c),
      },
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = [...nodes]; },
      remove() { this.removed = true; },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.get(k); },
      removeAttribute(k) { attrs.delete(k); },
      addEventListener() {},
      focus() {
        this.focused = true;
        doc.activeElement = this;
      },
    };
    return el;
  }

  const triggerBtn = makeEl("button", "trigger-thumb");
  const doc = {
    activeElement: triggerBtn,
    createElement(tag) {
      const el = makeEl(tag);
      created.push(el);
      return el;
    },
  };
  const dom = {
    "#clip-lightbox": makeEl("div", "clip-lightbox"),
    "#lightbox-close": makeEl("button", "lightbox-close"),
    "#lightbox-title": makeEl("strong", "lightbox-title"),
    "#lightbox-img": makeEl("img", "lightbox-img"),
    "#lightbox-placeholder": makeEl("div", "lightbox-placeholder"),
    "#lightbox-meta": makeEl("div", "lightbox-meta"),
    "#lightbox-copy": makeEl("button", "lightbox-copy"),
    "#lightbox-save": makeEl("button", "lightbox-save"),
    "#lightbox-fetch": makeEl("button", "lightbox-fetch"),
    "#lightbox-ocr": makeEl("button", "lightbox-ocr"),
    "#lightbox-ocr-box": makeEl("div", "lightbox-ocr-box"),
    "#lightbox-ocr-text": makeEl("div", "lightbox-ocr-text"),
    "#lightbox-ocr-copy": makeEl("button", "lightbox-ocr-copy"),
    "#lightbox-ocr-entities": makeEl("div", "lightbox-ocr-entities"),
    "#clip-merge-bar": makeEl("div", "clip-merge-bar"),
    "#clip-merge-count": makeEl("span", "clip-merge-count"),
    "#clip-search": makeEl("input", "clip-search"),
  };
  dom["#clip-lightbox"].hidden = true;

  const ctx = vm.createContext({
    document: doc,
    navigator: { clipboard: { writeText: async t => copied.push(t) } },
    $: s => dom[s] || null,
    all: () => [],
    invoke: async () => ({}),
    formatTime: () => "12:00",
    formatBytes: b => `${b} B`,
    setTimeout,
    clearTimeout,
    run: fn => fn(),
    setNotice: () => {},
    api: async (command, payload) => {
      apiCalls.push({ command, payload });
      if (command === "clipboard-entities") {
        return {
          entities: [
            { kind: "otp_code", label: "验证码", original: "482910", normalized: "482910", sensitivity: "secret" },
            { kind: "phone", label: "电话", original: "138-0013-8000", normalized: "13800138000", sensitivity: "personal" },
          ],
        };
      }
      return { ring: [] };
    },
    clipboardEntries: [],
    clipboardCapacity: 50,
    clipboardLoaded: false,
    clipboardPaused: false,
    clipboardMediaStats: null,
    clipFilter: "all",
    clipGroupFilter: "",
    clipImageCache: new Map(),
    clipImageInFlight: new Map(),
    lightboxItem: null,
    lightboxTriggerEl: null,
    selectedClipIds: [],
  });
  vm.runInContext(clipboardBlock, ctx);

  // 1. Text entity extraction via Rust clipboard-entities
  ctx.createClipRow({ id: "c1", content: "验证码 482910，电话 138-0013-8000", pinned: false });
  const entBtn = created.find(el => el.tag === "button" && el.textContent === "提取实体");
  assert.ok(entBtn);
  await entBtn.onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(apiCalls[0])), {
    command: "clipboard-entities",
    payload: { id: "c1", text: "验证码 482910，电话 138-0013-8000" },
  });
  const chips = created.filter(el => el.className?.includes("entity-chip") && el.tag === "button");
  assert.equal(chips.length, 2);
  await chips[0].onclick();
  await chips[1].onclick();
  assert.deepEqual(copied, ["482910", "13800138000"]);

  // 2. Lightbox focus move on open and focus restore on close
  doc.activeElement = triggerBtn;
  ctx.openImageLightbox({
    id: "img1",
    kind: "image",
    content: "[image]",
    media: { sha256: "a".repeat(64), blob_path: "/tmp/a.png" },
  });
  assert.equal(dom["#lightbox-close"].focused, true, "打开 Lightbox 时应将焦点移至对话框关闭按钮");
  ctx.closeImageLightbox();
  assert.equal(doc.activeElement, triggerBtn, "关闭 Lightbox 后应恢复触发元素焦点");
});

test("模型中心双语音角色可共存判定与五态自检顺序正确", () => {
  const modelHelpers = uiSrc.slice(
    uiSrc.indexOf("const VOICE_PREVIEW_ID ="),
    uiSrc.indexOf("const MODEL_GROUP_DEFS ="),
  );
  const ctx = vm.createContext({
    document: {
      createElement: tag => ({
        tag,
        className: "",
        textContent: "",
        children: [],
        attrs: {},
        setAttribute(k, v) { this.attrs[k] = v; },
        append(...ns) { this.children.push(...ns); },
      }),
    },
  });
  vm.runInContext(modelHelpers, ctx);

  assert.equal(ctx.isCoexistingVoicePair("voice-sensevoice-small", "voice-qwen3-asr-0.6b"), true);
  assert.equal(ctx.isCoexistingVoicePair("voice-qwen3-asr-0.6b", "voice-sensevoice-small"), true);
  assert.equal(ctx.isCoexistingVoicePair("llm-qwen3-0.6b", "llm-qwen3-1.7b"), false);

  assert.equal(ctx.modelReadinessRank("not_installed", {}), 0);
  assert.equal(ctx.modelReadinessRank("verified", {}), 1);
  assert.equal(ctx.modelReadinessRank("loadable", {}), 2);
  assert.equal(ctx.modelReadinessRank("self_checked", {}), 3);
  assert.equal(ctx.modelReadinessRank("warmed", {}), 4);

  const stepper = ctx.buildReadinessStepper({ name: "SenseVoice", readiness: "self_checked", readiness_error: null });
  assert.equal(stepper.children.length, 5);
  assert.equal(stepper.children[0].className, "readiness-step is-done");
  assert.equal(stepper.children[3].className, "readiness-step is-current");
  assert.equal(stepper.children[4].className, "readiness-step");
});

test("Continuum 控制台渲染 active_sessions、精准取消 session_id 且票据不自动写入剪贴板", async () => {
  const contBlock = uiSrc.slice(
    uiSrc.indexOf("function getContinuumActiveSessions("),
    uiSrc.indexOf("// ================= LOCAL USER PROFILE ================="),
  );
  const apiCalls = [];
  const copiedTexts = [];
  const listeners = new Map();

  function makeEl(tag = "div", id = "") {
    const el = {
      tag,
      id,
      type: "",
      value: "",
      textContent: "",
      title: "",
      hidden: false,
      disabled: false,
      className: "",
      dataset: {},
      children: [],
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = [...nodes]; },
      addEventListener(ev, fn) {
        const list = listeners.get(id) || [];
        list.push({ ev, fn });
        listeners.set(id, list);
      },
      focus() { this.focused = true; },
      select() { this.selected = true; },
    };
    return el;
  }

  const dom = {
    "#continuum-avail-badge": makeEl("span", "continuum-avail-badge"),
    "#continuum-grants-list": makeEl("ul", "continuum-grants-list"),
    "#continuum-grants-empty": makeEl("div", "continuum-grants-empty"),
    "#continuum-grants-count": makeEl("span", "continuum-grants-count"),
    "#continuum-sessions-count": makeEl("span", "continuum-sessions-count"),
    "#continuum-session-summary": makeEl("span", "continuum-session-summary"),
    "#btn-continuum-cancel-session": makeEl("button", "btn-continuum-cancel-session"),
    "#continuum-active-sessions-list": makeEl("ul", "continuum-active-sessions-list"),
    "#continuum-drafts-list": makeEl("div", "continuum-drafts-list"),
    "#cont-open-device": makeEl("select", "cont-open-device"),
    "#cont-open-capability": makeEl("select", "cont-open-capability"),
    "#btn-continuum-open": makeEl("button", "btn-continuum-open"),
    "#continuum-ticket-box": makeEl("div", "continuum-ticket-box"),
    "#continuum-ticket-ttl": makeEl("span", "continuum-ticket-ttl"),
    "#continuum-ticket-meta": makeEl("div", "continuum-ticket-meta"),
    "#continuum-ticket-json": makeEl("textarea", "continuum-ticket-json"),
    "#btn-continuum-select-ticket": makeEl("button", "btn-continuum-select-ticket"),
    "#btn-continuum-hide-ticket": makeEl("button", "btn-continuum-hide-ticket"),
    "#btn-continuum-refresh": makeEl("button", "btn-continuum-refresh"),
    "#btn-continuum-challenge": makeEl("button", "btn-continuum-challenge"),
    "#btn-continuum-copy-challenge": makeEl("button", "btn-continuum-copy-challenge"),
    "#btn-continuum-accept": makeEl("button", "btn-continuum-accept"),
    "#btn-continuum-poll": makeEl("button", "btn-continuum-poll"),
  };
  dom["#continuum-ticket-box"].hidden = true;

  const created = [];
  const ctx = vm.createContext({
    document: {
      createElement(tag) {
        const el = makeEl(tag);
        created.push(el);
        return el;
      },
    },
    navigator: { clipboard: { writeText: async t => copiedTexts.push(t) } },
    $: s => dom[s] || null,
    all: () => [],
    invoke: async () => ({}),
    formatTime: () => "12:00",
    setInterval: () => 1,
    clearInterval: () => {},
    Date,
    run: fn => fn(),
    setNotice: () => {},
    isScopePending: () => false,
    isOnlineBlocked: () => false,
    copyClipboardPlainText: t => copiedTexts.push(t),
    CONTINUUM_CAP_LABELS: {
      voice_mic: "无线麦",
      handwriting_pad: "手写板",
      ocr_scanner: "OCR 取字",
      draft_handoff: "活句草稿接力",
      clue_assist: "线索协助",
    },
    continuumState: null,
    continuumChallengeTimer: null,
    continuumTicketTimer: null,
    continuumActiveTicket: null,
    continuumDraftEvents: [],
    api: async (command, payload) => {
      apiCalls.push({ command, payload });
      if (command === "continuum-state") {
        return {
          device_id: "desktop-1",
          available: true,
          grants: [
            { device_id: "phone-1", device_name: "Pixel", capabilities: ["voice_mic", "handwriting_pad"], revoked: false },
          ],
          session: null,
          active_sessions: [
            { session_id: "sess-aaa-111", peer_device_id: "phone-1", capability: "voice_mic", state: "pending", expires_at_ms: Date.now() + 60_000 },
            { session_id: "sess-bbb-222", peer_device_id: "phone-1", capability: "handwriting_pad", state: "active", expires_at_ms: Date.now() + 60_000 },
          ],
        };
      }
      if (command === "continuum-session-ticket") {
        return {
          ticket: {
            base_url: "http://192.168.1.9:53317",
            session_id: payload.session_id,
            expires_at_ms: Date.now() + 60_000,
            grant: { device_id: "phone-1", shared_secret_hex: "deadbeefcafebabe", capabilities: ["voice_mic"] },
            session: { session_id: payload.session_id, peer_device_id: "phone-1", capability: "voice_mic", state: "pending" },
          },
        };
      }
      if (command === "continuum-cancel") {
        return { cancelled: true };
      }
      return {};
    },
  });
  vm.runInContext(uiSrc.slice(uiSrc.indexOf("function syncScopeControls("),
    uiSrc.indexOf("function syncAppearanceApplyStatus(")), ctx);
  vm.runInContext(contBlock, ctx);

  ctx.syncContinuumOpenSelectors([]);
  assert.equal(dom["#btn-continuum-open"].disabled, true);
  dom["#cont-open-device"].value = "phone-1";

  await ctx.loadContinuumState(true);
  assert.equal(dom["#btn-continuum-open"].disabled, false);
  assert.equal(dom["#continuum-sessions-count"].textContent, "2");
  assert.equal(dom["#continuum-active-sessions-list"].children.length, 2);

  // Trigger one-time session ticket on pending session
  const ticketBtn = created.find(el => el.tag === "button" && el.textContent === "生成一次性票据");
  assert.ok(ticketBtn, "pending 会话应提供生成一次性票据按钮");
  await ticketBtn.onclick();
  assert.equal(dom["#continuum-ticket-box"].hidden, false);
  const ticketPayload = JSON.parse(dom["#continuum-ticket-json"].value);
  assert.equal(ticketPayload.base_url, "http://192.168.1.9:53317");
  assert.equal(ticketPayload.session.session_id, "sess-aaa-111");
  assert.equal(ticketPayload.grant.shared_secret_hex, "deadbeefcafebabe");
  assert.equal(copiedTexts.length, 0, "生成一次性会话票据严禁自动写入系统剪贴板");

  // Trigger cancel on the second session specifically
  const cancelBtns = created.filter(el => el.tag === "button" && el.textContent === "中断会话");
  assert.equal(cancelBtns.length, 2);
  await cancelBtns[1].onclick();
  const cancelCall = apiCalls.find(c => c.command === "continuum-cancel");
  assert.deepEqual(JSON.parse(JSON.stringify(cancelCall)), {
    command: "continuum-cancel",
    payload: { session_id: "sess-bbb-222" },
  });
});

function createFileBoxHarness({
  initialSaved = { koofr_endpoint: "https://app.koofr.net/dav/Koofr", pure_offline: false },
  initialFiles = [],
  initialTasks = [],
  activeTab = "filebox",
  offline = false,
  connected = true,
} = {}) {
  const formatBytesSlice = uiSrc.slice(
    uiSrc.indexOf("function formatBytes("),
    uiSrc.indexOf("function formatTime("),
  );
  const fileboxSlice = uiSrc.slice(
    uiSrc.indexOf("// ================= FILEBOX ================="),
    uiSrc.indexOf("// ================= VOICE & AI WORKBENCH ================="),
  );

  function makeEl(tag = "div", id = "") {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    return {
      tag,
      id,
      type: "",
      textContent: "",
      title: "",
      hidden: false,
      disabled: false,
      get className() {
        return [...classes].join(" ");
      },
      set className(val) {
        classes.clear();
        for (const c of String(val || "").split(/\s+/).filter(Boolean)) classes.add(c);
      },
      classList: {
        add: (...cs) => cs.forEach(c => classes.add(c)),
        remove: (...cs) => cs.forEach(c => classes.delete(c)),
        contains: c => classes.has(c),
        toggle: (c, f) => {
          const next = f === undefined ? !classes.has(c) : Boolean(f);
          if (next) classes.add(c);
          else classes.delete(c);
          return next;
        },
      },
      dataset: {},
      style: {},
      children: [],
      append(...nodes) { this.children.push(...nodes); },
      prepend(...nodes) { this.children.unshift(...nodes); },
      replaceChildren(...nodes) { this.children = [...nodes]; },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.get(k); },
      addEventListener(type, fn) {
        const list = listeners.get(type) || [];
        list.push(fn);
        listeners.set(type, list);
      },
      click() {
        if (this.disabled) return;
        this.onclick?.({ currentTarget: this });
        for (const fn of listeners.get("click") || []) fn({ currentTarget: this });
      },
      contains() { return false; },
      focus() { this.focused = true; },
    };
  }

  function findAll(root, pred, out = []) {
    if (!root) return out;
    if (pred(root)) out.push(root);
    for (const ch of root.children || []) findAll(ch, pred, out);
    return out;
  }

  const sections = ["input", "library", "filebox", "cloud"].map(id => {
    const s = makeEl("section", id);
    s.hidden = id !== activeTab;
    return s;
  });

  const dom = {
    "#filebox-status-badge": makeEl("span", "filebox-status-badge"),
    "#filebox-state-banner": makeEl("div", "filebox-state-banner"),
    "#btn-filebox-goto-cloud": makeEl("button", "btn-filebox-goto-cloud"),
    "#btn-filebox-refresh": makeEl("button", "btn-filebox-refresh"),
    "#btn-filebox-add": makeEl("button", "btn-filebox-add"),
    "#filebox-dropzone": makeEl("button", "filebox-dropzone"),
    "#filebox-dir-label": makeEl("span", "filebox-dir-label"),
    "#filebox-transfers-wrap": makeEl("div", "filebox-transfers-wrap"),
    "#filebox-transfers": makeEl("ul", "filebox-transfers"),
    "#filebox-transfers-count": makeEl("span", "filebox-transfers-count"),
    "#filebox-list": makeEl("ul", "filebox-list"),
    "#filebox-empty": makeEl("div", "filebox-empty"),
    "#filebox-count": makeEl("span", "filebox-count"),
    "#import": makeEl("button", "import"),
    "#import-log": makeEl("ul", "import-log"),
    "#koofr-endpoint": makeEl("input", "koofr-endpoint"),
  };
  dom["#filebox-transfers-wrap"].hidden = true;
  dom["#filebox-state-banner"].hidden = true;
  dom["#btn-filebox-goto-cloud"].hidden = true;

  const state = {
    files: initialFiles,
    tasks: initialTasks,
    offline,
    openError: null,
    deleteResult: null,
    statusFail: false,
    saveAsResult: "/tmp/custom-save.pdf",
    pickedFiles: [],
    switchedTabs: [],
    apiCalls: [],
    invokeCalls: [],
    notices: [],
    timers: [],
    nextTimerId: 1,
    dragListeners: {},
  };

  const ctx = vm.createContext({
    document: {
      activeElement: null,
      createElement: tag => makeEl(tag),
    },
    window: {
      __TAURI__: {
        event: {
          listen(name, cb) {
            state.dragListeners[name] = cb;
          },
        },
      },
    },
    $: s => dom[s] || null,
    all: s => {
      if (s === "main section") return sections;
      if (s === "#filebox-list button.online") {
        return findAll(dom["#filebox-list"], el => el.tag === "button" && el.classList.contains("online"));
      }
      return [];
    },
    saved: { ...initialSaved },
    engineConnected: connected,
    isOnlineBlocked: () => state.offline,
    setTimeout: (fn, ms) => {
      const id = state.nextTimerId++;
      state.timers.push({ id, fn, ms, cleared: false });
      return id;
    },
    clearTimeout: id => {
      const t = state.timers.find(item => item.id === id);
      if (t) t.cleared = true;
    },
    Date,
    setNotice: (text, tone) => state.notices.push({ text, tone }),
    switchTab: (tabId, opts) => {
      state.switchedTabs.push({ tabId, opts });
      for (const s of sections) s.hidden = s.id !== tabId;
    },
    run: async fn => {
      try {
        await fn();
      } catch (e) {
        state.notices.push({ text: String(e?.message || e), tone: "error" });
      }
    },
    invoke: async (cmd, payload) => {
      state.invokeCalls.push({ cmd, payload });
      if (cmd === "filebox_default_download_dir") return "/home/user/Downloads/Vitral";
      if (cmd === "filebox_pick_files") return state.pickedFiles;
      if (cmd === "filebox_pick_save_as") return state.saveAsResult;
      if (cmd === "filebox_open_local" || cmd === "filebox_reveal_local") {
        if (state.openError) throw new Error(state.openError);
        return;
      }
      return null;
    },
    api: async (command, payload) => {
      state.apiCalls.push({ command, payload });
      if (command === "filebox-list") return { files: state.files };
      if (command === "filebox-refresh") return { files: state.files, added_ids: [], removed_ids: [], failed_count: 0 };
      if (command === "filebox-upload-start") {
        const id = `up_${state.apiCalls.length}`;
        return { task_id: `task_${id}`, id, direction: "upload", state: "running" };
      }
      if (command === "filebox-download-start") {
        return { task_id: `task_dl_${payload.id}`, id: payload.id, direction: "download", state: "running" };
      }
      if (command === "filebox-delete") {
        const res = state.deleteResult || { deleted: true, cleanup_pending: false };
        if (res.deleted) state.files = state.files.filter(f => f.id !== payload.id);
        return res;
      }
      if (command === "filebox-record-local") {
        state.files = state.files.map(f => (f.id === payload.id ? { ...f, local_path: payload.local_path ?? null } : f));
        return { ok: true };
      }
      if (command === "filebox-transfer-status") {
        if (state.statusFail) throw new Error("ipc status failure");
        return { tasks: state.tasks };
      }
      if (command === "filebox-transfer-cancel") {
        state.tasks = state.tasks.map(t => (t.task_id === payload.task_id ? { ...t, state: "cancelled" } : t));
        return { cancelled: true };
      }
      if (command === "import-lexicon") return { imported_count: 12 };
      return {};
    },
  });

  vm.runInContext(`${formatBytesSlice}\n${fileboxSlice}`, ctx);
  return { ctx, dom, sections, state, findAll };
}

test("文件盒按时间倒序渲染、零弹窗下载、另存为、缺失本地文件自动恢复下载按钮与删云端防误点", async () => {
  const now = Date.now();
  const { ctx, dom, state, findAll } = createFileBoxHarness({
    initialFiles: [
      {
        id: "older_1",
        file_name: "design.pdf",
        size_bytes: 2 * 1024 * 1024,
        sha256: "a".repeat(64),
        sender_device_id: "phone-1",
        sender_device_name: "Pixel 9",
        created_at_ms: now - 3600_000,
        is_own: false,
        local_path: "/home/user/Downloads/Vitral/design.pdf",
        local_uri: null,
      },
      {
        id: "newer_2",
        file_name: "slides.pptx",
        size_bytes: 512 * 1024,
        sha256: "b".repeat(64),
        sender_device_id: "pc-1",
        sender_device_name: "ThinkPad",
        created_at_ms: now - 60_000,
        is_own: true,
        local_path: null,
        local_uri: null,
      },
    ],
  });

  await ctx.loadFileBoxDefaultDir();
  assert.equal(dom["#filebox-dir-label"].textContent, "下载至 Downloads/Vitral");
  assert.equal(dom["#filebox-dir-label"].title, "/home/user/Downloads/Vitral");

  await ctx.loadFileBoxList(true);
  const rows = dom["#filebox-list"].children;
  assert.equal(rows.length, 2);
  assert.equal(rows[0].dataset.fileboxId, "newer_2", "应按 created_at_ms 倒序排列");
  assert.equal(rows[1].dataset.fileboxId, "older_1");

  // No SHA-256 hash noise in UI
  const allText = rows.map(r => findAll(r, () => true).map(n => n.textContent).join(" ")).join(" ");
  assert.doesNotMatch(allText, /aaaa|bbbb|SHA-256/i, "文件盒列表不得展示 SHA-256 底层噪音");
  assert.match(findAll(rows[0], el => el.classList.contains("filebox-item-meta"))[0].textContent, /本机/);
  assert.match(findAll(rows[1], el => el.classList.contains("filebox-item-meta"))[0].textContent, /Pixel 9/);

  // Undownloaded item: 下载 / 另存为… / 删除
  const undownloadedBtns = findAll(rows[0], el => el.tag === "button").map(b => b.textContent);
  assert.deepEqual(undownloadedBtns, ["下载", "另存为…", "删除"]);

  // Downloaded item: 已下载 badge + 打开 / 文件夹 / 另存为… / 删云端
  const downloadedBadges = findAll(rows[1], el => el.classList.contains("badge")).map(b => b.textContent);
  assert.deepEqual(downloadedBadges, ["已下载"]);
  const downloadedBtns = findAll(rows[1], el => el.tag === "button").map(b => b.textContent);
  assert.deepEqual(downloadedBtns, ["打开", "文件夹", "另存为…", "删云端"]);

  // Click 下载 -> zero dialog, direct filebox-download-start({ id })
  const dlBtn = findAll(rows[0], el => el.tag === "button" && el.textContent === "下载")[0];
  await dlBtn.onclick();
  const dlCall = state.apiCalls.find(c => c.command === "filebox-download-start");
  assert.deepEqual(JSON.parse(JSON.stringify(dlCall)), {
    command: "filebox-download-start",
    payload: { id: "newer_2" },
  });
  assert.equal(
    state.invokeCalls.filter(c => c.cmd === "filebox_pick_save_as").length,
    0,
    "点击「下载」必须零弹窗直接落入默认下载目录",
  );

  // Click 另存为… -> calls filebox_pick_save_as({ fileName }) then filebox-download-start({ id, save_as_path })
  const saveAsBtn = findAll(dom["#filebox-list"].children[1], el => el.tag === "button" && el.textContent === "另存为…")[0];
  await saveAsBtn.onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(state.invokeCalls.at(-1))), {
    cmd: "filebox_pick_save_as",
    payload: { fileName: "design.pdf" },
  });
  const saveAsStart = state.apiCalls.filter(c => c.command === "filebox-download-start").at(-1);
  assert.deepEqual(JSON.parse(JSON.stringify(saveAsStart)), {
    command: "filebox-download-start",
    payload: { id: "older_1", save_as_path: "/tmp/custom-save.pdf" },
  });

  // Open missing local file -> auto calls filebox-record-local({ id, local_path: null }) and restores 下载 button
  state.openError = "本地文件不存在或不是普通文件";
  const openBtn = findAll(dom["#filebox-list"].children[1], el => el.tag === "button" && el.textContent === "打开")[0];
  await openBtn.onclick();
  const recordCall = state.apiCalls.find(c => c.command === "filebox-record-local");
  assert.deepEqual(JSON.parse(JSON.stringify(recordCall)), {
    command: "filebox-record-local",
    payload: { id: "older_1", local_path: null },
  });
  const restoredBtns = findAll(dom["#filebox-list"].children[1], el => el.tag === "button").map(b => b.textContent);
  assert.deepEqual(restoredBtns, ["下载", "另存为…", "删除"], "本地文件被移走后应自动恢复「下载」按钮");

  // Delete requires 2-step confirmation
  const delBtn1 = findAll(dom["#filebox-list"].children[0], el => el.tag === "button" && el.textContent === "删除")[0];
  await delBtn1.onclick();
  assert.equal(state.apiCalls.filter(c => c.command === "filebox-delete").length, 0, "首次点击仅进入二次确认");
  const delBtn2 = findAll(dom["#filebox-list"].children[0], el => el.tag === "button" && el.textContent === "确认删除")[0];
  assert.ok(delBtn2);
  await delBtn2.onclick();
  assert.deepEqual(
    JSON.parse(JSON.stringify(state.apiCalls.find(c => c.command === "filebox-delete"))),
    { command: "filebox-delete", payload: { id: "newer_2" } },
  );
  assert.equal(dom["#filebox-list"].children.length, 1);
});

test("文件盒未配置云同步与纯离线状态引导，以及离线仍可打开已下载文件", async () => {
  const { ctx, dom, state, findAll } = createFileBoxHarness({
    initialSaved: { koofr_endpoint: "", pure_offline: false },
    initialFiles: [
      {
        id: "local_1",
        file_name: "notes.txt",
        size_bytes: 128,
        created_at_ms: Date.now(),
        is_own: true,
        local_path: "/home/user/Downloads/Vitral/notes.txt",
      },
    ],
  });

  await ctx.loadFileBoxList(true);
  assert.equal(dom["#btn-filebox-goto-cloud"].hidden, false, "未配置 WebDAV 时应展示直达「去配置云同步」按钮");
  assert.equal(dom["#btn-filebox-add"].disabled, true);
  dom["#btn-filebox-goto-cloud"].click();
  assert.equal(state.switchedTabs.at(-1).tabId, "cloud");

  // Pure offline: online actions disabled, local 打开/文件夹 still enabled
  state.offline = true;
  ctx.renderFileBoxFiles();
  assert.equal(dom["#filebox-status-badge"].textContent, "纯离线");
  assert.equal(dom["#btn-filebox-goto-cloud"].hidden, true);
  assert.equal(dom["#btn-filebox-refresh"].disabled, true);
  const row = dom["#filebox-list"].children[0];
  const openBtn = findAll(row, el => el.tag === "button" && el.textContent === "打开")[0];
  const revealBtn = findAll(row, el => el.tag === "button" && el.textContent === "文件夹")[0];
  const delCloudBtn = findAll(row, el => el.tag === "button" && el.textContent === "删云端")[0];
  assert.equal(openBtn.disabled, false, "纯离线时已下载文件仍可直接打开");
  assert.equal(revealBtn.disabled, false, "纯离线时已下载文件仍可定位文件夹");
  assert.equal(delCloudBtn.disabled, true, "纯离线时联网操作必须禁用");
});

test("文件盒异步传输仅展示活跃与失败任务、支持取消、完成后刷新列表并零空转停止轮询", async () => {
  const { ctx, dom, state, findAll } = createFileBoxHarness({
    initialTasks: [
      {
        task_id: "t_old_done",
        id: "f0",
        direction: "upload",
        state: "completed",
        file_name: "old.zip",
        bytes_done: 1024,
        bytes_total: 1024,
        error: null,
      },
    ],
  });

  // 1. Pre-existing completed task does not show transfer panel or start polling
  await ctx.pollFileBoxTransfers();
  assert.equal(dom["#filebox-transfers-wrap"].hidden, true, "无活跃/失败任务时应隐藏传输区");
  assert.equal(state.timers.filter(t => !t.cleared).length, 0, "无运行中任务时严禁空转轮询");

  // 2. Active upload + failed download
  state.tasks = [
    {
      task_id: "t_up_1",
      id: "f1",
      direction: "upload",
      state: "running",
      file_name: "video.mp4",
      bytes_done: 50 * 1024 * 1024,
      bytes_total: 200 * 1024 * 1024,
      error: null,
    },
    {
      task_id: "t_fail_1",
      id: "f2",
      direction: "download",
      state: "failed",
      file_name: "broken.bin",
      bytes_done: 0,
      bytes_total: 1024,
      error: "连接超时",
    },
  ];
  await ctx.pollFileBoxTransfers();
  assert.equal(dom["#filebox-transfers-wrap"].hidden, false);
  assert.equal(dom["#filebox-transfers"].children.length, 2);
  const activeTimers = state.timers.filter(t => !t.cleared);
  assert.equal(activeTimers.length, 1);
  assert.equal(activeTimers[0].ms, 500);

  const upRow = dom["#filebox-transfers"].children[0];
  assert.equal(
    findAll(upRow, el => el.classList.contains("filebox-transfer-meta"))[0].textContent,
    "50.0 MiB / 200.0 MiB (25%)",
  );
  assert.equal(findAll(upRow, el => el.classList.contains("filebox-progress-fill"))[0].style.width, "25%");

  // Dismiss failed task
  const failRow = dom["#filebox-transfers"].children[1];
  const closeBtn = findAll(failRow, el => el.tag === "button" && el.textContent === "关闭")[0];
  closeBtn.onclick();
  assert.equal(dom["#filebox-transfers"].children.length, 1);

  // Cancel running upload -> calls filebox-transfer-cancel & stops polling
  const cancelBtn = findAll(dom["#filebox-transfers"].children[0], el => el.tag === "button" && el.textContent === "取消")[0];
  await cancelBtn.onclick();
  assert.deepEqual(
    JSON.parse(JSON.stringify(state.apiCalls.find(c => c.command === "filebox-transfer-cancel"))),
    { command: "filebox-transfer-cancel", payload: { task_id: "t_up_1" } },
  );
  assert.equal(dom["#filebox-transfers-wrap"].hidden, true);
  assert.equal(state.timers.filter(t => !t.cleared).length, 0, "取消后应立即停止轮询");

  // 3. Tracked download finishes -> refreshes filebox-list once, fires notice, stops polling
  const listCallsBefore = state.apiCalls.filter(c => c.command === "filebox-list").length;
  ctx.trackFileBoxTransferTask("t_dl_done");
  state.tasks = [
    {
      task_id: "t_dl_done",
      id: "f3",
      direction: "download",
      state: "completed",
      file_name: "report.pdf",
      bytes_done: 4096,
      bytes_total: 4096,
      local_path: "/home/user/Downloads/Vitral/report.pdf",
    },
  ];
  await ctx.pollFileBoxTransfers();
  assert.equal(state.apiCalls.filter(c => c.command === "filebox-list").length, listCallsBefore + 1);
  assert.deepEqual(state.notices.at(-1), { text: "已下载「report.pdf」", tone: "ok" });
  assert.equal(state.timers.filter(t => !t.cleared).length, 0, "全部结束后必须停止轮询");
});

test("智能拖拽投递按当前页面分流：文件盒批量上传、词库页导入词库、其他页绝不误触发词库导入", async () => {
  const { dom, sections, state } = createFileBoxHarness({ activeTab: "filebox" });

  // 1. On filebox tab: drag highlights #filebox-dropzone, drop batch-uploads via filebox-upload-start
  state.dragListeners["tauri://drag-enter"]();
  assert.equal(dom["#filebox-dropzone"].classList.contains("is-dragover"), true);
  assert.equal(dom["#import"].classList.contains("is-dragover"), false);

  state.dragListeners["tauri://drag-drop"]({ payload: { paths: ["/tmp/a.pdf", "/tmp/b.png"] } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(dom["#filebox-dropzone"].classList.contains("is-dragover"), false);
  const uploadCalls = state.apiCalls.filter(c => c.command === "filebox-upload-start");
  assert.deepEqual(
    JSON.parse(JSON.stringify(uploadCalls.map(c => c.payload.path))),
    ["/tmp/a.pdf", "/tmp/b.png"],
  );
  assert.equal(state.apiCalls.filter(c => c.command === "import-lexicon").length, 0);

  // 2. On input tab (non-library): dropping non-lexicon file switches to filebox & NEVER triggers import-lexicon
  for (const s of sections) s.hidden = s.id !== "input";
  state.dragListeners["tauri://drag-enter"]();
  assert.equal(dom["#import"].classList.contains("is-dragover"), false);
  state.dragListeners["tauri://drag-drop"]({ payload: { paths: ["/tmp/photo.jpg"] } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(state.apiCalls.filter(c => c.command === "import-lexicon").length, 0, "非词库页严禁触发词库导入");
  assert.equal(state.switchedTabs.at(-1).tabId, "filebox");

  // 3. On library tab: drag highlights #import, drop triggers import-lexicon
  for (const s of sections) s.hidden = s.id !== "library";
  state.dragListeners["tauri://drag-enter"]();
  assert.equal(dom["#import"].classList.contains("is-dragover"), true);
  state.dragListeners["tauri://drag-drop"]({ payload: { paths: ["/tmp/custom.scel"] } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(state.apiCalls.filter(c => c.command === "import-lexicon").length, 1);
});

test("launch_page=filebox 自动切到文件盒并静默刷新，云盘用量展示 filebox", () => {
  const usageSlice = uiSrc.slice(
    uiSrc.indexOf("function renderUsage("),
    uiSrc.indexOf('all("[data-action]").forEach'),
  );
  const formatBytesSlice = uiSrc.slice(
    uiSrc.indexOf("function formatBytes("),
    uiSrc.indexOf("function formatTime("),
  );
  const tiles = [];
  const usageEl = {
    hidden: true,
    replaceChildren() { tiles.length = 0; },
    append(node) { tiles.push(node); },
  };
  const ctx = vm.createContext({
    $: s => (s === "#usage" ? usageEl : null),
    document: {
      createElement: tag => ({
        tag,
        className: "",
        textContent: "",
        children: [],
        append(...ns) { this.children.push(...ns); },
      }),
    },
  });
  vm.runInContext(`${formatBytesSlice}\n${usageSlice}`, ctx);
  ctx.renderUsage({ lexicon: 1024, clipboard: 2048, filebox: 3 * 1024 * 1024 });
  assert.equal(usageEl.hidden, false);
  assert.deepEqual(
    tiles.map(t => [t.children[0].textContent, t.children[1].textContent]),
    [
      ["词库与配置", "1.0 KiB"],
      ["双轨剪贴板", "2.0 KiB"],
      ["文件盒", "3.0 MiB"],
    ],
  );

  // Verify launch_page === "filebox" calls switchTab("filebox", { autoRefresh: true })
  assert.match(uiSrc, /settings\.launch_page === "filebox"[\s\S]*?switchTab\("filebox", \{ autoRefresh: true \}\)/);
  assert.match(uiSrc, /if \(opts\.autoRefresh\)\s*\{\s*refreshFileBox\(\{ silent: true, force: true \}\);/);
});

test("文件盒下载中禁用同项删除、删除按实际返回提示、轮询失败停摆后点刷新可恢复轮询", async () => {
  const now = Date.now();
  const { ctx, dom, state, findAll } = createFileBoxHarness({
    initialFiles: [
      {
        id: "f_dl",
        file_name: "pack.zip",
        size_bytes: 1024 * 1024,
        created_at_ms: now,
        is_own: false,
        local_path: null,
      },
      {
        id: "f_local",
        file_name: "guide.pdf",
        size_bytes: 512 * 1024,
        created_at_ms: now - 1000,
        is_own: true,
        local_path: "/home/user/Downloads/Vitral/guide.pdf",
      },
    ],
  });

  await ctx.loadFileBoxList(true);

  // 1. While f_dl and f_local are downloading, their 删除 / 删云端 buttons are disabled and clicks are ignored
  state.tasks = [
    {
      task_id: "t_dl_1",
      id: "f_dl",
      direction: "download",
      state: "running",
      file_name: "pack.zip",
      bytes_done: 1024,
      bytes_total: 1024 * 1024,
    },
    {
      task_id: "t_dl_2",
      id: "f_local",
      direction: "download",
      state: "running",
      file_name: "guide.pdf",
      bytes_done: 1024,
      bytes_total: 512 * 1024,
    },
  ];
  await ctx.pollFileBoxTransfers();

  const rowUndl = dom["#filebox-list"].children[0];
  const rowDl = dom["#filebox-list"].children[1];
  const delUndlBtn = findAll(rowUndl, el => el.tag === "button" && el.textContent === "删除")[0];
  const delDlBtn = findAll(rowDl, el => el.tag === "button" && el.textContent === "删云端")[0];
  assert.equal(delUndlBtn.disabled, true, "正在下载的未下载条目必须禁用「删除」");
  assert.equal(delDlBtn.disabled, true, "正在下载的已下载条目必须禁用「删云端」");
  await delUndlBtn.onclick();
  assert.equal(state.apiCalls.filter(c => c.command === "filebox-delete").length, 0);

  // Clear active downloads to test delete return-value notices
  state.tasks = [];
  await ctx.pollFileBoxTransfers();

  // 2a. filebox-delete returns deleted: false -> report not deleted / missing
  state.deleteResult = { deleted: false, cleanup_pending: false };
  const btnA1 = findAll(dom["#filebox-list"].children[0], el => el.tag === "button" && el.textContent === "删除")[0];
  await btnA1.onclick();
  const btnA2 = findAll(dom["#filebox-list"].children[0], el => el.tag === "button" && el.textContent === "确认删除")[0];
  await btnA2.onclick();
  assert.deepEqual(state.notices.at(-1), { text: "未删除：文件已不存在", tone: "error" });

  // 2b. filebox-delete returns deleted: true && cleanup_pending: true -> exact cleanup notice
  state.deleteResult = { deleted: true, cleanup_pending: true };
  const btnB1 = findAll(dom["#filebox-list"].children[0], el => el.tag === "button" && el.textContent === "删除")[0];
  await btnB1.onclick();
  const btnB2 = findAll(dom["#filebox-list"].children[0], el => el.tag === "button" && el.textContent === "确认删除")[0];
  await btnB2.onclick();
  assert.deepEqual(state.notices.at(-1), { text: "已从列表移除，云端残留将由后台清理", tone: "ok" });

  // 3. After polling halts due to consecutive failures, clicking 刷新 recovers filebox-transfer-status polling
  ctx.trackFileBoxTransferTask("t_recover");
  state.statusFail = true;
  for (let i = 0; i <= 10; i++) {
    for (const t of state.timers) t.cleared = true;
    await ctx.pollFileBoxTransfers();
  }
  assert.equal(state.timers.filter(t => !t.cleared).length, 0, "连续失败达到上限后轮询应停止");

  state.statusFail = false;
  state.tasks = [
    {
      task_id: "t_recover",
      id: "f_local",
      direction: "upload",
      state: "running",
      file_name: "big.bin",
      bytes_done: 2048,
      bytes_total: 4096,
    },
  ];
  const statusCallsBefore = state.apiCalls.filter(c => c.command === "filebox-transfer-status").length;
  await ctx.refreshFileBox({ silent: false });
  assert.equal(
    state.apiCalls.filter(c => c.command === "filebox-transfer-status").length,
    statusCallsBefore + 1,
    "点击刷新应同步拉起 filebox-transfer-status 恢复进度显示",
  );
  assert.equal(dom["#filebox-transfers-wrap"].hidden, false);
  assert.equal(state.timers.filter(t => !t.cleared).length, 1, "发现运行中任务后应恢复 500ms 轮询");
});
