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
let busy = false;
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
let selectedClipIds = [];
let lanFriends = [];
let confirmClearTimer = null;
let confirmHabitsTimer = null;
let recorderActive = false;
let recordTimer = null;
let recordStartedAt = 0;
let modelsState = null;
let modelsLoaded = false;
let modelsPollTimer = null;
let activeDownloads = new Set();
let confirmDeleteModel = { id: null, timer: null };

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
  } else if (!saving && !busy) {
    setNotice("", "idle");
  }
}

function formatBytes(bytes) {
  const n = Number(bytes) || 0;
  if (n === 0) return "0 B";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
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
  return busy || offline || effectiveEngineOffline() || (savedOffline && !engineConnected);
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
    el.disabled = blocked;
  });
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

  const fontPx = Number($("[name=candidate_font_px]").value);
  document.documentElement.style.setProperty("--candidate-font", `${fontPx}px`);
  for (const input of all("input[type=range]")) updateRangeFill(input);

  all("[data-font-preset]").forEach(btn => {
    btn.classList.toggle("is-active", Number(btn.dataset.fontPreset) === fontPx);
  });

  const schema = $("[name=schema]").value;
  syncSegmented("schema", schema);
  syncSegmented("theme", mode);

  const preedit = $("#preview-preedit");
  if (preedit) {
    preedit.innerHTML =
      (schema === "double_pinyin_flypy" ? "jr" : "jin'ri") +
      '<span class="caret"></span>';
  }

  syncOfflineUi();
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

async function run(fn, { silent = false } = {}) {
  if (busy) return;
  if (!invoke) {
    setNotice("请在 Vitral 桌面应用中执行此操作", "error");
    return;
  }
  busy = true;
  const buttons = all("main button").filter(b => b.id !== "save");
  buttons.forEach(b => (b.disabled = true));
  if (!silent) setNotice("处理中…", "busy");
  try {
    await fn();
  } catch (e) {
    setNotice(String(e), "error");
  } finally {
    busy = false;
    buttons.forEach(b => (b.disabled = false));
    preview();
  }
}

function switchTab(tabId) {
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
  if (!dirty) setNotice("");
  if (tabId === "library" && invoke && !clipboardLoaded) {
    loadClipboard(true);
  }
  if (tabId === "cloud" && invoke) {
    api("sync-status").then(renderSyncHealth).catch(() => {});
  }
  if (tabId === "models") {
    loadModels(true);
  }
  if (tabId === "tools" && invoke) {
    loadPrivacyAudit(true);
  }
}

all("nav button").forEach(b => (b.onclick = () => switchTab(b.dataset.tab)));

// Interactive preview candidates
all("#preview-capsule .cand").forEach(btn => {
  btn.onclick = () => {
    all("#preview-capsule .cand").forEach(c => c.classList.toggle("is-active", c === btn));
  };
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
  const conflicts = !onlyFields || onlyFields.has("shortcuts") ? checkShortcutConflicts() : [];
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
    if (!busy) setNotice("当前没有未保存的更改", "idle");
    return;
  }
  saving = true;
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
          if (!busy) setNotice("设置已保存", "ok");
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

// Ctrl+S / Cmd+S shortcut & Esc closes lightbox
window.addEventListener("keydown", e => {
  if (e.key === "Escape" && lightboxItem && !recordingShortcut) {
    e.preventDefault();
    closeImageLightbox();
    return;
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
    { silent }
  );
}

$("#btn-clip-pause")?.addEventListener("click", () =>
  run(async () => {
    const nextPaused = !clipboardPaused;
    const data = await api("clipboard-set-paused", { paused: nextPaused });
    clipboardPaused = nextPaused;
    if (clipboardMediaStats) clipboardMediaStats.paused = nextPaused;
    if (data?.ring) clipboardEntries = data.ring;
    syncClipPauseUi();
    renderClipboard();
    setNotice(nextPaused ? "已暂停剪贴板采集与同步" : "已恢复剪贴板同步", "ok");
  })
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

function syncLightboxOcr(item) {
  const ocrBtn = $("#lightbox-ocr");
  const ocrBox = $("#lightbox-ocr-box");
  const ocrTextEl = $("#lightbox-ocr-text");
  const ocrCopyBtn = $("#lightbox-ocr-copy");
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
}

function openImageLightbox(item) {
  const modal = $("#clip-lightbox");
  if (!modal || !item || item.kind !== "image") return;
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
  run(async () => {
    await api("clipboard-promote", { id: target.id });
    setNotice("已复制图片到系统剪贴板", "ok");
  });
});

$("#lightbox-save")?.addEventListener("click", () => {
  if (!lightboxItem?.media?.sha256) return;
  const media = lightboxItem.media;
  run(async () => {
    const res = await invoke("save_clipboard_image_as", {
      sha256: media.sha256,
      defaultName: media.source_name || null,
    });
    if (res?.saved) setNotice(`已保存图片至 ${res.path}`, "ok");
    else setNotice("");
  });
});

$("#lightbox-fetch")?.addEventListener("click", () => {
  if (!lightboxItem?.media?.sha256) return;
  const target = lightboxItem;
  run(async () => {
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
  });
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

function tokenizeClipboardText(text) {
  const bounded = String(text || "").slice(0, 1500);
  const re = /https?:\/\/[^\s]+|[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}|[A-Za-z0-9_./:-]+|[\u4E00-\u9FFF]+|[^\s\u4E00-\u9FFFA-Za-z0-9]+/g;
  const out = [];
  for (const m of bounded.matchAll(re)) {
    if (out.length >= 48) break;
    const tok = m[0].trim();
    if (!tok) continue;
    if (/^[\u4E00-\u9FFF]+$/.test(tok) && tok.length > 4) {
      let i = 0;
      while (i < tok.length && out.length < 48) {
        const rem = tok.length - i;
        const step = rem <= 4 ? rem : rem === 5 ? 2 : 3;
        out.push(tok.slice(i, i + step));
        i += step;
      }
    } else {
      out.push(tok);
    }
  }
  return out;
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
      actions.append(copyOcrBtn);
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

    const splitBtn = document.createElement("button");
    splitBtn.type = "button";
    splitBtn.className = "btn-mini";
    splitBtn.textContent = "分词";
    let tokenDrawer = null;
    splitBtn.onclick = () => {
      if (tokenDrawer) {
        tokenDrawer.remove();
        tokenDrawer = null;
        splitBtn.textContent = "分词";
        return;
      }
      const tokens = tokenizeClipboardText(item.content);
      if (!tokens.length) return;
      tokenDrawer = document.createElement("div");
      tokenDrawer.style.cssText = "display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;align-items:center;";
      const picked = new Set();
      const copyPickedBtn = document.createElement("button");
      copyPickedBtn.type = "button";
      copyPickedBtn.className = "btn-mini";
      copyPickedBtn.textContent = "复制选中 (0)";
      copyPickedBtn.disabled = true;
      copyPickedBtn.onclick = async () => {
        const joined = tokens.filter((_, i) => picked.has(i)).join("");
        if (!joined) return;
        try {
          await navigator.clipboard.writeText(joined);
          setNotice(`已复制 ${joined.length} 字符片段`, "ok");
        } catch {
          setNotice("无法写入系统剪贴板", "error");
        }
      };
      tokens.forEach((tok, idx) => {
        const chip = document.createElement("button");
        chip.type = "button";
        chip.className = "btn-mini";
        chip.textContent = tok;
        chip.onclick = () => {
          if (picked.has(idx)) {
            picked.delete(idx);
            chip.style.fontWeight = "";
            chip.style.outline = "";
          } else {
            picked.add(idx);
            chip.style.fontWeight = "600";
            chip.style.outline = "1.5px solid var(--accent, #0ea5e9)";
          }
          copyPickedBtn.textContent = `复制选中 (${picked.size})`;
          copyPickedBtn.disabled = picked.size === 0;
        };
        tokenDrawer.append(chip);
      });
      tokenDrawer.append(copyPickedBtn);
      body.append(tokenDrawer);
      splitBtn.textContent = "收起";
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
      actions.append(copyBtn, copyPlainBtn, splitBtn, editBtn, groupBtn, code, pinBtn);
    } else {
      actions.append(copyBtn, splitBtn, editBtn, groupBtn, code, pinBtn);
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
    relay: "临时中转区",
  })) {
    const val = Number(data[key] || 0);
    const tile = document.createElement("div");
    tile.className = `usage-tile${key === "relay" && val === 0 ? " is-zero" : ""}`;
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    dd.textContent = key === "relay" && val === 0 ? "0 B（已清理）" : formatBytes(val);
    tile.append(dt, dd);
    usage.append(tile);
  }
}

function renderDevices(list) {
  const container = $("#devices");
  container.replaceChildren();
  $("#devices-empty").hidden = list.length > 0;
  for (const d of list) {
    const li = document.createElement("li");
    li.className = "device-card";

    const top = document.createElement("div");
    top.className = "device-top";
    const name = document.createElement("span");
    name.className = "device-name";
    name.textContent = d.device_name || d.device_id;
    name.title = name.textContent;

    const dot = document.createElement("span");
    const transport = d.lan_reachable ? "lan" : d.online ? "wan" : "off";
    dot.className = `device-dot ${transport}`;
    top.append(name, dot);

    const sub = document.createElement("div");
    sub.className = "device-sub";
    sub.textContent =
      transport === "lan"
        ? "局域网直连 · 极速"
        : transport === "wan"
          ? "跨网中转 · 阅后即焚"
          : "离线 · 投递待收";

    const sendBtn = document.createElement("button");
    sendBtn.type = "button";
    sendBtn.className = "online btn-accent-soft";
    sendBtn.textContent = "发送文件";
    sendBtn.onclick = () =>
      run(async () => {
        const path = await invoke("choose_file", { lexicon: false });
        if (!path) {
          setNotice("");
          return;
        }
        const r = await api("relay-send", { device_id: d.device_id, path_or_text: path });
        setNotice(`已通过 ${r.transport} 发送至 ${name.textContent}`, "ok");
      });

    li.append(top, sub, sendBtn);
    container.append(li);
  }
}

// Mouse wheel horizontal scrolling for device strip
$("#devices").addEventListener(
  "wheel",
  e => {
    if (e.deltaY !== 0) {
      e.currentTarget.scrollLeft += e.deltaY;
      e.preventDefault();
    }
  },
  { passive: false }
);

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

    run(async () => {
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
      if (cmd === "relay-discover") renderDevices(data || []);
      if (cmd === "relay-poll-inbox") {
        const inbox = $("#inbox");
        const items = data.received_items || [];
        if (items.length) $("#inbox-wrap").hidden = false;
        for (const item of items) {
          const row = document.createElement("li");
          if (item.is_file) {
            const link = document.createElement("a");
            const blob = new Blob([Uint8Array.from(item.raw_bytes)]);
            link.href = URL.createObjectURL(blob);
            link.download = item.file_name || "Vitral";
            link.textContent = `下载 ${link.download}`;
            const sizeSpan = document.createElement("span");
            sizeSpan.className = "device-sub";
            sizeSpan.textContent = formatBytes(item.raw_bytes.length);
            row.append(link, sizeSpan);
            link.onclick = () =>
              setTimeout(() => {
                URL.revokeObjectURL(link.href);
                row.remove();
              }, 1000);
          } else {
            const txt = new TextDecoder().decode(Uint8Array.from(item.raw_bytes));
            const span = document.createElement("span");
            span.textContent = txt;
            const copy = document.createElement("button");
            copy.type = "button";
            copy.className = "btn-mini";
            copy.textContent = "复制";
            copy.onclick = () => navigator.clipboard.writeText(txt);
            row.append(span, copy);
          }
          inbox.append(row);
        }
        setNotice(items.length ? `收到 ${items.length} 项新传输内容` : "收件箱暂无新内容", "ok");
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
      } else if (cmd === "relay-discover") {
        setNotice(data.length ? `已发现 ${data.length} 台设备` : "已开启接收，尚未发现周边设备", "ok");
      } else if (cmd === "relay-stop-discovery") {
        setNotice("已关闭局域网接收", "ok");
      } else {
        setNotice("已完成", "ok");
      }
    });
  };
});

function renderSyncHealth(status) {
  const el = $("#sync-health");
  if (!el || !status) return;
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
  const cells = [
    ["局域网通道", lanText],
    ["私有云通道", cloudText],
    ["本地词库快照", `${status.backup_count || 0} 份滚动备份`],
  ];
  el.replaceChildren();
  for (const [k, v] of cells) {
    const div = document.createElement("div");
    const dt = document.createElement("dt");
    dt.textContent = k;
    const dd = document.createElement("dd");
    dd.textContent = v;
    div.append(dt, dd);
    el.append(div);
  }
  el.hidden = false;
}

// ================= LEXICON IMPORT =================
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
dropBtn.onclick = () =>
  run(async () => {
    const path = await invoke("choose_file", { lexicon: true });
    if (path) await importPaths([path]);
    else setNotice("");
  });

window.__TAURI__?.event.listen("tauri://drag-enter", () => dropBtn.classList.add("is-dragover"));
window.__TAURI__?.event.listen("tauri://drag-leave", () => dropBtn.classList.remove("is-dragover"));
window.__TAURI__?.event.listen("tauri://drag-drop", e => {
  dropBtn.classList.remove("is-dragover");
  if (e.payload?.paths?.length) run(() => importPaths(e.payload.paths));
});

// ================= VOICE & AI WORKBENCH =================
const sourceInput = $("#source");
const restoreRawSourceBtn = $("#restore-raw-source");
const undoApplySourceBtn = $("#undo-apply-source");
const cancelAiStreamBtn = $("#cancel-ai-stream");
const toggleDiffBtn = $("#toggle-diff-result");
const resultRouteBadge = $("#result-route-badge");
const resultDiffBox = $("#result-diff");
let lastVoiceCleaned = "";
let lastVoiceRaw = "";
let showingVoiceRaw = false;
let lastAppliedPrevSource = "";
let lastAiSourceText = "";
let lastAiOutputText = "";
let diffVisible = false;
let activeWorkbenchAiId = 0;

const updateCount = () => {
  $("#source-count").textContent = `${sourceInput.value.length} 字`;
};
function syncWorkbenchActions() {
  const canToggleRaw = Boolean(lastVoiceRaw && lastVoiceCleaned && lastVoiceRaw !== lastVoiceCleaned);
  if (restoreRawSourceBtn) {
    restoreRawSourceBtn.hidden = !canToggleRaw;
    restoreRawSourceBtn.textContent = showingVoiceRaw ? "切回规整" : "还原原话";
  }
  if (undoApplySourceBtn) {
    undoApplySourceBtn.hidden = !lastAppliedPrevSource;
  }
}
sourceInput.addEventListener("input", () => {
  if (sourceInput.value !== lastVoiceCleaned && sourceInput.value !== lastVoiceRaw) {
    lastVoiceCleaned = "";
    lastVoiceRaw = "";
    showingVoiceRaw = false;
  }
  updateCount();
  syncWorkbenchActions();
});
updateCount();
syncWorkbenchActions();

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
  run(async () => {
    await api("privacy-audit-clear");
    await loadPrivacyAudit(true);
    setNotice("已清空本地隐私审计记录", "ok");
  })
);

cancelAiStreamBtn?.addEventListener("click", () => {
  const id = activeWorkbenchAiId;
  if (!id || !invoke) return;
  cancelAiStreamBtn.disabled = true;
  api("ai-inline-cancel", { id })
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

const AI_LABELS = { translate: "翻译结果", polish: "润色结果", summary: "提炼摘要" };
all("[data-ai]").forEach(b => {
  b.onclick = () => {
    const text = sourceInput.value.trim();
    if (!text) {
      setNotice("请先输入或录制需要处理的原文", "error");
      sourceInput.focus();
      return;
    }
    run(async () => {
      const mode = b.dataset.ai;
      diffVisible = false;
      lastAiSourceText = text;
      lastAiOutputText = "";
      let receivedStreamText = false;
      if (resultDiffBox) resultDiffBox.hidden = true;
      if (toggleDiffBtn) {
        toggleDiffBtn.hidden = true;
        toggleDiffBtn.textContent = "对比改动";
      }
      $("#result-title").textContent = AI_LABELS[mode] || "处理结果";
      $("#result").textContent = "";
      $("#result-card").hidden = true;
      const started = await api("ai-inline-start", {
        mode,
        text,
        target_lang: $("#target-lang").value,
      });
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
            $("#result-card").hidden = false;
            $("#result").textContent = current.output_text;
          }
          await new Promise(resolve => setTimeout(resolve, 80));
          current = await api("ai-inline-poll", { id: activeWorkbenchAiId });
          if (current.route) updateRouteBadge(current.route);
        }
      } finally {
        activeWorkbenchAiId = 0;
        if (cancelAiStreamBtn) cancelAiStreamBtn.hidden = true;
      }
      loadPrivacyAudit(true);
      if (current.status === "cancelled") {
        if (!receivedStreamText) {
          $("#result").textContent = "";
          $("#result-card").hidden = true;
        }
        setNotice("已停止生成", "idle");
        return;
      }
      if (current.status === "error") {
        if (!receivedStreamText) {
          $("#result").textContent = "";
          $("#result-card").hidden = true;
        }
        throw new Error(current.error || "AI 处理失败");
      }
      lastAiOutputText = current.output_text || "";
      $("#result").textContent = lastAiOutputText;
      $("#result-card").hidden = !lastAiOutputText;
      if (toggleDiffBtn && lastAiOutputText && lastAiOutputText !== lastAiSourceText) {
        toggleDiffBtn.hidden = false;
      }
      setNotice(current.route === "local" ? "本机离线处理完成" : "远端 AI 处理完成", "ok");
    });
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
  lastAppliedPrevSource = sourceInput.value;
  sourceInput.value = txt;
  updateCount();
  syncWorkbenchActions();
  setNotice("已替换至原文输入框（可点击「撤销替换」还原）", "ok");
};
undoApplySourceBtn?.addEventListener("click", () => {
  if (!lastAppliedPrevSource) return;
  sourceInput.value = lastAppliedPrevSource;
  lastAppliedPrevSource = "";
  updateCount();
  syncWorkbenchActions();
  setNotice("已撤销替换并恢复原文", "ok");
});
restoreRawSourceBtn?.addEventListener("click", () => {
  if (!lastVoiceRaw || !lastVoiceCleaned) return;
  showingVoiceRaw = !showingVoiceRaw;
  sourceInput.value = showingVoiceRaw ? lastVoiceRaw : lastVoiceCleaned;
  updateCount();
  syncWorkbenchActions();
  setNotice(showingVoiceRaw ? "已切回原始听写文本" : "已恢复轻度规整文本", "ok");
});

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

$("#record").onclick = () =>
  run(async () => {
    if (recorderActive) {
      recorderActive = false;
      stopTimer();
      $("#record").textContent = "开始录音";
      const r = await invoke("stop_recording");
      const text = r.transcript || "";
      lastVoiceCleaned = text;
      lastVoiceRaw = r.cleaned ? (r.raw_transcript || "") : "";
      showingVoiceRaw = false;
      sourceInput.value = text;
      updateCount();
      syncWorkbenchActions();
      loadPrivacyAudit(true);
      const activeVoice = (modelsState?.models || []).find(m => m.capability === "voice" && m.active);
      const voiceName = activeVoice?.name || "本机离线语音";
      setNotice(
        text
          ? (r.cleaned ? `${voiceName} 转写并完成轻度规整（可一键还原原话）` : `${voiceName} 转写完成`)
          : "未识别到有效语音",
        "ok"
      );
    } else {
      lastVoiceCleaned = "";
      lastVoiceRaw = "";
      showingVoiceRaw = false;
      syncWorkbenchActions();
      await invoke("start_recording");
      recorderActive = true;
      startTimer();
      $("#record").textContent = "停止并转写";
      setNotice("正在录音，再次点击即可离线转写", "busy");
    }
  });

// ================= SHORTCUTS =================
function checkShortcutConflicts() {
  const rows = all("[data-shortcut]");
  const seen = new Map();
  const errors = [];
  rows.forEach(r => r.classList.remove("has-conflict"));

  for (const row of rows) {
    const keyVal = row.querySelector("[data-binding=key]").value.trim();
    const textVal = row.querySelector("[data-binding=text]").value.trim().toLowerCase();
    const label = row.querySelector(".shortcut-title").textContent;
    if (keyVal) {
      if (seen.has(keyVal)) {
        const prev = seen.get(keyVal);
        prev.row.classList.add("has-conflict");
        row.classList.add("has-conflict");
        errors.push(`快捷键 ${keyVal} 同时绑定了「${prev.label}」和「${label}」`);
      } else {
        seen.set(keyVal, { row, label });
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

function finishShortcut(key) {
  const capture = recordingShortcut;
  if (!capture) return;
  capture.card.classList.remove("is-recording");
  capture.record.textContent = "录制";
  recordingShortcut = null;
  if (key !== null) {
    capture.key.value = key;
    checkShortcutConflicts();
    markDirty("shortcuts");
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
    if (e.key === "Backspace" || e.key === "Delete") return finishShortcut("");
    if (e.key === "Shift") {
      recordingShortcut.shift = !e.ctrlKey && !e.altKey && !e.metaKey;
      return;
    }
    recordingShortcut.shift = false;
    if (["Control", "Alt", "Meta"].includes(e.key)) return;
    if (e.metaKey || (!e.ctrlKey && !e.altKey && !/^F([1-9]|1[0-2])$/.test(e.key))) {
      setNotice("请使用 Ctrl/Alt 组合键、F1–F12，或单按 Shift", "error");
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

const MODEL_GROUP_DEFS = [
  { id: "input", title: "输入与语言增强", subtitle: "万象长句语法解码与上下文语义重排", caps: ["grammar", "reranker"] },
  { id: "multimodal", title: "多模态交互", subtitle: "离线手写认字与本地语音转写", caps: ["handwriting", "voice"] },
  { id: "ai", title: "本地大模型与智能预测", subtitle: "端侧语境预测、用户画像蒸馏与离线 AI 工具", caps: ["local_llm"] },
];
const MODEL_CAP_DEFS = {
  grammar: { title: "中文语法模型", subtitle: "提升全拼与双拼长句切分及语境排序" },
  reranker: { title: "语义重排模型", subtitle: "连续手写模糊字位重排与语义增强" },
  handwriting: { title: "离线手写识别", subtitle: "单字查音与连续手写联句（含生僻字索引）" },
  voice: { title: "离线语音转写", subtitle: "按硬件档位选择轻快均衡或高精多语方言" },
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
    toggle.disabled = busy || isDownloading || (!m.installed && !m.bundled);
    toggle.setAttribute("aria-label", `启用${m.name}`);
    toggle.onchange = () => {
      const nextEnabled = toggle.checked;
      const replacedPeer = nextEnabled
        ? ((modelsState?.models || []).find(
            (x) => x.capability === m.capability && x.id !== m.id && x.active
          )?.name || "")
        : "";
      run(async () => {
        modelsState = await api("models-set-enabled", { id: m.id, enabled: nextEnabled });
        renderModels();
        syncModelsPolling(modelsState);
        setNotice(
          nextEnabled
            ? (replacedPeer
                ? `已切换为「${m.name}」，已自动关闭「${replacedPeer}」并释放缓存`
                : `已启用「${m.name}」并完成热加载`)
            : `已停用「${m.name}」并释放缓存`,
          "ok"
        );
      });
    };
    const toggleText = document.createElement("span");
    toggleText.textContent = m.installed || m.bundled ? (m.enabled ? "功能已启用" : "已暂停使用") : "下载后可启用";
    toggleWrap.append(toggle, toggleText);

    const actions = document.createElement("div");
    actions.className = "model-actions";

    if (isDownloading) {
      const cancelBtn = document.createElement("button");
      cancelBtn.type = "button";
      cancelBtn.className = "btn-danger-ghost";
      cancelBtn.textContent = "取消下载";
      cancelBtn.onclick = () =>
        run(async () => {
          modelsState = await api("models-cancel", { id: m.id });
          renderModels();
          syncModelsPolling(modelsState);
          setNotice(`已取消下载「${m.name}」`, "idle");
        });
      actions.append(cancelBtn);
    } else if (!m.installed) {
      const dlBtn = document.createElement("button");
      dlBtn.type = "button";
      dlBtn.className = "online btn-accent-soft";
      dlBtn.disabled = onlineBlocked;
      dlBtn.textContent =
        dl?.status === "failed"
          ? "重试下载"
          : m.fit === "exceeds_ram"
            ? "仍要下载"
            : m.bundled
              ? "下载到用户目录"
              : "下载并启用";
      dlBtn.onclick = () =>
        run(async () => {
          modelsState = await api("models-download", { id: m.id });
          renderModels();
          syncModelsPolling(modelsState);
          setNotice(`开始下载「${m.name}」…`, "busy");
        });
      actions.append(dlBtn);
    }

    if (m.installed && !isDownloading) {
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      const confirming = confirmDeleteModel.id === m.id;
      delBtn.className = "btn-danger-ghost";
      delBtn.disabled = busy;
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
        run(async () => {
          modelsState = await api("models-delete", { id: m.id });
          renderModels();
          syncModelsPolling(modelsState);
          setNotice(`已删除「${m.name}」并释放空间`, "ok");
        });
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
          id: "wanxiang-grammar",
          capability: "grammar",
          name: "万象中文语法模型",
          description: "提升全拼与双拼长句解码及语境排序准确度",
          version: "LTS",
          license: "CC-BY-4.0",
          min_ram_mb: 2048,
          recommended_ram_mb: 4096,
          files: [{ size: 390786092 }],
          fit: "recommended",
          installed: false,
          bundled: false,
          enabled: false,
          active: false,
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
    { silent }
  );
}

$("#models-refresh")?.addEventListener("click", () => loadModels(false));
$("#models-update-catalog")?.addEventListener("click", () =>
  run(async () => {
    const customUrl = $("#model-catalog-url")?.value.trim() || "";
    const payload = customUrl ? { url: customUrl } : {};
    modelsState = await api("models-refresh-catalog", payload);
    modelsLoaded = true;
    renderModels();
    syncModelsPolling(modelsState);
    setNotice("模型目录已更新", "ok");
  })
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
  run(async () => {
    const state = await api("profile-distill");
    renderProfile(state);
    setNotice(
      state?.profile?.source === "local_qwen"
        ? "已完成本地 Qwen 画像蒸馏"
        : "已完成本地统计画像蒸馏",
      "ok"
    );
  })
);

$("#btn-profile-save")?.addEventListener("click", () =>
  run(async () => {
    const state = await api("profile-update", {
      summary: $("#profile-summary").value.trim(),
      domains: splitTags($("#profile-domains").value),
      entities: splitTags($("#profile-entities").value),
      style_traits: splitTags($("#profile-traits").value),
    });
    renderProfile(state);
    setNotice("个人画像已保存并即时生效", "ok");
  })
);

$("#btn-profile-clear")?.addEventListener("click", () =>
  run(async () => {
    const state = await api("profile-clear");
    renderProfile(state);
    setNotice("个人画像已清空", "ok");
  })
);

// ================= BOOT =================
function settingsComparable(s) {
  if (!s || typeof s !== "object") return "";
  const copy = { ...s };
  delete copy._settings_token;
  delete copy._settings_version;
  delete copy.launch_page;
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
    if (!busy && status.settings) {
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
    if (!document.hidden) pollEngineHealth(false);
  });
  window.addEventListener("focus", () => pollEngineHealth(false));
  invoke("get_settings")
    .then(settings => {
      apply(settings);
      pollEngineHealth(true).then(() => {
        if (!engineConnected) return;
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
    ],
    shortcuts: [
      { action: "toggle_language", key: "Shift", text: "" },
      { action: "settings", key: "", text: "setting" },
      { action: "clipboard", key: "Ctrl+Shift+V", text: "" },
      { action: "lookup", key: "", text: "" },
      { action: "handwriting", key: "", text: "" },
    ],
  });
  updateEngineStatus(false);
}
