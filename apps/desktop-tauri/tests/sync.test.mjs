import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../src/ui.js", import.meta.url), "utf8");
const handlers = source.slice(
  source.indexOf('all("[data-action]").forEach'),
  source.indexOf("function renderSyncHealth("),
);
const helpersSlice = source.slice(
  source.indexOf("function splitExcludedApps("),
  source.indexOf("function syncClipPauseUi("),
);
const settingsReadSlice = source.slice(
  source.indexOf("const read = input =>"),
  source.indexOf("function formatBytes("),
);
const applySlice = source.slice(
  source.indexOf("function applyFields("),
  source.indexOf("async function api("),
);
const saveSlice = source.slice(
  source.indexOf("async function saveAll("),
  source.indexOf('$("#save").onclick ='),
);

function click(command, { health = {}, failure = null } = {}) {
  const button = { dataset: { action: command } };
  const calls = [];
  const notices = [];
  let operation;
  const context = vm.createContext({
    all: () => [button],
    CLOUD_ACTIONS: new Set(["sync-now", "sync-status", "storage", "restore-from-koofr"]),
    prepareCloudAction: async () => { calls.push("prepare"); },
    run: task => { operation = task(); },
    editSeq: 0,
    dirty: false,
    api: async cmd => {
      calls.push(cmd);
      if (failure && cmd !== "sync-status") throw new Error(failure);
      return ["sync-status", "sync-now"].includes(cmd) ? health : {};
    },
    renderSyncHealth() {},
    renderUsage() {},
    setNotice: (...args) => notices.push(args),
  });
  vm.runInContext(handlers, context);
  button.onclick();
  return { operation, calls, notices };
}

test("云端同步完成后不再附带扫描云盘用量", async () => {
  const result = click("sync-now", { health: { cloud_configured: true, last_cloud_sync_ms: 1 } });
  await result.operation;
  assert.deepEqual(result.calls, ["prepare", "sync-now"]);
  assert.deepEqual(result.notices.at(-1), ["已完成云端同步", "ok"]);
});

for (const health of [
  { cloud_configured: false },
  { cloud_configured: true, last_cloud_sync_ms: 0 },
  { cloud_configured: true, last_cloud_sync_ms: 1, pure_offline: true },
  { cloud_configured: true, last_cloud_sync_ms: 1, last_cloud_error: "网络错误" },
]) {
  test(`未同步或失败时不能误报成功 ${JSON.stringify(health)}`, async () => {
    const result = click("sync-now", { health });
    await assert.rejects(result.operation, /云端同步未完成|云端同步失败/);
    assert.equal(result.notices.some(([, tone]) => tone === "ok"), false);
  });
}

test("检查链路发出轻量连接请求，不扫描云盘用量", async () => {
  const result = click("sync-status");
  await result.operation;
  assert.deepEqual(result.calls, ["prepare", "sync-status", "cloud-check"]);
  assert.equal(result.notices.at(-1)[0], "云端连接正常，已刷新同步状态");
});

test("连接检查失败不得显示连接正常", async () => {
  const result = click("sync-status", { failure: "WebDAV 认证失败" });
  await assert.rejects(result.operation, /认证失败/);
  assert.equal(result.notices.some(([, tone]) => tone === "ok"), false);
});

function makeInput(name, { type = "text", value = "", checked = false, defaultValue = "", defaultChecked = false } = {}) {
  return {
    tagName: "INPUT",
    name,
    type,
    value: String(value),
    checked,
    defaultValue: String(defaultValue),
    defaultChecked,
    disabled: false,
  };
}

function makeSimpleNode() {
  const listeners = new Map();
  return {
    value: "",
    textContent: "",
    hidden: false,
    dataset: {},
    children: [],
    append(...nodes) { this.children.push(...nodes); },
    replaceChildren(...nodes) { this.children = [...nodes]; },
    setAttribute() {},
    addEventListener(type, fn) {
      const list = listeners.get(type) || [];
      list.push(fn);
      listeners.set(type, list);
    },
    click() {
      this.onclick?.();
      for (const fn of listeners.get("click") || []) fn();
    },
    focus() { this.focused = true; },
  };
}

function setupSettingsContext() {
  const namedInputs = [
    makeInput("clipboard_ring_capacity", { type: "range", value: "50", defaultValue: "50" }),
    makeInput("clipboard_media_quota_mb", { type: "number", value: "200", defaultValue: "200" }),
    makeInput("clipboard_media_ttl_days", { type: "number", value: "14", defaultValue: "14" }),
    makeInput("clipboard_cloud_image_max_mb", { type: "number", value: "10", defaultValue: "10" }),
    makeInput("clipboard_respect_sensitive", { type: "checkbox", checked: false, defaultChecked: false }),
    makeInput("localsend_port", { type: "number", value: "53317", defaultValue: "53317" }),
  ];
  const byName = Object.fromEntries(namedInputs.map(el => [el.name, el]));
  const dom = {
    "#notice": makeSimpleNode(),
    "#save-bar": makeSimpleNode(),
    "#save": makeSimpleNode(),
    "#clip-excluded-apps-input": makeSimpleNode(),
    "#lan-friend-input": makeSimpleNode(),
    "#btn-lan-friend-add": makeSimpleNode(),
    "#lan-friends-list": makeSimpleNode(),
    "#lan-friends-empty": makeSimpleNode(),
  };
  const savedPatches = [];
  const notices = [];

  const context = vm.createContext({
    URL,
    document: {
      createElement: () => makeSimpleNode(),
    },
    $: sel => {
      const nameMatch = sel.match(/^main \[name="(.+)"\]$/);
      if (nameMatch) return byName[nameMatch[1]] || null;
      return dom[sel] || null;
    },
    all: sel => (sel === "main [name]" ? namedInputs : []),
    invoke: async (cmd, args) => {
      if (cmd === "save_settings") {
        savedPatches.push(args.patch);
        return {
          active: true,
          settings: { ...context.saved, ...args.patch },
        };
      }
      return {};
    },
    splitTags: raw => String(raw || "").split(/[,，]/).map(s => s.trim()).filter(Boolean),
    readShortcuts: () => [],
    renderShortcuts() {},
    checkShortcutConflicts: () => [],
    finishShortcut() {},
    preview() {},
    updateEngineStatus() {},
    syncClipPauseUi() {},
    renderClipboard() {},
    switchTab() {},
  });

  vm.runInContext(`${settingsReadSlice}\n${applySlice}\n${saveSlice}\n${helpersSlice}`, context);
  context.setNotice = (...args) => notices.push(args);
  return { context, byName, dom, savedPatches, notices };
}

test("直连设备地址规范化与非法地址拦截", () => {
  const { context } = setupSettingsContext();
  assert.equal(context.normalizeLanFriendInput("192.168.1.20:53317"), "http://192.168.1.20:53317");
  assert.equal(context.normalizeLanFriendInput("100.64.0.2"), "http://100.64.0.2:53317");
  assert.equal(context.normalizeLanFriendInput("http://100.64.0.9:54000/"), "http://100.64.0.9:54000");
  assert.throws(() => context.normalizeLanFriendInput("https://192.168.1.20:53317"));
  assert.throws(() => context.normalizeLanFriendInput("192.168.1.20:53317/extra"));
  assert.throws(() => context.normalizeLanFriendInput("   "));
});

test("局域网直连 Friends、监听端口、媒体配额与隐私开关的读取、变更追踪与保存", async () => {
  const { context, byName, dom, savedPatches } = setupSettingsContext();

  context.apply({
    clipboard_ring_capacity: 50,
    clipboard_media_quota_mb: 200,
    clipboard_media_ttl_days: 14,
    clipboard_cloud_image_max_mb: 10,
    clipboard_respect_sensitive: false,
    clipboard_excluded_apps: ["keepassxc"],
    clipboard_lan_friends: ["http://192.168.1.10:53317"],
    localsend_port: 53317,
  });

  // Verify initial applied values (respect_sensitive defaults false)
  assert.equal(byName.clipboard_respect_sensitive.checked, false);
  assert.equal(byName.localsend_port.value, "53317");
  assert.equal(byName.clipboard_media_quota_mb.value, "200");
  assert.equal(dom["#clip-excluded-apps-input"].value, "keepassxc");
  assert.equal(dom["#lan-friends-list"].children.length, 1);

  // Add a Tailscale friend & remove old friend
  dom["#lan-friend-input"].value = "100.64.1.5:53317";
  dom["#btn-lan-friend-add"].click();
  assert.equal(dom["#lan-friends-list"].children.length, 2);
  const firstRemoveBtn = dom["#lan-friends-list"].children[0].children[1];
  firstRemoveBtn.onclick();
  assert.equal(dom["#lan-friends-list"].children.length, 1);

  // Modify port, quota, ttl, cloud limit, privacy toggle, excluded apps
  byName.clipboard_ring_capacity.value = "500";
  byName.clipboard_media_quota_mb.value = "512";
  byName.clipboard_media_ttl_days.value = "30";
  byName.clipboard_cloud_image_max_mb.value = "0";
  byName.clipboard_respect_sensitive.checked = true;
  byName.localsend_port.value = "54321";
  dom["#clip-excluded-apps-input"].value = "keepassxc\n1password, bitwarden";

  context.markDirty(
    "clipboard_ring_capacity",
    "clipboard_media_quota_mb",
    "clipboard_media_ttl_days",
    "clipboard_cloud_image_max_mb",
    "clipboard_respect_sensitive",
    "clipboard_excluded_apps",
    "localsend_port",
  );

  await context.saveAll();
  assert.equal(savedPatches.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(savedPatches[0])), {
    clipboard_ring_capacity: 500,
    clipboard_media_quota_mb: 512,
    clipboard_media_ttl_days: 30,
    clipboard_cloud_image_max_mb: 0,
    clipboard_respect_sensitive: true,
    clipboard_excluded_apps: ["keepassxc", "1password", "bitwarden"],
    clipboard_lan_friends: ["http://100.64.1.5:53317"],
    localsend_port: 54321,
  });
});

test("已加载剪贴板后，云端恢复或重载设置仍会同步更新暂停状态显示", () => {
  const { context } = setupSettingsContext();
  let syncPauseCalls = 0;
  let renderClipboardCalls = 0;
  context.syncClipPauseUi = () => {
    syncPauseCalls += 1;
  };
  context.renderClipboard = () => {
    renderClipboardCalls += 1;
  };
  vm.runInContext(
    `clipboardLoaded = true; clipboardPaused = false; clipboardMediaStats = { blob_count: 1, total_bytes: 1024, quota_bytes: 200 * 1024 * 1024, paused: false };`,
    context,
  );

  // Simulate cloud restore setting clipboard_paused = true after clipboard tab was already loaded
  context.apply({
    clipboard_paused: true,
    clipboard_media_quota_mb: 256,
  });
  assert.equal(vm.runInContext("clipboardPaused", context), true);
  assert.equal(vm.runInContext("clipboardMediaStats.paused", context), true);
  assert.equal(syncPauseCalls, 1);
  assert.equal(renderClipboardCalls, 1);

  // Simulate reload setting clipboard_paused = false
  context.applyFields({
    clipboard_paused: false,
    clipboard_media_quota_mb: 256,
  });
  assert.equal(vm.runInContext("clipboardPaused", context), false);
  assert.equal(vm.runInContext("clipboardMediaStats.paused", context), false);
  assert.equal(syncPauseCalls, 2);
  assert.equal(renderClipboardCalls, 2);
});
