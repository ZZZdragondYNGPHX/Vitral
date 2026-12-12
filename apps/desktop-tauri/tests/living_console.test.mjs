import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const uiSrc = readFileSync(new URL("../src/ui.js", import.meta.url), "utf8");
const recorderSrc = readFileSync(new URL("../src/recorder.js", import.meta.url), "utf8");
const indexHtml = readFileSync(new URL("../src/index.html", import.meta.url), "utf8");
const styleCss = readFileSync(new URL("../src/style.css", import.meta.url), "utf8");
const recorderHtml = readFileSync(new URL("../src/recorder.html", import.meta.url), "utf8");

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
    "relay-poll-staged",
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
    updateScopeControls: () => {},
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
  vm.runInContext(contBlock, ctx);

  await ctx.loadContinuumState(true);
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
