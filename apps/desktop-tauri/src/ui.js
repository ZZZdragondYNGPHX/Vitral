const $ = s => document.querySelector(s);
const all = s => [...document.querySelectorAll(s)];
const invoke = window.__TAURI__?.core.invoke;
const CLOUD_SETTINGS = new Set(["koofr_endpoint", "koofr_username", "koofr_password", "sync_key"]);
const CLOUD_ACTIONS = new Set(["sync-now", "sync-status", "storage", "restore-from-koofr"]);

const ACTION_DESCRIPTIONS = {
  toggle_language: "在中文输入与输入法内英文模式间快速切换",
  settings: "快速唤起 Vitral 桌面管理中心",
  clipboard: "原地展开剪贴板悬浮历史与置顶收藏",
  lookup: "打开单字手写查音板，显示带声调全拼与小鹤码",
  handwriting: "打开连续手写板，支持原位叠写与上下文纠偏",
  retroactive_fix: "句尾免挪光标原位纠错，补一点线索就地替换错字",
  continuum_assist: "唤起已授权手机的无线麦、手写板、OCR 或草稿接力",
};

const read = input =>
  input.type === "checkbox"
    ? input.checked
    : input.type === "range" || input.type === "number" || input.name === "frecency_half_life_sec"
      ? String(input.value || "").trim() === ""
        ? null
        : Number(input.value)
      : input.value;

let saved = {};
const pendingScopes = new Map();
function isScopePending(scope) {
  return (pendingScopes.get(scope) || 0) > 0;
}
function hasAnyPending() {
  return pendingScopes.size > 0;
}
function beginScope(scope) {
  pendingScopes.set(scope, (pendingScopes.get(scope) || 0) + 1);
  if (typeof syncScopeControls === "function") syncScopeControls(scope);
}
function endScope(scope) {
  const next = (pendingScopes.get(scope) || 1) - 1;
  if (next <= 0) pendingScopes.delete(scope);
  else pendingScopes.set(scope, next);
  if (typeof syncScopeControls === "function") syncScopeControls(scope);
}
let saving = false;
let savePending = false;
let saveSuccessSeq = 0;
let mutationEpoch = 0;
let pollSeq = 0;
let saveInFlight = null;
let engineConnected = false;
let livePureOffline = null;
let editSeq = 0;
let dirty = false;
const dirtyFields = new Set();
const fieldEditSeq = new Map();
let firstSettings = true;
let recordingShortcut = null;
let clipboardEntries = [];
let clipboardCapacity = 50;
let clipboardLoaded = false;
let clipboardPaused = false;
let clipboardMediaStats = null;
let clipFilter = "all";
let clipGroupFilter = "";
const clipImageCache = new Map();
const clipImageInFlight = new Map();
let lightboxItem = null;
let lightboxTriggerEl = null;
let selectedClipIds = [];
let lanFriends = [];
let confirmClearTimer = null;
let confirmHabitsTimer = null;
let recorderActive = false;
let recordTimer = null;
let recordRmsTimer = null;
let recordSmoothedRms = 0;
let recordStartedAt = 0;
let modelsState = null;
let modelsLoaded = false;
let modelsPollTimer = null;
let activeDownloads = new Set();
const modelCheckingIds = new Set();
let confirmDeleteModel = { id: null, timer: null };
let memoryState = null;
let memoryScopeFilter = "all";
let templatesList = [];
let editingTemplateId = "";
let continuumState = null;
let continuumChallengeTimer = null;
let continuumTicketTimer = null;
let continuumActiveTicket = null;
let continuumDraftEvents = [];
let lastSyncSecurityLevel = null;
let sandboxTimer = null;
let sandboxSeq = 0;
let sandboxActiveClue = "";
let sandboxRetroMode = false;

function setNotice(text, tone = "idle") {
  $("#notice").textContent = text;
  $("#save-bar").dataset.tone = text ? tone : "idle";
}

function readFieldCurrent(field) {
  if (field === "fuzzy_pinyin_pairs") {
    return JSON.stringify(
      all("[data-fuzzy-pair]")
        .filter(box => box.checked)
        .map(box => box.dataset.fuzzyPair)
        .sort()
    );
  }
  if (field === "privacy_apps") {
    return JSON.stringify(splitTags($("#privacy-apps-input")?.value || ""));
  }
  if (field === "clipboard_excluded_apps") {
    return JSON.stringify(splitExcludedApps($("#clip-excluded-apps-input")?.value || ""));
  }
  if (field === "clipboard_lan_friends") {
    return JSON.stringify(lanFriends);
  }
  if (field === "shortcuts") {
    return JSON.stringify(readShortcuts());
  }
  const el = $(`main [name="${field}"]`);
  if (!el) return undefined;
  if (el.type === "password") return el.value || "";
  return JSON.stringify(read(el));
}

function readSavedComparable(settings, field) {
  if (!settings || typeof settings !== "object") return undefined;
  if (field === "fuzzy_pinyin_pairs") {
    return JSON.stringify(
      (Array.isArray(settings.fuzzy_pinyin_pairs) ? [...settings.fuzzy_pinyin_pairs] : []).sort()
    );
  }
  if (field === "privacy_apps") {
    return JSON.stringify(Array.isArray(settings.privacy_apps) ? settings.privacy_apps : []);
  }
  if (field === "clipboard_excluded_apps") {
    return JSON.stringify(
      Array.isArray(settings.clipboard_excluded_apps) ? settings.clipboard_excluded_apps : []
    );
  }
  if (field === "clipboard_lan_friends") {
    return JSON.stringify(
      Array.isArray(settings.clipboard_lan_friends) ? settings.clipboard_lan_friends : []
    );
  }
  if (field === "shortcuts") {
    const list = Array.isArray(settings.shortcuts) ? settings.shortcuts : [];
    const rows = all("[data-shortcut]");
    if (rows.length) {
      return JSON.stringify(
        rows.map(row => {
          const found = list.find(r => r.action === row.dataset.shortcut);
          return {
            action: row.dataset.shortcut,
            key: found?.key || "",
            text: String(found?.text || "").trim().toLowerCase(),
          };
        })
      );
    }
    return JSON.stringify(
      list.map(row => ({
        action: row.action,
        key: row.key || "",
        text: String(row.text || "").trim().toLowerCase(),
      }))
    );
  }
  const el = $(`main [name="${field}"]`);
  if (!el) return undefined;
  if (el.type === "password") return "";
  if (el.type === "checkbox") {
    return JSON.stringify(
      settings[field] != null ? Boolean(settings[field]) : Boolean(el.defaultChecked)
    );
  }
  if (el.type === "range" || el.type === "number" || field === "frecency_half_life_sec") {
    const fallback =
      el.tagName === "SELECT"
        ? Array.from(el.options || []).find(o => o.defaultSelected)?.value ??
          el.options?.[0]?.value ??
          604800
        : el.defaultValue || 0;
    return JSON.stringify(
      settings[field] != null ? Number(settings[field]) : Number(fallback)
    );
  }
  if (el.tagName === "SELECT") {
    const fallback =
      Array.from(el.options || []).find(o => o.defaultSelected)?.value ??
      el.options?.[0]?.value ??
      "";
    return JSON.stringify(
      settings[field] != null ? String(settings[field]) : String(fallback)
    );
  }
  return JSON.stringify(
    settings[field] != null ? String(settings[field]) : field === "koofr_endpoint" ? "" : String(el.defaultValue || "")
  );
}

function pruneRevertedDirtyFields(settings) {
  for (const field of [...dirtyFields]) {
    const cur = readFieldCurrent(field);
    const persisted = readSavedComparable(settings, field);
    if (cur !== undefined && persisted !== undefined && cur === persisted) {
      dirtyFields.delete(field);
    }
  }
  dirty = dirtyFields.size > 0;
}

function markDirty(...fields) {
  for (const field of fields) {
    if (typeof field !== "string" || !field) continue;
    fieldEditSeq.set(field, (fieldEditSeq.get(field) || 0) + 1);
    const cur = readFieldCurrent(field);
    const persisted = readSavedComparable(saved, field);
    if (!saving && cur !== undefined && persisted !== undefined && cur === persisted) {
      dirtyFields.delete(field);
    } else {
      dirtyFields.add(field);
    }
  }
  dirty = dirtyFields.size > 0;
  editSeq += 1;
  if (dirty) {
    setNotice("有未保存的更改", "dirty");
  } else if (!saving && !hasAnyPending()) {
    setNotice("", "idle");
  }
  if (typeof syncAppearanceApplyStatus === "function") syncAppearanceApplyStatus();
}

function formatBytes(bytes) {
  const n = Math.max(0, Number(bytes) || 0);
  if (n === 0) return "0 B";
  if (n < 1024) return `${Math.round(n)} B`;
  if (n < 1024 ** 2) return `${(n / 1024).toFixed(1)} KiB`;
  if (n < 1024 ** 3) return `${(n / 1024 ** 2).toFixed(1)} MiB`;
  return `${(n / 1024 ** 3).toFixed(2)} GiB`;
}

function formatTime(ms) {
  if (!ms) return "";
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return "";
  const now = new Date();
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate();
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return sameDay ? `${hh}:${mm}` : `${d.getMonth() + 1}/${d.getDate()} ${hh}:${mm}`;
}

function updateRangeFill(input) {
  const min = Number(input.min || 0);
  const max = Number(input.max || 100);
  const val = Number(input.value || 0);
  const pct = max > min ? ((val - min) / (max - min)) * 100 : 0;
  input.style.setProperty("--pct", `${pct}%`);
  const out = input.nextElementSibling;
  if (out) {
    out.value =
      input.name === "candidate_font_px"
        ? `${val} px`
        : input.name === "prediction_delay_ms"
          ? `${val} ms`
          : `${val} 条`;
  }
}

function syncSegmented(name, value) {
  const group = $(`.segmented[data-mirror="${name}"]`);
  if (!group) return;
  for (const btn of group.querySelectorAll("button")) {
    const selected = btn.dataset.val === String(value);
    btn.classList.toggle("is-selected", selected);
    btn.setAttribute("aria-pressed", String(selected));
  }
}

function effectiveEngineOffline() {
  const savedOffline = Boolean(saved.pure_offline);
  if (!engineConnected) return false;
  return typeof livePureOffline === "boolean" ? livePureOffline : savedOffline;
}

function isOnlineBlocked() {
  const offline = Boolean($("[name=pure_offline]")?.checked);
  const savedOffline = Boolean(saved.pure_offline);
  return offline || effectiveEngineOffline() || (savedOffline && !engineConnected);
}

function syncScopeControls(scope) {
  if (scope === "ai" || scope === "all") {
    const aiRunning = isScopePending("ai");
    all("[data-ai]").forEach(btn => {
      btn.disabled = aiRunning;
    });
    const customInput = $("#ai-custom-instruction");
    if (customInput) customInput.disabled = aiRunning;
  }
  if (scope === "sync" || scope === "all") {
    const syncRunning = isScopePending("sync");
    const onlineBlocked = isOnlineBlocked();
    for (const cmd of CLOUD_ACTIONS) {
      const btn = $(`[data-action="${cmd}"]`);
      if (btn) {
        btn.disabled = syncRunning || (btn.classList.contains("online") && onlineBlocked);
      }
    }
  }
  if (scope === "filebox" || scope === "all") {
    if (typeof syncFileBoxStatusUi === "function") syncFileBoxStatusUi();
  }
  if (scope === "continuum" || scope === "all") {
    const contRunning = isScopePending("continuum");
    const onlineBlocked = isOnlineBlocked();
    const chBtn = $("#btn-continuum-challenge");
    if (chBtn) chBtn.disabled = contRunning || onlineBlocked;
    const accBtn = $("#btn-continuum-accept");
    if (accBtn) accBtn.disabled = contRunning || onlineBlocked;
    const openBtn = $("#btn-continuum-open");
    if (openBtn) {
      const hasDevice = Boolean($("#cont-open-device")?.value);
      openBtn.disabled = contRunning || onlineBlocked || !hasDevice;
    }
    const pollBtn = $("#btn-continuum-poll");
    if (pollBtn) pollBtn.disabled = contRunning || onlineBlocked;
    const refBtn = $("#btn-continuum-refresh");
    if (refBtn) refBtn.disabled = contRunning;
    // Interrupt session buttons stay reachable!
  }
  if (scope === "memory" || scope === "all") {
    const memRunning = isScopePending("memory");
    for (const id of [
      "#btn-memory-refresh",
      "#btn-memory-set-project",
      "#btn-memory-clear-project",
      "#btn-memory-bind-app",
      "#btn-mem-term-save",
      "#btn-mem-fact-save",
      "#btn-mem-tone-save",
    ]) {
      const btn = $(id);
      if (btn) btn.disabled = memRunning;
    }
  }
  if (scope === "templates" || scope === "all") {
    const tplRunning = isScopePending("templates");
    for (const id of ["#btn-tpl-refresh", "#btn-tpl-save", "#btn-tpl-render"]) {
      const btn = $(id);
      if (btn) btn.disabled = tplRunning;
    }
  }
  if (scope === "models" && modelsLoaded) {
    renderModels();
  }
}

function syncAppearanceApplyStatus() {
  const savedEl = $("#status-saved-state");
  const coreEl = $("#status-core-state");
  const hostEl = $("#status-host-state");
  if (!savedEl || !coreEl || !hostEl) return;

  if (saving) {
    savedEl.textContent = "正在原子写入配置…";
  } else if (dirty) {
    savedEl.textContent = "有未保存更改（尚未落盘）";
  } else {
    savedEl.textContent = "配置已保存至本机 settings.json";
  }

  if (!invoke) {
    coreEl.textContent = "界面预览模式（未连接核心）";
  } else if (engineConnected) {
    coreEl.textContent = effectiveEngineOffline()
      ? "核心已热加载 · 纯离线模式"
      : "核心已连接并热加载最新配置";
  } else {
    coreEl.textContent = "核心尚未连接（下次启动时加载）";
  }

  const platform = String(saved.platform || "").toLowerCase();
  if (platform === "windows") {
    hostEl.textContent = "Windows TSF：候选字号与深浅磨砂主题由原生面板即时重绘生效";
  } else if (platform === "linux") {
    hostEl.textContent = "Linux Fcitx5：解码/行为即时生效；面板外观随 Fcitx5 主题及客户端渲染联动";
  } else {
    hostEl.textContent = "按平台输入法宿主渲染机制生效（字号与核心行为已同步）";
  }
}

function syncOfflineUi() {
  const toggle = $("[name=pure_offline]");
  if (!toggle) return;
  const offline = toggle.checked;
  const savedOffline = Boolean(saved.pure_offline);
  const effectiveOffline = effectiveEngineOffline();
  document.body.classList.toggle("is-offline", effectiveOffline);
  $("#mode-pill").hidden = !effectiveOffline;
  $("#offline-card").classList.toggle("is-offline", offline);
  const modelsOffline = $("#models-offline-hint");
  if (modelsOffline) modelsOffline.hidden = !effectiveOffline;
  const badge = $("#offline-badge");
  if (offline !== savedOffline) {
    badge.textContent = offline ? "待保存 · 将阻断网络" : "待保存 · 将恢复协同";
    badge.className = "badge is-warn";
  } else if (savedOffline && !engineConnected) {
    badge.textContent = "已保存 · 待服务启动生效";
    badge.className = "badge is-warn";
  } else {
    badge.textContent = effectiveOffline ? "网络已阻断" : "协同就绪";
    badge.className = `badge ${effectiveOffline ? "is-warn" : "is-ok"}`;
  }
  const blocked = isOnlineBlocked();
  all(".online").forEach(el => {
    if (el.closest("#filebox")) return;
    const scope =
      CLOUD_ACTIONS.has(el.dataset.action)
        ? "sync"
        : el.id?.startsWith("btn-continuum-")
          ? "continuum"
          : null;
    el.disabled = blocked || (scope ? isScopePending(scope) : false);
  });
  syncScopeControls("filebox");
}

function preview() {
  const mode = $("[name=theme]").value;
  const resolved =
    mode === "system"
      ? matchMedia("(prefers-color-scheme: dark)").matches
        ? "dark"
        : "light"
      : mode;
  document.documentElement.dataset.theme = resolved;

  $("#prediction-delay-range").closest(".row").hidden =
    $("[name=prediction_trigger_mode]").value !== "auto";
  const fontPx = Number($("[name=candidate_font_px]").value);
  document.documentElement.style.setProperty("--candidate-font", `${fontPx}px`);
  for (const input of all("input[type=range]")) updateRangeFill(input);

  all("[data-font-preset]").forEach(btn => {
    btn.classList.toggle("is-active", Number(btn.dataset.fontPreset) === fontPx);
  });

  const schema = $("[name=schema]").value;
  syncSegmented("schema", schema);
  syncSegmented("theme", mode);

  syncOfflineUi();
  syncAppearanceApplyStatus();
  if (modelsLoaded) renderModels();
}

function updateEngineStatus(connected) {
  engineConnected = Boolean(connected);
  if (!engineConnected) livePureOffline = null;
  const box = $("#engine-status");
  const text = box.querySelector(".status-text");
  const effectiveOffline = effectiveEngineOffline();
  if (!invoke) {
    box.dataset.state = "disconnected";
    text.textContent = "界面预览模式";
    return;
  }
  if (engineConnected) {
    box.dataset.state = effectiveOffline ? "offline" : "connected";
    text.textContent = effectiveOffline ? "输入服务运行中 · 纯离线" : "输入服务已连接";
  } else {
    box.dataset.state = "disconnected";
    text.textContent = "尚未检测到活动输入服务";
  }
  syncOfflineUi();
  syncAppearanceApplyStatus();
}

function applyFields(settings, skipFields = null) {
  saved = settings;
  clipboardCapacity = Number(settings.clipboard_ring_capacity || 50);

  for (const el of all("main [name]")) {
    if (skipFields?.has(el.name)) continue;
    if (el.type === "password") {
      el.value = "";
    } else if (settings[el.name] != null) {
      if (el.type === "checkbox") el.checked = Boolean(settings[el.name]);
      else el.value = String(settings[el.name]);
    } else if (el.type === "checkbox") {
      el.checked = Boolean(el.defaultChecked);
    } else if (el.tagName === "SELECT") {
      el.value =
        Array.from(el.options || []).find(o => o.defaultSelected)?.value ??
        el.options?.[0]?.value ??
        "";
    } else {
      el.value = String(el.defaultValue || "");
    }
  }

  for (const pill of all("[data-secret]")) {
    const present = Boolean(settings[pill.dataset.secret]);
    pill.hidden = !present;
    const input = pill.closest(".row")?.querySelector("input");
    if (input) {
      if (input.dataset.defaultPlaceholder === undefined) {
        input.dataset.defaultPlaceholder = input.placeholder || "";
      }
      input.placeholder = present
        ? "已保存（留空保持不变）"
        : input.dataset.defaultPlaceholder;
    }
  }

  const fuzzyGroup = $("#fuzzy-pairs-group");
  if (fuzzyGroup) {
    const enabled = skipFields?.has("fuzzy_pinyin")
      ? Boolean($("#fuzzy-pinyin-toggle")?.checked)
      : Boolean(settings.fuzzy_pinyin);
    fuzzyGroup.hidden = !enabled;
    if (!skipFields?.has("fuzzy_pinyin_pairs")) {
      const selected = new Set(Array.isArray(settings.fuzzy_pinyin_pairs) ? settings.fuzzy_pinyin_pairs : []);
      for (const box of all("[data-fuzzy-pair]")) {
        box.checked = selected.has(box.dataset.fuzzyPair);
      }
    }
  }

  const privacyAppsInput = $("#privacy-apps-input");
  if (privacyAppsInput && !skipFields?.has("privacy_apps")) {
    privacyAppsInput.value = Array.isArray(settings.privacy_apps)
      ? settings.privacy_apps.join(", ")
      : "";
  }

  const clipExcludedInput = $("#clip-excluded-apps-input");
  if (clipExcludedInput && !skipFields?.has("clipboard_excluded_apps")) {
    clipExcludedInput.value = Array.isArray(settings.clipboard_excluded_apps)
      ? settings.clipboard_excluded_apps.join(", ")
      : "";
  }

  if (!skipFields?.has("clipboard_lan_friends")) {
    lanFriends = Array.isArray(settings.clipboard_lan_friends)
      ? [...settings.clipboard_lan_friends]
      : [];
    renderLanFriends();
  }

  let clipboardUiDirty = false;
  if (typeof settings.clipboard_paused === "boolean") {
    clipboardPaused = settings.clipboard_paused;
    if (clipboardMediaStats) clipboardMediaStats.paused = clipboardPaused;
    syncClipPauseUi();
    clipboardUiDirty = true;
  }
  if (clipboardMediaStats && settings.clipboard_media_quota_mb != null) {
    clipboardMediaStats.quota_bytes = Number(settings.clipboard_media_quota_mb) * 1024 * 1024;
    clipboardUiDirty = true;
  }
  if (clipboardUiDirty && clipboardLoaded) {
    renderClipboard();
  }

  if (!skipFields?.has("shortcuts") && !recordingShortcut) {
    renderShortcuts(settings);
  }
  preview();
}

function apply(settings) {
  dirtyFields.clear();
  fieldEditSeq.clear();
  dirty = false;
  applyFields(settings, null);

  if (firstSettings) {
    firstSettings = false;
    if (settings.launch_page === "library") {
      switchTab("library");
    } else if (settings.launch_page === "filebox" || settings.launch_page === "inbox") {
      switchTab("filebox", { autoRefresh: true });
    }
  }
}

function applyCleanFields(settings) {
  pruneRevertedDirtyFields(settings);
  applyFields(settings, dirtyFields);
  dirty = dirtyFields.size > 0;
}

async function api(command, payload = {}) {
  try {
    const res = await invoke("engine", { command, payload });
    if (command === "is-pure-offline" && typeof res?.pure_offline === "boolean") {
      livePureOffline = res.pure_offline;
    }
    if (!engineConnected) updateEngineStatus(true);
    return res;
  } catch (err) {
    await pollEngineHealth(true);
    throw err;
  }
}

async function run(
  fn,
  {
    scope = "general",
    silent = false,
    controls = [],
    allowConcurrent = false,
    busyText = "处理中…",
  } = {}
) {
  if (!allowConcurrent && isScopePending(scope)) return;
  if (!invoke) {
    setNotice("请在 Vitral 桌面应用中执行此操作", "error");
    return;
  }
  const lockedControls = [];
  for (const ctrl of controls) {
    if (ctrl && !ctrl.disabled) {
      ctrl.disabled = true;
      lockedControls.push(ctrl);
    }
  }
  beginScope(scope);
  if (!silent) setNotice(busyText, "busy");
  try {
    await fn();
  } catch (e) {
    setNotice(String(e), "error");
  } finally {
    for (const ctrl of lockedControls) {
      ctrl.disabled = false;
    }
    endScope(scope);
    syncOfflineUi();
    syncAppearanceApplyStatus();
  }
}

function switchTab(tabId, opts = {}) {
  all("nav button").forEach(item => {
    const active = item.dataset.tab === tabId;
    if (active) {
      item.setAttribute("aria-current", "page");
      $("h1").textContent = item.querySelector("span")?.textContent || item.textContent;
    } else {
      item.removeAttribute("aria-current");
    }
  });
  all("main section").forEach(s => (s.hidden = s.id !== tabId));
  if (!dirty && !hasAnyPending()) setNotice("");
  if (tabId === "library" && invoke) {
    if (!clipboardLoaded) loadClipboard(true);
    loadTemplates(true);
  }
  if (tabId === "filebox") {
    syncFileBoxStatusUi();
    if (invoke) {
      loadFileBoxDefaultDir();
      loadFileBoxList(true);
      pollFileBoxTransfers();
      api("sync-status").then(renderSyncHealth).catch(() => {});
      if (opts.autoRefresh) {
        refreshFileBox({ silent: true, force: true });
      }
    }
  } else if (fileboxTrackedRunning.size === 0) {
    stopFileBoxTransferPolling();
  }
  if (tabId === "memory" && invoke) {
    loadMemoryState(true);
  }
  if (tabId === "cloud" && invoke) {
    api("sync-status").then(renderSyncHealth).catch(() => {});
    loadContinuumState(true);
  }
  if (tabId === "models") {
    loadModels(true);
  }
  if (tabId === "tools" && invoke) {
    loadPrivacyAudit(true);
  }
}

all("nav button").forEach(b => (b.onclick = () => switchTab(b.dataset.tab)));

// ================= LIVING SANDBOX =================
const SEGMENT_KIND_LABELS = {
  pinyin: "拼音",
  english: "英文",
  identifier: "标识符",
  number: "数字",
  version: "版本号",
  url: "链接",
  file_path: "路径",
  math_expr: "算式",
  command: "命令",
  literal: "字面",
};

function renderSandboxOutput(input, data, { isRetro = false } = {}) {
  const preedit = $("#preview-preedit");
  const capsule = $("#preview-capsule");
  const segBox = $("#sandbox-segments");
  const clueBox = $("#sandbox-clues");
  const noteBox = $("#sandbox-result-note");
  if (!preedit || !capsule) return;

  const displayPreedit = data?.preedit?.text || input || "jr";
  preedit.replaceChildren(document.createTextNode(displayPreedit));
  const caret = document.createElement("span");
  caret.className = "caret";
  preedit.append(caret);

  if (segBox) {
    segBox.replaceChildren();
    const segs = Array.isArray(data?.segments) ? data.segments : [];
    segBox.hidden = segs.length === 0;
    for (const seg of segs) {
      const chip = document.createElement("span");
      chip.className = `sandbox-seg-chip${seg.lock_verbatim ? " is-locked" : ""}`;
      const k = document.createElement("small");
      k.textContent = SEGMENT_KIND_LABELS[seg.kind] || seg.kind;
      const raw = document.createElement("span");
      raw.textContent = seg.raw;
      chip.append(k, raw);
      if (seg.lock_verbatim) {
        const lock = document.createElement("small");
        lock.textContent = "锁定";
        chip.append(lock);
      }
      segBox.append(chip);
    }
  }

  if (clueBox) {
    clueBox.replaceChildren();
    const clues = Array.isArray(data?.clue_chips) ? data.clue_chips : [];
    clueBox.hidden = clues.length === 0;
    for (const chip of clues) {
      const btn = document.createElement("button");
      btn.type = "button";
      const active = sandboxActiveClue === chip.label;
      btn.className = `sandbox-clue-chip${active ? " is-active" : ""}`;
      btn.textContent = `${chip.label} (${chip.match_count})`;
      btn.title = chip.hint || `按偏旁「${chip.label}」收束候选`;
      btn.onclick = () => {
        sandboxActiveClue = active ? "" : chip.label;
        evaluateSandbox({ input: $("#sandbox-input")?.value || "", clue: sandboxActiveClue });
      };
      clueBox.append(btn);
    }
  }

  capsule.replaceChildren();
  const cands = Array.isArray(data?.candidates) ? data.candidates.slice(0, 6) : [];
  if (isRetro && data?.applied?.text) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "cand is-active";
    const num = document.createElement("small");
    num.textContent = "✓";
    btn.append(num, document.createTextNode(data.applied.text));
    capsule.append(btn);
  } else if (cands.length > 0) {
    cands.forEach((cand, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = `cand${idx === 0 ? " is-active" : ""}`;
      btn.dataset.idx = String(idx);
      const num = document.createElement("small");
      num.textContent = String(idx + 1);
      const text = cand.text || cand.label || cand.effect?.text || "";
      btn.append(num, document.createTextNode(text));
      const detail = cand.comment || cand.detail || cand.badge || "";
      if (detail) {
        const det = document.createElement("span");
        det.className = "cand-detail";
        det.textContent = detail;
        btn.append(det);
      }
      btn.onclick = () => {
        capsule.querySelectorAll(".cand").forEach(c => c.classList.toggle("is-active", c === btn));
      };
      capsule.append(btn);
    });
  } else {
    const fallback = document.createElement("button");
    fallback.type = "button";
    fallback.className = "cand is-active";
    fallback.textContent = input ? `原样直通：${input}` : "输入字符实时演练活句解码";
    capsule.append(fallback);
  }
  const nav = document.createElement("span");
  nav.className = "capsule-nav";
  nav.setAttribute("aria-hidden", "true");
  nav.innerHTML = "<span>‹</span><span>›</span>";
  capsule.append(nav);

  if (noteBox) {
    if (isRetro && data?.applied?.text) {
      noteBox.hidden = false;
      noteBox.textContent = `原位句尾回改成功：「${input}」→「${data.applied.text}」（仅替换目标字「言」→「妍」，其余字纹丝不动）`;
    } else if (sandboxActiveClue) {
      noteBox.hidden = false;
      noteBox.textContent = `已按偏旁线索「${sandboxActiveClue}」收束候选 · 再次点击芯片可取消收束`;
    } else if (data?._offlineDemoNote) {
      noteBox.hidden = false;
      noteBox.textContent = data._offlineDemoNote;
    } else {
      noteBox.hidden = true;
      noteBox.textContent = "";
    }
  }
}

function sandboxStaticFallback(input) {
  if (input === "yongRustchongxie") {
    return {
      preedit: { text: "yong Rust chongxie" },
      segments: [
        { kind: "pinyin", raw: "yong", lock_verbatim: false },
        { kind: "identifier", raw: "Rust", lock_verbatim: true },
        { kind: "pinyin", raw: "chongxie", lock_verbatim: false },
      ],
      candidates: [{ text: "用 Rust 重写" }, { text: "永 Rust 重写" }],
      _offlineDemoNote: "当前未连接输入核心，展示静态演练示意；连接核心后直连真实 sandbox-eval",
    };
  }
  if (input === "yan;nv") {
    return {
      preedit: { text: "yan;nv" },
      segments: [{ kind: "pinyin", raw: "yan;nv", lock_verbatim: false }],
      clue_chips: [{ label: "女", match_count: 14, hint: "女字旁" }],
      candidates: [{ text: "妍" }, { text: "嫣" }, { text: "嬿" }, { text: "姸" }],
      _offlineDemoNote: "当前未连接输入核心，展示偏旁收束示意；连接核心后直连真实 sandbox-eval",
    };
  }
  if (input.startsWith("=")) {
    return {
      preedit: { text: input },
      segments: [{ kind: "math_expr", raw: input, lock_verbatim: false }],
      candidates: [
        { label: "1394", detail: "计算结果" },
        { label: "1,394.00", detail: "千分位金额" },
        { label: "壹仟叁佰玖拾肆元整", detail: "财务大写" },
      ],
      _offlineDemoNote: "当前未连接输入核心，展示算力示意；连接核心后直连真实 sandbox-eval",
    };
  }
  if (input.startsWith("/camel")) {
    return {
      preedit: { text: input },
      segments: [{ kind: "command", raw: input, lock_verbatim: false }],
      candidates: [{ label: "helloWorld", detail: "camelCase 转换" }],
      _offlineDemoNote: "当前未连接输入核心，展示光标命令示意；连接核心后直连真实 sandbox-eval",
    };
  }
  return {
    preedit: { text: input || "jr" },
    segments: [],
    candidates: [{ text: "今日" }, { text: "近日" }, { text: "尽日" }],
    _offlineDemoNote: "连接输入服务后可对任意输入运行隔离 sandbox-eval",
  };
}

async function evaluateSandbox({
  input = $("#sandbox-input")?.value || "",
  schema = null,
  clue = "",
  query = null,
  replacement = null,
} = {}) {
  const trimmed = String(input || "").trim();
  const seq = ++sandboxSeq;
  if (!invoke || !engineConnected) {
    if (query && replacement) {
      renderSandboxOutput(
        trimmed,
        {
          applied: { text: trimmed.replace("言", replacement) },
          _offlineDemoNote: "连接输入核心后将实时执行隔离句尾回改",
        },
        { isRetro: true }
      );
      return;
    }
    renderSandboxOutput(trimmed, sandboxStaticFallback(trimmed));
    return;
  }
  const activeSchema = schema || ($("[name=schema]")?.value === "double_pinyin_flypy" && trimmed === "jr" ? "double_pinyin_flypy" : "rime_ice");
  const payload = { input: trimmed, schema: activeSchema };
  if (clue) payload.clue = clue;
  if (query) payload.query = query;
  if (replacement) payload.replacement = replacement;
  if (trimmed.startsWith("/camel ")) {
    payload.input = "/camel";
    payload.selection = trimmed.slice("/camel ".length).trim();
  }
  try {
    const res = await api("sandbox-eval", payload);
    if (seq !== sandboxSeq) return;
    renderSandboxOutput(trimmed, res, { isRetro: Boolean(query && replacement) });
  } catch (err) {
    if (seq !== sandboxSeq) return;
    renderSandboxOutput(trimmed, {
      ...sandboxStaticFallback(trimmed),
      _offlineDemoNote: `沙盒调用失败：${err}`,
    });
  }
}

all("[data-sandbox-preset]").forEach(btn => {
  btn.onclick = () => {
    sandboxRetroMode = false;
    sandboxActiveClue = "";
    all("[data-sandbox-preset], [data-sandbox-retro]").forEach(b =>
      b.classList.toggle("is-active", b === btn)
    );
    const val = btn.dataset.sandboxPreset || "";
    const inputEl = $("#sandbox-input");
    if (inputEl) inputEl.value = val;
    evaluateSandbox({ input: val, schema: btn.dataset.sandboxSchema || "rime_ice" });
  };
});

all("[data-sandbox-retro]").forEach(btn => {
  btn.onclick = () => {
    sandboxRetroMode = true;
    sandboxActiveClue = "";
    all("[data-sandbox-preset], [data-sandbox-retro]").forEach(b =>
      b.classList.toggle("is-active", b === btn)
    );
    const inputEl = $("#sandbox-input");
    if (inputEl) inputEl.value = "交给林言确认";
    evaluateSandbox({
      input: "交给林言确认",
      schema: "rime_ice",
      query: "yan",
      clue: "女",
      replacement: "妍",
    });
  };
});

$("#sandbox-input")?.addEventListener("input", () => {
  sandboxRetroMode = false;
  sandboxActiveClue = "";
  all("[data-sandbox-preset], [data-sandbox-retro]").forEach(b => b.classList.remove("is-active"));
  clearTimeout(sandboxTimer);
  sandboxTimer = setTimeout(() => {
    evaluateSandbox({ input: $("#sandbox-input")?.value || "" });
  }, 140);
});

$("#btn-sandbox-run")?.addEventListener("click", () => {
  evaluateSandbox({ input: $("#sandbox-input")?.value || "", clue: sandboxActiveClue });
});

// Segmented controls mirror hidden selects
all(".segmented").forEach(group => {
  const name = group.dataset.mirror;
  const select = $(`[name="${name}"]`);
  group.querySelectorAll("button").forEach(btn => {
    btn.onclick = () => {
      if (!select) return;
      select.value = btn.dataset.val;
      preview();
      markDirty(name);
    };
  });
});

// Font size presets
all("[data-font-preset]").forEach(btn => {
  btn.onclick = () => {
    const range = $("[name=candidate_font_px]");
    range.value = btn.dataset.fontPreset;
    preview();
    markDirty("candidate_font_px");
  };
});

all("main [name]").forEach(el => {
  el.oninput = () => {
    preview();
    markDirty(el.name);
  };
  el.onchange = () => {
    preview();
    markDirty(el.name);
  };
});

matchMedia("(prefers-color-scheme: dark)").addEventListener("change", preview);

all("[data-fuzzy-pair]").forEach(box => {
  box.onchange = () => markDirty("fuzzy_pinyin_pairs");
});
const fuzzyMaster = $("#fuzzy-pinyin-toggle");
if (fuzzyMaster) {
  fuzzyMaster.addEventListener("change", () => {
    const g = $("#fuzzy-pairs-group");
    if (g) g.hidden = !fuzzyMaster.checked;
  });
}

async function saveAll(onlyFields = null) {
  if (recordingShortcut) finishShortcut(null);
  const conflicts = !onlyFields || ["shortcuts", "prediction_shortcut", "prediction_enabled"].some(k => onlyFields.has(k))
    ? checkShortcutConflicts() : [];
  if (conflicts.length) {
    setNotice(conflicts[0], "error");
    return;
  }
  if (!invoke) {
    setNotice("请在 Vitral 桌面应用中执行此操作", "error");
    return;
  }
  if (saving) {
    if (onlyFields) {
      await saveInFlight;
      return saveAll(onlyFields);
    }
    savePending = true;
    return saveInFlight;
  }
  pruneRevertedDirtyFields(saved);
  if (![...dirtyFields].some(field => !onlyFields || onlyFields.has(field))) {
    if (!hasAnyPending()) setNotice("当前没有未保存的更改", "idle");
    return;
  }
  saving = true;
  beginScope("settings");
  mutationEpoch += 1;
  const saveBtn = $("#save");
  const saveLabel = saveBtn ? saveBtn.textContent : "";
  if (saveBtn) saveBtn.textContent = "保存中…";
  setNotice("保存中…", "busy");
  saveInFlight = (async () => {
    try {
      do {
        if (savePending) onlyFields = null;
        savePending = false;
        pruneRevertedDirtyFields(saved);
        const fieldsToSave = new Set([...dirtyFields].filter(field => !onlyFields || onlyFields.has(field)));
        if (fieldsToSave.size === 0) {
          if (!hasAnyPending()) setNotice("设置已保存", "ok");
          break;
        }
        const seqSnapshot = new Map();
        for (const f of fieldsToSave) {
          seqSnapshot.set(f, fieldEditSeq.get(f) || 0);
        }
        try {
          const patch = {};
          for (const el of all("main [name]")) {
            if (fieldsToSave.has(el.name) && !el.disabled && (el.type !== "password" || el.value)) {
              patch[el.name] = read(el);
            }
          }
          if (fieldsToSave.has("fuzzy_pinyin_pairs")) {
            patch.fuzzy_pinyin_pairs = all("[data-fuzzy-pair]")
              .filter(box => box.checked)
              .map(box => box.dataset.fuzzyPair);
          }
          const privacyAppsInput = $("#privacy-apps-input");
          if (fieldsToSave.has("privacy_apps") && privacyAppsInput) {
            patch.privacy_apps = splitTags(privacyAppsInput.value);
          }
          const clipExcludedInput = $("#clip-excluded-apps-input");
          if (fieldsToSave.has("clipboard_excluded_apps") && clipExcludedInput) {
            patch.clipboard_excluded_apps = splitExcludedApps(clipExcludedInput.value);
          }
          if (fieldsToSave.has("clipboard_lan_friends")) {
            patch.clipboard_lan_friends = [...lanFriends];
          }
          if (fieldsToSave.has("shortcuts")) {
            patch.shortcuts = readShortcuts();
          }
          const reply = await invoke("save_settings", { patch });
          mutationEpoch += 1;
          saveSuccessSeq += 1;
          for (const [f, seq] of seqSnapshot) {
            if ((fieldEditSeq.get(f) || 0) === seq) {
              dirtyFields.delete(f);
            }
          }
          pruneRevertedDirtyFields(reply.settings);
          dirty = dirtyFields.size > 0;
          saved = reply.settings;
          livePureOffline = reply.active ? Boolean(reply.settings.pure_offline) : null;
          updateEngineStatus(Boolean(reply.active));
          if (!savePending) {
            if (dirty) {
              applyCleanFields(reply.settings);
              updateEngineStatus(Boolean(reply.active));
              setNotice("上次保存已完成，检测到新改动尚未保存", "dirty");
            } else {
              apply(reply.settings);
              updateEngineStatus(Boolean(reply.active));
              setNotice(
                reply.active ? "设置已保存并实时应用" : "设置已保存，下次启用 Vitral 时生效",
                "ok"
              );
            }
          }
        } catch (e) {
          mutationEpoch += 1;
          pruneRevertedDirtyFields(saved);
          if (!savePending) setNotice(String(e), "error");
        }
      } while (savePending);
    } finally {
      saving = false;
      endScope("settings");
      saveInFlight = null;
      pruneRevertedDirtyFields(saved);
      if (saveBtn) saveBtn.textContent = saveLabel || "保存设置";
      preview();
    }
  })();
  return saveInFlight;
}

$("#save").onclick = () => saveAll();

async function prepareCloudAction() {
  const endpoint = $("#koofr-endpoint");
  if (!endpoint.value.trim() || !endpoint.checkValidity()) {
    endpoint.focus();
    throw new Error("请填写有效的 WebDAV 地址");
  }
  // A displayed default must be persisted before the engine can use it.
  markDirty("koofr_endpoint");
  await saveAll(CLOUD_SETTINGS);
  if ([...dirtyFields].some(field => CLOUD_SETTINGS.has(field))) {
    throw new Error("同步设置尚未保存成功，请重试");
  }
  if (!engineConnected) throw new Error("输入服务尚未连接，请稍后重试");
  const health = await api("sync-status");
  renderSyncHealth(health);
  if (health.pure_offline) throw new Error("纯离线模式已开启，云端同步已暂停");
  if (!health.cloud_configured) throw new Error("云端同步尚未配置，请填写 WebDAV 地址");
}

// Ctrl+S / Cmd+S shortcut, Esc closes lightbox & Tab focus trap inside aria-modal lightbox
window.addEventListener("keydown", e => {
  if (lightboxItem && !recordingShortcut) {
    if (e.key === "Escape") {
      e.preventDefault();
      closeImageLightbox();
      return;
    }
    if (e.key === "Tab") {
      const modal = $("#clip-lightbox");
      const focusables = getLightboxFocusables(modal);
      if (focusables.length > 0) {
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        const active = document.activeElement;
        if (e.shiftKey) {
          if (active === first || !modal.contains(active)) {
            e.preventDefault();
            last.focus();
          }
        } else if (active === last || !modal.contains(active)) {
          e.preventDefault();
          first.focus();
        }
      }
      return;
    }
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s" && !recordingShortcut) {
    e.preventDefault();
    saveAll();
  }
});

// ================= CLIPBOARD =================
function splitExcludedApps(raw) {
  const seen = new Set();
  const out = [];
  for (const part of String(raw || "").split(/[,，、;；\r\n]+/)) {
    const name = part.trim();
    if (name && !seen.has(name)) {
      seen.add(name);
      out.push(name);
    }
  }
  return out;
}

function normalizeLanFriendInput(raw) {
  const trimmed = String(raw || "").trim();
  if (!trimmed) throw new Error("请输入固定直连设备地址");
  const withScheme = trimmed.includes("://") ? trimmed : `http://${trimmed}`;
  let parsed;
  try {
    parsed = new URL(withScheme);
  } catch {
    throw new Error("直连地址格式无效，请输入如 192.168.1.20:53317");
  }
  if (
    parsed.protocol !== "http:" ||
    !parsed.hostname ||
    parsed.username ||
    parsed.password ||
    parsed.search ||
    parsed.hash ||
    (parsed.pathname !== "" && parsed.pathname !== "/")
  ) {
    throw new Error("直连地址仅支持 host:port 或 http://host:port");
  }
  const authority = (
    trimmed.includes("://") ? trimmed.split("://", 2)[1] : trimmed
  ).replace(/\/+$/, "");
  const hasPort = authority.startsWith("[")
    ? authority.includes("]:")
    : authority.includes(":");
  if (hasPort && !authority.slice(authority.lastIndexOf(":") + 1)) {
    throw new Error("直连地址端口格式无效");
  }
  const port = hasPort ? Number(parsed.port || 80) : 53317;
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error("直连地址端口应在 1–65535 之间");
  }
  return `http://${parsed.hostname}:${port}`;
}

function renderLanFriends() {
  const list = $("#lan-friends-list");
  const empty = $("#lan-friends-empty");
  if (!list) return;
  list.replaceChildren();
  if (empty) empty.hidden = lanFriends.length > 0;
  for (const addr of lanFriends) {
    const li = document.createElement("li");
    li.className = "friend-item";
    const span = document.createElement("span");
    span.className = "friend-url";
    span.textContent = addr;
    const removeBtn = document.createElement("button");
    removeBtn.type = "button";
    removeBtn.className = "btn-mini is-danger";
    removeBtn.textContent = "移除";
    removeBtn.setAttribute("aria-label", `移除直连设备 ${addr}`);
    removeBtn.onclick = () => {
      lanFriends = lanFriends.filter(item => item !== addr);
      renderLanFriends();
      markDirty("clipboard_lan_friends");
    };
    li.append(span, removeBtn);
    list.append(li);
  }
}

function addLanFriendFromInput() {
  const input = $("#lan-friend-input");
  if (!input) return;
  try {
    const normalized = normalizeLanFriendInput(input.value);
    if (lanFriends.includes(normalized)) {
      setNotice("该直连地址已在列表中", "idle");
      input.focus();
      return;
    }
    lanFriends = [...lanFriends, normalized];
    input.value = "";
    renderLanFriends();
    markDirty("clipboard_lan_friends");
  } catch (err) {
    setNotice(err.message || String(err), "error");
    input.focus();
  }
}

$("#btn-lan-friend-add")?.addEventListener("click", addLanFriendFromInput);
$("#lan-friend-input")?.addEventListener("keydown", e => {
  if (e.key === "Enter") {
    e.preventDefault();
    addLanFriendFromInput();
  }
});

function syncClipPauseUi() {
  const btn = $("#btn-clip-pause");
  const badge = $("#clip-paused-badge");
  if (btn) {
    btn.textContent = clipboardPaused ? "恢复同步" : "暂停同步";
    btn.classList.toggle("is-paused", clipboardPaused);
    btn.setAttribute("aria-pressed", String(clipboardPaused));
  }
  if (badge) {
    badge.hidden = !clipboardPaused;
  }
}

function formatMib(bytes) {
  const n = Number(bytes) || 0;
  return (n / (1024 * 1024)).toFixed(1);
}

async function loadClipboardMediaStats() {
  if (!invoke) return null;
  try {
    const stats = await api("clipboard-media-stats");
    clipboardMediaStats = stats;
    if (typeof stats?.paused === "boolean") {
      clipboardPaused = stats.paused;
      syncClipPauseUi();
    }
    renderClipboard();
    return stats;
  } catch {
    return null;
  }
}

async function loadClipboard(silent = false) {
  await run(
    async () => {
      const data = await api("clipboard-state");
      let stats = null;
      try {
        stats = await api("clipboard-media-stats");
      } catch {
        stats = null;
      }
      clipboardLoaded = true;
      clipboardCapacity = data.capacity || clipboardCapacity;
      clipboardEntries = data.ring || [];
      if (stats) {
        clipboardMediaStats = stats;
        if (typeof stats.paused === "boolean") {
          clipboardPaused = stats.paused;
        }
      }
      syncClipPauseUi();
      renderClipboard();
      if (!silent) {
        setNotice(clipboardEntries.length ? "已刷新剪贴板历史" : "剪贴板为空", "ok");
      }
    },
    { scope: "clipboard", silent }
  );
}

$("#btn-clip-pause")?.addEventListener("click", () =>
  run(
    async () => {
      const nextPaused = !clipboardPaused;
      const data = await api("clipboard-set-paused", { paused: nextPaused });
      clipboardPaused = nextPaused;
      if (clipboardMediaStats) clipboardMediaStats.paused = nextPaused;
      if (data?.ring) clipboardEntries = data.ring;
      syncClipPauseUi();
      renderClipboard();
      setNotice(nextPaused ? "已暂停剪贴板采集与同步" : "已恢复剪贴板同步", "ok");
    },
    { scope: "clipboard" }
  )
);

const CLIP_THUMB_CACHE_MAX_ITEMS = 120;
const CLIP_THUMB_CACHE_MAX_BYTES = 12 * 1024 * 1024;
const CLIP_THUMB_CACHE_MAX_ENTRY_CHARS = 512 * 1024;
const CLIP_MERGE_MAX_ITEMS = 64;
let clipImageCacheBytes = 0;
const clipOcrInFlight = new Set();
const clipEditDrafts = new Map();
let pendingEditFocus = null;
let restoredEditArea = null;

async function copyClipboardPlainText(text, okMessage) {
  if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
    setNotice("当前环境无法写入系统剪贴板", "error");
    return false;
  }
  try {
    await navigator.clipboard.writeText(String(text));
    setNotice(okMessage, "ok");
    return true;
  } catch (err) {
    setNotice(err?.message || String(err) || "无法写入系统剪贴板", "error");
    return false;
  }
}

function pruneSelectedClipIds() {
  const validIds = new Set(clipboardEntries.map(e => e.id));
  selectedClipIds = selectedClipIds.filter(id => validIds.has(id));
  for (const id of [...clipEditDrafts.keys()]) {
    if (!validIds.has(id)) clipEditDrafts.delete(id);
  }
}

function syncClipMergeBar() {
  const bar = $("#clip-merge-bar");
  const countEl = $("#clip-merge-count");
  const count = selectedClipIds.length;
  if (countEl) countEl.textContent = `已选 ${count} 项`;
  if (bar) bar.hidden = count < 2;
}

function getLightboxFocusables(modal) {
  if (!modal || typeof modal.querySelectorAll !== "function") return [];
  return [...modal.querySelectorAll("button, [href], input, select, textarea, [tabindex]:not([tabindex='-1'])")]
    .filter(el => !el.hidden && !el.disabled && el.offsetParent !== null);
}

const ENTITY_KIND_LABELS = {
  otp_code: "验证码",
  phone: "手机号",
  email: "邮箱",
  url: "链接",
  money: "金额",
  date: "日期",
  time: "时间",
  tracking_no: "快递单号",
  address: "地址",
  person_name: "姓名",
  postal_code: "邮编",
  ip_addr: "IP",
  uuid: "UUID",
  identifier: "标识符",
};

function renderEntityChips(container, entities) {
  if (!container) return;
  container.replaceChildren();
  const list = Array.isArray(entities) ? entities : [];
  if (!list.length) {
    const empty = document.createElement("span");
    empty.className = "help";
    empty.textContent = "未识别到验证码、手机号、邮箱、链接、金额或快递单号等结构化实体";
    container.append(empty);
    container.hidden = false;
    return;
  }
  for (const ent of list) {
    const chip = document.createElement("button");
    chip.type = "button";
    chip.className = `entity-chip${ent.sensitivity === "secret" ? " is-secret" : ""}`;
    const valueToCopy = String(ent.normalized || ent.original || "");
    const kindLabel = ent.label || ENTITY_KIND_LABELS[ent.kind] || ent.kind || "实体";
    const kindEl = document.createElement("span");
    kindEl.className = "entity-chip-kind";
    kindEl.textContent = kindLabel;
    const valEl = document.createElement("span");
    valEl.className = "entity-chip-val";
    valEl.textContent = valueToCopy;
    chip.title = `点击复制${kindLabel}：${valueToCopy}`;
    chip.append(kindEl, valEl);
    chip.onclick = async () => {
      const ok = await copyClipboardPlainText(valueToCopy, `已复制${kindLabel}：${valueToCopy}`);
      if (ok) {
        const old = kindEl.textContent;
        kindEl.textContent = "已复制";
        setTimeout(() => {
          kindEl.textContent = old;
        }, 1000);
      }
    };
    container.append(chip);
  }
  container.hidden = false;
}

function syncLightboxOcr(item) {
  const ocrBtn = $("#lightbox-ocr");
  const ocrBox = $("#lightbox-ocr-box");
  const ocrTextEl = $("#lightbox-ocr-text");
  const ocrCopyBtn = $("#lightbox-ocr-copy");
  const ocrEntitiesEl = $("#lightbox-ocr-entities");
  const media = item?.media || {};
  const hasLocalBlob = Boolean(media.blob_path);
  const ocrText = typeof media.ocr_text === "string" ? media.ocr_text : "";
  const hasOcrText = ocrText.trim().length > 0;
  const running = Boolean(item?.id && clipOcrInFlight.has(item.id));

  if (ocrBtn) {
    ocrBtn.hidden = !hasLocalBlob;
    ocrBtn.disabled = running;
    ocrBtn.textContent = running ? "识字中…" : "OCR 识字";
  }
  if (ocrBox) {
    ocrBox.hidden = !hasOcrText;
  }
  if (ocrTextEl) {
    ocrTextEl.textContent = hasOcrText ? ocrText : "";
  }
  if (ocrCopyBtn) {
    ocrCopyBtn.hidden = !hasOcrText;
  }
  if (ocrEntitiesEl) {
    ocrEntitiesEl.hidden = true;
    ocrEntitiesEl.replaceChildren();
    if (hasOcrText && item?.id && invoke) {
      const activeId = item.id;
      Promise.resolve(api("clipboard-entities", { id: activeId, text: ocrText }))
        .then(res => {
          if (lightboxItem?.id !== activeId) return;
          const ents = Array.isArray(res?.entities) ? res.entities : [];
          if (ents.length > 0) renderEntityChips(ocrEntitiesEl, ents);
        })
        .catch(() => {});
    }
  }
}

function syncOcrButtonsForId(id, triggerBtn = null) {
  const running = clipOcrInFlight.has(id);
  const label = running ? "识字中…" : "OCR 识字";
  if (triggerBtn && triggerBtn !== $("#lightbox-ocr")) {
    triggerBtn.disabled = running;
    triggerBtn.textContent = label;
  }
  if (typeof document !== "undefined" && typeof document.querySelectorAll === "function") {
    for (const btn of document.querySelectorAll("[data-clip-ocr-id]")) {
      if (btn.dataset.clipOcrId === id) {
        btn.disabled = running;
        btn.textContent = label;
      }
    }
  }
  if (lightboxItem?.id === id) {
    syncLightboxOcr(lightboxItem);
  }
}

async function runClipboardOcr(item, triggerBtn = null) {
  const targetId = item?.id;
  if (!targetId || clipOcrInFlight.has(targetId)) return;
  if (!invoke) {
    setNotice("请在 Vitral 桌面应用中执行此操作", "error");
    return;
  }
  clipOcrInFlight.add(targetId);
  if (typeof beginScope === "function") beginScope("ocr");
  syncOcrButtonsForId(targetId, triggerBtn);
  setNotice("正在识别图片文字…", "busy");
  try {
    const r = await api("clipboard-ocr-image", { id: targetId });
    clipOcrInFlight.delete(targetId);
    if (Array.isArray(r?.state?.ring)) {
      clipboardEntries = r.state.ring;
    }
    if (r?.state?.capacity) {
      clipboardCapacity = r.state.capacity;
    }
    const updated = clipboardEntries.find(e => e.id === targetId) || null;
    renderClipboard();
    if (lightboxItem?.id === targetId) {
      if (updated) lightboxItem = updated;
      syncLightboxOcr(lightboxItem);
    }
    setNotice("已识别图片文字", "ok");
  } catch (err) {
    clipOcrInFlight.delete(targetId);
    syncOcrButtonsForId(targetId, triggerBtn);
    if (triggerBtn?.isConnected === false) {
      renderClipboard();
    }
    setNotice(err?.message || String(err), "error");
  } finally {
    if (typeof endScope === "function") endScope("ocr");
  }
}

function loadClipboardImageDataUrl(path, { cache = true } = {}) {
  if (!path) return Promise.resolve(null);
  if (!invoke) return Promise.resolve(null);
  if (!cache) {
    return Promise.resolve(invoke("read_clipboard_image", { path }))
      .then(dataUrl =>
        typeof dataUrl === "string" && dataUrl.startsWith("data:image/") ? dataUrl : null
      )
      .catch(() => null);
  }
  if (clipImageCache.has(path)) {
    return Promise.resolve(clipImageCache.get(path));
  }
  if (clipImageInFlight.has(path)) {
    return clipImageInFlight.get(path);
  }
  const pending = Promise.resolve(invoke("read_clipboard_image", { path }))
    .then(dataUrl => {
      if (typeof dataUrl === "string" && dataUrl.startsWith("data:image/")) {
        if (dataUrl.length <= CLIP_THUMB_CACHE_MAX_ENTRY_CHARS) {
          while (
            clipImageCache.size > 0 &&
            (clipImageCache.size >= CLIP_THUMB_CACHE_MAX_ITEMS ||
              clipImageCacheBytes + dataUrl.length > CLIP_THUMB_CACHE_MAX_BYTES)
          ) {
            const oldestKey = clipImageCache.keys().next().value;
            if (oldestKey === undefined) break;
            const oldestVal = clipImageCache.get(oldestKey);
            clipImageCache.delete(oldestKey);
            clipImageCacheBytes = Math.max(0, clipImageCacheBytes - (oldestVal?.length || 0));
          }
          clipImageCache.set(path, dataUrl);
          clipImageCacheBytes += dataUrl.length;
        }
        return dataUrl;
      }
      return null;
    })
    .catch(() => null)
    .finally(() => {
      clipImageInFlight.delete(path);
    });
  clipImageInFlight.set(path, pending);
  return pending;
}

function closeImageLightbox() {
  lightboxItem = null;
  const modal = $("#clip-lightbox");
  if (modal) modal.hidden = true;
  const imgEl = $("#lightbox-img");
  if (imgEl) {
    imgEl.hidden = true;
    imgEl.removeAttribute("src");
  }
  const placeholderEl = $("#lightbox-placeholder");
  if (placeholderEl) {
    placeholderEl.hidden = true;
    placeholderEl.textContent = "";
  }
  syncLightboxOcr(null);
  const restoreTarget = typeof lightboxTriggerEl !== "undefined" ? lightboxTriggerEl : null;
  if (typeof lightboxTriggerEl !== "undefined") lightboxTriggerEl = null;
  if (
    restoreTarget &&
    restoreTarget.isConnected !== false &&
    typeof restoreTarget.focus === "function"
  ) {
    restoreTarget.focus();
  }
}

function openImageLightbox(item) {
  const modal = $("#clip-lightbox");
  if (!modal || !item || item.kind !== "image") return;
  const wasClosed = modal.hidden !== false;
  if (wasClosed && typeof lightboxTriggerEl !== "undefined" && typeof document !== "undefined") {
    lightboxTriggerEl = document.activeElement || null;
  }
  lightboxItem = item;
  const media = item.media || {};
  const titleEl = $("#lightbox-title");
  const imgEl = $("#lightbox-img");
  const placeholderEl = $("#lightbox-placeholder");
  const metaEl = $("#lightbox-meta");
  const copyBtn = $("#lightbox-copy");
  const saveBtn = $("#lightbox-save");
  const fetchBtn = $("#lightbox-fetch");

  if (titleEl) titleEl.textContent = media.source_name || "剪贴板图片预览";
  const metaParts = [];
  if (media.width && media.height) metaParts.push(`${media.width}×${media.height}`);
  if (media.byte_len != null) metaParts.push(formatBytes(media.byte_len));
  if (media.source_name) metaParts.push(`文件：${media.source_name}`);
  if (media.source_url) metaParts.push(`来源：${media.source_url}`);
  if (item.source_device) metaParts.push(item.source_device);
  const ts = formatTime(item.timestamp_ms);
  if (ts) metaParts.push(ts);
  if (metaEl) metaEl.textContent = metaParts.join(" · ");

  const hasLocalBlob = Boolean(media.blob_path);
  if (copyBtn) copyBtn.hidden = !hasLocalBlob;
  if (saveBtn) saveBtn.hidden = !hasLocalBlob;
  if (fetchBtn) fetchBtn.hidden = hasLocalBlob;
  syncLightboxOcr(item);

  const targetPath = media.blob_path || media.thumb_path || "";
  if (imgEl) {
    imgEl.hidden = true;
    imgEl.removeAttribute("src");
  }
  if (placeholderEl) {
    placeholderEl.hidden = false;
    placeholderEl.textContent = targetPath
      ? "正在加载高清原图…"
      : "仅同步了云端图片元数据，点击下方「下载原图」后即可预览高清大图";
  }
  modal.hidden = false;
  const closeBtn = $("#lightbox-close");
  if (closeBtn && typeof closeBtn.focus === "function") {
    closeBtn.focus();
  }

  if (targetPath) {
    const activeId = item.id;
    loadClipboardImageDataUrl(targetPath, { cache: false }).then(dataUrl => {
      if (lightboxItem?.id !== activeId) return;
      if (dataUrl && imgEl) {
        imgEl.src = dataUrl;
        imgEl.hidden = false;
        if (placeholderEl) placeholderEl.hidden = true;
      } else if (placeholderEl) {
        placeholderEl.textContent = "无法加载本地图片文件";
      }
    });
  }
}

all("[data-lightbox-close]").forEach(el => {
  el.addEventListener("click", closeImageLightbox);
});

$("#lightbox-ocr")?.addEventListener("click", () => {
  if (!lightboxItem) return;
  return runClipboardOcr(lightboxItem, $("#lightbox-ocr"));
});

$("#lightbox-ocr-copy")?.addEventListener("click", () => {
  const text = lightboxItem?.media?.ocr_text;
  if (!text || !String(text).trim()) return;
  return copyClipboardPlainText(text, "已复制识字文本");
});

$("#lightbox-copy")?.addEventListener("click", () => {
  if (!lightboxItem) return;
  const target = lightboxItem;
  run(
    async () => {
      await api("clipboard-promote", { id: target.id });
      setNotice("已复制图片到系统剪贴板", "ok");
    },
    { scope: "clipboard", controls: [$("#lightbox-copy")] }
  );
});

$("#lightbox-save")?.addEventListener("click", () => {
  if (!lightboxItem?.media?.sha256) return;
  const media = lightboxItem.media;
  run(
    async () => {
      const res = await invoke("save_clipboard_image_as", {
        sha256: media.sha256,
        defaultName: media.source_name || null,
      });
      if (res?.saved) setNotice(`已保存图片至 ${res.path}`, "ok");
      else setNotice("");
    },
    { scope: "clipboard", controls: [$("#lightbox-save")] }
  );
});

$("#lightbox-fetch")?.addEventListener("click", () => {
  if (!lightboxItem?.media?.sha256) return;
  const target = lightboxItem;
  run(
    async () => {
      const r = await api("clipboard-fetch-blob", { sha256: target.media.sha256 });
      target.media = {
        ...target.media,
        blob_path: r?.blob_path || target.media.blob_path,
        thumb_path: r?.thumb_path || target.media.thumb_path,
      };
      await loadClipboardMediaStats();
      renderClipboard();
      if (lightboxItem?.id === target.id) openImageLightbox(target);
      setNotice("已下载原图到本地", "ok");
    },
    { scope: "clipboard", controls: [$("#lightbox-fetch")] }
  );
});

function matchesClipFilters(item, query, filter, groupFilter) {
  const isImage = item.kind === "image";
  if (filter === "pinned" && !item.pinned) return false;
  if (filter === "image" && !isImage) return false;
  if (filter === "text" && isImage) return false;
  if (filter === "link" && (isImage || !/https?:\/\/\S+/i.test(item.content || ""))) {
    return false;
  }
  if (groupFilter && (item.group || "") !== groupFilter) return false;
  const q = String(query || "").trim().toLowerCase();
  if (!q) return true;
  return (
    String(item.content || "").toLowerCase().includes(q) ||
    String(item.shortcut_code || "").toLowerCase().includes(q) ||
    String(item.source_device || "").toLowerCase().includes(q) ||
    String(item.group || "").toLowerCase().includes(q) ||
    String(item.media?.source_name || "").toLowerCase().includes(q) ||
    String(item.media?.source_url || "").toLowerCase().includes(q) ||
    String(item.media?.ocr_text || "").toLowerCase().includes(q)
  );
}

function createClipRow(item) {
  const isImage = item.kind === "image";
  const isHtml = item.kind === "html";
  const media = isImage ? item.media || {} : null;
  const ocrText = isImage && typeof media.ocr_text === "string" ? media.ocr_text : "";
  const hasOcrText = ocrText.trim().length > 0;
  const isSelected = selectedClipIds.includes(item.id);
  const row = document.createElement("li");
  row.className = `clip-item${item.pinned ? " is-pinned" : ""}${isImage ? " is-image" : ""}${isSelected ? " is-selected" : ""}`;
  row.classList.toggle("is-selected", isSelected);

  const body = document.createElement("div");
  body.className = "clip-body";

  const meta = document.createElement("div");
  meta.className = "clip-meta";
  if (isHtml) {
    const htmlTag = document.createElement("span");
    htmlTag.className = "clip-kind-pill";
    htmlTag.textContent = "HTML";
    meta.append(htmlTag);
  }
  if (item.pinned && item.shortcut_code) {
    const codeTag = document.createElement("span");
    codeTag.className = "clip-code-pill";
    codeTag.textContent = item.shortcut_code;
    meta.append(codeTag);
  }
  if (item.group) {
    const groupTag = document.createElement("span");
    groupTag.className = "clip-group-pill";
    groupTag.textContent = item.group;
    meta.append(groupTag);
  }

  if (isImage) {
    const wrap = document.createElement("div");
    wrap.className = "clip-image-wrap";

    const thumbBtn = document.createElement("button");
    thumbBtn.type = "button";
    thumbBtn.className = "clip-thumb-btn";
    thumbBtn.setAttribute("aria-label", "查看高清大图");
    const placeholder = document.createElement("span");
    placeholder.className = "clip-thumb-placeholder";
    const previewPath = media.thumb_path || media.blob_path || "";
    placeholder.textContent = previewPath ? "加载中…" : "云端图片";
    thumbBtn.append(placeholder);
    thumbBtn.onclick = () => {
      if (typeof openImageLightbox === "function") openImageLightbox(item);
    };

    if (previewPath && typeof loadClipboardImageDataUrl === "function") {
      loadClipboardImageDataUrl(previewPath, { cache: Boolean(media.thumb_path) }).then(dataUrl => {
        if (!dataUrl || thumbBtn.isConnected === false) return;
        const img = document.createElement("img");
        img.className = "clip-thumb-img";
        img.src = dataUrl;
        img.alt = media.source_name || "剪贴板图片";
        if (typeof thumbBtn.replaceChildren === "function") {
          thumbBtn.replaceChildren(img);
        } else {
          thumbBtn.append(img);
        }
      });
    }

    const info = document.createElement("div");
    info.className = "clip-image-info";
    const title = document.createElement("div");
    title.className = "clip-text";
    title.textContent = media.source_name || item.content || "剪贴板图片";
    title.title = media.source_url || title.textContent;

    const bits = [];
    if (media.width && media.height) bits.push(`${media.width}×${media.height}`);
    if (media.byte_len != null && typeof formatBytes === "function") {
      bits.push(formatBytes(media.byte_len));
    }
    bits.push(media.blob_path ? "本地可用" : "仅云端");
    if (item.source_device) bits.push(item.source_device);
    const ts = formatTime(item.timestamp_ms);
    if (ts) bits.push(ts);
    const metaText = document.createElement("span");
    metaText.textContent = bits.join(" · ");
    meta.append(metaText);

    info.append(title, meta);
    if (hasOcrText) {
      const ocrPreview = document.createElement("div");
      ocrPreview.className = "clip-ocr-text";
      ocrPreview.textContent = ocrText;
      ocrPreview.title = ocrText;
      info.append(ocrPreview);
    }
    wrap.append(thumbBtn, info);
    body.append(wrap);
  } else {
    const content = String(item.content || "");
    const text = document.createElement("div");
    text.className = "clip-text";
    text.textContent = content.length > 420 ? `${content.slice(0, 420)}…` : content;
    text.title = content.length > 420 ? `${content.slice(0, 420)}…（共 ${content.length} 字符）` : content;

    const bits = [];
    if (item.source_device) bits.push(item.source_device);
    const ts = formatTime(item.timestamp_ms);
    if (ts) bits.push(ts);
    bits.push(`${content.length} 字符`);
    const metaText = document.createElement("span");
    metaText.textContent = bits.join(" · ");
    meta.append(metaText);
    body.append(text, meta);
  }

  const actions = document.createElement("div");
  actions.className = "clip-actions";

  // Keep shortcut code input as the first <input> in createClipRow for DOM/test consistency
  const code = document.createElement("input");
  code.className = "clip-code-input";
  code.placeholder = "简码";
  code.setAttribute("aria-label", "置顶简码");
  code.value = item.shortcut_code || "";
  code.spellcheck = false;

  const selectBox = document.createElement("input");
  selectBox.type = "checkbox";
  selectBox.className = "clip-select-box";
  selectBox.checked = isSelected;
  const selectPreview = isImage
    ? media.source_name || "图片"
    : String(item.content || "").trim().slice(0, 24) || "剪贴板条目";
  selectBox.setAttribute("aria-label", `选择剪贴板条目：${selectPreview}`);
  selectBox.onclick = e => {
    e?.stopPropagation?.();
  };
  selectBox.onchange = e => {
    e?.stopPropagation?.();
    if (selectBox.checked) {
      if (!selectedClipIds.includes(item.id)) {
        if (selectedClipIds.length >= CLIP_MERGE_MAX_ITEMS) {
          selectBox.checked = false;
          row.classList.toggle("is-selected", false);
          setNotice(`最多同时选择 ${CLIP_MERGE_MAX_ITEMS} 项进行合并复制`, "error");
          return;
        }
        selectedClipIds.push(item.id);
      }
    } else {
      selectedClipIds = selectedClipIds.filter(id => id !== item.id);
    }
    row.classList.toggle("is-selected", selectBox.checked);
    syncClipMergeBar();
  };

  const pinBtn = document.createElement("button");
  pinBtn.type = "button";
  pinBtn.className = "btn-mini";
  pinBtn.textContent = item.pinned ? "保存简码" : "置顶";
  pinBtn.onclick = () =>
    run(async () => {
      const rawCode = code.value.trim();
      if (rawCode && !/^[A-Za-z]{1,16}$/.test(rawCode)) {
        setNotice("简码请使用 1–16 位英文字母，不含数字、符号或空格", "error");
        code.focus();
        return;
      }
      const shortcutCode = rawCode.toLowerCase();
      code.value = shortcutCode;
      const r = await api("clipboard-pin", {
        id: item.id,
        shortcut_code: shortcutCode || null,
      });
      clipboardEntries = r.ring || [];
      renderClipboard();
      setNotice(item.pinned ? "已更新简码" : "已置顶收藏", "ok");
    });

  let groupEditor = null;
  const groupBtn = document.createElement("button");
  groupBtn.type = "button";
  groupBtn.className = "btn-mini";
  groupBtn.textContent = "分组";
  groupBtn.onclick = () => {
    if (groupEditor) {
      if (typeof groupEditor.remove === "function") groupEditor.remove();
      groupEditor = null;
      return;
    }
    groupEditor = document.createElement("div");
    groupEditor.className = "clip-group-editor";
    const rowEl = document.createElement("div");
    rowEl.className = "clip-group-row";
    const groupInput = document.createElement("input");
    groupInput.className = "clip-group-input";
    groupInput.placeholder = "输入分组名（留空清除）";
    groupInput.setAttribute("aria-label", "剪贴板分组名称");
    groupInput.value = item.group || "";

    const saveGroupBtn = document.createElement("button");
    saveGroupBtn.type = "button";
    saveGroupBtn.className = "btn-mini";
    saveGroupBtn.textContent = "保存分组";
    saveGroupBtn.onclick = () =>
      run(async () => {
        const nextGroup = groupInput.value.trim();
        if ([...nextGroup].length > 32) {
          setNotice("分组名称不能超过 32 个字符", "error");
          groupInput.focus();
          return;
        }
        const r = await api("clipboard-set-group", {
          id: item.id,
          group: nextGroup || null,
        });
        clipboardEntries = r.ring || [];
        renderClipboard();
        setNotice(nextGroup ? `已归入分组「${nextGroup}」` : "已清除分组", "ok");
      });

    const cancelGroupBtn = document.createElement("button");
    cancelGroupBtn.type = "button";
    cancelGroupBtn.className = "btn-mini";
    cancelGroupBtn.textContent = "取消";
    cancelGroupBtn.onclick = () => {
      if (groupEditor && typeof groupEditor.remove === "function") groupEditor.remove();
      groupEditor = null;
    };

    rowEl.append(groupInput, saveGroupBtn, cancelGroupBtn);
    groupEditor.append(rowEl);
    body.append(groupEditor);
    groupInput.focus();
  };

  if (isImage) {
    if (media.blob_path) {
      const copyImgBtn = document.createElement("button");
      copyImgBtn.type = "button";
      copyImgBtn.className = "btn-mini";
      copyImgBtn.textContent = "复制到剪贴板";
      copyImgBtn.onclick = () =>
        run(async () => {
          await api("clipboard-promote", { id: item.id });
          setNotice("已复制图片到系统剪贴板", "ok");
        });

      const ocrBtn = document.createElement("button");
      ocrBtn.type = "button";
      ocrBtn.className = "btn-mini";
      ocrBtn.dataset.clipOcrId = item.id;
      const ocrRunning = clipOcrInFlight.has(item.id);
      ocrBtn.textContent = ocrRunning ? "识字中…" : "OCR 识字";
      ocrBtn.disabled = ocrRunning;
      ocrBtn.onclick = () => runClipboardOcr(item, ocrBtn);

      const saveAsBtn = document.createElement("button");
      saveAsBtn.type = "button";
      saveAsBtn.className = "btn-mini";
      saveAsBtn.textContent = "另存为";
      saveAsBtn.onclick = () =>
        run(async () => {
          const res = await invoke("save_clipboard_image_as", {
            sha256: media.sha256,
            defaultName: media.source_name || null,
          });
          if (res?.saved) setNotice(`已保存图片至 ${res.path}`, "ok");
          else setNotice("");
        });
      actions.append(copyImgBtn, ocrBtn, saveAsBtn);
    } else {
      const fetchBtn = document.createElement("button");
      fetchBtn.type = "button";
      fetchBtn.className = "btn-mini";
      fetchBtn.textContent = "下载原图";
      fetchBtn.onclick = () =>
        run(async () => {
          const r = await api("clipboard-fetch-blob", { sha256: media.sha256 });
          item.media = {
            ...media,
            blob_path: r?.blob_path || media.blob_path,
            thumb_path: r?.thumb_path || media.thumb_path,
          };
          if (typeof loadClipboardMediaStats === "function") {
            await loadClipboardMediaStats();
          }
          renderClipboard();
          setNotice("已下载原图到本地", "ok");
        });
      actions.append(fetchBtn);
    }
    if (hasOcrText) {
      const copyOcrBtn = document.createElement("button");
      copyOcrBtn.type = "button";
      copyOcrBtn.className = "btn-mini";
      copyOcrBtn.textContent = "复制识字";
      copyOcrBtn.onclick = () => copyClipboardPlainText(ocrText, "已复制识字文本");

      let ocrEntityDrawer = null;
      const ocrEntityBtn = document.createElement("button");
      ocrEntityBtn.type = "button";
      ocrEntityBtn.className = "btn-mini";
      ocrEntityBtn.textContent = "提取实体";
      ocrEntityBtn.onclick = async () => {
        if (ocrEntityDrawer) {
          if (typeof ocrEntityDrawer.remove === "function") ocrEntityDrawer.remove();
          ocrEntityDrawer = null;
          ocrEntityBtn.textContent = "提取实体";
          return;
        }
        ocrEntityBtn.disabled = true;
        ocrEntityBtn.textContent = "提取中…";
        try {
          const res = await api("clipboard-entities", { id: item.id, text: ocrText });
          ocrEntityDrawer = document.createElement("div");
          ocrEntityDrawer.className = "entity-chip-list";
          renderEntityChips(ocrEntityDrawer, res?.entities || []);
          body.append(ocrEntityDrawer);
          ocrEntityBtn.textContent = "收起实体";
        } catch (err) {
          setNotice(err?.message || String(err), "error");
          ocrEntityBtn.textContent = "提取实体";
        } finally {
          ocrEntityBtn.disabled = false;
        }
      };
      actions.append(copyOcrBtn, ocrEntityBtn);
    }
    actions.append(groupBtn, code, pinBtn);
  } else {
    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.className = "btn-mini";
    copyBtn.textContent = "复制";
    copyBtn.onclick = async () => {
      let promoted = false;
      try {
        await api("clipboard-promote", { id: item.id });
        promoted = true;
      } catch {
        // Fallback to browser clipboard below
      }
      let copied = promoted && !(isHtml && clipboardPaused);
      if (isHtml) {
        if (clipboardPaused || !promoted) {
          let browserWritten = false;
          const htmlText = typeof item.html_content === "string" ? item.html_content : "";
          const plainText = String(item.content || "");
          if (
            htmlText &&
            typeof ClipboardItem === "function" &&
            typeof Blob === "function" &&
            typeof navigator !== "undefined" &&
            typeof navigator.clipboard?.write === "function"
          ) {
            try {
              await navigator.clipboard.write([
                new ClipboardItem({
                  "text/html": new Blob([htmlText], { type: "text/html" }),
                  "text/plain": new Blob([plainText], { type: "text/plain" }),
                }),
              ]);
              browserWritten = true;
            } catch {
              // Fall back to plain-text writeText below
            }
          }
          if (
            !browserWritten &&
            typeof navigator !== "undefined" &&
            typeof navigator.clipboard?.writeText === "function"
          ) {
            try {
              await navigator.clipboard.writeText(plainText);
              browserWritten = true;
            } catch {
              // Handled below
            }
          }
          copied = browserWritten;
        }
      } else {
        try {
          if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
            await navigator.clipboard.writeText(item.content);
            copied = true;
          }
        } catch {
          // Ignore if promote already succeeded
        }
      }
      if (copied) {
        copyBtn.textContent = "已复制";
        setTimeout(() => (copyBtn.textContent = "复制"), 1200);
      } else {
        setNotice("无法写入系统剪贴板", "error");
      }
    };

    let copyPlainBtn = null;
    if (isHtml) {
      copyPlainBtn = document.createElement("button");
      copyPlainBtn.type = "button";
      copyPlainBtn.className = "btn-mini";
      copyPlainBtn.textContent = "复制纯文本";
      copyPlainBtn.onclick = async () => {
        try {
          await api("clipboard-promote", { id: item.id, as_plain_text: true });
          if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
            await navigator.clipboard.writeText(String(item.content || ""));
          }
          setNotice("已复制纯文本", "ok");
        } catch (err) {
          setNotice(err?.message || String(err) || "无法写入系统剪贴板", "error");
        }
      };
    }

    const entityBtn = document.createElement("button");
    entityBtn.type = "button";
    entityBtn.className = "btn-mini";
    entityBtn.textContent = "提取实体";
    let entityDrawer = null;
    entityBtn.onclick = async () => {
      if (entityDrawer) {
        if (typeof entityDrawer.remove === "function") entityDrawer.remove();
        entityDrawer = null;
        entityBtn.textContent = "提取实体";
        return;
      }
      entityBtn.disabled = true;
      entityBtn.textContent = "提取中…";
      try {
        const res = await api("clipboard-entities", { id: item.id, text: item.content || "" });
        entityDrawer = document.createElement("div");
        entityDrawer.className = "entity-chip-list";
        renderEntityChips(entityDrawer, res?.entities || []);
        body.append(entityDrawer);
        entityBtn.textContent = "收起实体";
      } catch (err) {
        setNotice(err?.message || String(err), "error");
        entityBtn.textContent = "提取实体";
      } finally {
        entityBtn.disabled = false;
      }
    };

    let editBox = null;
    const openEditBox = (draftText, { focus = true } = {}) => {
      editBox = document.createElement("div");
      editBox.className = "clip-inline-editor";
      const area = document.createElement("textarea");
      area.className = "clip-edit-area";
      area.dataset.clipEditId = item.id;
      area.setAttribute("aria-label", "编辑剪贴板文本");
      area.value = draftText;
      area.oninput = () => {
        clipEditDrafts.set(item.id, area.value);
      };
      const bar = document.createElement("div");
      bar.className = "btn-cluster";
      const saveEditBtn = document.createElement("button");
      saveEditBtn.type = "button";
      saveEditBtn.className = "btn-mini";
      saveEditBtn.textContent = "保存编辑";
      saveEditBtn.onclick = () =>
        run(async () => {
          if (!String(area.value || "").trim()) {
            setNotice("剪贴板文本不能为空", "error");
            area.focus();
            return;
          }
          const r = await api("clipboard-edit", {
            id: item.id,
            content: area.value,
          });
          clipEditDrafts.delete(item.id);
          clipboardEntries = r.ring || [];
          renderClipboard();
          setNotice("已保存剪贴板编辑", "ok");
        });
      const cancelEditBtn = document.createElement("button");
      cancelEditBtn.type = "button";
      cancelEditBtn.className = "btn-mini";
      cancelEditBtn.textContent = "取消";
      cancelEditBtn.onclick = () => {
        clipEditDrafts.delete(item.id);
        if (editBox && typeof editBox.remove === "function") editBox.remove();
        editBox = null;
      };
      bar.append(saveEditBtn, cancelEditBtn);
      editBox.append(area, bar);
      body.append(editBox);
      if (pendingEditFocus?.id === item.id) {
        restoredEditArea = area;
      } else if (focus) {
        area.focus();
      }
    };

    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "btn-mini";
    editBtn.textContent = "编辑";
    editBtn.onclick = () => {
      if (editBox) {
        clipEditDrafts.delete(item.id);
        if (typeof editBox.remove === "function") editBox.remove();
        editBox = null;
        return;
      }
      const initial = clipEditDrafts.has(item.id) ? clipEditDrafts.get(item.id) : item.content || "";
      clipEditDrafts.set(item.id, initial);
      openEditBox(initial, { focus: true });
    };

    if (clipEditDrafts.has(item.id)) {
      openEditBox(clipEditDrafts.get(item.id), { focus: false });
    }

    if (copyPlainBtn) {
      actions.append(copyBtn, copyPlainBtn, entityBtn, editBtn, groupBtn, code, pinBtn);
    } else {
      actions.append(copyBtn, entityBtn, editBtn, groupBtn, code, pinBtn);
    }
  }

  if (item.pinned) {
    const unpinBtn = document.createElement("button");
    unpinBtn.type = "button";
    unpinBtn.className = "btn-mini";
    unpinBtn.textContent = "取消置顶";
    unpinBtn.onclick = () =>
      run(async () => {
        const r = await api("clipboard-unpin", { id: item.id });
        clipboardEntries = r.ring || [];
        renderClipboard();
        setNotice("已取消置顶", "ok");
      });
    actions.append(unpinBtn);
  }

  const deleteBtn = document.createElement("button");
  deleteBtn.type = "button";
  deleteBtn.className = "btn-mini is-danger";
  deleteBtn.textContent = "删除";
  deleteBtn.onclick = () =>
    run(async () => {
      const r = await api("clipboard-delete", { id: item.id });
      clipEditDrafts.delete(item.id);
      clipboardEntries = r.ring || [];
      if (typeof lightboxItem !== "undefined" && lightboxItem?.id === item.id && typeof closeImageLightbox === "function") {
        closeImageLightbox();
      }
      if (isImage && typeof loadClipboardMediaStats === "function") {
        await loadClipboardMediaStats();
      }
      renderClipboard();
      setNotice("已删除该条剪贴板记录", "ok");
    });
  actions.append(deleteBtn);

  row.append(selectBox, body, actions);
  return row;
}

function renderClipboard() {
  const activeEl = typeof document !== "undefined" ? document.activeElement : null;
  const activeEditId = activeEl?.dataset?.clipEditId;
  if (activeEditId && clipEditDrafts.has(activeEditId)) {
    if (typeof activeEl.value === "string") {
      clipEditDrafts.set(activeEditId, activeEl.value);
    }
    pendingEditFocus = {
      id: activeEditId,
      start: typeof activeEl.selectionStart === "number" ? activeEl.selectionStart : null,
      end: typeof activeEl.selectionEnd === "number" ? activeEl.selectionEnd : null,
      direction: typeof activeEl.selectionDirection === "string" ? activeEl.selectionDirection : undefined,
    };
  } else {
    pendingEditFocus = null;
  }
  restoredEditArea = null;

  pruneSelectedClipIds();
  syncClipMergeBar();
  const q = ($("#clip-search")?.value || "").trim();
  const groups = [...new Set(clipboardEntries.map(e => (e.group || "").trim()).filter(Boolean))].sort();
  if (clipGroupFilter && !groups.includes(clipGroupFilter)) {
    clipGroupFilter = "";
  }

  all("[data-clip-filter]").forEach(btn => {
    const active = btn.dataset.clipFilter === clipFilter;
    btn.classList.toggle("is-active", active);
    btn.setAttribute("aria-pressed", String(active));
  });

  const groupBar = $("#clip-group-filters");
  if (groupBar) {
    groupBar.hidden = groups.length === 0;
    groupBar.replaceChildren();
    if (groups.length > 0) {
      const allGroupBtn = document.createElement("button");
      allGroupBtn.type = "button";
      allGroupBtn.className = `chip-btn${clipGroupFilter === "" ? " is-active" : ""}`;
      allGroupBtn.dataset.clipGroup = "";
      allGroupBtn.textContent = "全部分组";
      allGroupBtn.setAttribute("aria-pressed", String(clipGroupFilter === ""));
      allGroupBtn.onclick = () => {
        clipGroupFilter = "";
        renderClipboard();
      };
      groupBar.append(allGroupBtn);
      for (const g of groups) {
        const chip = document.createElement("button");
        chip.type = "button";
        const active = clipGroupFilter === g;
        chip.className = `chip-btn${active ? " is-active" : ""}`;
        chip.dataset.clipGroup = g;
        chip.textContent = g;
        chip.setAttribute("aria-pressed", String(active));
        chip.onclick = () => {
          clipGroupFilter = active ? "" : g;
          renderClipboard();
        };
        groupBar.append(chip);
      }
    }
  }

  const filtered = clipboardEntries.filter(item =>
    matchesClipFilters(item, q, clipFilter, clipGroupFilter)
  );
  const pinned = filtered.filter(e => e.pinned);
  const recent = filtered.filter(e => !e.pinned);
  const totalPinned = clipboardEntries.filter(e => e.pinned).length;
  const textCount = clipboardEntries.filter(e => e.kind !== "image").length;

  const summaryParts = [
    `文本 ${textCount} 条 · 共 ${clipboardEntries.length} / ${clipboardCapacity} 条（${totalPinned} 条置顶）`,
  ];
  if (clipboardMediaStats) {
    const quotaMb = Math.round((Number(clipboardMediaStats.quota_bytes) || 0) / (1024 * 1024));
    summaryParts.push(
      `图片占用 ${formatMib(clipboardMediaStats.total_bytes)} / ${quotaMb} MiB · ${clipboardMediaStats.blob_count || 0} 张`
    );
  }
  if (clipboardPaused) {
    summaryParts.push("已暂停同步");
  }
  $("#clip-summary").textContent = summaryParts.join(" · ");

  const pinnedList = $("#entries-pinned");
  const recentList = $("#entries");
  pinnedList.replaceChildren(...pinned.map(createClipRow));
  recentList.replaceChildren(...recent.map(createClipRow));

  if (restoredEditArea && pendingEditFocus) {
    restoredEditArea.focus();
    if (
      pendingEditFocus.start !== null &&
      pendingEditFocus.end !== null &&
      typeof restoredEditArea.setSelectionRange === "function"
    ) {
      restoredEditArea.setSelectionRange(
        pendingEditFocus.start,
        pendingEditFocus.end,
        pendingEditFocus.direction
      );
    }
  }
  pendingEditFocus = null;
  restoredEditArea = null;

  $("#pinned-count").textContent = String(pinned.length);
  $("#recent-count").textContent = String(recent.length);
  $("#pinned-group").hidden = pinned.length === 0;
  $("#recent-group").hidden = recent.length === 0;
  $("#entries-empty").hidden = filtered.length > 0;
  $("#entries-empty").textContent =
    clipboardEntries.length === 0
      ? "暂无剪贴板记录，复制文本或图片后将自动出现在这里"
      : "没有匹配的剪贴板记录";
}

all("[data-clip-filter]").forEach(btn => {
  btn.onclick = () => {
    clipFilter = btn.dataset.clipFilter || "all";
    renderClipboard();
  };
});

$("#clip-search").oninput = renderClipboard;

$("#btn-clip-merge-clear")?.addEventListener("click", () => {
  selectedClipIds = [];
  renderClipboard();
});

$("#btn-clip-merge-copy")?.addEventListener("click", () =>
  run(async () => {
    pruneSelectedClipIds();
    if (selectedClipIds.length < 2) {
      syncClipMergeBar();
      return;
    }
    const ids = [...selectedClipIds];
    try {
      const r = await api("clipboard-merge-paste", { ids, separator: "\n" });
      const mergedText = typeof r?.text === "string" ? r.text : "";
      if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
        setNotice("当前环境无法写入系统剪贴板", "error");
        return;
      }
      await navigator.clipboard.writeText(mergedText);
      const count = Number(r?.count ?? ids.length);
      const submitted = new Set(ids);
      selectedClipIds = selectedClipIds.filter(id => !submitted.has(id));
      renderClipboard();
      setNotice(`已合并复制 ${count} 项`, "ok");
    } catch (err) {
      setNotice(err?.message || String(err), "error");
    }
  })
);

// ================= ACTIONS =================
function renderHabitStats(stats) {
  const box = $("#habit-stats");
  if (!box || !stats) return;
  box.replaceChildren();
  box.hidden = false;
  const items = [
    ["个人词频", `${stats.vocab_count || 0} 词 · ${stats.bigram_count || 0} 搭配`],
    ["自造与识词", `${(stats.phrase_count || 0) + (stats.english_count || 0)} 项 · ${stats.app_count || 0} 应用`],
    ["专属模型", `重排 ${stats.reranker_updates || 0} 次 · 语义记忆 ${stats.semantic_memory_count || 0} 条`],
  ];
  for (const [label, value] of items) {
    const tile = document.createElement("div");
    tile.className = "usage-tile";
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = value;
    tile.append(dt, dd);
    box.append(tile);
  }
}

function renderUsage(data) {
  const usage = $("#usage");
  usage.replaceChildren();
  usage.hidden = false;
  for (const [key, label] of Object.entries({
    lexicon: "词库与配置",
    clipboard: "双轨剪贴板",
    filebox: "文件盒",
  })) {
    const val = Number(data[key] || 0);
    const tile = document.createElement("div");
    tile.className = "usage-tile";
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = formatBytes(val);
    tile.append(dt, dd);
    usage.append(tile);
  }
}

all("[data-action]").forEach(b => {
  b.onclick = () => {
    const cmd = b.dataset.action;

    // Two-step confirmation for clearing unpinned clipboard entries
    if (cmd === "clipboard-clear-unpinned" && !b.classList.contains("is-confirming")) {
      b.classList.add("is-confirming");
      b.textContent = "再次点击确认清空";
      clearTimeout(confirmClearTimer);
      confirmClearTimer = setTimeout(() => {
        b.classList.remove("is-confirming");
        b.textContent = "清空未置顶";
      }, 3500);
      return;
    }
    if (cmd === "clipboard-clear-unpinned") {
      clearTimeout(confirmClearTimer);
      b.classList.remove("is-confirming");
      b.textContent = "清空未置顶";
    }

    // Two-step confirmation for clearing learned typing habits
    if (cmd === "personalization-clear" && !b.classList.contains("is-confirming")) {
      b.classList.add("is-confirming");
      b.textContent = "再次点击确认清空";
      clearTimeout(confirmHabitsTimer);
      confirmHabitsTimer = setTimeout(() => {
        b.classList.remove("is-confirming");
        b.textContent = "清空习惯记忆";
      }, 3500);
      return;
    }
    if (cmd === "personalization-clear") {
      clearTimeout(confirmHabitsTimer);
      b.classList.remove("is-confirming");
      b.textContent = "清空习惯记忆";
    }

    if (cmd === "clipboard-state") {
      loadClipboard(false);
      return;
    }

    run(
      async () => {
        if (CLOUD_ACTIONS.has(cmd)) await prepareCloudAction();
        const cloudProgress = {
          "sync-now": "正在同步云端数据…",
          "sync-status": "正在检查云端连接…",
          storage: "正在统计云端文件用量…",
          "restore-from-koofr": "正在从云端恢复数据…",
        };
        if (cloudProgress[cmd]) setNotice(cloudProgress[cmd], "busy");
        const seqBeforeRestore = editSeq;
        const wasDirtyBeforeRestore = dirty;
        const tokenBeforeRestore =
          cmd === "restore-from-koofr"
            ? (await invoke("get_settings"))._settings_token
            : undefined;
        const data = await api(cmd, cmd === "restore-from-koofr" ? { config: {} } : {});
        let keptUnsavedChanges = false;
        let skippedPreferences = false;
        if (cmd === "restore-from-koofr" && data.preferences) {
          if (saveInFlight) await saveInFlight;
          mutationEpoch += 1;
          const reply = await invoke("save_settings", {
            patch: data.preferences,
            expectedToken: tokenBeforeRestore,
          });
          mutationEpoch += 1;
          saved = reply.settings;
          livePureOffline = reply.active ? Boolean(reply.settings.pure_offline) : null;
          updateEngineStatus(Boolean(reply.active));
          if (reply.stale) {
            skippedPreferences = true;
            applyCleanFields(reply.settings);
            updateEngineStatus(Boolean(reply.active));
            keptUnsavedChanges = dirty;
          } else if (dirty || editSeq !== seqBeforeRestore || wasDirtyBeforeRestore) {
            applyCleanFields(reply.settings);
            updateEngineStatus(Boolean(reply.active));
            dirty = dirtyFields.size > 0;
            keptUnsavedChanges = dirty;
          } else {
            apply(reply.settings);
            updateEngineStatus(Boolean(reply.active));
          }
        }
        if (data.ring) {
          clipboardLoaded = true;
          clipboardEntries = data.ring;
          renderClipboard();
        }
        if (cmd === "storage") renderUsage(data);
        if (cmd === "sync-status") {
          // Status reports cached state; a read-only WebDAV request verifies the connection.
          await api("cloud-check");
          renderSyncHealth(data);
          setNotice("云端连接正常，已刷新同步状态", "ok");
          return;
        }

        if (cmd === "personalization-clear") {
          renderHabitStats(data);
          setNotice("已清空个人习惯记忆（置顶词已保留）", "ok");
        } else if (cmd === "sync-now") {
          const health = data;
          renderSyncHealth(health);
          if (health.pure_offline || !health.cloud_configured || !health.last_cloud_sync_ms) {
            throw new Error("云端同步未完成，请检查同步设置后重试");
          }
          if (health.last_cloud_error) throw new Error(`云端同步失败：${health.last_cloud_error}`);
          setNotice("已完成云端同步", "ok");
        } else if (cmd === "restore-from-koofr") {
          if (skippedPreferences && keptUnsavedChanges) {
            setNotice(
              `已恢复 ${data.snapshots_applied} 项数据；因恢复期间保存过新设置，云端偏好设置已跳过，且表单仍有未保存更改`,
              "dirty"
            );
          } else if (skippedPreferences) {
            setNotice(
              `已恢复 ${data.snapshots_applied} 项数据；因恢复期间保存过新设置，云端偏好设置已跳过`,
              "dirty"
            );
          } else if (keptUnsavedChanges) {
            setNotice(`已从云端恢复 ${data.snapshots_applied} 项数据，当前表单仍有未保存的更改`, "dirty");
          } else {
            setNotice(`已从云端恢复 ${data.snapshots_applied} 项数据`, "ok");
          }
        } else if (cmd === "clipboard-clear-unpinned") {
          if (typeof loadClipboardMediaStats === "function") {
            await loadClipboardMediaStats();
          }
          setNotice("已清空未置顶剪贴板记录", "ok");
        } else {
          setNotice("已完成", "ok");
        }
      },
      {
        scope: CLOUD_ACTIONS.has(cmd)
          ? "sync"
          : cmd.startsWith("clipboard-")
            ? "clipboard"
            : "settings",
      }
    );
  };
});

function renderSyncHealth(status) {
  const el = $("#sync-health");
  if (typeof status?.cloud_configured === "boolean") {
    fileboxCloudConfigured = status.cloud_configured;
    if (typeof syncFileBoxStatusUi === "function") syncFileBoxStatusUi();
  }
  if (!el || !status) return;
  if (status.encryption_security_level && typeof renderSecurityLevel === "function") {
    renderSecurityLevel(status.encryption_security_level);
  }
  const fmtTs = ms => (ms > 0 ? new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" }) : "尚未同步");
  const lanText = status.pure_offline
    ? "纯离线已阻断"
    : status.last_lan_error
      ? `异常：${status.last_lan_error}`
      : `${status.lan_peer_count || 0} 台节点 · ${fmtTs(status.last_lan_sync_ms)}`;
  const cloudText = status.pure_offline
    ? "纯离线已阻断"
    : !status.cloud_configured
      ? "未配置 WebDAV"
      : status.last_cloud_error
        ? `异常：${status.last_cloud_error}`
        : status.last_cloud_sync_ms ? `已同步 · ${fmtTs(status.last_cloud_sync_ms)}` : "已配置 · 尚未同步";
  const encText =
    status.encryption_security_level === "user_key_v2"
      ? "v2 独立用户密钥"
      : status.encryption_security_level === "default_fallback_key"
        ? "默认回退密钥（建议升级）"
        : "未知";
  const cells = [
    ["局域网通道", lanText],
    ["私有云通道", cloudText],
    ["加密与备份", `${encText} · ${status.backup_count || 0} 份备份`],
  ];
  el.replaceChildren();
  for (const [k, v] of cells) {
    const div = document.createElement("div");
    div.className = "usage-tile";
    const dt = document.createElement("dt");
    dt.textContent = k;
    const dd = document.createElement("dd");
    dd.textContent = v;
    div.append(dt, dd);
    el.append(div);
  }
  el.hidden = false;
}

function renderSecurityLevel(level) {
  lastSyncSecurityLevel = level || null;
  const syncBadge = $("#sync-security-badge");
  const contBanner = $("#continuum-security-banner");
  const isV2 = level === "user_key_v2";
  if (syncBadge) {
    if (!level) {
      syncBadge.textContent = "加密等级待检测";
      syncBadge.className = "badge";
    } else if (isV2) {
      syncBadge.textContent = "v2 独立用户密钥（HKDF + AAD）";
      syncBadge.className = "badge is-ok";
    } else {
      syncBadge.textContent = "默认回退密钥（建议设置独立口令）";
      syncBadge.className = "badge is-warn";
    }
  }
  if (contBanner) {
    if (!level) {
      contBanner.hidden = true;
    } else if (isV2) {
      contBanner.hidden = false;
      contBanner.className = "inline-alert";
      contBanner.style.background = "var(--success-soft)";
      contBanner.style.borderColor = "rgba(16, 185, 129, 0.32)";
      contBanner.style.color = "var(--success)";
      contBanner.textContent =
        "端到端加密等级：v2 独立用户密钥（HKDF 派生用途子密钥 + AAD 绑定对象与设备），跨端同步与协同链路已启用强认证保护。";
    } else {
      contBanner.hidden = false;
      contBanner.className = "inline-alert is-info";
      contBanner.style.background = "";
      contBanner.style.borderColor = "";
      contBanner.style.color = "";
      contBanner.textContent =
        "安全提示（默认回退密钥）：当前尚未设置独立端到端同步密钥，云端同步正使用内置回退口令；建议在上方填写「端到端同步密钥」以升级至 v2 独立用户密钥保护。";
    }
  }
}

// ================= FILEBOX =================
const FILEBOX_TRANSFER_POLL_MS = 500;
const FILEBOX_TRANSFER_RETRY_MS = 1500;
const FILEBOX_TRANSFER_MAX_FAILURES = 10;

let fileboxFiles = [];
let fileboxDefaultDir = "";
let fileboxDefaultDirLoaded = false;
let fileboxCloudConfigured = null;
let lastFileboxCloudSig = "";
let fileboxRefreshing = false;
let fileboxConfirmDelete = { id: null, timer: null };

let fileboxTransferTimer = null;
let fileboxTransferInFlight = false;
let fileboxTransferQueued = false;
let fileboxTransferFailures = 0;
let fileboxTransferSnapshot = "";
const fileboxTrackedRunning = new Set();
const fileboxCancellingTasks = new Set();
const fileboxDismissedFailed = new Set();
const fileboxActiveDownloadIds = new Set();

function formatShortDownloadDir(fullPath) {
  const raw = String(fullPath || "").trim();
  if (!raw) return "";
  const parts = raw.split(/[/\\]+/).filter(Boolean);
  if (parts.length <= 2) return raw;
  return parts.slice(-2).join("/");
}

function formatRelativeTime(ms, nowMs = Date.now()) {
  const ts = Number(ms || 0);
  if (!ts) return "";
  const diffSec = Math.floor((nowMs - ts) / 1000);
  if (diffSec < 60 && diffSec >= -30) return "刚刚";
  if (diffSec >= 60 && diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前`;
  if (diffSec >= 3600 && diffSec < 86400) return `${Math.floor(diffSec / 3600)} 小时前`;
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return "";
  const now = new Date(nowMs);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (
    d.getFullYear() === yesterday.getFullYear() &&
    d.getMonth() === yesterday.getMonth() &&
    d.getDate() === yesterday.getDate()
  ) {
    return `昨天 ${hh}:${mm}`;
  }
  if (d.getFullYear() === now.getFullYear()) {
    return `${d.getMonth() + 1}/${d.getDate()} ${hh}:${mm}`;
  }
  return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()}`;
}

function isMissingLocalFileError(err) {
  const msg = String(err?.message || err || "");
  return /不存在|不是普通文件|not found|no such file|enoent/i.test(msg);
}

function isFileBoxCloudConfigured() {
  const sig = `${saved.koofr_endpoint || ""}|${saved.koofr_username || ""}|${saved.has_koofr_password ? "1" : "0"}`;
  if (sig !== lastFileboxCloudSig) {
    lastFileboxCloudSig = sig;
    fileboxCloudConfigured = null;
  }
  if (typeof fileboxCloudConfigured === "boolean") return fileboxCloudConfigured;
  return Boolean(String(saved.koofr_endpoint || "").trim());
}

function syncFileBoxStatusUi() {
  const badge = $("#filebox-status-badge");
  const banner = $("#filebox-state-banner");
  const gotoBtn = $("#btn-filebox-goto-cloud");
  const refreshBtn = $("#btn-filebox-refresh");
  const addBtn = $("#btn-filebox-add");
  const dropzone = $("#filebox-dropzone");
  const dirLabel = $("#filebox-dir-label");
  const emptyEl = $("#filebox-empty");

  const offline = isOnlineBlocked();
  const configured = isFileBoxCloudConfigured();
  const onlineDisabled = offline || !configured || (Boolean(invoke) && !engineConnected);

  if (dirLabel) {
    if (fileboxDefaultDir) {
      dirLabel.textContent = `下载至 ${formatShortDownloadDir(fileboxDefaultDir)}`;
      dirLabel.title = fileboxDefaultDir;
      dirLabel.hidden = false;
    } else {
      dirLabel.hidden = true;
    }
  }

  if (badge) {
    if (offline) {
      badge.textContent = "纯离线";
      badge.className = "badge is-warn";
      badge.hidden = false;
    } else if (!configured) {
      badge.textContent = "未配置云同步";
      badge.className = "badge is-warn";
      badge.hidden = false;
    } else if (invoke && !engineConnected) {
      badge.textContent = "服务未连接";
      badge.className = "badge is-warn";
      badge.hidden = false;
    } else {
      badge.textContent = "云盘就绪";
      badge.className = "badge is-ok";
      badge.hidden = false;
    }
  }

  if (gotoBtn) {
    gotoBtn.hidden = offline || configured;
  }

  if (banner) {
    if (offline) {
      banner.textContent = "纯离线模式已开启，联网上传与下载已暂停；已下载到本地的文件仍可直接打开。";
      banner.hidden = false;
    } else if (!configured) {
      banner.textContent = "尚未配置 WebDAV 云同步，配置后即可在多设备间自由存取文件。";
      banner.hidden = false;
    } else {
      banner.hidden = true;
      banner.textContent = "";
    }
  }

  if (refreshBtn) refreshBtn.disabled = onlineDisabled || fileboxRefreshing;
  if (addBtn) addBtn.disabled = onlineDisabled;
  if (dropzone) dropzone.disabled = onlineDisabled;

  for (const btn of all("#filebox-list button.online")) {
    if (btn.dataset.fileboxDownloading === "1") {
      btn.disabled = true;
    } else {
      btn.disabled = onlineDisabled;
    }
  }

  if (emptyEl && fileboxFiles.length === 0) {
    emptyEl.textContent = !configured
      ? "配置 WebDAV 云同步后，文件盒内容将展示于此"
      : offline
        ? "当前处于纯离线模式，暂无已缓存的文件记录"
        : "文件盒为空，拖入或点击「添加文件」即可存入云端";
  }
}

async function loadFileBoxDefaultDir() {
  if (!invoke || fileboxDefaultDirLoaded) return;
  fileboxDefaultDirLoaded = true;
  try {
    const dir = await invoke("filebox_default_download_dir");
    if (typeof dir === "string" && dir.trim()) {
      fileboxDefaultDir = dir.trim();
      syncFileBoxStatusUi();
    }
  } catch {
    fileboxDefaultDirLoaded = false;
  }
}

function clearFileBoxDeleteConfirm() {
  clearTimeout(fileboxConfirmDelete.timer);
  fileboxConfirmDelete = { id: null, timer: null };
}

function renderFileBoxFiles(files = fileboxFiles) {
  const list = $("#filebox-list");
  const emptyEl = $("#filebox-empty");
  const countBadge = $("#filebox-count");
  if (!list) return;

  const sorted = [...(Array.isArray(files) ? files : [])].sort((a, b) => {
    const diff = Number(b?.created_at_ms || 0) - Number(a?.created_at_ms || 0);
    if (diff !== 0) return diff;
    return String(a?.id || "").localeCompare(String(b?.id || ""));
  });

  if (countBadge) countBadge.textContent = String(sorted.length);
  if (emptyEl) emptyEl.hidden = sorted.length > 0;

  const onlineDisabled = isOnlineBlocked() || !isFileBoxCloudConfigured() || (Boolean(invoke) && !engineConnected);
  list.replaceChildren();

  for (const item of sorted) {
    const downloaded = Boolean(item.local_path);
    const isDownloading = fileboxActiveDownloadIds.has(item.id);
    const confirming = !isDownloading && fileboxConfirmDelete.id === item.id;

    const row = document.createElement("li");
    row.className = `filebox-item${downloaded ? " is-downloaded" : ""}`;
    row.dataset.fileboxId = item.id || "";

    const info = document.createElement("div");
    info.className = "filebox-item-info";

    const head = document.createElement("div");
    head.className = "filebox-item-head";

    const nameEl = document.createElement("strong");
    nameEl.className = "filebox-item-name";
    nameEl.textContent = item.file_name || "未命名文件";
    nameEl.title = nameEl.textContent;
    head.append(nameEl);

    if (downloaded) {
      const doneBadge = document.createElement("span");
      doneBadge.className = "badge is-ok";
      doneBadge.textContent = "已下载";
      head.append(doneBadge);
    }

    const metaEl = document.createElement("span");
    metaEl.className = "filebox-item-meta";
    const sourceLabel = item.is_own ? "本机" : item.sender_device_name || "其他设备";
    metaEl.textContent = [
      formatBytes(item.size_bytes),
      formatRelativeTime(item.created_at_ms),
      sourceLabel,
    ]
      .filter(Boolean)
      .join(" · ");

    info.append(head, metaEl);

    const actions = document.createElement("div");
    actions.className = "filebox-item-actions";

    if (downloaded) {
      const openBtn = document.createElement("button");
      openBtn.type = "button";
      openBtn.className = "btn-mini btn-accent-soft";
      openBtn.textContent = "打开";
      openBtn.onclick = () => openFileBoxLocal(item, { reveal: false, btn: openBtn });

      const revealBtn = document.createElement("button");
      revealBtn.type = "button";
      revealBtn.className = "btn-mini btn-ghost";
      revealBtn.textContent = "文件夹";
      revealBtn.onclick = () => openFileBoxLocal(item, { reveal: true, btn: revealBtn });

      const saveAsBtn = document.createElement("button");
      saveAsBtn.type = "button";
      saveAsBtn.className = "btn-mini btn-ghost online";
      saveAsBtn.textContent = isDownloading ? "下载中…" : "另存为…";
      saveAsBtn.dataset.fileboxDownloading = isDownloading ? "1" : "0";
      saveAsBtn.disabled = onlineDisabled || isDownloading;
      saveAsBtn.onclick = () => downloadFileBoxItem(item, { saveAs: true, btn: saveAsBtn });

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = `btn-mini btn-danger-ghost online${confirming ? " is-confirming" : ""}`;
      delBtn.textContent = confirming ? "确认删云端" : "删云端";
      delBtn.title = "仅删除云端副本，保留本机已下载文件";
      delBtn.dataset.fileboxDownloading = isDownloading ? "1" : "0";
      delBtn.disabled = onlineDisabled || isDownloading;
      delBtn.onclick = () => deleteFileBoxItem(item, delBtn);

      actions.append(openBtn, revealBtn, saveAsBtn, delBtn);
    } else {
      const dlBtn = document.createElement("button");
      dlBtn.type = "button";
      dlBtn.className = "btn-mini btn-accent-soft online";
      dlBtn.textContent = isDownloading ? "下载中…" : "下载";
      dlBtn.dataset.fileboxDownloading = isDownloading ? "1" : "0";
      dlBtn.disabled = onlineDisabled || isDownloading;
      dlBtn.onclick = () => downloadFileBoxItem(item, { saveAs: false, btn: dlBtn });

      const saveAsBtn = document.createElement("button");
      saveAsBtn.type = "button";
      saveAsBtn.className = "btn-mini btn-ghost online";
      saveAsBtn.textContent = "另存为…";
      saveAsBtn.dataset.fileboxDownloading = isDownloading ? "1" : "0";
      saveAsBtn.disabled = onlineDisabled || isDownloading;
      saveAsBtn.onclick = () => downloadFileBoxItem(item, { saveAs: true, btn: saveAsBtn });

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = `btn-mini btn-danger-ghost online${confirming ? " is-confirming" : ""}`;
      delBtn.textContent = confirming ? "确认删除" : "删除";
      delBtn.dataset.fileboxDownloading = isDownloading ? "1" : "0";
      delBtn.disabled = onlineDisabled || isDownloading;
      delBtn.onclick = () => deleteFileBoxItem(item, delBtn);

      actions.append(dlBtn, saveAsBtn, delBtn);
    }

    row.append(info, actions);
    list.append(row);
  }

  syncFileBoxStatusUi();
}

async function loadFileBoxList(silent = true) {
  if (!invoke) return;
  try {
    const res = await api("filebox-list", {});
    fileboxFiles = Array.isArray(res?.files) ? res.files : [];
    renderFileBoxFiles();
  } catch (err) {
    if (!silent) setNotice(`无法读取文件盒：${err?.message || err}`, "error");
  }
}

async function refreshFileBox({ silent = false, force = false } = {}) {
  if (!invoke || fileboxRefreshing) return;
  if (isOnlineBlocked()) {
    if (!silent) setNotice("纯离线模式已开启，无法刷新云端文件", "error");
    return;
  }
  if (!force && !isFileBoxCloudConfigured()) {
    if (!silent) setNotice("尚未配置 WebDAV 云同步，请先前往「云同步」完成配置", "error");
    return;
  }
  fileboxRefreshing = true;
  syncFileBoxStatusUi();
  if (!silent) setNotice("正在刷新文件盒…", "busy");
  try {
    const res = await api("filebox-refresh", {});
    fileboxCloudConfigured = true;
    fileboxFiles = Array.isArray(res?.files) ? res.files : [];
    renderFileBoxFiles();
    if (!silent) {
      const added = Array.isArray(res?.added_ids) ? res.added_ids.length : 0;
      const failed = Number(res?.failed_count || 0);
      if (failed > 0) {
        setNotice(`已刷新，有 ${failed} 条云端记录读取失败`, "dirty");
      } else if (added > 0) {
        setNotice(`已刷新，发现 ${added} 个新文件`, "ok");
      } else {
        setNotice("文件盒已是最新", "ok");
      }
      fileboxTransferFailures = 0;
      await pollFileBoxTransfers();
    }
  } catch (err) {
    if (!silent) {
      setNotice(`刷新失败：${err?.message || err}`, "error");
    }
  } finally {
    fileboxRefreshing = false;
    syncFileBoxStatusUi();
  }
}

async function uploadFileBoxPaths(paths) {
  const list = (Array.isArray(paths) ? paths : []).filter(p => typeof p === "string" && p.trim());
  if (!list.length) return;
  if (isOnlineBlocked()) {
    setNotice("纯离线模式已开启，无法上传文件", "error");
    return;
  }
  if (!isFileBoxCloudConfigured()) {
    setNotice("尚未配置 WebDAV 云同步，请先前往「云同步」完成配置", "error");
    return;
  }
  await run(
    async () => {
      let startedCount = 0;
      const errors = [];
      for (const path of list) {
        try {
          const started = await api("filebox-upload-start", { path });
          if (started?.task_id) {
            trackFileBoxTransferTask(started.task_id);
            startedCount += 1;
          }
        } catch (err) {
          const name = path.split(/[/\\]/).pop() || path;
          errors.push(`${name}：${err?.message || err}`);
        }
      }
      if (startedCount > 0) {
        setNotice(
          errors.length
            ? `已开始上传 ${startedCount} 个文件，${errors.length} 个失败（${errors[0]}）`
            : startedCount === 1
              ? "已开始上传…"
              : `已开始上传 ${startedCount} 个文件…`,
          errors.length ? "error" : "busy"
        );
        await pollFileBoxTransfers();
      } else if (errors.length) {
        setNotice(`上传失败：${errors[0]}`, "error");
      }
    },
    { scope: "filebox", allowConcurrent: true, busyText: "正在准备上传…" }
  );
}

async function pickAndUploadFileBoxFiles(triggerBtn = null) {
  if (!invoke) {
    setNotice("请在 Vitral 桌面应用中执行此操作", "error");
    return;
  }
  if (isOnlineBlocked()) {
    setNotice("纯离线模式已开启，无法上传文件", "error");
    return;
  }
  if (!isFileBoxCloudConfigured()) {
    setNotice("尚未配置 WebDAV 云同步，请先前往「云同步」完成配置", "error");
    return;
  }
  await run(
    async () => {
      const paths = await invoke("filebox_pick_files");
      if (!Array.isArray(paths) || paths.length === 0) {
        setNotice("");
        return;
      }
      await uploadFileBoxPaths(paths);
    },
    { scope: "filebox", controls: triggerBtn ? [triggerBtn] : [], silent: true, allowConcurrent: true }
  );
}

async function downloadFileBoxItem(item, { saveAs = false, btn = null } = {}) {
  if (!item?.id) return;
  if (isOnlineBlocked()) {
    setNotice("纯离线模式已开启，无法下载文件", "error");
    return;
  }
  if (!isFileBoxCloudConfigured()) {
    setNotice("尚未配置 WebDAV 云同步，请先前往「云同步」完成配置", "error");
    return;
  }
  await run(
    async () => {
      const payload = { id: item.id };
      if (saveAs) {
        const savePath = await invoke("filebox_pick_save_as", {
          fileName: item.file_name || "file",
        });
        if (!savePath) {
          setNotice("");
          return;
        }
        payload.save_as_path = savePath;
      }
      const started = await api("filebox-download-start", payload);
      if (!started?.task_id) throw new Error("未能启动下载任务");
      trackFileBoxTransferTask(started.task_id);
      fileboxActiveDownloadIds.add(item.id);
      renderFileBoxFiles();
      setNotice(`正在下载「${item.file_name || "文件"}」…`, "busy");
      await pollFileBoxTransfers();
    },
    { scope: "filebox", controls: btn ? [btn] : [], silent: saveAs, allowConcurrent: true, busyText: "正在准备下载…" }
  );
}

async function openFileBoxLocal(item, { reveal = false, btn = null } = {}) {
  if (!item?.local_path) return;
  await run(
    async () => {
      try {
        await invoke(reveal ? "filebox_reveal_local" : "filebox_open_local", {
          path: item.local_path,
        });
        setNotice("");
      } catch (err) {
        if (isMissingLocalFileError(err)) {
          await api("filebox-record-local", { id: item.id, local_path: null });
          await loadFileBoxList(true);
          setNotice("本地文件已移走，已恢复「下载」按钮", "dirty");
          return;
        }
        throw err;
      }
    },
    { scope: "filebox", controls: btn ? [btn] : [], silent: true, allowConcurrent: true }
  );
}

async function deleteFileBoxItem(item, btn) {
  if (!item?.id || fileboxActiveDownloadIds.has(item.id)) return;
  const isDownloaded = Boolean(item.local_path);
  if (fileboxConfirmDelete.id !== item.id) {
    clearFileBoxDeleteConfirm();
    fileboxConfirmDelete.id = item.id;
    fileboxConfirmDelete.timer = setTimeout(() => {
      clearFileBoxDeleteConfirm();
      renderFileBoxFiles();
    }, 3500);
    renderFileBoxFiles();
    if (isDownloaded) {
      setNotice("再次点击确认仅删除云端副本，本地文件不受影响", "dirty");
    }
    return;
  }
  clearFileBoxDeleteConfirm();
  await run(
    async () => {
      const res = await api("filebox-delete", { id: item.id });
      await loadFileBoxList(true);
      if (!res?.deleted) {
        setNotice("未删除：文件已不存在", "error");
        return;
      }
      if (res.cleanup_pending) {
        setNotice(
          isDownloaded
            ? "已从列表移除，云端残留将由后台清理（本地文件已保留）"
            : "已从列表移除，云端残留将由后台清理",
          "ok"
        );
      } else if (isDownloaded) {
        setNotice("已删除云端副本（本地文件已保留）", "ok");
      } else {
        setNotice(`已删除「${item.file_name || "文件"}」`, "ok");
      }
    },
    { scope: "filebox", controls: btn ? [btn] : [], allowConcurrent: true, busyText: "正在删除云端文件…" }
  );
}

function trackFileBoxTransferTask(taskId) {
  if (taskId) fileboxTrackedRunning.add(taskId);
}

function stopFileBoxTransferPolling() {
  if (fileboxTransferTimer) {
    clearTimeout(fileboxTransferTimer);
    fileboxTransferTimer = null;
  }
}

function scheduleFileBoxTransferPolling(delayMs = FILEBOX_TRANSFER_POLL_MS) {
  if (fileboxTransferTimer) return;
  fileboxTransferTimer = setTimeout(() => {
    fileboxTransferTimer = null;
    pollFileBoxTransfers();
  }, delayMs);
}

function formatFileBoxTransferProgress(task) {
  const bytesDone = Math.max(0, Number(task.bytes_done) || 0);
  const bytesTotal = Math.max(0, Number(task.bytes_total) || 0);
  const isRunning = task.state === "running";
  const isIndeterminate = bytesTotal === 0 && isRunning;
  const pct =
    bytesTotal > 0
      ? Math.min(100, Math.max(0, Math.round((bytesDone / bytesTotal) * 100)))
      : 0;

  let text = "";
  if (task.state === "failed") {
    text = bytesTotal > 0 ? `${formatBytes(bytesDone)} / ${formatBytes(bytesTotal)} · 传输失败` : "传输失败";
  } else if (bytesTotal > 0) {
    text = `${formatBytes(bytesDone)} / ${formatBytes(bytesTotal)} (${pct}%)`;
  } else {
    text = task.direction === "download" ? "准备下载…" : "准备上传…";
  }
  return { pct, isIndeterminate, text };
}

function handleFileBoxTransferFinished(task) {
  const name = task.file_name || "文件";
  if (task.state === "completed") {
    if (task.direction === "upload") {
      setNotice(`已上传「${name}」`, "ok");
    } else if (task.direction === "download") {
      setNotice(`已下载「${name}」`, "ok");
    }
  } else if (task.state === "cancelled") {
    setNotice("已取消传输", "ok");
  } else if (task.state === "failed") {
    const dir = task.direction === "download" ? "下载" : "上传";
    setNotice(`${dir}失败：${task.error || "未知错误"}`, "error");
  }
}

async function cancelFileBoxTransfer(taskId, btn) {
  if (!invoke || !taskId || fileboxCancellingTasks.has(taskId)) return;
  fileboxCancellingTasks.add(taskId);
  if (btn) btn.disabled = true;
  try {
    const res = await api("filebox-transfer-cancel", { task_id: taskId });
    if (!res?.cancelled) {
      fileboxCancellingTasks.delete(taskId);
    }
    await pollFileBoxTransfers();
  } catch (err) {
    fileboxCancellingTasks.delete(taskId);
    if (btn) btn.disabled = false;
    setNotice(`取消传输失败：${err?.message || err}`, "error");
  }
}

function renderFileBoxTransfers(tasks) {
  const wrap = $("#filebox-transfers-wrap");
  const list = $("#filebox-transfers");
  if (!wrap || !list) return;

  const visible = (Array.isArray(tasks) ? tasks : []).filter(
    t => t && (t.state === "running" || (t.state === "failed" && !fileboxDismissedFailed.has(t.task_id)))
  );

  const snapshot = JSON.stringify({
    visible,
    cancelling: [...fileboxCancellingTasks].sort(),
  });
  if (snapshot === fileboxTransferSnapshot) return;
  fileboxTransferSnapshot = snapshot;

  wrap.hidden = visible.length === 0;
  const countBadge = $("#filebox-transfers-count");
  if (countBadge) {
    const runningCount = visible.filter(t => t.state === "running").length;
    countBadge.textContent = String(visible.length);
    countBadge.className = `badge${runningCount > 0 ? " is-accent" : " is-danger"}`;
  }

  const activeEl =
    typeof list.contains === "function" && list.contains(document.activeElement)
      ? document.activeElement
      : null;
  const focusedCancelId = activeEl?.dataset?.fileboxCancel || "";

  list.replaceChildren();
  for (const task of visible) {
    const isRunning = task.state === "running";
    const row = document.createElement("li");
    row.className = `filebox-transfer-item${isRunning ? " is-running" : " is-failed"}`;
    row.dataset.taskId = task.task_id || "";

    const head = document.createElement("div");
    head.className = "filebox-transfer-head";

    const titleWrap = document.createElement("div");
    titleWrap.className = "filebox-transfer-title";

    const dirTag = document.createElement("span");
    dirTag.className = `filebox-transfer-dir${task.direction === "download" ? " is-download" : ""}`;
    dirTag.textContent = task.direction === "download" ? "下载" : "上传";

    const nameEl = document.createElement("strong");
    nameEl.className = "filebox-transfer-name";
    nameEl.textContent = task.file_name || "文件传输";
    nameEl.title = nameEl.textContent;
    titleWrap.append(dirTag, nameEl);

    const controls = document.createElement("div");
    controls.className = "filebox-transfer-controls";

    if (isRunning) {
      const cancelBtn = document.createElement("button");
      cancelBtn.type = "button";
      cancelBtn.className = "btn-mini is-danger";
      cancelBtn.dataset.fileboxCancel = task.task_id || "";
      cancelBtn.textContent = "取消";
      cancelBtn.disabled = fileboxCancellingTasks.has(task.task_id);
      cancelBtn.onclick = () => cancelFileBoxTransfer(task.task_id, cancelBtn);
      controls.append(cancelBtn);
      if (focusedCancelId && focusedCancelId === task.task_id) {
        cancelBtn.focus({ preventScroll: true });
      }
    } else {
      const dismissBtn = document.createElement("button");
      dismissBtn.type = "button";
      dismissBtn.className = "btn-mini btn-ghost";
      dismissBtn.textContent = "关闭";
      dismissBtn.onclick = () => {
        fileboxDismissedFailed.add(task.task_id);
        renderFileBoxTransfers(visible.filter(t => t.task_id !== task.task_id));
      };
      controls.append(dismissBtn);
    }

    head.append(titleWrap, controls);

    const progress = formatFileBoxTransferProgress(task);
    const bar = document.createElement("div");
    bar.className = "filebox-progress-bar";
    bar.setAttribute("role", "progressbar");
    bar.setAttribute("aria-valuemin", "0");
    bar.setAttribute("aria-valuemax", "100");
    if (!progress.isIndeterminate) {
      bar.setAttribute("aria-valuenow", String(progress.pct));
    }

    const fill = document.createElement("div");
    fill.className = `filebox-progress-fill${task.state === "failed" ? " is-danger" : ""}${progress.isIndeterminate ? " is-indeterminate" : ""}`;
    if (!progress.isIndeterminate) {
      fill.style.width = `${progress.pct}%`;
    }
    bar.append(fill);

    const meta = document.createElement("div");
    meta.className = "filebox-transfer-meta";
    meta.textContent = progress.text;

    row.append(head, bar, meta);

    if (task.state === "failed" && task.error) {
      const errEl = document.createElement("div");
      errEl.className = "filebox-transfer-error";
      errEl.textContent = task.error;
      row.append(errEl);
    }

    list.append(row);
  }
}

async function pollFileBoxTransfers() {
  if (!invoke) return;
  if (fileboxTransferInFlight) {
    fileboxTransferQueued = true;
    return;
  }
  stopFileBoxTransferPolling();
  fileboxTransferInFlight = true;
  const trackedBeforePoll = new Set(fileboxTrackedRunning);
  const cancellingBeforePoll = new Set(fileboxCancellingTasks);
  const prevDownloadIds = [...fileboxActiveDownloadIds].sort().join(",");
  try {
    const res = await api("filebox-transfer-status", {});
    const tasks = Array.isArray(res?.tasks) ? res.tasks : [];
    const seenIds = new Set();
    let hasRunning = false;
    const newlyFinished = [];
    fileboxActiveDownloadIds.clear();

    for (const task of tasks) {
      if (!task?.task_id) continue;
      seenIds.add(task.task_id);
      if (task.state === "running") {
        hasRunning = true;
        fileboxTrackedRunning.add(task.task_id);
        if (task.direction === "download" && task.id) {
          fileboxActiveDownloadIds.add(task.id);
        }
      } else {
        fileboxCancellingTasks.delete(task.task_id);
        if (fileboxTrackedRunning.has(task.task_id)) {
          fileboxTrackedRunning.delete(task.task_id);
          newlyFinished.push(task);
        }
      }
    }

    for (const id of trackedBeforePoll) {
      if (!seenIds.has(id)) fileboxTrackedRunning.delete(id);
    }
    for (const id of cancellingBeforePoll) {
      if (!seenIds.has(id)) fileboxCancellingTasks.delete(id);
    }

    fileboxTransferFailures = 0;
    renderFileBoxTransfers(tasks);

    let needsListRefresh = false;
    for (const task of newlyFinished) {
      handleFileBoxTransferFinished(task);
      if (task.state === "completed") needsListRefresh = true;
    }

    const nextDownloadIds = [...fileboxActiveDownloadIds].sort().join(",");
    if (needsListRefresh) {
      await loadFileBoxList(true);
    } else if (nextDownloadIds !== prevDownloadIds) {
      renderFileBoxFiles();
    }

    if (hasRunning || fileboxTrackedRunning.size > 0) {
      scheduleFileBoxTransferPolling(FILEBOX_TRANSFER_POLL_MS);
    } else {
      stopFileBoxTransferPolling();
    }
  } catch {
    if (fileboxTrackedRunning.size > 0 && fileboxTransferFailures < FILEBOX_TRANSFER_MAX_FAILURES) {
      fileboxTransferFailures += 1;
      scheduleFileBoxTransferPolling(FILEBOX_TRANSFER_RETRY_MS);
    } else {
      if (fileboxTrackedRunning.size > 0) {
        setNotice("无法获取传输进度，请稍后刷新重试", "error");
      }
      fileboxTransferFailures = 0;
      stopFileBoxTransferPolling();
    }
  } finally {
    fileboxTransferInFlight = false;
    if (fileboxTransferQueued) {
      fileboxTransferQueued = false;
      pollFileBoxTransfers();
    }
  }
}

$("#btn-filebox-goto-cloud")?.addEventListener("click", () => {
  switchTab("cloud");
  $("#koofr-endpoint")?.focus();
});

$("#btn-filebox-refresh")?.addEventListener("click", () => {
  refreshFileBox({ silent: false });
});

$("#btn-filebox-add")?.addEventListener("click", e => {
  pickAndUploadFileBoxFiles(e.currentTarget);
});

$("#filebox-dropzone")?.addEventListener("click", e => {
  pickAndUploadFileBoxFiles(e.currentTarget);
});

// ================= LEXICON IMPORT & SMART DRAG-DROP =================
async function importPaths(paths) {
  let total = 0;
  const log = $("#import-log");
  for (const path of paths) {
    const r = await api("import-lexicon", { path });
    total += r.imported_count || 0;
    const li = document.createElement("li");
    const name = path.split(/[/\\]/).pop() || path;
    const left = document.createElement("span");
    left.textContent = name;
    const right = document.createElement("strong");
    right.textContent = `+${r.imported_count} 词条`;
    li.append(left, right);
    log.prepend(li);
    log.hidden = false;
  }
  setNotice(`成功导入 ${total} 个词条`, "ok");
}

const dropBtn = $("#import");
if (dropBtn) {
  dropBtn.onclick = () =>
    run(
      async () => {
        const path = await invoke("choose_file", { lexicon: true });
        if (path) await importPaths([path]);
        else setNotice("");
      },
      { scope: "settings", controls: [dropBtn] }
    );
}

function getActiveTabId() {
  const activeSection = all("main section").find(s => !s.hidden);
  return activeSection?.id || "";
}

function isLexiconFilePath(path) {
  return /\.(scel|dict\.yaml)$/i.test(String(path || "").trim());
}

function clearDragHighlights() {
  $("#import")?.classList.remove("is-dragover");
  $("#filebox-dropzone")?.classList.remove("is-dragover");
}

function handleGlobalDragEnter() {
  clearDragHighlights();
  const activeTab = getActiveTabId();
  if (activeTab === "filebox") {
    const zone = $("#filebox-dropzone");
    if (zone && !zone.disabled) zone.classList.add("is-dragover");
  } else if (activeTab === "library") {
    $("#import")?.classList.add("is-dragover");
  }
}

function handleGlobalDragLeave() {
  clearDragHighlights();
}

function handleGlobalDragDrop(paths) {
  clearDragHighlights();
  const list = Array.isArray(paths) ? paths.filter(p => typeof p === "string" && p.trim()) : [];
  if (!list.length) return;
  const activeTab = getActiveTabId();
  if (activeTab === "filebox") {
    uploadFileBoxPaths(list);
    return;
  }
  if (activeTab === "library") {
    run(() => importPaths(list), { scope: "settings", controls: dropBtn ? [dropBtn] : [] });
    return;
  }
  if (list.every(isLexiconFilePath)) {
    setNotice("如需导入词库，请先切换到「词库与剪贴板」页面拖入", "idle");
    return;
  }
  switchTab("filebox");
  setNotice("已切换至文件盒，拖入此处即可上传文件", "idle");
}

window.__TAURI__?.event.listen("tauri://drag-enter", () => handleGlobalDragEnter());
window.__TAURI__?.event.listen("tauri://drag-leave", () => handleGlobalDragLeave());
window.__TAURI__?.event.listen("tauri://drag-drop", e => handleGlobalDragDrop(e.payload?.paths));

// ================= VOICE & AI WORKBENCH =================
const WORKBENCH_AI_OWNER = "desktop_workbench";
const WB_BAR_WEIGHTS = [0.46, 0.72, 0.94, 1.0, 0.92, 0.7, 0.44];
const sourceInput = $("#source");
const restoreRawSourceBtn = $("#restore-raw-source");
const undoApplySourceBtn = $("#undo-apply-source");
const cancelAiStreamBtn = $("#cancel-ai-stream");
const cancelRecordBtn = $("#cancel-record");
const toggleDiffBtn = $("#toggle-diff-result");
const applyResultBtn = $("#apply-result");
const resultRouteBadge = $("#result-route-badge");
const resultStatusBadge = $("#result-status-badge");
const resultStaleBadge = $("#result-stale-badge");
const resultTruncatedWarn = $("#result-truncated-warn");
const resultFactWarningsBox = $("#result-fact-warnings");
const voiceFactWarningsBox = $("#voice-fact-warnings");
const resultDiffBox = $("#result-diff");
let lastVoiceCleaned = "";
let lastVoiceRaw = "";
let showingVoiceRaw = false;
let lastAppliedPrevSource = "";
let lastAiSourceText = "";
let lastAiOutputText = "";
let diffVisible = false;
let activeWorkbenchAiId = 0;
let sourceRevision = 0;
let aiResultMeta = {
  sourceRevision: null,
  status: "idle", // "idle" | "streaming" | "cancelled" | "error" | "done"
  truncated: false,
  factWarnings: [],
};

const FACT_GUARD_LABELS = {
  number: "数字",
  money: "金额",
  date: "日期",
  entity: "专名",
  negation: "否定词",
  locked_span: "锁定片段",
};

function formatFactWarnings(warnings = [], corrections = []) {
  const lines = [];
  if (Array.isArray(warnings) && warnings.length > 0) {
    lines.push("事实护栏差异提示（请核对数字、日期、专名、否定词或锁定片段）：");
    for (const w of warnings) {
      const k = FACT_GUARD_LABELS[w.kind] || w.kind || "事实项";
      const sev = w.severity === "high" ? "[高风险]" : "[提示]";
      lines.push(`${sev} ${k}：「${w.before || ""}」→「${w.after || ""}」`);
    }
  }
  if (Array.isArray(corrections) && corrections.length > 0) {
    lines.push(`已应用口语改口/术语纠偏：${corrections.map(([a, b]) => `「${a}」→「${b}」`).join("、")}`);
  }
  return lines.join("\n");
}

function syncAiResultState() {
  const hasOutput = Boolean($("#result")?.textContent);
  const isStale =
    aiResultMeta.sourceRevision !== null &&
    aiResultMeta.sourceRevision !== sourceRevision &&
    hasOutput;
  if (resultStaleBadge) {
    resultStaleBadge.hidden = !isStale;
  }
  if (resultStatusBadge) {
    if (aiResultMeta.status === "streaming") {
      resultStatusBadge.hidden = false;
      resultStatusBadge.textContent = "生成中草稿";
      resultStatusBadge.className = "badge is-accent";
    } else if (aiResultMeta.status === "cancelled") {
      resultStatusBadge.hidden = false;
      resultStatusBadge.textContent = "未完成草稿（已中断）";
      resultStatusBadge.className = "badge is-warn";
    } else if (aiResultMeta.status === "error") {
      resultStatusBadge.hidden = false;
      resultStatusBadge.textContent = "未完成草稿（异常中断）";
      resultStatusBadge.className = "badge is-danger";
    } else if (aiResultMeta.status === "done") {
      resultStatusBadge.hidden = false;
      resultStatusBadge.textContent = "最终结果";
      resultStatusBadge.className = "badge is-ok";
    } else {
      resultStatusBadge.hidden = true;
    }
  }
  if (resultTruncatedWarn) {
    resultTruncatedWarn.hidden = !aiResultMeta.truncated;
  }
  if (resultFactWarningsBox) {
    const text = formatFactWarnings(aiResultMeta.factWarnings);
    resultFactWarningsBox.hidden = !text;
    resultFactWarningsBox.textContent = text;
  }
  if (applyResultBtn) {
    const canApply = hasOutput && aiResultMeta.status === "done" && !isStale;
    applyResultBtn.disabled = !canApply;
    applyResultBtn.title = !hasOutput
      ? "暂无可应用的结果"
      : isStale
        ? "原文已改动，旧 AI 结果已过期，已禁止直接覆盖原文"
        : aiResultMeta.status !== "done"
          ? "未完成草稿禁止直接覆盖原文，可先复制或重新生成"
          : "用最终结果替换上方原文（支持一键撤销）";
  }
}

const updateCount = () => {
  $("#source-count").textContent = `${sourceInput.value.length} 字`;
};
function bumpSourceRevision() {
  sourceRevision += 1;
  syncAiResultState();
}
function syncWorkbenchActions() {
  const canToggleRaw = Boolean(lastVoiceRaw && lastVoiceCleaned && lastVoiceRaw !== lastVoiceCleaned);
  if (restoreRawSourceBtn) {
    restoreRawSourceBtn.hidden = !canToggleRaw;
    restoreRawSourceBtn.textContent = showingVoiceRaw ? "切回规整" : "还原原话";
  }
  if (undoApplySourceBtn) {
    undoApplySourceBtn.hidden = !lastAppliedPrevSource;
  }
  if (cancelRecordBtn) {
    cancelRecordBtn.hidden = !recorderActive;
    cancelRecordBtn.disabled = !recorderActive;
  }
}
sourceInput.addEventListener("input", () => {
  if (sourceInput.value !== lastVoiceCleaned && sourceInput.value !== lastVoiceRaw) {
    lastVoiceCleaned = "";
    lastVoiceRaw = "";
    showingVoiceRaw = false;
  }
  bumpSourceRevision();
  updateCount();
  syncWorkbenchActions();
});
updateCount();
syncWorkbenchActions();
syncAiResultState();

$("#privacy-apps-input")?.addEventListener("input", () => markDirty("privacy_apps"));
$("#clip-excluded-apps-input")?.addEventListener("input", () => markDirty("clipboard_excluded_apps"));

function tokenizeForDiff(text) {
  return String(text || "").match(/[A-Za-z0-9_]+|\s+|[\u3400-\u9fff]|./gu) || [];
}

function renderDiffView(before, after) {
  if (!resultDiffBox) return;
  resultDiffBox.replaceChildren();
  const a = tokenizeForDiff(before);
  const b = tokenizeForDiff(after);
  if (a.length > 260 || b.length > 260) {
    const del = document.createElement("span");
    del.className = "diff-del";
    del.textContent = before;
    const sep = document.createTextNode("\n→\n");
    const ins = document.createElement("span");
    ins.className = "diff-ins";
    ins.textContent = after;
    resultDiffBox.append(del, sep, ins);
    return;
  }
  const m = a.length;
  const n = b.length;
  const dp = Array.from({ length: m + 1 }, () => new Uint16Array(n + 1));
  for (let i = m - 1; i >= 0; i--) {
    for (let j = n - 1; j >= 0; j--) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const ops = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (a[i] === b[j]) {
      ops.push(["eq", a[i++]]);
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      ops.push(["del", a[i++]]);
    } else {
      ops.push(["ins", b[j++]]);
    }
  }
  while (i < m) ops.push(["del", a[i++]]);
  while (j < n) ops.push(["ins", b[j++]]);
  for (const [kind, chunk] of ops) {
    const last = resultDiffBox.lastChild;
    if (kind === "eq") {
      if (last && last.nodeType === Node.TEXT_NODE) last.textContent += chunk;
      else resultDiffBox.append(document.createTextNode(chunk));
    } else {
      const cls = kind === "del" ? "diff-del" : "diff-ins";
      if (last && last.nodeType === Node.ELEMENT_NODE && last.className === cls) {
        last.textContent += chunk;
      } else {
        const span = document.createElement("span");
        span.className = cls;
        span.textContent = chunk;
        resultDiffBox.append(span);
      }
    }
  }
}

function updateRouteBadge(route) {
  if (!resultRouteBadge) return;
  if (!route) {
    resultRouteBadge.hidden = true;
    return;
  }
  resultRouteBadge.hidden = false;
  if (route === "local") {
    resultRouteBadge.textContent = "本机离线";
    resultRouteBadge.className = "badge is-ok";
  } else {
    resultRouteBadge.textContent = "远端 API";
    resultRouteBadge.className = "badge is-warn";
  }
}

const AUDIT_OP_LABELS = {
  voice_asr: "离线语音转写",
  ai_translate: "AI 翻译",
  ai_polish: "AI 润色",
  ai_summary: "AI 摘要",
  ai_concise: "AI 精简",
  ai_formal: "AI 专业正式",
  ai_casual: "AI 自然口语",
  ai_fix_grammar: "AI 纠错顺句",
  ai_explain: "AI 清晰解释",
  ai_custom: "AI 自由指令",
  predict_llm: "本地预测推理",
  profile_distill: "画像蒸馏",
};

function renderPrivacyAudit(data) {
  const badge = $("#privacy-audit-badge");
  const list = $("#privacy-audit-list");
  const empty = $("#privacy-audit-empty");
  if (!badge || !list || !empty || !data) return;
  const outbound = Number(data.total_outbound_bytes) || 0;
  badge.textContent = data.pure_offline
    ? `纯离线 · 外发 ${formatBytes(outbound)}`
    : `累计外发 ${formatBytes(outbound)}`;
  badge.className = `badge ${outbound === 0 ? "is-ok" : "is-warn"}`;

  const entries = Array.isArray(data.entries) ? data.entries : [];
  list.replaceChildren();
  empty.hidden = entries.length > 0;
  for (const item of [...entries].reverse()) {
    const li = document.createElement("li");
    const left = document.createElement("span");
    const op = AUDIT_OP_LABELS[item.operation] || item.operation;
    const routeText =
      item.route === "local"
        ? "本机离线"
        : item.route === "blocked_offline"
          ? "纯离线拦截"
          : "远端 API";
    left.textContent = `${formatTime(item.timestamp_ms)} · ${op} · ${routeText}`;
    const right = document.createElement("strong");
    right.textContent = `外发 ${formatBytes(item.outbound_bytes)}`;
    if ((Number(item.outbound_bytes) || 0) > 0) {
      right.style.color = "var(--warning)";
    }
    li.append(left, right);
    list.append(li);
  }
}

async function loadPrivacyAudit(silent = true) {
  if (!invoke) return;
  try {
    const data = await api("privacy-audit");
    renderPrivacyAudit(data);
    if (!silent) setNotice("已刷新本地隐私活动审计", "ok");
  } catch (e) {
    if (!silent) setNotice(String(e), "error");
  }
}

$("#btn-audit-refresh")?.addEventListener("click", () => loadPrivacyAudit(false));
$("#btn-audit-clear")?.addEventListener("click", () =>
  run(
    async () => {
      await api("privacy-audit-clear");
      await loadPrivacyAudit(true);
      setNotice("已清空本地隐私审计记录", "ok");
    },
    { scope: "settings" }
  )
);

cancelAiStreamBtn?.addEventListener("click", () => {
  const id = activeWorkbenchAiId;
  if (!id || !invoke) return;
  cancelAiStreamBtn.disabled = true;
  api("ai-inline-cancel", { id, owner_id: WORKBENCH_AI_OWNER })
    .then(res => {
      if (!res?.cancelled && activeWorkbenchAiId === id) {
        cancelAiStreamBtn.disabled = false;
      }
    })
    .catch(err => {
      if (activeWorkbenchAiId === id) cancelAiStreamBtn.disabled = false;
      setNotice(`停止生成失败：${err}`, "error");
    });
});

toggleDiffBtn?.addEventListener("click", () => {
  diffVisible = !diffVisible;
  if (diffVisible) {
    renderDiffView(lastAiSourceText, lastAiOutputText);
  }
  resultDiffBox.hidden = !diffVisible;
  toggleDiffBtn.textContent = diffVisible ? "隐藏对比" : "对比改动";
});

const AI_LABELS = {
  translate: "翻译结果",
  polish: "润色结果",
  summary: "提炼摘要",
  concise: "精简结果",
  formal: "专业正式改写",
  casual: "自然口语改写",
  fix_grammar: "纠错顺句结果",
  explain: "清晰解释",
  custom: "自由指令结果",
};
all("[data-ai]").forEach(b => {
  b.onclick = () => {
    const mode = b.dataset.ai;
    const text = sourceInput.value.trim();
    if (!text) {
      setNotice("请先输入或录制需要处理的原文", "error");
      sourceInput.focus();
      return;
    }
    const customInstruction = $("#ai-custom-instruction")?.value.trim() || "";
    if (mode === "custom" && !customInstruction) {
      setNotice("请输入自由指令内容", "error");
      $("#ai-custom-instruction")?.focus();
      return;
    }
    const capturedRevision = sourceRevision;
    run(
      async () => {
        diffVisible = false;
        lastAiSourceText = text;
        lastAiOutputText = "";
        let receivedStreamText = false;
        aiResultMeta = {
          sourceRevision: capturedRevision,
          status: "streaming",
          truncated: false,
          factWarnings: [],
        };
        if (resultDiffBox) resultDiffBox.hidden = true;
        if (toggleDiffBtn) {
          toggleDiffBtn.hidden = true;
          toggleDiffBtn.textContent = "对比改动";
        }
        $("#result-title").textContent = AI_LABELS[mode] || "处理结果";
        $("#result").textContent = "";
        $("#result-card").hidden = true;
        syncAiResultState();

        const startPayload = {
          mode,
          text,
          target_lang: $("#target-lang").value,
          owner_id: WORKBENCH_AI_OWNER,
        };
        if (mode === "custom") {
          startPayload.custom_instruction = customInstruction;
        }
        const started = await api("ai-inline-start", startPayload);
        activeWorkbenchAiId = Number(started.id) || 0;
        updateRouteBadge(started.route);
        if (cancelAiStreamBtn && activeWorkbenchAiId > 0) {
          cancelAiStreamBtn.hidden = false;
          cancelAiStreamBtn.disabled = false;
        }
        let current = started;
        try {
          while (current.status === "running" && activeWorkbenchAiId > 0) {
            if (current.output_text) {
              receivedStreamText = true;
              lastAiOutputText = current.output_text;
              $("#result-card").hidden = false;
              $("#result").textContent = current.output_text;
              syncAiResultState();
            }
            await new Promise(resolve => setTimeout(resolve, 80));
            current = await api("ai-inline-poll", {
              id: activeWorkbenchAiId,
              owner_id: WORKBENCH_AI_OWNER,
            });
            if (current.route) updateRouteBadge(current.route);
          }
        } finally {
          activeWorkbenchAiId = 0;
          if (cancelAiStreamBtn) cancelAiStreamBtn.hidden = true;
        }
        loadPrivacyAudit(true);
        if (current.status === "cancelled") {
          aiResultMeta.status = "cancelled";
          aiResultMeta.truncated = Boolean(current.truncated);
          aiResultMeta.factWarnings = Array.isArray(current.fact_warnings) ? current.fact_warnings : [];
          if (!receivedStreamText) {
            $("#result").textContent = "";
            $("#result-card").hidden = true;
          }
          syncAiResultState();
          setNotice(receivedStreamText ? "已停止生成，保留未完成草稿（不可直接覆盖原文）" : "已停止生成", "idle");
          return;
        }
        if (current.status === "error") {
          aiResultMeta.status = "error";
          if (!receivedStreamText) {
            $("#result").textContent = "";
            $("#result-card").hidden = true;
          }
          syncAiResultState();
          throw new Error(current.error || "AI 处理失败");
        }
        lastAiOutputText = current.output_text || "";
        aiResultMeta = {
          sourceRevision: capturedRevision,
          status: "done",
          truncated: Boolean(current.truncated),
          factWarnings: Array.isArray(current.fact_warnings) ? current.fact_warnings : [],
        };
        $("#result").textContent = lastAiOutputText;
        $("#result-card").hidden = !lastAiOutputText;
        if (toggleDiffBtn && lastAiOutputText && lastAiOutputText !== lastAiSourceText) {
          toggleDiffBtn.hidden = false;
        }
        syncAiResultState();
        const isStaleNow = capturedRevision !== sourceRevision;
        if (isStaleNow) {
          setNotice("生成已完成，但原文期间已改动，旧结果已标为过期", "dirty");
        } else if (aiResultMeta.truncated) {
          setNotice("处理完成（注意：输出已触达长度上限，可能被截断）", "dirty");
        } else {
          setNotice(current.route === "local" ? "本机离线处理完成" : "远端 AI 处理完成", "ok");
        }
      },
      { scope: "ai", busyText: `正在执行「${AI_LABELS[mode] || "AI 处理"}」…` }
    );
  };
});

$("#copy-result").onclick = async () => {
  const txt = $("#result").textContent;
  if (!txt) return;
  try {
    await navigator.clipboard.writeText(txt);
    setNotice("已复制处理结果", "ok");
  } catch {
    setNotice("复制失败", "error");
  }
};
$("#apply-result").onclick = () => {
  const txt = $("#result").textContent;
  if (!txt) return;
  if (aiResultMeta.status !== "done") {
    setNotice("未完成草稿禁止直接覆盖原文", "error");
    return;
  }
  if (aiResultMeta.sourceRevision !== null && aiResultMeta.sourceRevision !== sourceRevision) {
    setNotice("原文已改动，旧 AI 结果已过期，禁止直接覆盖原文", "error");
    syncAiResultState();
    return;
  }
  lastAppliedPrevSource = sourceInput.value;
  sourceInput.value = txt;
  bumpSourceRevision();
  updateCount();
  syncWorkbenchActions();
  setNotice("已替换至原文输入框（可点击「撤销替换」还原）", "ok");
};
undoApplySourceBtn?.addEventListener("click", () => {
  if (!lastAppliedPrevSource) return;
  sourceInput.value = lastAppliedPrevSource;
  lastAppliedPrevSource = "";
  bumpSourceRevision();
  updateCount();
  syncWorkbenchActions();
  setNotice("已撤销替换并恢复原文", "ok");
});
restoreRawSourceBtn?.addEventListener("click", () => {
  if (!lastVoiceRaw || !lastVoiceCleaned) return;
  showingVoiceRaw = !showingVoiceRaw;
  sourceInput.value = showingVoiceRaw ? lastVoiceRaw : lastVoiceCleaned;
  bumpSourceRevision();
  updateCount();
  syncWorkbenchActions();
  setNotice(showingVoiceRaw ? "已切回原始听写文本" : "已恢复规整文本", "ok");
});

function renderWorkbenchRms(rms) {
  const bars = all("#wb-wave i");
  const label = $("#wb-rms-label");
  const raw = Math.max(0, Math.min(1, Number(rms) || 0));
  const silent = raw < 0.008;
  recordSmoothedRms = silent ? recordSmoothedRms * 0.45 : recordSmoothedRms * 0.35 + raw * 0.65;
  if (recordSmoothedRms < 0.006) recordSmoothedRms = 0;
  const visual = recordSmoothedRms <= 0 ? 0 : Math.min(1, Math.pow(recordSmoothedRms * 4.2, 0.72));
  const reduced = Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);
  bars.forEach((bar, i) => {
    const scale = visual <= 0.02
      ? 0.16
      : reduced
        ? Math.max(0.16, Math.min(1, visual * 0.85))
        : Math.max(0.16, Math.min(1, 0.16 + visual * (WB_BAR_WEIGHTS[i] || 0.7) * 0.84));
    bar.style.transform = `scaleY(${scale.toFixed(3)})`;
    bar.style.opacity = visual <= 0.02 ? "0.38" : String(Math.min(1, 0.52 + visual * 0.48).toFixed(2));
  });
  if (label) {
    label.textContent = !recorderActive ? "待机" : visual <= 0.02 ? "静音" : `${Math.round(visual * 100)}%`;
  }
}

function stopWorkbenchRms() {
  clearInterval(recordRmsTimer);
  recordRmsTimer = null;
  recordSmoothedRms = 0;
  renderWorkbenchRms(0);
  const meter = $("#wb-meter");
  if (meter) meter.hidden = true;
}

function startWorkbenchRms() {
  stopWorkbenchRms();
  const meter = $("#wb-meter");
  if (meter) meter.hidden = false;
  if (!invoke) return;
  let inFlight = false;
  recordRmsTimer = setInterval(async () => {
    if (!recorderActive || inFlight) return;
    inFlight = true;
    try {
      const res = await invoke("get_recording_rms");
      if (recorderActive) renderWorkbenchRms(res?.rms_level ?? 0);
    } catch {
      // Ignore transient poll errors
    } finally {
      inFlight = false;
    }
  }, 80);
}

function startTimer() {
  recordStartedAt = Date.now();
  $("#rec-timer").hidden = false;
  const tick = () => {
    const secs = Math.floor((Date.now() - recordStartedAt) / 1000);
    $("#rec-elapsed").textContent =
      `${String(Math.floor(secs / 60)).padStart(2, "0")}:${String(secs % 60).padStart(2, "0")}`;
  };
  tick();
  recordTimer = setInterval(tick, 500);
}
function stopTimer() {
  clearInterval(recordTimer);
  recordTimer = null;
  $("#rec-timer").hidden = true;
}

cancelRecordBtn?.addEventListener("click", async () => {
  if (!invoke || !recorderActive) return;
  recorderActive = false;
  stopTimer();
  stopWorkbenchRms();
  $("#record").textContent = "开始录音";
  syncWorkbenchActions();
  try {
    await invoke("cancel_recording");
    setNotice("已取消录音并释放音频缓冲", "idle");
  } catch (err) {
    setNotice(`取消录音失败：${err}`, "error");
  }
});

$("#record").onclick = () =>
  run(
    async () => {
      if (recorderActive) {
        recorderActive = false;
        stopTimer();
        stopWorkbenchRms();
        $("#record").textContent = "开始录音";
        syncWorkbenchActions();
        const r = await invoke("stop_recording");
        const text = r.transcript || "";
        lastVoiceCleaned = text;
        lastVoiceRaw = r.cleaned ? (r.raw_transcript || "") : "";
        showingVoiceRaw = false;
        sourceInput.value = text;
        bumpSourceRevision();
        updateCount();
        syncWorkbenchActions();
        if (voiceFactWarningsBox) {
          const warnText = formatFactWarnings(r.fact_warnings || [], r.applied_corrections || []);
          voiceFactWarningsBox.hidden = !warnText;
          voiceFactWarningsBox.textContent = warnText;
        }
        loadPrivacyAudit(true);
        const activeVoice = (modelsState?.models || []).find(m => m.capability === "voice" && m.active);
        const voiceName = activeVoice?.name || "本机离线语音";
        const fb = r.fallback_reason ? `（已自动回退：${r.fallback_reason}）` : "";
        setNotice(
          text
            ? (r.cleaned ? `${voiceName} 转写并完成规整${fb}（可一键还原原话）` : `${voiceName} 转写完成${fb}`)
            : "未识别到有效语音",
          "ok"
        );
      } else {
        lastVoiceCleaned = "";
        lastVoiceRaw = "";
        showingVoiceRaw = false;
        if (voiceFactWarningsBox) {
          voiceFactWarningsBox.hidden = true;
          voiceFactWarningsBox.textContent = "";
        }
        await invoke("start_recording");
        recorderActive = true;
        startTimer();
        startWorkbenchRms();
        $("#record").textContent = "停止并转写";
        syncWorkbenchActions();
        setNotice("正在录音（静音归静、说话跳动；可随时取消或停止转写）", "busy");
      }
    },
    { scope: "recorder", controls: [$("#record")], busyText: recorderActive ? "正在离线转写…" : "正在启动录音…" }
  );

// ================= SHORTCUTS =================
function checkShortcutConflicts() {
  const rows = all("[data-shortcut]");
  const seen = new Map();
  const errors = [];
  const predictionKey = $("[name=prediction_shortcut]");
  const predictionRow = predictionKey.closest(".row");
  predictionRow.classList.remove("has-conflict");
  const normalizeKey = value => {
    const parts = value.toLowerCase().split("+").map(part => part.trim());
    const base = parts.pop().replace(/^f0([1-9])$/, "f$1");
    const modifiers = ["ctrl", "alt", "shift"].filter(key =>
      parts.includes(key) || (key === "ctrl" && parts.includes("control"))
    );
    return [...modifiers, base === "return" ? "enter" : base].join("+");
  };
  if ($("#prediction-toggle").checked) {
    const key = normalizeKey(predictionKey.value);
    seen.set(key, { row: predictionRow, label: "预测输入" });
  }
  rows.forEach(r => r.classList.remove("has-conflict"));

  for (const row of rows) {
    const keyVal = row.querySelector("[data-binding=key]").value.trim();
    const textVal = row.querySelector("[data-binding=text]").value.trim().toLowerCase();
    const label = row.querySelector(".shortcut-title").textContent;
    if (keyVal) {
      const key = normalizeKey(keyVal);
      if (seen.has(key)) {
        const prev = seen.get(key);
        prev.row.classList.add("has-conflict");
        row.classList.add("has-conflict");
        errors.push(`快捷键 ${keyVal} 同时绑定了「${prev.label}」和「${label}」`);
      } else {
        seen.set(key, { row, label });
      }
    }
    if (textVal && !/^[a-z]+$/.test(textVal)) {
      row.classList.add("has-conflict");
      errors.push(`「${label}」的功能输入码仅支持英文字母（a–z）`);
    }
  }

  const alertBox = $("#shortcut-conflict");
  alertBox.hidden = errors.length === 0;
  alertBox.textContent = errors[0] || "";
  return errors;
}

function renderShortcuts(settings) {
  const rules = $("#shortcut-rules");
  rules.replaceChildren();
  recordingShortcut = null;

  for (const action of settings.shortcut_actions || []) {
    const binding = (settings.shortcuts || []).find(b => b.action === action.id) || {};
    const card = document.createElement("fieldset");
    card.className = "shortcut-card";
    card.dataset.shortcut = action.id;

    const legend = document.createElement("legend");
    legend.textContent = action.label;
    card.append(legend);

    const top = document.createElement("div");
    top.className = "shortcut-top";
    const title = document.createElement("span");
    title.className = "shortcut-title";
    title.textContent = action.label;
    const desc = document.createElement("span");
    desc.className = "shortcut-desc";
    desc.textContent = ACTION_DESCRIPTIONS[action.id] || "";
    top.append(title, desc);

    const grid = document.createElement("div");
    grid.className = "shortcut-grid";

    // Physical Key Field
    const keyField = document.createElement("div");
    keyField.className = "shortcut-field";
    const keyTitle = document.createElement("span");
    keyTitle.className = "shortcut-field-label";
    keyTitle.textContent = "全局实体按键";
    const group = document.createElement("div");
    group.className = "shortcut-key-controls";

    const key = document.createElement("input");
    key.dataset.binding = "key";
    key.value = binding.key || "";
    key.readOnly = true;
    key.placeholder = "未绑定";
    key.setAttribute("aria-label", `${action.label}按键`);

    const recordBtn = document.createElement("button");
    recordBtn.type = "button";
    recordBtn.className = "btn-mini";
    recordBtn.textContent = "录制";
    recordBtn.setAttribute("aria-label", `录制${action.label}按键`);
    recordBtn.onclick = () => {
      if (recordingShortcut) finishShortcut(null);
      recordingShortcut = { key, record: recordBtn, card, shift: false };
      card.classList.add("is-recording");
      recordBtn.textContent = "请按键…";
      setNotice("请按下组合键（或单按 Shift）；Esc 取消，Backspace 清除", "busy");
    };

    const clearBtn = document.createElement("button");
    clearBtn.type = "button";
    clearBtn.className = "btn-mini";
    clearBtn.textContent = "清除";
    clearBtn.setAttribute("aria-label", `清除${action.label}按键`);
    clearBtn.onclick = () => {
      key.value = "";
      checkShortcutConflicts();
      markDirty("shortcuts");
    };

    group.append(key, recordBtn, clearBtn);
    keyField.append(keyTitle, group);

    // Text Input Code Field
    const textField = document.createElement("div");
    textField.className = "shortcut-field";
    const textTitle = document.createElement("span");
    textTitle.className = "shortcut-field-label";
    textTitle.textContent = "拼音功能输入码（纯字母）";
    const text = document.createElement("input");
    text.dataset.binding = "text";
    text.value = binding.text || "";
    text.placeholder = action.id === "settings" ? "例如 setting" : "留空关闭";
    text.autocomplete = "off";
    text.spellcheck = false;
    text.autocapitalize = "none";
    text.setAttribute("aria-label", `${action.label}输入码`);
    text.oninput = () => {
      checkShortcutConflicts();
      markDirty("shortcuts");
    };
    textField.append(textTitle, text);

    grid.append(keyField, textField);
    card.append(top, grid);
    rules.append(card);
  }
  checkShortcutConflicts();
}

$("#reset-shortcuts").onclick = () => {
  const defaults = saved.shortcut_defaults || [
    { action: "toggle_language", key: "Shift", text: "" },
    { action: "settings", key: "", text: "setting" },
    { action: "clipboard", key: "", text: "" },
    { action: "lookup", key: "", text: "" },
    { action: "handwriting", key: "", text: "" },
  ];
  renderShortcuts({ ...saved, shortcuts: defaults });
  markDirty("shortcuts");
};

function readShortcuts() {
  return all("[data-shortcut]").map(row => ({
    action: row.dataset.shortcut,
    key: row.querySelector("[data-binding=key]").value,
    text: row.querySelector("[data-binding=text]").value.trim().toLowerCase(),
  }));
}

function recordPredictionShortcut() {
  if (recordingShortcut) finishShortcut(null);
  const key = $("#prediction-shortcut");
  const record = $("#record-prediction");
  const card = key.closest(".row");
  recordingShortcut = { key, record, card, prediction: true };
  card.classList.add("is-recording");
  record.textContent = "请按键…";
  record.focus();
  setNotice("请按 F1–F12 或 Ctrl/Alt 组合键，Esc 取消", "busy");
}

$("#record-prediction").onclick = recordPredictionShortcut;
$("#prediction-shortcut").onclick = recordPredictionShortcut;

function finishShortcut(key) {
  const capture = recordingShortcut;
  if (!capture) return;
  capture.card.classList.remove("is-recording");
  capture.record.textContent = "录制";
  recordingShortcut = null;
  if (key !== null) {
    capture.key.value = key;
    const conflicts = checkShortcutConflicts();
    markDirty(capture.prediction ? "prediction_shortcut" : "shortcuts");
    if (conflicts.length) setNotice(conflicts[0], "error");
  } else {
    setNotice(dirty ? "有未保存的更改" : "已取消录制", dirty ? "dirty" : "idle");
  }
}

window.addEventListener(
  "keydown",
  e => {
    if (!recordingShortcut) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") return finishShortcut(null);
    if (e.key === "Backspace" || e.key === "Delete") return finishShortcut(recordingShortcut.prediction ? null : "");
    if (e.key === "Shift") {
      recordingShortcut.shift = !recordingShortcut.prediction && !e.ctrlKey && !e.altKey && !e.metaKey;
      return;
    }
    recordingShortcut.shift = false;
    if (["Control", "Alt", "Meta"].includes(e.key)) return;
    const functionKey = /^F([1-9]|1[0-2])$/.test(e.key);
    const combo = (e.ctrlKey || e.altKey) && /^([a-zA-Z0-9 ]|Enter)$/.test(e.key);
    if (e.metaKey || !(functionKey || combo)) {
      setNotice(recordingShortcut.prediction
        ? "请按 F1–F12，或用 Ctrl/Alt 搭配字母、数字、空格或回车"
        : "请使用 Ctrl/Alt 组合键、F1–F12，或单按 Shift", "error");
      return;
    }
    const base = e.key === " " ? "Space" : e.key === "Enter" ? "Enter" : e.key.toUpperCase();
    const parts = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", base].filter(Boolean);
    finishShortcut(parts.join("+"));
  },
  true
);

window.addEventListener(
  "keyup",
  e => {
    if (recordingShortcut && e.key === "Shift" && recordingShortcut.shift) {
      e.preventDefault();
      finishShortcut("Shift");
    }
  },
  true
);

window.addEventListener("blur", () => {
  if (recordingShortcut) finishShortcut(null);
});

// ================= MODEL CENTER =================
const CAPABILITY_LABELS = {
  grammar: "语法增强",
  handwriting: "手写识别",
  reranker: "语义重排",
  voice: "离线语音",
  local_llm: "本地智能",
};

const RAM_TIER_LABELS = {
  low: "轻量档位",
  standard: "标准档位",
  high: "高性能档位",
  unknown: "内存未知",
};

function formatRam(mb) {
  const n = Number(mb) || 0;
  if (n <= 0) return "未知";
  return n >= 1024 ? `${(n / 1024).toFixed(n % 1024 === 0 ? 0 : 1)} GB` : `${n} MB`;
}

function modelTotalBytes(model) {
  return (model.files || []).reduce((sum, f) => sum + (Number(f.size) || 0), 0);
}

function stopModelsPolling() {
  if (modelsPollTimer) {
    clearInterval(modelsPollTimer);
    modelsPollTimer = null;
  }
}

function syncModelsPolling(state) {
  const models = state?.models || [];
  const nextDownloading = new Set();
  for (const m of models) {
    const status = m.download?.status;
    if (status === "downloading") {
      nextDownloading.add(m.id);
    } else if (activeDownloads.has(m.id)) {
      if (status === "completed") {
        setNotice(`模型「${m.name}」已下载并热加载启用`, "ok");
      } else if (status === "failed") {
        setNotice(`模型「${m.name}」下载失败：${m.download?.error || "未知错误"}`, "error");
      } else if (status === "cancelled") {
        setNotice(`已取消下载「${m.name}」`, "idle");
      }
    }
  }
  activeDownloads = nextDownloading;

  if (activeDownloads.size > 0 && invoke) {
    if (!modelsPollTimer) {
      modelsPollTimer = setInterval(() => {
        api("models-state")
          .then(next => {
            modelsState = next;
            modelsLoaded = true;
            renderModels();
            syncModelsPolling(next);
          })
          .catch(() => stopModelsPolling());
      }, 600);
    }
  } else {
    stopModelsPolling();
  }
}

const VOICE_PREVIEW_ID = "voice-sensevoice-small";
const VOICE_FINAL_ID = "voice-qwen3-asr-0.6b";
const VOICE_ROLE_LABELS = {
  [VOICE_PREVIEW_ID]: "快速预览语音（SenseVoice）",
  [VOICE_FINAL_ID]: "高精定稿语音（Qwen3-ASR）",
};
const READINESS_STAGES = [
  { id: "not_installed", label: "未安装" },
  { id: "verified", label: "已校验" },
  { id: "loadable", label: "可加载" },
  { id: "self_checked", label: "自检通过" },
  { id: "warmed", label: "已预热" },
];

function isCoexistingVoicePair(idA, idB) {
  return (
    (idA === VOICE_PREVIEW_ID && idB === VOICE_FINAL_ID) ||
    (idA === VOICE_FINAL_ID && idB === VOICE_PREVIEW_ID)
  );
}

function modelReadinessRank(readiness, model) {
  const key = readiness || (model?.installed || model?.bundled ? "verified" : "not_installed");
  const idx = READINESS_STAGES.findIndex(s => s.id === key);
  return idx >= 0 ? idx : 0;
}

function buildReadinessStepper(model) {
  const rank = modelReadinessRank(model.readiness, model);
  const hasErr = Boolean(model.readiness_error);
  const stepper = document.createElement("div");
  stepper.className = "readiness-stepper";
  stepper.setAttribute("aria-label", `${model.name} 五态自检进度`);
  READINESS_STAGES.forEach((stage, idx) => {
    const step = document.createElement("div");
    let cls = "readiness-step";
    if (idx < rank) cls += " is-done";
    else if (idx === rank) cls += hasErr ? " is-error" : rank === 0 ? "" : " is-current";
    step.className = cls;
    const dot = document.createElement("span");
    dot.className = "readiness-dot";
    dot.setAttribute("aria-hidden", "true");
    const label = document.createElement("span");
    label.textContent = stage.label;
    step.append(dot, label);
    stepper.append(step);
  });
  return stepper;
}

async function runModelReadinessCheck(model, target = "self_checked") {
  if (!invoke || modelCheckingIds.has(model.id)) return;
  modelCheckingIds.add(model.id);
  renderModels();
  setNotice(
    target === "warmed"
      ? `正在预热「${model.name}」并校验推理输出…`
      : `正在对「${model.name}」执行五态自检…`,
    "busy"
  );
  try {
    const updated = await api("models-check-readiness", { id: model.id, target });
    if (modelsState?.models && updated?.id) {
      modelsState.models = modelsState.models.map(item =>
        item.id === updated.id ? { ...item, ...updated } : item
      );
    }
    if (updated?.readiness_error) {
      setNotice(`模型「${model.name}」自检未通过：${updated.readiness_error}`, "error");
    } else {
      const stageLabel = READINESS_STAGES[modelReadinessRank(updated?.readiness, updated)]?.label || "自检通过";
      setNotice(`模型「${model.name}」已达到「${stageLabel}」状态`, "ok");
    }
  } catch (err) {
    setNotice(`模型「${model.name}」自检失败：${err}`, "error");
  } finally {
    modelCheckingIds.delete(model.id);
    renderModels();
  }
}

const MODEL_GROUP_DEFS = [
  { id: "input", title: "输入与语言增强", subtitle: "万象长句语法解码与上下文语义重排", caps: ["grammar", "reranker"] },
  { id: "multimodal", title: "多模态交互", subtitle: "离线手写认字与双角色语音协同（快速预览 + 高精定稿）", caps: ["handwriting", "voice"] },
  { id: "ai", title: "本地大模型与智能预测", subtitle: "端侧语境预测、用户画像蒸馏与离线 AI 工具", caps: ["local_llm"] },
];
const MODEL_CAP_DEFS = {
  grammar: { title: "中文语法模型", subtitle: "提升全拼与双拼长句切分及语境排序" },
  reranker: { title: "语义重排模型", subtitle: "连续手写模糊字位重排与语义增强" },
  handwriting: { title: "离线手写识别", subtitle: "单字查音与连续手写联句（含生僻字索引）" },
  voice: { title: "离线语音转写（双角色可共存）", subtitle: "SenseVoice 快速预览与 Qwen3-ASR 高精定稿可同时启用，失败自动无缝回退" },
  local_llm: { title: "本地 Qwen3 推理", subtitle: "按内存档位选择低 / 中 / 高精端侧预测与 AI" },
};
let modelNav = { group: null, cap: null };

function modelTierLabel(m) {
  const rec = Number(m.recommended_ram_mb) || 0;
  if (rec <= 2048) return "低配 · 轻量档";
  if (rec <= 6144) return "中配 · 均衡档";
  return "高配 · 旗舰档";
}

function renderModels() {
  const list = $("#models-list");
  const empty = $("#models-empty");
  const ramBadge = $("#ram-tier-badge");
  const storeSub = $("#models-store-sub");
  if (!list || !empty) return;

  if (!modelsState) {
    list.replaceChildren();
    empty.hidden = false;
    empty.textContent = invoke ? "尚未读取到模型状态，请确认输入服务已运行后点击「刷新状态」" : "界面预览模式";
    return;
  }

  const tier = modelsState.ram_tier || "unknown";
  const ramText = modelsState.total_ram_mb > 0 ? formatRam(modelsState.total_ram_mb) : "";
  ramBadge.textContent = ramText ? `${RAM_TIER_LABELS[tier] || tier} · ${ramText}` : (RAM_TIER_LABELS[tier] || tier);
  ramBadge.className = `badge ${tier === "low" ? "is-warn" : tier === "high" ? "is-ok" : "is-accent"}`;

  if (modelsState.store_root) {
    storeSub.textContent = `存储目录：${modelsState.store_root} · 下载完成或切换开关后自动热加载生效`;
  }

  const onlineBlocked = isOnlineBlocked();
  const models = modelsState.models || [];
  list.replaceChildren();
  empty.hidden = models.length > 0;
  if (!models.length) {
    empty.textContent = "模型目录为空";
    return;
  }

  const knownCaps = new Set(MODEL_GROUP_DEFS.flatMap(g => g.caps));
  const extraCaps = [...new Set(models.map(m => m.capability).filter(c => c && !knownCaps.has(c)))];
  const groups = extraCaps.length
    ? [...MODEL_GROUP_DEFS, { id: "other", title: "扩展模型", subtitle: "自定义目录中的扩展能力模型", caps: extraCaps }]
    : MODEL_GROUP_DEFS;

  if (modelNav.group) {
    const curGroup = groups.find(g => g.id === modelNav.group);
    const navBar = document.createElement("div");
    navBar.className = "model-card";
    navBar.style.display = "flex";
    navBar.style.justifyContent = "space-between";
    navBar.style.alignItems = "center";
    navBar.style.padding = "10px 14px";

    const crumbs = document.createElement("div");
    crumbs.style.display = "flex";
    crumbs.style.gap = "6px";
    crumbs.style.alignItems = "center";
    const rootLink = document.createElement("button");
    rootLink.type = "button";
    rootLink.className = "btn-ghost";
    rootLink.textContent = "模型目录";
    rootLink.onclick = () => { modelNav = { group: null, cap: null }; renderModels(); };
    crumbs.append(rootLink);
    if (curGroup) {
      const sep1 = document.createElement("span");
      sep1.textContent = "›";
      const grpLink = document.createElement("button");
      grpLink.type = "button";
      grpLink.className = "btn-ghost";
      grpLink.textContent = curGroup.title;
      grpLink.onclick = () => { modelNav = { group: curGroup.id, cap: null }; renderModels(); };
      crumbs.append(sep1, grpLink);
    }
    if (modelNav.cap) {
      const sep2 = document.createElement("span");
      sep2.textContent = "›";
      const capSpan = document.createElement("strong");
      capSpan.textContent = MODEL_CAP_DEFS[modelNav.cap]?.title || CAPABILITY_LABELS[modelNav.cap] || modelNav.cap;
      crumbs.append(sep2, capSpan);
    }
    const backBtn = document.createElement("button");
    backBtn.type = "button";
    backBtn.className = "btn-ghost";
    backBtn.textContent = "← 返回上级";
    backBtn.onclick = () => {
      if (modelNav.cap) modelNav = { group: modelNav.group, cap: null };
      else modelNav = { group: null, cap: null };
      renderModels();
    };
    navBar.append(crumbs, backBtn);
    list.append(navBar);
  }

  // Level 1: Primary Category Directories
  if (!modelNav.group) {
    for (const grp of groups) {
      const grpModels = models.filter(m => grp.caps.includes(m.capability));
      if (!grpModels.length) continue;
      const activeCnt = grpModels.filter(m => m.active).length;
      const installedCnt = grpModels.filter(m => m.installed || m.bundled).length;
      const card = document.createElement("article");
      card.className = `model-card${activeCnt > 0 ? " is-active" : ""}`;
      card.style.cursor = "pointer";
      card.onclick = () => {
        const availCaps = grp.caps.filter(c => grpModels.some(m => m.capability === c));
        modelNav = { group: grp.id, cap: availCaps.length === 1 ? availCaps[0] : null };
        renderModels();
      };
      const head = document.createElement("div");
      head.className = "model-head";
      const tg = document.createElement("div");
      tg.className = "model-title-group";
      const tl = document.createElement("div");
      tl.className = "model-title-line";
      const t = document.createElement("span");
      t.className = "model-title";
      t.textContent = grp.title;
      const b = document.createElement("span");
      b.className = activeCnt > 0 ? "badge is-ok" : "badge";
      b.textContent = activeCnt > 0 ? `已启用 ${activeCnt} 项` : `共 ${grpModels.length} 个模型`;
      tl.append(t, b);
      if (installedCnt > 0) {
        const ib = document.createElement("span");
        ib.className = "badge is-accent";
        ib.textContent = `已安装 ${installedCnt}`;
        tl.append(ib);
      }
      const d = document.createElement("p");
      d.className = "model-desc";
      d.textContent = grp.subtitle;
      tg.append(tl, d);
      const arrow = document.createElement("span");
      arrow.className = "badge";
      arrow.textContent = "进入 ›";
      head.append(tg, arrow);
      card.append(head);
      list.append(card);
    }
    return;
  }

  // Level 2: Sub-feature Directories
  if (!modelNav.cap) {
    const curGroup = groups.find(g => g.id === modelNav.group);
    const subCaps = (curGroup?.caps || []).filter(c => models.some(m => m.capability === c));
    for (const cap of subCaps) {
      const capModels = models.filter(m => m.capability === cap).sort((a, b) => (a.recommended_ram_mb || 0) - (b.recommended_ram_mb || 0));
      const def = MODEL_CAP_DEFS[cap] || { title: CAPABILITY_LABELS[cap] || cap, subtitle: "" };
      const activeCnt = capModels.filter(m => m.active).length;
      const tiers = [...new Set(capModels.map(modelTierLabel))].join(" / ");
      const card = document.createElement("article");
      card.className = `model-card${activeCnt > 0 ? " is-active" : ""}`;
      card.style.cursor = "pointer";
      card.onclick = () => { modelNav = { group: modelNav.group, cap }; renderModels(); };
      const head = document.createElement("div");
      head.className = "model-head";
      const tg = document.createElement("div");
      tg.className = "model-title-group";
      const tl = document.createElement("div");
      tl.className = "model-title-line";
      const t = document.createElement("span");
      t.className = "model-title";
      t.textContent = def.title;
      const tb = document.createElement("span");
      tb.className = "badge is-accent";
      tb.textContent = tiers;
      const sb = document.createElement("span");
      sb.className = activeCnt > 0 ? "badge is-ok" : "badge";
      sb.textContent = activeCnt > 0 ? "已启用" : "未启用";
      tl.append(t, tb, sb);
      const d = document.createElement("p");
      d.className = "model-desc";
      d.textContent = def.subtitle;
      tg.append(tl, d);
      const arrow = document.createElement("span");
      arrow.className = "badge";
      arrow.textContent = "查看档位 ›";
      head.append(tg, arrow);
      card.append(head);
      list.append(card);
    }
    return;
  }

  // Level 3: Tiered Models (Low / Mid / High)
  if (modelNav.cap === "voice") {
    const banner = document.createElement("div");
    banner.className = "voice-coexist-banner";
    banner.textContent =
      "双语音角色可共存协同：SenseVoice-Small 负责低延迟实时预览，Qwen3-ASR-0.6B 负责高精定稿；两者可同时开启，任一后端加载或推理失败时核心自动无缝回退至另一可用后端。";
    list.append(banner);
  }
  if (modelNav.cap === "local_llm") {
    const builtin = document.createElement("article");
    builtin.className = "model-card is-active";
    builtin.innerHTML = `<div class="model-head"><div class="model-title-group"><div class="model-title-line"><span class="model-title">低配 · 内置算法预测引擎</span><span class="badge is-accent">低配 · 零体积</span><span class="badge is-ok">全机型推荐</span></div><p class="model-desc">无需下载大模型，基于本地词典前缀续写与个人习惯记忆实现零延迟预测</p><div class="model-meta">体积 0 B · 纯本地即时生效</div></div><span class="badge is-ok">内置已启用</span></div>`;
    list.append(builtin);
  }

  const visibleModels = models
    .filter(m => m.capability === modelNav.cap)
    .sort((a, b) => (a.recommended_ram_mb || 0) - (b.recommended_ram_mb || 0));

  for (const m of visibleModels) {
    const card = document.createElement("article");
    card.className = `model-card${m.active ? " is-active" : ""}`;
    const dl = m.download;
    const isDownloading = dl?.status === "downloading";
    const isChecking = modelCheckingIds.has(m.id);
    const modelScopeBusy = isScopePending("models");
    const totalBytes = modelTotalBytes(m);

    const head = document.createElement("div");
    head.className = "model-head";

    const titleGroup = document.createElement("div");
    titleGroup.className = "model-title-group";

    const titleLine = document.createElement("div");
    titleLine.className = "model-title-line";
    const title = document.createElement("span");
    title.className = "model-title";
    title.textContent = m.name;
    titleLine.append(title);

    if (VOICE_ROLE_LABELS[m.id]) {
      const roleTag = document.createElement("span");
      roleTag.className = m.id === VOICE_FINAL_ID ? "badge is-ok" : "badge is-accent";
      roleTag.textContent = VOICE_ROLE_LABELS[m.id];
      titleLine.append(roleTag);
    }

    const tierTag = document.createElement("span");
    tierTag.className = "badge is-accent";
    tierTag.textContent = modelTierLabel(m);
    titleLine.append(tierTag);

    const fitTag = document.createElement("span");
    if (m.fit === "recommended") {
      fitTag.className = "badge is-ok";
      fitTag.textContent = "内存推荐";
    } else if (m.fit === "compatible") {
      fitTag.className = "badge";
      fitTag.textContent = "内存兼容";
    } else {
      fitTag.className = "badge is-warn";
      fitTag.textContent = `超出推荐内存（最低 ${formatRam(m.min_ram_mb)}）`;
    }
    titleLine.append(fitTag);

    const desc = document.createElement("p");
    desc.className = "model-desc";
    desc.textContent = m.description;

    const meta = document.createElement("div");
    meta.className = "model-meta";
    meta.textContent = [
      `版本 ${m.version}`,
      `体积 ${formatBytes(totalBytes)}`,
      `内存要求 ${formatRam(m.min_ram_mb)} / 推荐 ${formatRam(m.recommended_ram_mb)}`,
      m.license,
    ].filter(Boolean).join(" · ");

    titleGroup.append(titleLine, desc, meta);

    const statusBadge = document.createElement("span");
    if (isDownloading) {
      statusBadge.className = "badge is-accent";
      statusBadge.textContent = "下载中";
    } else if (isChecking) {
      statusBadge.className = "badge is-accent";
      statusBadge.textContent = "自检中…";
    } else if (m.readiness_error) {
      statusBadge.className = "badge is-danger";
      statusBadge.textContent = "自检异常";
    } else if (m.active) {
      statusBadge.className = "badge is-ok";
      statusBadge.textContent = m.installed ? "已下载 · 已启用" : "本地内置 · 已启用";
    } else if (m.installed || m.bundled) {
      statusBadge.className = "badge";
      statusBadge.textContent = m.installed ? "已下载 · 未启用" : "本地内置 · 未启用";
    } else {
      statusBadge.className = "badge";
      statusBadge.textContent = "未下载";
    }

    head.append(titleGroup, statusBadge);
    card.append(head);
    card.append(buildReadinessStepper(m));

    if (m.readiness_error) {
      const rErr = document.createElement("div");
      rErr.className = "model-error";
      rErr.textContent = `自检失败原因：${m.readiness_error}`;
      card.append(rErr);
    }

    if (isDownloading) {
      const box = document.createElement("div");
      box.className = "model-progress";
      const dlTotal = Number(dl.total_bytes) || totalBytes || 1;
      const dlDone = Math.min(Number(dl.downloaded_bytes) || 0, dlTotal);
      const pct = Math.min(100, Math.round((dlDone / dlTotal) * 100));

      const top = document.createElement("div");
      top.className = "model-progress-top";
      const fileLabel = document.createElement("span");
      fileLabel.textContent = dl.current_file ? `正在下载 ${dl.current_file}` : "正在校验与下载…";
      const bytesLabel = document.createElement("span");
      bytesLabel.textContent = `${formatBytes(dlDone)} / ${formatBytes(dlTotal)} (${pct}%)`;
      top.append(fileLabel, bytesLabel);

      const bar = document.createElement("div");
      bar.className = "model-bar";
      const fill = document.createElement("div");
      fill.className = "model-bar-fill";
      fill.style.width = `${pct}%`;
      bar.append(fill);

      box.append(top, bar);
      card.append(box);
    } else if (dl?.status === "failed" && dl.error) {
      const err = document.createElement("div");
      err.className = "model-error";
      err.textContent = `上次下载失败：${dl.error}`;
      card.append(err);
    }

    const foot = document.createElement("div");
    foot.className = "model-foot";

    const toggleWrap = document.createElement("label");
    toggleWrap.className = "model-toggle";
    const toggle = document.createElement("input");
    toggle.type = "checkbox";
    toggle.className = "switch";
    toggle.checked = Boolean(m.enabled && (m.installed || m.bundled));
    toggle.disabled = modelScopeBusy || isChecking || isDownloading || (!m.installed && !m.bundled);
    toggle.setAttribute("aria-label", `启用${m.name}`);
    toggle.onchange = () => {
      const nextEnabled = toggle.checked;
      const peerList = modelsState?.models || [];
      const coexistingVoice = nextEnabled
        ? peerList.find(x => isCoexistingVoicePair(m.id, x.id) && x.active)?.name || ""
        : "";
      const replacedPeer = nextEnabled
        ? (peerList.find(
            x =>
              x.capability === m.capability &&
              x.id !== m.id &&
              !isCoexistingVoicePair(m.id, x.id) &&
              x.active
          )?.name || "")
        : "";
      run(
        async () => {
          modelsState = await api("models-set-enabled", { id: m.id, enabled: nextEnabled });
          renderModels();
          syncModelsPolling(modelsState);
          setNotice(
            nextEnabled
              ? coexistingVoice
                ? `已启用「${m.name}」，与「${coexistingVoice}」双角色共存协同`
                : replacedPeer
                  ? `已切换为「${m.name}」，已自动关闭「${replacedPeer}」并释放缓存`
                  : `已启用「${m.name}」并完成热加载`
              : `已停用「${m.name}」并释放缓存`,
            "ok"
          );
        },
        { scope: "models" }
      );
    };
    const toggleText = document.createElement("span");
    toggleText.textContent = m.installed || m.bundled ? (m.enabled ? "功能已启用" : "已暂停使用") : "下载后可启用";
    toggleWrap.append(toggle, toggleText);

    const actions = document.createElement("div");
    actions.className = "model-actions";

    if ((m.installed || m.bundled) && !isDownloading) {
      const checkBtn = document.createElement("button");
      checkBtn.type = "button";
      checkBtn.className = "btn-ghost";
      checkBtn.disabled = isChecking || !m.enabled;
      checkBtn.textContent = isChecking ? "自检中…" : "一键自检";
      checkBtn.title = m.enabled ? "验证文件完整性、加载能力与实际推理输出" : "请先启用该模型后再执行自检";
      checkBtn.onclick = () => runModelReadinessCheck(m, "self_checked");
      actions.append(checkBtn);

      const warmBtn = document.createElement("button");
      warmBtn.type = "button";
      warmBtn.className = "btn-mini";
      warmBtn.disabled = isChecking || !m.enabled;
      warmBtn.textContent = "预热";
      warmBtn.title = "预热模型运行时缓存以降低首次响应延迟";
      warmBtn.onclick = () => runModelReadinessCheck(m, "warmed");
      actions.append(warmBtn);
    }

    if (isDownloading) {
      const cancelBtn = document.createElement("button");
      cancelBtn.type = "button";
      cancelBtn.className = "btn-danger-ghost";
      cancelBtn.textContent = "取消下载";
      cancelBtn.onclick = () =>
        run(
          async () => {
            modelsState = await api("models-cancel", { id: m.id });
            renderModels();
            syncModelsPolling(modelsState);
            setNotice(`已取消下载「${m.name}」`, "idle");
          },
          { scope: "models", allowConcurrent: true }
        );
      actions.append(cancelBtn);
    } else if (!m.installed) {
      const dlBtn = document.createElement("button");
      dlBtn.type = "button";
      dlBtn.className = "online btn-accent-soft";
      dlBtn.disabled = onlineBlocked || modelScopeBusy;
      dlBtn.textContent =
        dl?.status === "failed"
          ? "重试下载"
          : m.fit === "exceeds_ram"
            ? "仍要下载"
            : m.bundled
              ? "下载到用户目录"
              : "下载并启用";
      dlBtn.onclick = () =>
        run(
          async () => {
            modelsState = await api("models-download", { id: m.id });
            renderModels();
            syncModelsPolling(modelsState);
            setNotice(`开始下载「${m.name}」…`, "busy");
          },
          { scope: "models" }
        );
      actions.append(dlBtn);
    }

    if (m.installed && !isDownloading) {
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      const confirming = confirmDeleteModel.id === m.id;
      delBtn.className = "btn-danger-ghost";
      delBtn.disabled = modelScopeBusy || isChecking;
      delBtn.textContent = confirming ? "确认删除文件" : "删除模型";
      delBtn.onclick = () => {
        if (confirmDeleteModel.id !== m.id) {
          clearTimeout(confirmDeleteModel.timer);
          confirmDeleteModel = {
            id: m.id,
            timer: setTimeout(() => {
              confirmDeleteModel = { id: null, timer: null };
              renderModels();
            }, 3500),
          };
          renderModels();
          return;
        }
        clearTimeout(confirmDeleteModel.timer);
        confirmDeleteModel = { id: null, timer: null };
        run(
          async () => {
            modelsState = await api("models-delete", { id: m.id });
            renderModels();
            syncModelsPolling(modelsState);
            setNotice(`已删除「${m.name}」并释放空间`, "ok");
          },
          { scope: "models" }
        );
      };
      actions.append(delBtn);
    }

    foot.append(toggleWrap, actions);
    card.append(foot);
    list.append(card);
  }
}

async function loadModels(silent = false) {
  if (!invoke) {
    modelsState = {
      total_ram_mb: 16384,
      ram_tier: "high",
      store_root: "~/.local/share/vitral/model_store",
      models: [
        {
          id: VOICE_PREVIEW_ID,
          capability: "voice",
          name: "SenseVoice-Small",
          description: "低延迟快速语音预览引擎，可与 Qwen3-ASR 共存协同",
          version: "1.0",
          license: "Apache-2.0",
          min_ram_mb: 1024,
          recommended_ram_mb: 2048,
          files: [{ size: 228000000 }],
          fit: "recommended",
          installed: true,
          bundled: false,
          enabled: true,
          active: true,
          readiness: "self_checked",
          readiness_error: null,
          download: null,
        },
        {
          id: VOICE_FINAL_ID,
          capability: "voice",
          name: "Qwen3-ASR-0.6B",
          description: "高精定稿离线语音识别引擎，支持个人术语热词偏置",
          version: "1.0",
          license: "Apache-2.0",
          min_ram_mb: 2048,
          recommended_ram_mb: 4096,
          files: [{ size: 612000000 }],
          fit: "recommended",
          installed: true,
          bundled: false,
          enabled: true,
          active: true,
          readiness: "verified",
          readiness_error: null,
          download: null,
        },
      ],
    };
    modelsLoaded = true;
    renderModels();
    return;
  }
  await run(
    async () => {
      modelsState = await api("models-state");
      modelsLoaded = true;
      renderModels();
      syncModelsPolling(modelsState);
      if (!silent) setNotice("已刷新模型状态", "ok");
    },
    { scope: "models", silent }
  );
}

$("#models-refresh")?.addEventListener("click", () => loadModels(false));
$("#models-update-catalog")?.addEventListener("click", () =>
  run(
    async () => {
      const customUrl = $("#model-catalog-url")?.value.trim() || "";
      const payload = customUrl ? { url: customUrl } : {};
      modelsState = await api("models-refresh-catalog", payload);
      modelsLoaded = true;
      renderModels();
      syncModelsPolling(modelsState);
      setNotice("模型目录已更新", "ok");
    },
    { scope: "models" }
  )
);

// ================= PARAMETERIZED DYNAMIC TEMPLATES =================
function extractTemplateVars(body) {
  const vars = [];
  const seen = new Set();
  const re = /\$\{([A-Za-z0-9_]+)(?::[^}]*)?\}/g;
  for (const m of String(body || "").matchAll(re)) {
    const key = m[1];
    if (key && !seen.has(key)) {
      seen.add(key);
      vars.push(key);
    }
  }
  return vars;
}

function syncTemplateVarInputs() {
  const box = $("#tpl-vars-inputs");
  const body = $("#tpl-body")?.value || "";
  if (!box) return;
  const builtinAuto = new Set([
    "date",
    "iso_date",
    "time",
    "datetime",
    "weekday",
    "clipboard",
    "selection",
    "uuid",
  ]);
  const vars = extractTemplateVars(body).filter(k => !builtinAuto.has(k));
  const existing = new Map(
    [...box.querySelectorAll("input[data-tpl-var]")].map(el => [el.dataset.tplVar, el.value])
  );
  box.replaceChildren();
  box.hidden = vars.length === 0;
  for (const key of vars) {
    const label = document.createElement("label");
    label.className = "profile-field";
    const span = document.createElement("span");
    span.textContent = `变量 ${key}（可留空由剪贴板自动识别）`;
    const input = document.createElement("input");
    input.type = "text";
    input.dataset.tplVar = key;
    input.value = existing.get(key) || "";
    input.placeholder = `测试值：${key}`;
    label.append(span, input);
    box.append(label);
  }
}

function renderTemplatePreviewResult(rendered) {
  const box = $("#tpl-preview-box");
  const view = $("#tpl-preview-rendered");
  const cursorBadge = $("#tpl-cursor-badge");
  const meta = $("#tpl-preview-meta");
  if (!box || !view || !rendered) return;

  const text = String(rendered.text || "");
  const chars = [...text];
  const delta = Number(rendered.cursor_delta_chars) || 0;
  const splitIdx = Math.max(0, Math.min(chars.length, chars.length + delta));
  const before = chars.slice(0, splitIdx).join("");
  const after = chars.slice(splitIdx).join("");

  view.replaceChildren(document.createTextNode(before));
  const caret = document.createElement("span");
  caret.className = "tpl-cursor-caret";
  caret.textContent = "$|$";
  caret.title = "展开后光标将自动停在此处";
  view.append(caret, document.createTextNode(after));

  if (cursorBadge) {
    cursorBadge.textContent = delta < 0 ? `光标回移 ${Math.abs(delta)} 字` : "光标停在末尾";
  }
  if (meta) {
    const bits = [];
    const filled = Array.isArray(rendered.filled_vars) ? rendered.filled_vars : [];
    const unresolved = Array.isArray(rendered.unresolved_vars) ? rendered.unresolved_vars : [];
    if (filled.length) {
      bits.push(`已填充：${filled.map(([k, v]) => `${k}=${v}`).join(" · ")}`);
    }
    if (unresolved.length) {
      bits.push(`未解析变量：${unresolved.join("、")}`);
    }
    meta.textContent = bits.join(" ｜ ") || "全部变量已就绪";
  }
  box.dataset.renderedText = text;
  box.hidden = false;
}

function resetTemplateEditor() {
  editingTemplateId = "";
  if ($("#tpl-name")) $("#tpl-name").value = "";
  if ($("#tpl-trigger")) $("#tpl-trigger").value = "";
  if ($("#tpl-scope-app")) $("#tpl-scope-app").value = "";
  if ($("#tpl-tags")) $("#tpl-tags").value = "";
  if ($("#tpl-body")) $("#tpl-body").value = "";
  if ($("#tpl-preview-box")) $("#tpl-preview-box").hidden = true;
  syncTemplateVarInputs();
}

function fillTemplateEditor(tpl) {
  editingTemplateId = tpl.id || "";
  if ($("#tpl-name")) $("#tpl-name").value = tpl.name || "";
  if ($("#tpl-trigger")) $("#tpl-trigger").value = tpl.trigger || "";
  if ($("#tpl-scope-app")) $("#tpl-scope-app").value = tpl.scope_app || "";
  if ($("#tpl-tags")) $("#tpl-tags").value = (tpl.tags || []).join(", ");
  if ($("#tpl-body")) $("#tpl-body").value = tpl.body || "";
  syncTemplateVarInputs();
}

function renderTemplatesList() {
  const list = $("#templates-list");
  const empty = $("#templates-empty");
  if (!list || !empty) return;
  list.replaceChildren();
  empty.hidden = templatesList.length > 0;
  for (const tpl of templatesList) {
    const li = document.createElement("li");
    li.className = "clip-item";

    const body = document.createElement("div");
    body.className = "clip-body";
    const title = document.createElement("div");
    title.className = "clip-text";
    title.textContent = `${tpl.name || tpl.id} — ${tpl.body}`;
    const meta = document.createElement("div");
    meta.className = "clip-meta";
    if (tpl.trigger) {
      const trig = document.createElement("span");
      trig.className = "clip-code-pill";
      trig.textContent = `/tpl ${tpl.trigger}`;
      meta.append(trig);
    }
    if (tpl.scope_app) {
      const sc = document.createElement("span");
      sc.className = "clip-group-pill";
      sc.textContent = `应用：${tpl.scope_app}`;
      meta.append(sc);
    }
    for (const tag of tpl.tags || []) {
      const tg = document.createElement("span");
      tg.className = "clip-group-pill";
      tg.textContent = tag;
      meta.append(tg);
    }
    body.append(title, meta);

    const actions = document.createElement("div");
    actions.className = "clip-actions";

    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "btn-mini";
    editBtn.textContent = "编辑";
    editBtn.onclick = () => {
      fillTemplateEditor(tpl);
      $("#tpl-body")?.focus();
    };

    const renderBtn = document.createElement("button");
    renderBtn.type = "button";
    renderBtn.className = "btn-mini";
    renderBtn.textContent = "试渲染";
    renderBtn.onclick = () => {
      fillTemplateEditor(tpl);
      renderCurrentTemplate(tpl.id);
    };

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "btn-mini is-danger";
    delBtn.textContent = "删除";
    delBtn.onclick = () =>
      run(
        async () => {
          const res = await api("template-delete", { id: tpl.id });
          templatesList = Array.isArray(res?.templates) ? res.templates : [];
          if (editingTemplateId === tpl.id) resetTemplateEditor();
          renderTemplatesList();
          setNotice(`已删除模板「${tpl.name || tpl.id}」`, "ok");
        },
        { scope: "templates" }
      );

    actions.append(editBtn, renderBtn, delBtn);
    li.append(body, actions);
    list.append(li);
  }
}

async function loadTemplates(silent = true) {
  if (!invoke) return;
  await run(
    async () => {
      const res = await api("template-list");
      templatesList = Array.isArray(res?.templates) ? res.templates : [];
      renderTemplatesList();
      if (!silent) setNotice(`已加载 ${templatesList.length} 个参数化模板`, "ok");
    },
    { scope: "templates", silent }
  );
}

async function saveCurrentTemplate() {
  const name = $("#tpl-name")?.value.trim() || "";
  const trigger = $("#tpl-trigger")?.value.trim() || "";
  const scopeApp = $("#tpl-scope-app")?.value.trim() || "";
  const tags = splitTags($("#tpl-tags")?.value || "");
  const body = $("#tpl-body")?.value || "";
  if (!body.trim()) {
    setNotice("模板正文不能为空", "error");
    $("#tpl-body")?.focus();
    return null;
  }
  const id =
    editingTemplateId ||
    (trigger ? `tpl-${trigger.toLowerCase().replace(/[^a-z0-9_-]+/g, "-")}` : `tpl-${Date.now()}`);
  const res = await api("template-upsert", {
    template: {
      id,
      trigger: trigger || id,
      name: name || trigger || id,
      body,
      scope_app: scopeApp || null,
      tags,
    },
  });
  templatesList = Array.isArray(res?.templates) ? res.templates : [];
  editingTemplateId = id;
  renderTemplatesList();
  return id;
}

function renderCurrentTemplate(explicitId = null) {
  run(
    async () => {
      let id = explicitId || editingTemplateId;
      if (!id || !templatesList.some(t => t.id === id)) {
        id = await saveCurrentTemplate();
        if (!id) return;
      } else {
        const curBody = $("#tpl-body")?.value || "";
        const existing = templatesList.find(t => t.id === id);
        if (existing && curBody && curBody !== existing.body) {
          id = await saveCurrentTemplate();
          if (!id) return;
        }
      }
      const vars = {};
      for (const input of all("#tpl-vars-inputs input[data-tpl-var]")) {
        const val = input.value.trim();
        if (val) vars[input.dataset.tplVar] = val;
      }
      const clipText = $("#tpl-test-clipboard")?.value.trim() || "";
      const payload = { template_id: id, vars };
      if (clipText) payload.clipboard_text = clipText;
      const rendered = await api("template-render", payload);
      renderTemplatePreviewResult(rendered);
      setNotice("模板实时试渲染完成", "ok");
    },
    { scope: "templates" }
  );
}

all("[data-tpl-insert]").forEach(btn => {
  btn.onclick = () => {
    const area = $("#tpl-body");
    if (!area) return;
    const token = btn.dataset.tplInsert || "";
    const start = area.selectionStart ?? area.value.length;
    const end = area.selectionEnd ?? area.value.length;
    area.value = area.value.slice(0, start) + token + area.value.slice(end);
    area.focus();
    const nextPos = start + token.length;
    area.setSelectionRange?.(nextPos, nextPos);
    syncTemplateVarInputs();
  };
});

$("#tpl-body")?.addEventListener("input", syncTemplateVarInputs);
$("#btn-tpl-refresh")?.addEventListener("click", () => loadTemplates(false));
$("#btn-tpl-reset")?.addEventListener("click", resetTemplateEditor);
$("#btn-tpl-fill-clip")?.addEventListener("click", () => {
  const latestText = clipboardEntries.find(e => e.kind !== "image" && e.content)?.content || "";
  if (!latestText) {
    setNotice("当前剪贴板历史中没有可用文本条目", "idle");
    return;
  }
  const input = $("#tpl-test-clipboard");
  if (input) input.value = latestText;
  setNotice("已填入最新剪贴板文本用于变量提取", "ok");
});
$("#btn-tpl-save")?.addEventListener("click", () =>
  run(
    async () => {
      const id = await saveCurrentTemplate();
      if (id) setNotice("参数化模板已保存，支持 /tpl 光标命令展开", "ok");
    },
    { scope: "templates" }
  )
);
$("#btn-tpl-render")?.addEventListener("click", () => renderCurrentTemplate());
$("#btn-tpl-copy-preview")?.addEventListener("click", () => {
  const txt = $("#tpl-preview-box")?.dataset?.renderedText || "";
  if (!txt) return;
  copyClipboardPlainText(txt, "已复制模板渲染结果");
});

// ================= SCOPED PERSONAL MEMORY & STYLE FINGERPRINT =================
const TERM_SOURCE_LABELS = {
  explicit_correction: "主动纠偏",
  manual_entry: "手动添加",
  imported_lexicon: "词库导入",
  confirmed_selection: "高频确认",
};

function encodeScope(type, val) {
  if (type === "app") {
    const v = String(val || "").trim();
    if (!v) throw new Error("请填写应用标识");
    return { app: v };
  }
  if (type === "project") {
    const v = String(val || "").trim();
    if (!v) throw new Error("请填写项目名称");
    return { project: v };
  }
  return "global";
}

function describeScope(scope) {
  if (!scope || scope === "global") return { kind: "global", text: "全局" };
  if (typeof scope === "object") {
    if (scope.app) return { kind: "app", text: `应用：${scope.app}` };
    if (scope.project) return { kind: "project", text: `项目：${scope.project}` };
    if (scope.session) return { kind: "session", text: `会话：${scope.session}` };
  }
  return { kind: "global", text: "全局" };
}

function deriveStyleTone(fp) {
  if (fp.manual_tone_override) return fp.manual_tone_override;
  if (!fp.sample_count) return "尚无样本";
  if (fp.polite_marker_ratio >= 0.5) {
    return fp.avg_char_len >= 24 ? "正式礼貌长句" : "简洁礼貌短句";
  }
  if (fp.english_mix_ratio >= 0.4) {
    return fp.avg_char_len <= 32 ? "简洁技术中英混排" : "详细技术中英混排";
  }
  if (fp.newline_ratio >= 0.5) return "分行分段叙述";
  if (fp.question_ratio >= 0.5) return "口语询问为主";
  if (fp.avg_char_len <= 16) return "口语轻量短句";
  if (fp.cjk_punct_ratio >= 0.5) return "完整中文书面表达";
  return "口语长句叙述";
}

function renderMemoryState() {
  const st = memoryState;
  const activeBadge = $("#memory-active-project-badge");
  const activeInput = $("#memory-active-project-input");
  const projectChips = $("#memory-project-chips");
  const bindingsList = $("#memory-bindings-list");
  const bindingsEmpty = $("#memory-bindings-empty");
  const termsList = $("#memory-terms-list");
  const termsEmpty = $("#memory-terms-empty");
  const factsList = $("#memory-facts-list");
  const factsEmpty = $("#memory-facts-empty");
  const stylesList = $("#memory-styles-list");
  const stylesEmpty = $("#memory-styles-empty");
  if (!st) return;

  const activeProj = st.active_project || "";
  if (activeBadge) {
    activeBadge.textContent = activeProj ? `当前项目：${activeProj}` : "全局默认（未选项目）";
    activeBadge.className = `badge ${activeProj ? "is-ok" : "is-accent"}`;
  }
  if (activeInput && document.activeElement !== activeInput) {
    activeInput.value = activeProj;
  }

  const allTerms = Object.values(st.terms || {}).filter(t => !t.deleted);
  const allFacts = Object.values(st.facts || {}).filter(f => !f.deleted);
  const bindings = Object.entries(st.app_project_bindings || {});
  const styles = Object.entries(st.app_styles || {});

  // Known projects quick chips
  if (projectChips) {
    const projects = new Set();
    if (activeProj) projects.add(activeProj);
    for (const [, p] of bindings) if (p) projects.add(p);
    for (const t of allTerms) if (t.scope?.project) projects.add(t.scope.project);
    for (const f of allFacts) if (f.scope?.project) projects.add(f.scope.project);
    projectChips.replaceChildren();
    projectChips.hidden = projects.size === 0;
    for (const p of [...projects].sort()) {
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = `chip-btn${p === activeProj ? " is-active" : ""}`;
      chip.textContent = p;
      chip.onclick = () =>
        run(
          async () => {
            await api("memory-set-active-project", { project: p });
            await loadMemoryState(true);
            setNotice(`已切换当前活跃项目为「${p}」`, "ok");
          },
          { scope: "memory" }
        );
      projectChips.append(chip);
    }
  }

  // App-Project bindings
  if (bindingsList && bindingsEmpty) {
    bindingsList.replaceChildren();
    bindingsEmpty.hidden = bindings.length > 0;
    for (const [appId, proj] of bindings) {
      const li = document.createElement("li");
      li.className = "friend-item";
      const span = document.createElement("span");
      span.className = "friend-url";
      span.textContent = `${appId}  →  ${proj}`;
      const rmBtn = document.createElement("button");
      rmBtn.type = "button";
      rmBtn.className = "btn-mini is-danger";
      rmBtn.textContent = "解绑";
      rmBtn.onclick = () =>
        run(
          async () => {
            await api("memory-bind-app-project", { app_id: appId, project: null });
            await loadMemoryState(true);
            setNotice(`已解除应用「${appId}」的项目绑定`, "ok");
          },
          { scope: "memory" }
        );
      li.append(span, rmBtn);
      bindingsList.append(li);
    }
  }

  // Scoped terms
  if (termsList && termsEmpty) {
    all("[data-memory-scope]").forEach(btn => {
      const active = btn.dataset.memoryScope === memoryScopeFilter;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-pressed", String(active));
    });
    const filteredTerms = allTerms.filter(t => {
      if (memoryScopeFilter === "all") return true;
      return describeScope(t.scope).kind === memoryScopeFilter;
    });
    termsList.replaceChildren();
    termsEmpty.hidden = filteredTerms.length > 0;
    for (const t of filteredTerms) {
      const li = document.createElement("li");
      li.className = `clip-item${t.locked ? " is-pinned" : ""}`;
      const body = document.createElement("div");
      body.className = "clip-body";
      const title = document.createElement("div");
      title.className = "clip-text";
      title.textContent = t.canonical;
      const meta = document.createElement("div");
      meta.className = "clip-meta";
      const sc = describeScope(t.scope);
      const scTag = document.createElement("span");
      scTag.className = "clip-code-pill";
      scTag.textContent = sc.text;
      meta.append(scTag);
      if (t.locked) {
        const lk = document.createElement("span");
        lk.className = "badge is-ok";
        lk.textContent = "已锁定";
        meta.append(lk);
      }
      const srcTag = document.createElement("span");
      srcTag.className = "clip-group-pill";
      srcTag.textContent = TERM_SOURCE_LABELS[t.source] || t.source;
      meta.append(srcTag);
      const infoBits = [];
      if (t.readings?.length) infoBits.push(`读音：${t.readings.join(", ")}`);
      if (t.aliases?.length) infoBits.push(`纠偏别名：${t.aliases.join(", ")}`);
      if (t.confirmed_count) infoBits.push(`确认 ${t.confirmed_count} 次`);
      if (infoBits.length) {
        const sp = document.createElement("span");
        sp.textContent = infoBits.join(" · ");
        meta.append(sp);
      }
      body.append(title, meta);

      const actions = document.createElement("div");
      actions.className = "clip-actions";

      const lockBtn = document.createElement("button");
      lockBtn.type = "button";
      lockBtn.className = "btn-mini";
      lockBtn.textContent = t.locked ? "解锁" : "锁定";
      lockBtn.onclick = () =>
        run(
          async () => {
            await api("memory-upsert-term", {
              term: { ...t, locked: !t.locked, revision: (Number(t.revision) || 0) + 1 },
            });
            await loadMemoryState(true);
            setNotice(t.locked ? `已解锁术语「${t.canonical}」` : `已锁定术语「${t.canonical}」`, "ok");
          },
          { scope: "memory" }
        );

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "btn-mini is-danger";
      delBtn.textContent = "删除";
      delBtn.onclick = () =>
        run(
          async () => {
            await api("memory-delete-term", { id: t.id });
            await loadMemoryState(true);
            setNotice(`已删除术语「${t.canonical}」`, "ok");
          },
          { scope: "memory" }
        );

      actions.append(lockBtn, delBtn);
      li.append(body, actions);
      termsList.append(li);
    }
  }

  // Memory facts
  if (factsList && factsEmpty) {
    factsList.replaceChildren();
    factsEmpty.hidden = allFacts.length > 0;
    for (const f of allFacts) {
      const li = document.createElement("li");
      li.className = "clip-item";
      const body = document.createElement("div");
      body.className = "clip-body";
      const title = document.createElement("div");
      title.className = "clip-text";
      title.textContent = `${f.title}：${f.content}`;
      const meta = document.createElement("div");
      meta.className = "clip-meta";
      const scTag = document.createElement("span");
      scTag.className = "clip-code-pill";
      scTag.textContent = describeScope(f.scope).text;
      meta.append(scTag);
      for (const tg of f.tags || []) {
        const pill = document.createElement("span");
        pill.className = "clip-group-pill";
        pill.textContent = tg;
        meta.append(pill);
      }
      body.append(title, meta);

      const actions = document.createElement("div");
      actions.className = "clip-actions";
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "btn-mini is-danger";
      delBtn.textContent = "删除";
      delBtn.onclick = () =>
        run(
          async () => {
            await api("memory-delete-fact", { id: f.id });
            await loadMemoryState(true);
            setNotice(`已删除知识条目「${f.title}」`, "ok");
          },
          { scope: "memory" }
        );
      actions.append(delBtn);
      li.append(body, actions);
      factsList.append(li);
    }
  }

  // App style fingerprints
  if (stylesList && stylesEmpty) {
    stylesList.replaceChildren();
    stylesEmpty.hidden = styles.length > 0;
    for (const [appId, fp] of styles) {
      const li = document.createElement("li");
      li.className = `clip-item${fp.manual_tone_override ? " is-pinned" : ""}`;
      const body = document.createElement("div");
      body.className = "clip-body";

      const head = document.createElement("div");
      head.className = "title-with-badge";
      const appTitle = document.createElement("strong");
      appTitle.textContent = appId;
      const toneBadge = document.createElement("span");
      toneBadge.className = fp.manual_tone_override ? "badge is-ok" : "badge is-accent";
      toneBadge.textContent = fp.manual_tone_override
        ? `手工语气（受保护）：${fp.manual_tone_override}`
        : `推断风格：${deriveStyleTone(fp)}`;
      head.append(appTitle, toneBadge);

      const metrics = document.createElement("div");
      metrics.className = "style-metrics-row";
      const pct = v => `${Math.round((Number(v) || 0) * 100)}%`;
      for (const txt of [
        `样本 ${fp.sample_count || 0} 次`,
        `均长 ${(Number(fp.avg_char_len) || 0).toFixed(1)} 字`,
        `中文标点 ${pct(fp.cjk_punct_ratio)}`,
        `中英混排 ${pct(fp.english_mix_ratio)}`,
        `礼貌词 ${pct(fp.polite_marker_ratio)}`,
        `分段 ${pct(fp.newline_ratio)}`,
      ]) {
        const pill = document.createElement("span");
        pill.className = "style-metric-pill";
        pill.textContent = txt;
        metrics.append(pill);
      }

      const overrideRow = document.createElement("div");
      overrideRow.className = "friend-add-bar";
      overrideRow.style.marginTop = "8px";
      const toneInput = document.createElement("input");
      toneInput.type = "text";
      toneInput.value = fp.manual_tone_override || "";
      toneInput.placeholder = "输入手工语气覆盖（永不被自动统计覆盖）";
      toneInput.setAttribute("aria-label", `${appId} 手工语气`);

      const saveToneBtn = document.createElement("button");
      saveToneBtn.type = "button";
      saveToneBtn.className = "btn-mini";
      saveToneBtn.textContent = "保存手工语气";
      saveToneBtn.onclick = () =>
        run(
          async () => {
            const val = toneInput.value.trim();
            await api("memory-set-app-tone", { app_id: appId, tone: val || null });
            await loadMemoryState(true);
            setNotice(
              val
                ? `已为「${appId}」锁定手工语气（永不被统计覆盖）`
                : `已清除「${appId}」的手工语气覆盖`,
              "ok"
            );
          },
          { scope: "memory" }
        );

      overrideRow.append(toneInput, saveToneBtn);
      if (fp.manual_tone_override) {
        const clearBtn = document.createElement("button");
        clearBtn.type = "button";
        clearBtn.className = "btn-mini is-danger";
        clearBtn.textContent = "恢复自动推断";
        clearBtn.onclick = () =>
          run(
            async () => {
              await api("memory-set-app-tone", { app_id: appId, tone: null });
              await loadMemoryState(true);
              setNotice(`已恢复「${appId}」自动统计推断`, "ok");
            },
            { scope: "memory" }
          );
        overrideRow.append(clearBtn);
      }

      body.append(head, metrics, overrideRow);
      li.append(body);
      stylesList.append(li);
    }
  }
}

async function loadMemoryState(silent = true) {
  if (!invoke) return;
  await run(
    async () => {
      memoryState = await api("memory-state");
      renderMemoryState();
      if (!silent) setNotice("已刷新作用域个人记忆状态", "ok");
    },
    { scope: "memory", silent }
  );
}

$("#mem-term-scope-type")?.addEventListener("change", e => {
  const valInput = $("#mem-term-scope-val");
  if (!valInput) return;
  valInput.hidden = e.target.value === "global";
  valInput.placeholder = e.target.value === "app" ? "应用标识（如 wechat, code）" : "项目名称";
});

$("#mem-fact-scope-type")?.addEventListener("change", e => {
  const valInput = $("#mem-fact-scope-val");
  if (!valInput) return;
  valInput.hidden = e.target.value === "global";
  valInput.placeholder = e.target.value === "app" ? "应用标识（如 wechat, code）" : "项目名称";
});

all("[data-memory-scope]").forEach(btn => {
  btn.onclick = () => {
    memoryScopeFilter = btn.dataset.memoryScope || "all";
    renderMemoryState();
  };
});

$("#btn-memory-refresh")?.addEventListener("click", () => loadMemoryState(false));

$("#btn-memory-set-project")?.addEventListener("click", () =>
  run(
    async () => {
      const proj = $("#memory-active-project-input")?.value.trim() || "";
      if (!proj) {
        setNotice("请输入要激活的项目名称", "error");
        return;
      }
      await api("memory-set-active-project", { project: proj });
      await loadMemoryState(true);
      setNotice(`当前活跃项目已切换为「${proj}」`, "ok");
    },
    { scope: "memory" }
  )
);

$("#btn-memory-clear-project")?.addEventListener("click", () =>
  run(
    async () => {
      await api("memory-set-active-project", { project: null });
      await loadMemoryState(true);
      setNotice("已清除当前活跃项目，回到全局作用域", "ok");
    },
    { scope: "memory" }
  )
);

$("#btn-memory-bind-app")?.addEventListener("click", () =>
  run(
    async () => {
      const appId = $("#memory-app-bind-app")?.value.trim() || "";
      const proj = $("#memory-app-bind-proj")?.value.trim() || "";
      if (!appId || !proj) {
        setNotice("请填写应用标识和目标项目名", "error");
        return;
      }
      await api("memory-bind-app-project", { app_id: appId, project: proj });
      $("#memory-app-bind-app").value = "";
      $("#memory-app-bind-proj").value = "";
      await loadMemoryState(true);
      setNotice(`已将应用「${appId}」自动绑定至项目「${proj}」`, "ok");
    },
    { scope: "memory" }
  )
);

$("#btn-mem-term-save")?.addEventListener("click", () =>
  run(
    async () => {
      const canonical = $("#mem-term-canonical")?.value.trim() || "";
      if (!canonical) {
        setNotice("请输入规范专名或正确写法", "error");
        $("#mem-term-canonical")?.focus();
        return;
      }
      const scopeType = $("#mem-term-scope-type")?.value || "global";
      const scope = encodeScope(scopeType, $("#mem-term-scope-val")?.value || "");
      const readings = splitTags($("#mem-term-readings")?.value || "");
      const aliases = splitTags($("#mem-term-aliases")?.value || "");
      const locked = Boolean($("#mem-term-locked")?.checked);
      const id = `term-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
      await api("memory-upsert-term", {
        term: { id, canonical, readings, aliases, scope, locked, confirmed_count: 1, revision: 1 },
      });
      $("#mem-term-canonical").value = "";
      $("#mem-term-readings").value = "";
      $("#mem-term-aliases").value = "";
      await loadMemoryState(true);
      setNotice(`已保存分作用域术语「${canonical}」并全模态生效`, "ok");
    },
    { scope: "memory" }
  )
);

$("#btn-mem-fact-save")?.addEventListener("click", () =>
  run(
    async () => {
      const title = $("#mem-fact-title")?.value.trim() || "";
      const content = $("#mem-fact-content")?.value.trim() || "";
      if (!title || !content) {
        setNotice("知识条目标题与内容均不能为空", "error");
        return;
      }
      const scopeType = $("#mem-fact-scope-type")?.value || "global";
      const scope = encodeScope(scopeType, $("#mem-fact-scope-val")?.value || "");
      const tags = splitTags($("#mem-fact-tags")?.value || "");
      const id = `fact-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
      await api("memory-upsert-fact", {
        fact: { id, title, content, tags, scope },
      });
      $("#mem-fact-title").value = "";
      $("#mem-fact-content").value = "";
      $("#mem-fact-tags").value = "";
      await loadMemoryState(true);
      setNotice(`已保存授权知识条目「${title}」`, "ok");
    },
    { scope: "memory" }
  )
);

$("#btn-mem-tone-save")?.addEventListener("click", () =>
  run(
    async () => {
      const appId = $("#mem-tone-app")?.value.trim() || "";
      const tone = $("#mem-tone-val")?.value.trim() || "";
      if (!appId || !tone) {
        setNotice("请填写应用标识与手工语气描述", "error");
        return;
      }
      await api("memory-set-app-tone", { app_id: appId, tone });
      $("#mem-tone-app").value = "";
      $("#mem-tone-val").value = "";
      await loadMemoryState(true);
      setNotice(`已为「${appId}」设定受保护的手工语气`, "ok");
    },
    { scope: "memory" }
  )
);

// ================= CROSS-DEVICE CURSOR CONTINUUM =================
const CONTINUUM_CAP_LABELS = {
  voice_mic: "无线麦",
  handwriting_pad: "手写板",
  ocr_scanner: "OCR 取字",
  draft_handoff: "活句草稿接力",
  clue_assist: "线索协助",
};

function getContinuumActiveSessions(st = continuumState) {
  if (!st) return [];
  if (Array.isArray(st.active_sessions)) {
    return st.active_sessions.filter(Boolean);
  }
  return st.session ? [st.session] : [];
}

function renderContinuumTicket(ticket) {
  continuumActiveTicket = ticket || null;
  clearInterval(continuumTicketTimer);
  continuumTicketTimer = null;
  const box = $("#continuum-ticket-box");
  const ttlEl = $("#continuum-ticket-ttl");
  const metaEl = $("#continuum-ticket-meta");
  const jsonEl = $("#continuum-ticket-json");
  if (!box) return;
  if (!ticket) {
    box.hidden = true;
    if (ttlEl) ttlEl.textContent = "";
    if (metaEl) metaEl.textContent = "";
    if (jsonEl) jsonEl.value = "";
    return;
  }
  box.hidden = false;
  const sess = ticket.session || {};
  const grant = ticket.grant || {};
  const sid = ticket.session_id || sess.session_id || "";
  const capLabel = CONTINUUM_CAP_LABELS[sess.capability] || sess.capability || "协同会话";
  const secretPreview =
    typeof grant.shared_secret_hex === "string" && grant.shared_secret_hex.length >= 8
      ? `${grant.shared_secret_hex.slice(0, 8)}…`
      : "一次性临时密钥";
  if (metaEl) {
    metaEl.textContent = [
      `服务地址：${ticket.base_url || "未知"}`,
      `会话：${sid.slice(0, 12) || "未知"}`,
      `能力：${capLabel}`,
      `短期授权：${grant.device_id || sess.peer_device_id || "对端设备"}（${secretPreview}）`,
    ].join(" · ");
  }
  if (jsonEl) {
    // Strictly display-only; never auto-write session tickets into the system clipboard sync chain.
    jsonEl.value = JSON.stringify(
      {
        base_url: ticket.base_url || "",
        device_name: ticket.device_name || "",
        session_id: sid,
        target_device_id: ticket.target_device_id || sess.target_device_id || "",
        expires_at_ms: ticket.expires_at_ms || sess.expires_at_ms || 0,
        grant: ticket.grant || null,
        session: ticket.session || null,
      },
      null,
      2
    );
  }
  const expiresAt = Number(ticket.expires_at_ms || sess.expires_at_ms) || 0;
  const tick = () => {
    if (!ttlEl) return;
    if (!expiresAt) {
      ttlEl.textContent = "一次性有效";
      return;
    }
    const rem = Math.max(0, Math.ceil((expiresAt - Date.now()) / 1000));
    ttlEl.textContent = rem > 0 ? `${rem}s 后过期` : "已过期";
    if (rem <= 0) {
      clearInterval(continuumTicketTimer);
      continuumTicketTimer = null;
    }
  };
  tick();
  if (expiresAt) {
    continuumTicketTimer = setInterval(tick, 1000);
  }
}

function syncContinuumOpenSelectors(grants) {
  const devSelect = $("#cont-open-device");
  const capSelect = $("#cont-open-capability");
  if (!devSelect || !capSelect) return;
  const activeGrants = (Array.isArray(grants) ? grants : []).filter(g => !g.revoked);
  const prevDev = devSelect.value;
  devSelect.replaceChildren();
  if (!activeGrants.length) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "请先配对并授权设备";
    devSelect.append(opt);
    devSelect.disabled = true;
    capSelect.disabled = true;
    syncScopeControls("continuum");
    return;
  }
  devSelect.disabled = false;
  for (const g of activeGrants) {
    const opt = document.createElement("option");
    opt.value = g.device_id;
    opt.textContent = g.device_name ? `${g.device_name} (${g.device_id})` : g.device_id;
    devSelect.append(opt);
  }
  if (activeGrants.some(g => g.device_id === prevDev)) {
    devSelect.value = prevDev;
  }
  const selectedGrant = activeGrants.find(g => g.device_id === devSelect.value) || activeGrants[0];
  const prevCap = capSelect.value;
  const caps = Array.isArray(selectedGrant?.capabilities) && selectedGrant.capabilities.length
    ? selectedGrant.capabilities
    : Object.keys(CONTINUUM_CAP_LABELS);
  capSelect.replaceChildren();
  for (const cap of caps) {
    const opt = document.createElement("option");
    opt.value = cap;
    opt.textContent = CONTINUUM_CAP_LABELS[cap] || cap;
    capSelect.append(opt);
  }
  if (caps.includes(prevCap)) {
    capSelect.value = prevCap;
  }
  capSelect.disabled = false;
  syncScopeControls("continuum");
}

function renderContinuumState() {
  const st = continuumState;
  const availBadge = $("#continuum-avail-badge");
  const grantsList = $("#continuum-grants-list");
  const grantsEmpty = $("#continuum-grants-empty");
  const grantsCount = $("#continuum-grants-count");
  const sessionsCount = $("#continuum-sessions-count");
  const sessionSummary = $("#continuum-session-summary");
  const cancelSessionBtn = $("#btn-continuum-cancel-session");
  const activeSessionsList = $("#continuum-active-sessions-list");
  const draftsList = $("#continuum-drafts-list");
  if (!st) return;

  if (availBadge) {
    if (st.available) {
      availBadge.textContent = `协同就绪 · 本机 ${st.device_id || ""}`;
      availBadge.className = "badge is-ok";
    } else {
      availBadge.textContent = "已由隐私或离线策略暂停";
      availBadge.className = "badge is-warn";
    }
  }

  const grants = Array.isArray(st.grants) ? st.grants : [];
  if (grantsCount) grantsCount.textContent = String(grants.filter(g => !g.revoked).length);
  syncContinuumOpenSelectors(grants);
  if (grantsList && grantsEmpty) {
    grantsList.replaceChildren();
    grantsEmpty.hidden = grants.length > 0;
    for (const g of grants) {
      const li = document.createElement("li");
      li.className = `clip-item${!g.revoked ? " is-pinned" : ""}`;
      const body = document.createElement("div");
      body.className = "clip-body";
      const title = document.createElement("div");
      title.className = "title-with-badge";
      const name = document.createElement("strong");
      name.textContent = g.device_name || g.device_id;
      const status = document.createElement("span");
      status.className = `badge ${g.revoked ? "is-danger" : "is-ok"}`;
      status.textContent = g.revoked ? "已撤销" : "已授权";
      title.append(name, status);

      const meta = document.createElement("div");
      meta.className = "clip-meta";
      for (const cap of g.capabilities || []) {
        const pill = document.createElement("span");
        pill.className = "clip-code-pill";
        pill.textContent = CONTINUUM_CAP_LABELS[cap] || cap;
        meta.append(pill);
      }
      const idSpan = document.createElement("span");
      idSpan.textContent = [g.device_id, formatTime(g.paired_at_ms)].filter(Boolean).join(" · ");
      meta.append(idSpan);
      body.append(title, meta);

      const actions = document.createElement("div");
      actions.className = "clip-actions";
      if (!g.revoked) {
        const revokeBtn = document.createElement("button");
        revokeBtn.type = "button";
        revokeBtn.className = "btn-mini is-danger";
        revokeBtn.textContent = "撤销授权";
        revokeBtn.onclick = () =>
          run(
            async () => {
              await api("continuum-revoke-device", { peer_device_id: g.device_id });
              if (continuumActiveTicket?.session?.peer_device_id === g.device_id) {
                renderContinuumTicket(null);
              }
              await loadContinuumState(true);
              setNotice(`已撤销设备「${g.device_name || g.device_id}」的协同授权`, "ok");
            },
            { scope: "continuum" }
          );
        actions.append(revokeBtn);
      }
      li.append(body, actions);
      grantsList.append(li);
    }
  }

  const activeSessions = getContinuumActiveSessions(st);
  if (sessionsCount) sessionsCount.textContent = String(activeSessions.length);
  if (
    continuumActiveTicket?.session_id &&
    !activeSessions.some(s => s.session_id === continuumActiveTicket.session_id)
  ) {
    renderContinuumTicket(null);
  }

  if (sessionSummary && cancelSessionBtn) {
    if (activeSessions.length > 0) {
      const primary = activeSessions[0];
      const capText = CONTINUUM_CAP_LABELS[primary.capability] || primary.capability;
      sessionSummary.textContent =
        activeSessions.length === 1
          ? [
              `活跃会话：${primary.session_id.slice(0, 10)}`,
              `对端：${primary.peer_device_id}`,
              `能力：${capText}`,
              `状态：${primary.state}`,
            ].join(" · ")
          : `当前共有 ${activeSessions.length} 个活跃跨设备协同会话（可按会话独立生成票据或精准中断）`;
      cancelSessionBtn.hidden = activeSessions.length !== 1;
      cancelSessionBtn.disabled = false;
      cancelSessionBtn.dataset.sessionId = primary.session_id;
    } else {
      sessionSummary.textContent = "当前无活跃跨设备协同会话";
      cancelSessionBtn.hidden = true;
      delete cancelSessionBtn.dataset.sessionId;
    }
  }

  if (activeSessionsList) {
    activeSessionsList.replaceChildren();
    activeSessionsList.hidden = activeSessions.length === 0;
    for (const sess of activeSessions) {
      const li = document.createElement("li");
      li.className = "clip-item is-pinned";
      const body = document.createElement("div");
      body.className = "clip-body";
      const title = document.createElement("div");
      title.className = "title-with-badge";
      const capName = document.createElement("strong");
      capName.textContent = `${CONTINUUM_CAP_LABELS[sess.capability] || sess.capability} · ${sess.peer_device_id}`;
      const stBadge = document.createElement("span");
      stBadge.className = `badge ${sess.state === "active" ? "is-ok" : "is-warn"}`;
      stBadge.textContent = sess.state === "pending" ? "待接入" : sess.state === "active" ? "进行中" : String(sess.state || "");
      title.append(capName, stBadge);

      const meta = document.createElement("div");
      meta.className = "clip-meta";
      const sidTag = document.createElement("span");
      sidTag.className = "clip-code-pill";
      sidTag.textContent = sess.session_id.slice(0, 12);
      sidTag.title = sess.session_id;
      const details = document.createElement("span");
      details.textContent = [
        sess.expires_at_ms ? `过期：${formatTime(sess.expires_at_ms)}` : null,
        sess.latest_preview ? `实时预览：「${sess.latest_preview}」` : null,
      ]
        .filter(Boolean)
        .join(" · ");
      meta.append(sidTag, details);
      body.append(title, meta);

      const actions = document.createElement("div");
      actions.className = "clip-actions";

      if (sess.state === "pending") {
        const ticketBtn = document.createElement("button");
        ticketBtn.type = "button";
        ticketBtn.className = "btn-mini";
        ticketBtn.textContent = "生成一次性票据";
        ticketBtn.onclick = () =>
          run(
            async () => {
              const res = await api("continuum-session-ticket", {
                session_id: sess.session_id,
              });
              if (!res?.ticket) throw new Error("未能签发一次性会话票据");
              renderContinuumTicket(res.ticket);
              setNotice("已签发新的一次性会话票据（旧票据已自动作废，未写入剪贴板）", "ok");
            },
            { scope: "continuum" }
          );
        actions.append(ticketBtn);
      }

      const pendingOffer = Array.isArray(sess.pending_offer) && sess.pending_offer.length >= 2
        ? { commit_id: String(sess.pending_offer[0] || ""), text: String(sess.pending_offer[1] || "") }
        : null;
      if (pendingOffer?.commit_id) {
        const acceptOfferBtn = document.createElement("button");
        acceptOfferBtn.type = "button";
        acceptOfferBtn.className = "btn-mini";
        acceptOfferBtn.textContent = "确认并取回";
        acceptOfferBtn.onclick = () =>
          run(
            async () => {
              const accepted = await api("continuum-accept-offer", {
                session_id: sess.session_id,
                commit_id: pendingOffer.commit_id,
              });
              const text = String(accepted?.commit_text || pendingOffer.text || "");
              let applied = false;
              try {
                const wb = $("#ai-source-input");
                if (wb) {
                  wb.value = text;
                  wb.dispatchEvent(new Event("input"));
                  applied = true;
                } else if (navigator.clipboard?.writeText) {
                  await navigator.clipboard.writeText(text);
                  applied = true;
                }
              } finally {
                await api("continuum-commit-ack", {
                  session_id: sess.session_id,
                  commit_id: pendingOffer.commit_id,
                  applied,
                }).catch(() => {});
              }
              await loadContinuumState(true);
              setNotice(
                applied ? `已确认取回协同内容：「${text.slice(0, 24)}」` : "写入失败，保留待确认内容可重试",
                applied ? "ok" : "warn"
              );
            },
            { scope: "continuum" }
          );
        actions.append(acceptOfferBtn);
      }

      const pollOneBtn = document.createElement("button");
      pollOneBtn.type = "button";
      pollOneBtn.className = "btn-mini";
      pollOneBtn.textContent = "拉取事件";
      pollOneBtn.onclick = () =>
        run(
          async () => {
            const res = await api("continuum-poll", { session_id: sess.session_id });
            const events = Array.isArray(res?.events) ? res.events : [];
            const newDrafts = events.filter(ev => ev.type === "draft");
            for (const d of newDrafts) {
              if (!continuumDraftEvents.some(x => x.draft_id === d.draft_id && x.revision === d.revision)) {
                continuumDraftEvents.push({
                  session_id: sess.session_id,
                  draft_id: d.draft_id,
                  revision: d.revision,
                  text: "",
                });
              }
            }
            const messages = events.filter(ev => ev.type === "message");
            const lastMsg = messages[messages.length - 1]?.payload;
            const clueText = lastMsg?.clue_text || lastMsg?.radical || "";
            const offerText = lastMsg?.type === "final_offer" ? lastMsg?.text : "";
            const previewText = lastMsg?.text || "";
            await loadContinuumState(true);
            setNotice(
              newDrafts.length
                ? `会话 ${sess.session_id.slice(0, 8)} 收到 ${newDrafts.length} 条待接力草稿`
                : offerText
                  ? `会话 ${sess.session_id.slice(0, 8)} 收到待确认结果：「${offerText.slice(0, 20)}」`
                  : clueText
                    ? `会话 ${sess.session_id.slice(0, 8)} 收到线索提示：${clueText}`
                    : previewText
                      ? `会话 ${sess.session_id.slice(0, 8)} 实时预览：「${previewText.slice(0, 20)}」`
                      : `会话 ${sess.session_id.slice(0, 8)} 暂无新事件`,
              "ok"
            );
          },
          { scope: "continuum" }
        );

      const cancelOneBtn = document.createElement("button");
      cancelOneBtn.type = "button";
      cancelOneBtn.className = "btn-mini is-danger";
      cancelOneBtn.textContent = "中断会话";
      cancelOneBtn.onclick = () =>
        run(
          async () => {
            await api("continuum-cancel", { session_id: sess.session_id });
            continuumDraftEvents = continuumDraftEvents.filter(x => x.session_id !== sess.session_id);
            if (continuumActiveTicket?.session_id === sess.session_id) {
              renderContinuumTicket(null);
            }
            await loadContinuumState(true);
            setNotice(`已精准中断协同会话 ${sess.session_id.slice(0, 10)}`, "idle");
          },
          { scope: "continuum", allowConcurrent: true }
        );

      actions.append(pollOneBtn, cancelOneBtn);
      li.append(body, actions);
      activeSessionsList.append(li);
    }
  }

  if (draftsList) {
    draftsList.replaceChildren();
    draftsList.hidden = continuumDraftEvents.length === 0;
    for (const ev of continuumDraftEvents) {
      const row = document.createElement("div");
      row.className = "clip-item";
      const body = document.createElement("div");
      body.className = "clip-body";
      const title = document.createElement("div");
      title.className = "clip-text";
      title.textContent = ev.text
        ? `活句草稿：${ev.text}`
        : `待接力活句草稿 #${ev.draft_id}（版本 v${ev.revision}）`;
      body.append(title);

      const actions = document.createElement("div");
      actions.className = "clip-actions";
      if (!ev.text) {
        const takeBtn = document.createElement("button");
        takeBtn.type = "button";
        takeBtn.className = "btn-mini";
        takeBtn.textContent = "提取接力草稿";
        takeBtn.onclick = () =>
          run(
            async () => {
              const res = await api("continuum-handoff-take", {
                session_id: ev.session_id || "",
                draft_id: ev.draft_id,
                expected_revision: ev.revision,
              });
              const draft = res?.draft;
              if (draft?.text) {
                ev.text = draft.text;
                renderContinuumState();
                setNotice("已接力活句草稿，可复制或导入工作台继续编辑", "ok");
              } else {
                setNotice("草稿已过期或已被其他设备接力", "idle");
              }
            },
            { scope: "continuum" }
          );
        actions.append(takeBtn);
      } else {
        const copyBtn = document.createElement("button");
        copyBtn.type = "button";
        copyBtn.className = "btn-mini";
        copyBtn.textContent = "复制草稿";
        copyBtn.onclick = () => copyClipboardPlainText(ev.text, "已复制接力草稿");
        const toWbBtn = document.createElement("button");
        toWbBtn.type = "button";
        toWbBtn.className = "btn-mini";
        toWbBtn.textContent = "送入 AI 工作台";
        toWbBtn.onclick = () => {
          sourceInput.value = ev.text;
          bumpSourceRevision();
          updateCount();
          switchTab("tools");
          setNotice("已将接力活句草稿载入 AI 工作台", "ok");
        };
        actions.append(copyBtn, toWbBtn);
      }
      row.append(body, actions);
      draftsList.append(row);
    }
  }
}

async function loadContinuumState(silent = true) {
  if (!invoke) return;
  await run(
    async () => {
      continuumState = await api("continuum-state");
      renderContinuumState();
      if (!silent) setNotice("已刷新跨设备光标连续体状态", "ok");
    },
    { scope: "continuum", silent }
  );
}

$("#btn-continuum-refresh")?.addEventListener("click", () => loadContinuumState(false));

$("#btn-continuum-challenge")?.addEventListener("click", () =>
  run(
    async () => {
      const res = await api("continuum-pair-challenge");
      const code = res?.challenge || "";
      if (!code) throw new Error("未能生成配对挑战码");
      const box = $("#continuum-challenge-box");
      const codeEl = $("#continuum-challenge-code");
      const ttlEl = $("#continuum-challenge-ttl");
      if (codeEl) codeEl.textContent = code;
      if ($("#cont-accept-challenge")) $("#cont-accept-challenge").value = code;
      if (box) box.hidden = false;
      clearInterval(continuumChallengeTimer);
      const expiresAt = Date.now() + 120_000;
      const tick = () => {
        const rem = Math.max(0, Math.ceil((expiresAt - Date.now()) / 1000));
        if (ttlEl) ttlEl.textContent = rem > 0 ? `${rem}s 有效` : "已过期";
        if (rem <= 0) clearInterval(continuumChallengeTimer);
      };
      tick();
      continuumChallengeTimer = setInterval(tick, 1000);
      setNotice("已生成一次性配对挑战码（120 秒内有效）", "ok");
    },
    { scope: "continuum" }
  )
);

$("#btn-continuum-copy-challenge")?.addEventListener("click", () => {
  const code = $("#continuum-challenge-code")?.textContent || "";
  if (!code) return;
  copyClipboardPlainText(code, "已复制一次性配对挑战码");
});

$("#btn-continuum-accept")?.addEventListener("click", () =>
  run(
    async () => {
      const challenge = $("#cont-accept-challenge")?.value.trim() || "";
      const peerId = $("#cont-accept-device-id")?.value.trim() || "";
      const deviceName = $("#cont-accept-device-name")?.value.trim() || peerId;
      const capabilities = all("#cont-accept-caps input[type=checkbox]:checked").map(el => el.value);
      if (!challenge || !peerId || !capabilities.length) {
        setNotice("请填写配对码、对端设备 ID，并至少勾选一项能力", "error");
        return;
      }
      await api("continuum-pair-accept", {
        challenge,
        peer_device_id: peerId,
        device_name: deviceName,
        capabilities,
      });
      $("#cont-accept-challenge").value = "";
      $("#cont-accept-device-id").value = "";
      $("#cont-accept-device-name").value = "";
      if ($("#continuum-challenge-box")) $("#continuum-challenge-box").hidden = true;
      await loadContinuumState(true);
      setNotice(`已授权协同设备「${deviceName}」`, "ok");
    },
    { scope: "continuum" }
  )
);

$("#cont-open-device")?.addEventListener("change", () => {
  syncContinuumOpenSelectors(continuumState?.grants || []);
});

$("#btn-continuum-open")?.addEventListener("click", () =>
  run(
    async () => {
      const peerId = $("#cont-open-device")?.value?.trim() || "";
      const capability = $("#cont-open-capability")?.value?.trim() || "voice_mic";
      if (!peerId) {
        setNotice("请先配对并选择已授权的协同设备", "error");
        return;
      }
      const opened = await api("continuum-open", {
        peer_device_id: peerId,
        capability,
      });
      let ticket = opened?.ticket || null;
      if (!ticket && opened?.session_id) {
        const issued = await api("continuum-session-ticket", {
          session_id: opened.session_id,
        });
        ticket = issued?.ticket || null;
      }
      await loadContinuumState(true);
      if (ticket) {
        renderContinuumTicket(ticket);
        setNotice("已开启协同会话并生成一次性手机会话票据（未写入剪贴板同步链）", "ok");
      } else {
        setNotice("已开启协同会话", "ok");
      }
    },
    { scope: "continuum" }
  )
);

$("#btn-continuum-select-ticket")?.addEventListener("click", () => {
  const el = $("#continuum-ticket-json");
  if (!el || !el.value) return;
  el.focus();
  el.select();
});

$("#btn-continuum-hide-ticket")?.addEventListener("click", () => {
  renderContinuumTicket(null);
});

$("#btn-continuum-cancel-session")?.addEventListener("click", () =>
  run(
    async () => {
      const sid =
        $("#btn-continuum-cancel-session")?.dataset?.sessionId ||
        getContinuumActiveSessions(continuumState)[0]?.session_id ||
        "";
      if (!sid) {
        setNotice("当前没有可中断的活跃协同会话", "idle");
        return;
      }
      await api("continuum-cancel", { session_id: sid });
      if (continuumActiveTicket?.session_id === sid) {
        renderContinuumTicket(null);
      }
      await loadContinuumState(true);
      setNotice(`已立即中断协同会话 ${sid.slice(0, 10)}`, "idle");
    },
    { scope: "continuum", allowConcurrent: true }
  )
);

$("#btn-continuum-poll")?.addEventListener("click", () =>
  run(
    async () => {
      const sessions = getContinuumActiveSessions(continuumState);
      if (!sessions.length) {
        setNotice("当前无活跃协同会话，请先开启协同会话", "idle");
        return;
      }
      let newDraftCount = 0;
      let newMsgCount = 0;
      for (const sess of sessions) {
        const res = await api("continuum-poll", { session_id: sess.session_id });
        const events = Array.isArray(res?.events) ? res.events : [];
        const newDrafts = events.filter(ev => ev.type === "draft");
        for (const d of newDrafts) {
          if (!continuumDraftEvents.some(x => x.draft_id === d.draft_id && x.revision === d.revision)) {
            continuumDraftEvents.push({
              session_id: sess.session_id,
              draft_id: d.draft_id,
              revision: d.revision,
              text: "",
            });
            newDraftCount += 1;
          }
        }
        newMsgCount += events.filter(ev => ev.type === "message").length;
      }
      await loadContinuumState(true);
      setNotice(
        newDraftCount || newMsgCount
          ? `收到 ${newDraftCount} 条草稿、${newMsgCount} 条协同消息`
          : "暂无新的协同事件",
        "ok"
      );
    },
    { scope: "continuum" }
  )
);

// ================= LOCAL USER PROFILE =================
function splitTags(raw) {
  return String(raw || "")
    .split(/[,，、;；]/)
    .map(s => s.trim())
    .filter(Boolean);
}

function renderProfile(state) {
  const p = state?.profile;
  const badge = $("#profile-source-badge");
  const meta = $("#profile-meta");
  if (!badge || !meta) return;
  if (!p) return;

  const distilled = p.distilled_at_ms > 0 || p.revision > 0;
  badge.textContent = !distilled
    ? "尚未蒸馏"
    : p.source === "local_qwen"
      ? "本地 Qwen 蒸馏"
      : "本地统计画像";
  badge.className = `badge ${distilled ? (p.source === "local_qwen" ? "is-ok" : "is-accent") : ""}`;

  const bits = [`采纳 ${p.accepted_count || 0} 次`, `忽略 ${p.dismissed_count || 0} 次`];
  if (p.distilled_at_ms) bits.push(`更新于 ${formatTime(p.distilled_at_ms)}`);
  if (state?.needs_distill) bits.push("有新习惯可蒸馏");
  meta.textContent = bits.join(" · ");

  $("#profile-summary").value = p.summary || "";
  $("#profile-domains").value = (p.domains || []).join(", ");
  $("#profile-entities").value = (p.entities || []).join(", ");
  $("#profile-traits").value = (p.style_traits || []).join(", ");
}

$("#btn-profile-distill")?.addEventListener("click", () =>
  run(
    async () => {
      const state = await api("profile-distill");
      renderProfile(state);
      setNotice(
        state?.profile?.source === "local_qwen"
          ? "已完成本地 Qwen 画像蒸馏"
          : "已完成本地统计画像蒸馏",
        "ok"
      );
    },
    { scope: "memory", controls: [$("#btn-profile-distill")] }
  )
);

$("#btn-profile-save")?.addEventListener("click", () =>
  run(
    async () => {
      const state = await api("profile-update", {
        summary: $("#profile-summary").value.trim(),
        domains: splitTags($("#profile-domains").value),
        entities: splitTags($("#profile-entities").value),
        style_traits: splitTags($("#profile-traits").value),
      });
      renderProfile(state);
      setNotice("个人画像已保存并即时生效", "ok");
    },
    { scope: "memory", controls: [$("#btn-profile-save")] }
  )
);

$("#btn-profile-clear")?.addEventListener("click", () =>
  run(
    async () => {
      const state = await api("profile-clear");
      renderProfile(state);
      setNotice("个人画像已清空", "ok");
    },
    { scope: "memory", controls: [$("#btn-profile-clear")] }
  )
);

// ================= BOOT =================
function settingsComparable(s) {
  if (!s || typeof s !== "object") return "";
  const copy = { ...s };
  delete copy._settings_token;
  delete copy._settings_version;
  delete copy.launch_page;
  delete copy.platform;
  return JSON.stringify(copy);
}

function settingsRev(s) {
  if (!s || typeof s._settings_token !== "string") return -1;
  const rev = Number(s._settings_token.split(":")[0]);
  return Number.isFinite(rev) ? rev : -1;
}

async function pollEngineHealth(force = false) {
  if (!invoke || (!force && document.hidden)) return;
  const epochAtStart = mutationEpoch;
  const myPollSeq = ++pollSeq;
  try {
    const status = await invoke("probe_engine");
    if (myPollSeq !== pollSeq || epochAtStart !== mutationEpoch || saving) return;
    livePureOffline =
      typeof status.live_pure_offline === "boolean" ? status.live_pure_offline : null;
    if (!isScopePending("settings") && status.settings) {
      const incomingRev = settingsRev(status.settings);
      const currentRev = settingsRev(saved);
      if (incomingRev < 0 || currentRev < 0 || incomingRev >= currentRev) {
        const changed = settingsComparable(saved) !== settingsComparable(status.settings);
        if (!dirty && changed) {
          apply(status.settings);
        } else if (changed) {
          applyCleanFields(status.settings);
        } else {
          saved = status.settings;
        }
      }
    }
    updateEngineStatus(Boolean(status.connected));
  } catch {
    if (myPollSeq !== pollSeq || epochAtStart !== mutationEpoch || saving) return;
    livePureOffline = null;
    updateEngineStatus(false);
  }
}

if (invoke) {
  setInterval(() => pollEngineHealth(false), 3000);
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) {
      pollEngineHealth(false);
      if (fileboxTrackedRunning.size > 0) pollFileBoxTransfers();
    }
  });
  window.addEventListener("focus", () => pollEngineHealth(false));
  invoke("get_settings")
    .then(settings => {
      apply(settings);
      pollEngineHealth(true).then(() => {
        evaluateSandbox({ input: $("#sandbox-input")?.value || "yongRustchongxie" });
        if (!engineConnected) return;
        pollFileBoxTransfers();
        api("personalization-stats")
          .then(stats => {
            renderHabitStats(stats);
            api("profile-state").then(renderProfile).catch(() => {});
          })
          .catch(() => {});
      });
    })
    .catch(e => {
      setNotice(String(e), "error");
      updateEngineStatus(false);
    });
} else {
  apply({
    platform: "linux",
    schema: "double_pinyin_flypy",
    opencc_mode: "simplified",
    frecency_half_life_sec: 604800,
    candidate_font_px: 16,
    theme: "system",
    clipboard_ring_capacity: 50,
    clipboard_media_quota_mb: 200,
    clipboard_media_ttl_days: 14,
    clipboard_cloud_image_max_mb: 10,
    clipboard_lan_friends: [],
    clipboard_paused: false,
    clipboard_respect_sensitive: false,
    clipboard_excluded_apps: [],
    localsend_port: 53317,
    pure_offline: false,
    shortcut_actions: [
      { id: "toggle_language", label: "切换中英文" },
      { id: "settings", label: "打开设置" },
      { id: "clipboard", label: "打开剪贴板" },
      { id: "lookup", label: "打开查词" },
      { id: "handwriting", label: "打开手写" },
      { id: "retroactive_fix", label: "句尾纠错" },
      { id: "continuum_assist", label: "手机协同输入" },
    ],
    shortcuts: [
      { action: "toggle_language", key: "Shift", text: "" },
      { action: "settings", key: "", text: "setting" },
      { action: "clipboard", key: "Ctrl+Shift+V", text: "" },
      { action: "lookup", key: "", text: "" },
      { action: "handwriting", key: "", text: "" },
      { action: "retroactive_fix", key: "", text: "" },
      { action: "continuum_assist", key: "", text: "" },
    ],
  });
  updateEngineStatus(false);
  evaluateSandbox({ input: $("#sandbox-input")?.value || "yongRustchongxie" });
}
