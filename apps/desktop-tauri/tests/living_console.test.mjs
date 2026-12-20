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

test("五大核心能力控制台命令契约均已接入 UI", () => {
  const requiredCommands = [
    "sandbox-eval",
    "clipboard-entities",
    "relay-local-device",
    "relay-remove-device",
    "relay-send-start",
    "relay-poll-start",
    "relay-transfer-status",
    "relay-transfer-cancel",
    "relay-list-staged",
    "relay-discard-staged",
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
  assert.match(uiSrc, /save_staged_relay_file/);
  assert.doesNotMatch(uiSrc, /destPath\s*:/, "save_staged_relay_file 调用不得传 destPath");
  assert.match(indexHtml, /data-action="relay-poll-start"/);
  assert.match(indexHtml, /id="relay-local-device"/);
  assert.match(indexHtml, /id="relay-transfers-wrap"/);
  assert.match(indexHtml, /id="relay-transfers"/);
  assert.match(indexHtml, /支持最高 8 GiB 流式传输，同网局域网直连，跨网分片加密经云端投递。/);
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

test("多 GB 异步文件传输进度渲染、500ms 按需轮询、终态单次通知与取消链路正确", async () => {
  const formatBytesSlice = uiSrc.slice(
    uiSrc.indexOf("function formatBytes("),
    uiSrc.indexOf("function formatTime("),
  );
  const transferSlice = uiSrc.slice(
    uiSrc.indexOf("// ================= RELAY TRANSFERS ================="),
    uiSrc.indexOf("// ================= LEXICON IMPORT ================="),
  );

  function makeEl(tag = "div", id = "") {
    const attrs = new Map();
    return {
      tag,
      id,
      type: "",
      textContent: "",
      title: "",
      hidden: false,
      disabled: false,
      className: "",
      dataset: {},
      style: {},
      children: [],
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = [...nodes]; },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.get(k); },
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

  const dom = {
    "#relay-transfers-wrap": makeEl("div", "relay-transfers-wrap"),
    "#relay-transfers": makeEl("ul", "relay-transfers"),
    "#relay-transfers-count": makeEl("span", "relay-transfers-count"),
  };
  dom["#relay-transfers-wrap"].hidden = true;

  const notices = [];
  const apiCalls = [];
  let stagedRefreshCount = 0;
  let scheduledTimers = [];
  let nextTimerId = 1;
  let currentTasks = [];

  const ctx = vm.createContext({
    document: {
      activeElement: null,
      createElement: tag => makeEl(tag),
    },
    $: s => dom[s] || null,
    invoke: async () => ({}),
    setTimeout: (fn, ms) => {
      const id = nextTimerId++;
      scheduledTimers.push({ id, fn, ms, cleared: false });
      return id;
    },
    clearTimeout: id => {
      const t = scheduledTimers.find(item => item.id === id);
      if (t) t.cleared = true;
    },
    setNotice: (text, tone) => notices.push({ text, tone }),
    loadStagedRelayFiles: async explicit => {
      if (explicit) stagedRefreshCount += 1;
    },
    api: async (command, payload) => {
      apiCalls.push({ command, payload });
      if (command === "relay-transfer-status") {
        return { tasks: currentTasks };
      }
      if (command === "relay-transfer-cancel") {
        currentTasks = currentTasks.map(t =>
          t.task_id === payload.task_id ? { ...t, state: "cancelled" } : t
        );
        return { cancelled: true };
      }
      return {};
    },
  });

  vm.runInContext(`${formatBytesSlice}\n${transferSlice}`, ctx);

  // 1. Pre-existing terminal task on first poll should render but NOT fire stale notice or start timer
  currentTasks = [
    {
      task_id: "tr_old",
      direction: "upload",
      device_id: "dev-1",
      file_name: "old.zip",
      transport: "lan",
      state: "completed",
      bytes_done: 1024,
      bytes_total: 1024,
      chunks_done: 0,
      chunks_total: 0,
      transfer_status: "received",
      received_count: 0,
      error: null,
    },
  ];
  await ctx.pollRelayTransfers();
  assert.equal(dom["#relay-transfers-wrap"].hidden, false);
  assert.equal(notices.length, 0, "初始化读到的历史终态任务不应重复弹窗");
  assert.equal(scheduledTimers.filter(t => !t.cleared).length, 0, "无运行中任务时不得启动轮询定时器");

  // 2. Active 2 GiB WebDAV upload + indeterminate download poll
  currentTasks = [
    {
      task_id: "tr_big",
      direction: "upload",
      device_id: "dev-2",
      file_name: "archive.tar.zst",
      transport: "webdav",
      state: "running",
      bytes_done: 128 * 1024 * 1024,
      bytes_total: 2 * 1024 * 1024 * 1024,
      chunks_done: 16,
      chunks_total: 256,
      transfer_status: null,
      received_count: 0,
      error: null,
    },
    {
      task_id: "tr_dl",
      direction: "download",
      device_id: "",
      file_name: "",
      transport: "",
      state: "running",
      bytes_done: 0,
      bytes_total: 0,
      chunks_done: 0,
      chunks_total: 0,
      transfer_status: null,
      received_count: 0,
      error: null,
    },
  ];
  await ctx.pollRelayTransfers();
  const activeTimers = scheduledTimers.filter(t => !t.cleared);
  assert.equal(activeTimers.length, 1);
  assert.equal(activeTimers[0].ms, 500, "运行中任务应按 500ms 轮询");

  const rows = dom["#relay-transfers"].children;
  assert.equal(rows.length, 2);

  // Verify upload row details
  const uploadMeta = findAll(rows[0], el => el.className === "relay-transfer-meta")[0];
  assert.equal(uploadMeta.textContent, "128.0 MiB / 2.00 GiB (6%) · 分片 16/256");
  const uploadFill = findAll(rows[0], el => el.className.includes("relay-progress-fill"))[0];
  assert.equal(uploadFill.style.width, "6%");
  const uploadBadges = findAll(rows[0], el => el.tag === "span" && el.className.split(" ").includes("badge")).map(b => b.textContent);
  assert.deepEqual(uploadBadges, ["WebDAV 云端", "传输中"]);
  const uploadCancelBtn = findAll(rows[0], el => el.tag === "button" && el.textContent === "取消")[0];
  assert.ok(uploadCancelBtn, "running 任务应展示取消按钮");

  // Verify indeterminate download row details
  const dlFill = findAll(rows[1], el => el.className.includes("relay-progress-fill"))[0];
  assert.match(dlFill.className, /is-indeterminate/);
  const dlBadges = findAll(rows[1], el => el.tag === "span" && el.className.split(" ").includes("badge")).map(b => b.textContent);
  assert.deepEqual(dlBadges, ["准备传输", "传输中"]);

  // 3. Cancel upload task via button -> calls relay-transfer-cancel, refreshes, fires single cancel notice
  await uploadCancelBtn.onclick();
  const cancelCall = apiCalls.find(c => c.command === "relay-transfer-cancel");
  assert.deepEqual(JSON.parse(JSON.stringify(cancelCall)), {
    command: "relay-transfer-cancel",
    payload: { task_id: "tr_big" },
  });
  assert.deepEqual(notices.at(-1), { text: "已取消传输", tone: "ok" });
  const cancelledRowButtons = findAll(dom["#relay-transfers"].children[0], el => el.tag === "button");
  assert.equal(cancelledRowButtons.length, 0, "非 running 任务不得显示取消按钮");

  // 4. Download task finishes with 2 files -> calls loadStagedRelayFiles(true), fires notice once, stops polling
  currentTasks = [
    { ...currentTasks[0], state: "cancelled" },
    { ...currentTasks[1], state: "completed", transport: "lan", received_count: 2 },
  ];
  await ctx.pollRelayTransfers();
  assert.equal(stagedRefreshCount, 1);
  assert.deepEqual(notices.at(-1), { text: "新接收 2 个文件", tone: "ok" });
  assert.equal(scheduledTimers.filter(t => !t.cleared).length, 0, "全部任务结束后必须自动停止轮询");

  // Subsequent poll must NOT repeat notices
  const noticeCountAfterDone = notices.length;
  await ctx.pollRelayTransfers();
  assert.equal(notices.length, noticeCountAfterDone, "终态任务不得重复弹窗");

  // 5. Fast tasks registered via trackRelayTransferTask that complete before first poll
  ctx.trackRelayTransferTask("tr_fast_received");
  ctx.trackRelayTransferTask("tr_fast_delivered");
  ctx.trackRelayTransferTask("tr_fast_dl_empty");
  ctx.trackRelayTransferTask("tr_fast_failed");
  currentTasks = [
    {
      task_id: "tr_fast_received",
      direction: "upload",
      device_id: "dev-3",
      file_name: "lan.bin",
      transport: "lan",
      state: "completed",
      bytes_done: 2048,
      bytes_total: 2048,
      chunks_done: 0,
      chunks_total: 0,
      transfer_status: "received",
      received_count: 0,
      error: null,
    },
    {
      task_id: "tr_fast_delivered",
      direction: "upload",
      device_id: "dev-3",
      file_name: "notes.pdf",
      transport: "webdav",
      state: "completed",
      bytes_done: 4096,
      bytes_total: 4096,
      chunks_done: 1,
      chunks_total: 1,
      transfer_status: "delivered",
      received_count: 0,
      error: null,
    },
    {
      task_id: "tr_fast_dl_empty",
      direction: "download",
      device_id: "",
      file_name: "",
      transport: "webdav",
      state: "completed",
      bytes_done: 0,
      bytes_total: 0,
      chunks_done: 0,
      chunks_total: 0,
      transfer_status: null,
      received_count: 0,
      error: null,
    },
    {
      task_id: "tr_fast_failed",
      direction: "upload",
      device_id: "dev-3",
      file_name: "broken.bin",
      transport: "lan",
      state: "failed",
      bytes_done: 0,
      bytes_total: 1024,
      chunks_done: 0,
      chunks_total: 0,
      transfer_status: null,
      received_count: 0,
      error: "连接超时",
    },
  ];
  await ctx.pollRelayTransfers();
  assert.deepEqual(notices.slice(-4), [
    { text: "对方已接收（局域网直连）", tone: "ok" },
    { text: "已投递至云端收件箱，对方上线后自动接收", tone: "ok" },
    { text: "暂无新收件", tone: "ok" },
    { text: "传输失败：连接超时", tone: "error" },
  ]);
  assert.equal(
    dom["#relay-transfers"].children.length,
    3,
    "已完成且无文件的空检查任务不应渲染为传输卡片"
  );
  assert.equal(dom["#relay-transfers-count"].textContent, "3");
  assert.equal(stagedRefreshCount, 2);

  // 5b. Only empty check completed task -> hides #relay-transfers-wrap, count = 0, still fires single "暂无新收件"
  ctx.trackRelayTransferTask("tr_only_empty_check");
  currentTasks = [
    {
      task_id: "tr_only_empty_check",
      direction: "download",
      device_id: "",
      file_name: "",
      transport: "webdav",
      state: "completed",
      bytes_done: 0,
      bytes_total: 0,
      chunks_done: 0,
      chunks_total: 0,
      transfer_status: null,
      received_count: 0,
      error: null,
    },
  ];
  const beforeEmptyNoticeCount = notices.length;
  await ctx.pollRelayTransfers();
  assert.equal(dom["#relay-transfers-wrap"].hidden, true, "过滤后无任务时应隐藏传输任务区");
  assert.equal(dom["#relay-transfers-count"].textContent, "0");
  assert.equal(dom["#relay-transfers"].children.length, 0);
  assert.equal(notices.length, beforeEmptyNoticeCount + 1);
  assert.deepEqual(notices.at(-1), { text: "暂无新收件", tone: "ok" });
  // Repeated poll does not re-notify
  await ctx.pollRelayTransfers();
  assert.equal(notices.length, beforeEmptyNoticeCount + 1, "空检查终态不得重复弹窗");

  // 6. Empty task list hides #relay-transfers-wrap
  currentTasks = [];
  await ctx.pollRelayTransfers();
  assert.equal(dom["#relay-transfers-wrap"].hidden, true);

  // 7. Transient status poll failure retries with backoff instead of permanently halting polling
  let failOnce = true;
  const origApi = ctx.api;
  ctx.api = async (cmd, payload) => {
    if (cmd === "relay-transfer-status" && failOnce) {
      failOnce = false;
      throw new Error("transient ipc error");
    }
    return origApi(cmd, payload);
  };
  ctx.trackRelayTransferTask("tr_retry_1");
  currentTasks = [
    {
      task_id: "tr_retry_1",
      direction: "upload",
      device_id: "dev-9",
      file_name: "big.bin",
      transport: "webdav",
      state: "completed",
      bytes_done: 1024,
      bytes_total: 1024,
      chunks_done: 1,
      chunks_total: 1,
      transfer_status: "delivered",
      received_count: 0,
      error: null,
    },
  ];
  await ctx.pollRelayTransfers();
  const activeRetryTimers = scheduledTimers.filter(t => !t.cleared);
  assert.equal(activeRetryTimers.length, 1, "单次轮询失败后应对活跃任务安排退避重试");
  assert.equal(activeRetryTimers[0].ms, 1500);
  activeRetryTimers[0].cleared = true;
  activeRetryTimers[0].fn();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(scheduledTimers.filter(t => !t.cleared).length, 0, "恢复并完成后应停止轮询");
  assert.deepEqual(notices.at(-1), {
    text: "已投递至云端收件箱，对方上线后自动接收",
    tone: "ok",
  });

  // 8. Stale empty status response must NOT drop a newly tracked task, even if the queued poll fails once
  let releaseStale;
  let staleStage = 0;
  ctx.api = async (cmd, payload) => {
    if (cmd === "relay-transfer-status") {
      staleStage += 1;
      if (staleStage === 1) {
        return new Promise(resolve => {
          releaseStale = () => resolve({ tasks: [] });
        });
      }
      if (staleStage === 2) {
        throw new Error("transient ipc error on queued poll");
      }
      return { tasks: currentTasks };
    }
    return origApi(cmd, payload);
  };
  currentTasks = [
    {
      task_id: "tr_raced_1",
      direction: "upload",
      device_id: "dev-10",
      file_name: "race.apk",
      transport: "webdav",
      state: "completed",
      bytes_done: 2048,
      bytes_total: 2048,
      chunks_done: 1,
      chunks_total: 1,
      transfer_status: "delivered",
      received_count: 0,
      error: null,
    },
  ];
  const stalePoll = ctx.pollRelayTransfers();
  // While the old status poll is in flight, a new task starts and queues a follow-up poll
  ctx.trackRelayTransferTask("tr_raced_1");
  ctx.pollRelayTransfers();
  releaseStale();
  await stalePoll;
  await new Promise(resolve => setImmediate(resolve));
  const retryAfterRace = scheduledTimers.filter(t => !t.cleared);
  assert.equal(retryAfterRace.length, 1, "迟到空响应后排队查询失败一次，仍应对新任务安排退避重试");
  assert.equal(retryAfterRace[0].ms, 1500);
  retryAfterRace[0].cleared = true;
  retryAfterRace[0].fn();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(scheduledTimers.filter(t => !t.cleared).length, 0);
  assert.deepEqual(notices.at(-1), {
    text: "已投递至云端收件箱，对方上线后自动接收",
    tone: "ok",
  });
});

test("本机设备标识栏、平台映射、短 ID 格式化与对端设备移除链路正确", async () => {
  const relayDeviceSlice = uiSrc.slice(
    uiSrc.indexOf("function relayPlatformLabel("),
    uiSrc.indexOf("// Mouse wheel horizontal scrolling for device strip"),
  );

  function makeEl(tag = "div", id = "") {
    return {
      tag,
      id,
      type: "",
      textContent: "",
      title: "",
      hidden: false,
      disabled: false,
      className: "",
      dataset: {},
      children: [],
      append(...nodes) { this.children.push(...nodes); },
      replaceChildren(...nodes) { this.children = [...nodes]; },
    };
  }

  function findAll(root, pred, out = []) {
    if (!root) return out;
    if (pred(root)) out.push(root);
    for (const ch of root.children || []) findAll(ch, pred, out);
    return out;
  }

  const dom = {
    "#relay-local-device": makeEl("div", "relay-local-device"),
    "#devices": makeEl("ul", "devices"),
    "#devices-empty": makeEl("div", "devices-empty"),
    '[data-action="relay-sync-devices"]': makeEl("button", "relay-sync-btn"),
  };
  dom["#relay-local-device"].hidden = true;

  const apiCalls = [];
  const notices = [];
  let peerList = [
    {
      device_id: "android-1234567890",
      device_name: "Pixel 9",
      platform: "android",
      lan_online: true,
      wan_online: false,
    },
    {
      device_id: "win-88",
      device_name: "Work PC",
      platform: "windows",
      lan_online: false,
      wan_online: true,
    },
  ];

  const ctx = vm.createContext({
    document: { createElement: tag => makeEl(tag) },
    $: s => dom[s] || null,
    invoke: async () => ({}),
    refreshingDevices: false,
    isOnlineBlocked: () => false,
    syncOfflineUi: () => {},
    run: fn => fn(),
    setNotice: (text, tone) => notices.push({ text, tone }),
    trackRelayTransferTask: () => {},
    pollRelayTransfers: async () => {},
    api: async (command, payload) => {
      apiCalls.push({ command, payload });
      if (command === "relay-local-device") {
        return {
          device_id: "  linux-abcdef9999  ",
          device_name: "ThinkPad",
          platform: "linux",
        };
      }
      if (command === "relay-sync-devices" || command === "relay-devices-mru") {
        return peerList;
      }
      if (command === "relay-remove-device") {
        peerList = peerList.filter(d => d.device_id !== payload.device_id);
        return { removed: true };
      }
      return {};
    },
  });

  vm.runInContext(relayDeviceSlice, ctx);

  // 1. Platform label mapping
  assert.equal(ctx.relayPlatformLabel("linux"), "Linux");
  assert.equal(ctx.relayPlatformLabel("ANDROID"), "Android");
  assert.equal(ctx.relayPlatformLabel("windows"), "Windows");
  assert.equal(ctx.relayPlatformLabel("macOS"), "macOS");
  assert.equal(ctx.relayPlatformLabel("mobile"), "手机");
  assert.equal(ctx.relayPlatformLabel("phone"), "手机");
  assert.equal(ctx.relayPlatformLabel("desktop"), "桌面");
  assert.equal(ctx.relayPlatformLabel(""), "设备");
  assert.equal(ctx.relayPlatformLabel("unknown-os"), "设备");

  // 2. Short ID formatting
  assert.equal(ctx.formatShortDeviceId("  abcdef123456  "), "abcdef12");
  assert.equal(ctx.formatShortDeviceId("  abc123  "), "abc123");
  assert.equal(ctx.formatShortDeviceId("12345678"), "12345678");
  assert.equal(ctx.formatShortDeviceId(""), "");

  // 3. Load local device & refresh peer devices
  await ctx.refreshRelayDevices(false);
  assert.equal(dom["#relay-local-device"].hidden, false);
  assert.equal(dom["#relay-local-device"].textContent, "本机：ThinkPad · Linux · ID linux-ab");
  assert.equal(dom["#devices"].children.length, 2);

  const firstCard = dom["#devices"].children[0];
  const firstPlatform = findAll(firstCard, el => el.className === "device-platform")[0];
  const firstSub = findAll(firstCard, el => el.className === "device-sub")[0];
  assert.equal(firstPlatform.textContent, "Android");
  assert.equal(firstSub.textContent, "同网局域网直连 · ID android-");
  assert.equal(firstSub.title, "android-1234567890");

  const secondCard = dom["#devices"].children[1];
  const secondPlatform = findAll(secondCard, el => el.className === "device-platform")[0];
  const secondSub = findAll(secondCard, el => el.className === "device-sub")[0];
  assert.equal(secondPlatform.textContent, "Windows");
  assert.equal(secondSub.textContent, "云端可投递 · ID win-88");
  assert.equal(secondSub.title, "win-88");

  // 4. Remove stale peer device (must refresh via relay-devices-mru, not relay-sync-devices)
  const syncCountBeforeRemove = apiCalls.filter(c => c.command === "relay-sync-devices").length;
  const removeBtn = findAll(firstCard, el => el.tag === "button" && el.textContent === "移除")[0];
  assert.ok(removeBtn, "设备卡片应提供移除按钮");
  await removeBtn.onclick();
  const removeCall = apiCalls.find(c => c.command === "relay-remove-device");
  assert.deepEqual(JSON.parse(JSON.stringify(removeCall)), {
    command: "relay-remove-device",
    payload: { device_id: "android-1234567890" },
  });
  assert.equal(
    apiCalls.filter(c => c.command === "relay-sync-devices").length,
    syncCountBeforeRemove,
    "移除设备后不应立即触发云端重同步以免旧名片闪回",
  );
  assert.equal(dom["#devices"].children.length, 1, "移除后应立即刷新设备列表");
  assert.deepEqual(notices.at(-1), { text: "已移除设备", tone: "ok" });
});
