import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("../src/ui.js", import.meta.url), "utf8");
const clipboardBlock = source.slice(
  source.indexOf("function syncClipPauseUi("),
  source.indexOf('// ================= ACTIONS ================='),
);

function makeElement(tag = "div", id = "") {
  const classes = new Set();
  const attrs = new Map();
  const listeners = new Map();
  const el = {
    tag,
    id,
    type: "",
    value: "",
    checked: false,
    textContent: "",
    hidden: false,
    disabled: false,
    dataset: {},
    style: {},
    children: [],
    classList: {
      add: (...cs) => cs.forEach(c => classes.add(c)),
      remove: (...cs) => cs.forEach(c => classes.delete(c)),
      toggle: (c, force) => {
        const next = force === undefined ? !classes.has(c) : Boolean(force);
        if (next) classes.add(c);
        else classes.delete(c);
        return next;
      },
      contains: c => classes.has(c),
    },
    append(...nodes) {
      this.children.push(...nodes);
    },
    replaceChildren(...nodes) {
      this.children = [...nodes];
    },
    remove() {
      this.removed = true;
    },
    setAttribute(k, v) {
      attrs.set(k, String(v));
    },
    getAttribute(k) {
      return attrs.get(k);
    },
    removeAttribute(k) {
      attrs.delete(k);
      if (k === "src") delete this.src;
    },
    addEventListener(type, fn) {
      const list = listeners.get(type) || [];
      list.push(fn);
      listeners.set(type, list);
    },
    async click() {
      const results = [];
      if (this.onclick) results.push(this.onclick());
      for (const fn of listeners.get("click") || []) results.push(fn());
      await Promise.all(results);
    },
    focus() {
      this.focused = true;
    },
    setSelectionRange(start, end, direction) {
      this.selectionStart = start;
      this.selectionEnd = end;
      this.selectionDirection = direction;
    },
  };
  return el;
}

function setupClipboardEnv({
  invokeMock = null,
  apiMock = null,
  clipboardWrite = null,
  clipboardWriteItems = null,
  ClipboardItemCtor = undefined,
} = {}) {
  const created = [];
  const calls = [];
  const invokeCalls = [];
  const notices = [];
  const dom = {
    "#btn-clip-pause": makeElement("button", "btn-clip-pause"),
    "#clip-paused-badge": makeElement("span", "clip-paused-badge"),
    "#clip-search": makeElement("input", "clip-search"),
    "#clip-merge-bar": makeElement("div", "clip-merge-bar"),
    "#clip-merge-count": makeElement("span", "clip-merge-count"),
    "#btn-clip-merge-copy": makeElement("button", "btn-clip-merge-copy"),
    "#btn-clip-merge-clear": makeElement("button", "btn-clip-merge-clear"),
    "#clip-group-filters": makeElement("div", "clip-group-filters"),
    "#clip-summary": makeElement("span", "clip-summary"),
    "#entries-pinned": makeElement("ul", "entries-pinned"),
    "#entries": makeElement("ul", "entries"),
    "#pinned-count": makeElement("span", "pinned-count"),
    "#recent-count": makeElement("span", "recent-count"),
    "#pinned-group": makeElement("div", "pinned-group"),
    "#recent-group": makeElement("div", "recent-group"),
    "#entries-empty": makeElement("div", "entries-empty"),
    "#clip-lightbox": makeElement("div", "clip-lightbox"),
    "#lightbox-title": makeElement("strong", "lightbox-title"),
    "#lightbox-img": makeElement("img", "lightbox-img"),
    "#lightbox-placeholder": makeElement("div", "lightbox-placeholder"),
    "#lightbox-ocr-box": makeElement("div", "lightbox-ocr-box"),
    "#lightbox-ocr-text": makeElement("div", "lightbox-ocr-text"),
    "#lightbox-ocr-copy": makeElement("button", "lightbox-ocr-copy"),
    "#lightbox-ocr": makeElement("button", "lightbox-ocr"),
    "#lightbox-meta": makeElement("div", "lightbox-meta"),
    "#lightbox-copy": makeElement("button", "lightbox-copy"),
    "#lightbox-save": makeElement("button", "lightbox-save"),
    "#lightbox-fetch": makeElement("button", "lightbox-fetch"),
  };
  dom["#clip-paused-badge"].hidden = true;
  dom["#clip-merge-bar"].hidden = true;
  dom["#clip-lightbox"].hidden = true;
  dom["#lightbox-ocr-box"].hidden = true;
  dom["#lightbox-ocr"].hidden = true;

  const filterButtons = ["all", "pinned", "image", "link", "text"].map(val => {
    const b = makeElement("button");
    b.dataset.clipFilter = val;
    return b;
  });
  const lightboxClosers = [makeElement("button", "lightbox-close")];

  const documentObj = {
    activeElement: null,
    createElement(tag) {
      const el = makeElement(tag);
      const origFocus = el.focus;
      el.focus = () => {
        origFocus.call(el);
        documentObj.activeElement = el;
      };
      created.push(el);
      return el;
    },
  };

  const clipboardObj = {
    writeText: async text => {
      if (clipboardWrite) return clipboardWrite(text);
    },
  };
  if (clipboardWriteItems) {
    clipboardObj.write = async items => clipboardWriteItems(items);
  }

  const context = vm.createContext({
    Blob,
    ClipboardItem: ClipboardItemCtor,
    document: documentObj,
    navigator: {
      clipboard: clipboardObj,
    },
    $: sel => dom[sel] || null,
    all: sel => {
      if (sel === "[data-clip-filter]") return filterButtons;
      if (sel === "[data-lightbox-close]") return lightboxClosers;
      return [];
    },
    invoke: async (cmd, args) => {
      invokeCalls.push({ cmd, args });
      if (invokeMock) return invokeMock(cmd, args);
      if (cmd === "read_clipboard_image") return `data:image/png;base64,FAKE_${args.path}`;
      if (cmd === "save_clipboard_image_as") return { saved: true, path: "/tmp/out.png" };
      return {};
    },
    formatTime: ms => (ms ? "12:00" : ""),
    formatBytes: b => `${b} B`,
    setTimeout,
    clearTimeout,
    run: task => task(),
    api: async (command, args = {}) => {
      calls.push({ command, ...args });
      if (apiMock) return apiMock(command, args);
      if (command === "clipboard-media-stats") {
        return { blob_count: 2, total_bytes: Math.round(12.4 * 1024 * 1024), quota_bytes: 200 * 1024 * 1024, paused: false };
      }
      return { ring: [] };
    },
    setNotice: (...args) => notices.push(args),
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
    selectedClipIds: [],
  });

  vm.runInContext(clipboardBlock, context);
  return { context, dom, created, calls, invokeCalls, notices, filterButtons, lightboxClosers };
}

for (const [input, expected] of [
  [" KSB ", "ksb"],
  ["", null],
  ["  ", null],
  ["abcdefghijklmnop", "abcdefghijklmnop"],
]) {
  test(`收藏简码规范化并保存 ${JSON.stringify(input)}`, async () => {
    const { context, created, calls } = setupClipboardEnv();
    context.createClipRow({ id: "entry", content: "文本", pinned: true });
    const code = created.find(el => el.tag === "input");
    const save = created.find(el => el.textContent === "保存简码");
    code.value = input;
    await save.onclick();
    assert.equal(calls.length, 1);
    assert.equal(calls[0].command, "clipboard-pin");
    assert.equal(calls[0].id, "entry");
    assert.equal(calls[0].shortcut_code, expected);
    assert.equal(code.value, expected || "");
  });
}

for (const input of ["ks1", "ks-b", "ks b", "abcdefghijklmnopq", "中文", "\u212A"]) {
  test(`收藏简码无效时阻止请求 ${JSON.stringify(input)}`, async () => {
    const { context, created, calls, notices } = setupClipboardEnv();
    context.createClipRow({ id: "entry", content: "文本", pinned: true });
    const code = created.find(el => el.tag === "input");
    const save = created.find(el => el.textContent === "保存简码");
    code.value = input;
    await save.onclick();
    assert.equal(calls.length, 0);
    assert.equal(notices[0][1], "error");
    assert.match(notices[0][0], /1–16.*英文字母/);
    assert.equal(code.focused, true);
  });
}

test("图片条目异步加载缩略图、复用内存缓存并支持高清 Lightbox 预览与另存为", async () => {
  const { context, dom, created, calls, invokeCalls, lightboxClosers } = setupClipboardEnv();
  const sha = "a".repeat(64);
  const item = {
    id: "img-1",
    kind: "image",
    content: "[image]",
    source_device: "Laptop",
    timestamp_ms: 1700000000000,
    pinned: false,
    media: {
      sha256: sha,
      mime: "image/png",
      width: 1920,
      height: 1080,
      byte_len: 51200,
      source_name: "diagram.png",
      thumb_path: "/data/clipboard-thumbs/aa/thumb.png",
      blob_path: "/data/clipboard-blobs/aa/blob.png",
    },
  };

  context.createClipRow(item);
  // Render a second time to verify thumbnail cache deduplication
  context.createClipRow(item);
  await new Promise(r => setImmediate(r));

  const thumbReads = invokeCalls.filter(
    c => c.cmd === "read_clipboard_image" && c.args.path === item.media.thumb_path
  );
  assert.equal(thumbReads.length, 1, "相同路径缩略图应命中前端内存缓存");

  const thumbImg = created.find(el => el.tag === "img" && el.className === "clip-thumb-img");
  assert.ok(thumbImg);
  assert.equal(thumbImg.src, `data:image/png;base64,FAKE_${item.media.thumb_path}`);

  // Open lightbox via thumbnail button
  const thumbBtn = created.find(el => el.className === "clip-thumb-btn");
  thumbBtn.onclick();
  await new Promise(r => setImmediate(r));

  assert.equal(dom["#clip-lightbox"].hidden, false);
  assert.equal(dom["#lightbox-title"].textContent, "diagram.png");
  assert.match(dom["#lightbox-meta"].textContent, /1920×1080/);
  assert.match(dom["#lightbox-meta"].textContent, /diagram\.png/);
  assert.equal(dom["#lightbox-img"].hidden, false);
  assert.equal(dom["#lightbox-img"].src, `data:image/png;base64,FAKE_${item.media.blob_path}`);
  assert.equal(dom["#lightbox-copy"].hidden, false);
  assert.equal(dom["#lightbox-save"].hidden, false);
  assert.equal(dom["#lightbox-fetch"].hidden, true);

  // Copy & Save As from row
  const copyImgBtn = created.find(el => el.textContent === "复制到剪贴板");
  const saveAsBtn = created.find(el => el.textContent === "另存为");
  await copyImgBtn.onclick();
  assert.deepEqual(calls.at(-1), { command: "clipboard-promote", id: "img-1" });

  await saveAsBtn.onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(invokeCalls.at(-1))), {
    cmd: "save_clipboard_image_as",
    args: { sha256: sha, defaultName: "diagram.png" },
  });

  // Close lightbox releases full-res image src and does not pollute thumbnail cache
  assert.equal(context.clipImageCache.has(item.media.thumb_path), true);
  assert.equal(context.clipImageCache.has(item.media.blob_path), false, "高清原图不得写入缩略图长期缓存");
  lightboxClosers[0].click();
  assert.equal(dom["#clip-lightbox"].hidden, true);
  assert.equal(dom["#lightbox-img"].hidden, true);
  assert.equal(dom["#lightbox-img"].src, undefined, "关闭 Lightbox 后应清空原图 src 释放内存");

  // Re-opening Lightbox fetches full-res blob on demand without caching it
  const blobReadsBefore = invokeCalls.filter(
    c => c.cmd === "read_clipboard_image" && c.args.path === item.media.blob_path
  ).length;
  thumbBtn.onclick();
  await new Promise(r => setImmediate(r));
  const blobReadsAfter = invokeCalls.filter(
    c => c.cmd === "read_clipboard_image" && c.args.path === item.media.blob_path
  ).length;
  assert.equal(blobReadsAfter, blobReadsBefore + 1);
  assert.equal(context.clipImageCache.has(item.media.blob_path), false);
});

test("仅云端图片条目支持点击下载原图并刷新本地路径", async () => {
  const sha = "b".repeat(64);
  const { context, created, calls } = setupClipboardEnv({
    apiMock: async (cmd, args) => {
      if (cmd === "clipboard-fetch-blob") {
        assert.equal(args.sha256, sha);
        return {
          sha256: sha,
          blob_path: "/data/clipboard-blobs/bb/full.png",
          thumb_path: "/data/clipboard-thumbs/bb/thumb.png",
        };
      }
      if (cmd === "clipboard-media-stats") {
        return { blob_count: 1, total_bytes: 1024 * 1024, quota_bytes: 200 * 1024 * 1024, paused: false };
      }
      return { ring: [] };
    },
  });

  const item = {
    id: "img-cloud",
    kind: "image",
    content: "[image]",
    pinned: false,
    media: {
      sha256: sha,
      mime: "image/png",
      width: 800,
      height: 600,
      byte_len: 12000,
      source_name: "remote.png",
    },
  };
  context.clipboardEntries = [item];
  context.createClipRow(item);
  const fetchBtn = created.find(el => el.textContent === "下载原图");
  assert.ok(fetchBtn);

  await fetchBtn.onclick();
  assert.equal(calls.some(c => c.command === "clipboard-fetch-blob" && c.sha256 === sha), true);
  assert.equal(item.media.blob_path, "/data/clipboard-blobs/bb/full.png");
  assert.equal(item.media.thumb_path, "/data/clipboard-thumbs/bb/thumb.png");
});

test("文本条目支持优先 promote 复制、行内编辑、分组设置与单条删除", async () => {
  const written = [];
  const { context, created, calls, notices } = setupClipboardEnv({
    clipboardWrite: text => written.push(text),
    apiMock: async (cmd, args) => {
      if (cmd === "clipboard-edit") {
        return { ring: [{ id: args.id, content: args.content, pinned: false }] };
      }
      if (cmd === "clipboard-set-group") {
        return { ring: [{ id: args.id, content: "更新后", group: args.group, pinned: false }] };
      }
      if (cmd === "clipboard-delete") {
        return { ring: [] };
      }
      return { ring: [] };
    },
  });

  const item = { id: "txt-1", content: "原始文本", pinned: false };
  context.clipboardEntries = [item];
  context.createClipRow(item);

  // Copy prioritizes clipboard-promote + clipboard fallback
  const copyBtn = created.find(el => el.textContent === "复制");
  await copyBtn.onclick();
  assert.deepEqual(calls[0], { command: "clipboard-promote", id: "txt-1" });
  assert.deepEqual(written, ["原始文本"]);

  // Inline edit: empty rejected, non-empty saved
  const editBtn = created.find(el => el.textContent === "编辑");
  editBtn.onclick();
  const area = created.find(el => el.tag === "textarea");
  const saveEditBtn = created.find(el => el.textContent === "保存编辑");
  area.value = "   ";
  await saveEditBtn.onclick();
  assert.equal(calls.some(c => c.command === "clipboard-edit"), false);
  assert.equal(notices.at(-1)[1], "error");

  area.value = "更新后";
  await saveEditBtn.onclick();
  assert.deepEqual(calls.at(-1), { command: "clipboard-edit", id: "txt-1", content: "更新后" });

  // Group edit
  const groupBtn = created.find(el => el.textContent === "分组");
  groupBtn.onclick();
  const groupInput = created.find(el => el.className === "clip-group-input");
  const saveGroupBtn = created.find(el => el.textContent === "保存分组");
  groupInput.value = "工作资料";
  await saveGroupBtn.onclick();
  assert.deepEqual(calls.at(-1), { command: "clipboard-set-group", id: "txt-1", group: "工作资料" });

  // Delete single entry
  const deleteBtn = created.find(el => el.textContent === "删除");
  await deleteBtn.onclick();
  assert.deepEqual(calls.at(-1), { command: "clipboard-delete", id: "txt-1" });
});

test("分类筛选、动态分组筛选、扩展搜索与媒体占用汇总正确工作", () => {
  const { context, dom, filterButtons } = setupClipboardEnv();
  context.clipboardEntries = [
    { id: "1", content: "普通笔记", group: "灵感", source_device: "Phone", pinned: false },
    { id: "2", content: "https://vitral.dev/docs", group: "开发", source_device: "PC", pinned: true, shortcut_code: "doc" },
    {
      id: "3",
      kind: "image",
      content: "[image]",
      group: "开发",
      source_device: "PC",
      pinned: false,
      media: { sha256: "c".repeat(64), width: 400, height: 300, byte_len: 2048, source_name: "architecture.png" },
    },
  ];
  context.clipboardMediaStats = {
    blob_count: 6,
    total_bytes: Math.round(12.4 * 1024 * 1024),
    quota_bytes: 200 * 1024 * 1024,
    paused: false,
  };

  context.renderClipboard();
  assert.match(dom["#clip-summary"].textContent, /图片占用 12\.4 \/ 200 MiB · 6 张/);
  assert.equal(dom["#clip-group-filters"].hidden, false);
  assert.equal(dom["#entries-pinned"].children.length, 1);
  assert.equal(dom["#entries"].children.length, 2);

  // Filter: image
  filterButtons.find(b => b.dataset.clipFilter === "image").onclick();
  assert.equal(dom["#entries-pinned"].children.length, 0);
  assert.equal(dom["#entries"].children.length, 1);

  // Filter: link
  filterButtons.find(b => b.dataset.clipFilter === "link").onclick();
  assert.equal(dom["#entries-pinned"].children.length, 1);
  assert.equal(dom["#entries"].children.length, 0);

  // Reset to all + click dynamic group chip "开发"
  filterButtons.find(b => b.dataset.clipFilter === "all").onclick();
  const devGroupChip = dom["#clip-group-filters"].children.find(c => c.dataset.clipGroup === "开发");
  assert.ok(devGroupChip);
  devGroupChip.onclick();
  assert.equal(dom["#entries-pinned"].children.length, 1);
  assert.equal(dom["#entries"].children.length, 1);

  // Search by image source_name
  dom["#clip-search"].value = "architecture.png";
  context.renderClipboard();
  assert.equal(dom["#entries-pinned"].children.length, 0);
  assert.equal(dom["#entries"].children.length, 1);
});

test("暂停与恢复剪贴板同步按钮调用 clipboard-set-paused 并切换状态", async () => {
  const { dom, calls } = setupClipboardEnv();
  const pauseBtn = dom["#btn-clip-pause"];

  await pauseBtn.click();
  assert.deepEqual(calls.at(-1), { command: "clipboard-set-paused", paused: true });
  assert.equal(pauseBtn.textContent, "恢复同步");
  assert.equal(pauseBtn.classList.contains("is-paused"), true);
  assert.equal(dom["#clip-paused-badge"].hidden, false);

  await pauseBtn.click();
  assert.deepEqual(calls.at(-1), { command: "clipboard-set-paused", paused: false });
  assert.equal(pauseBtn.textContent, "暂停同步");
  assert.equal(pauseBtn.classList.contains("is-paused"), false);
  assert.equal(dom["#clip-paused-badge"].hidden, true);
});

test("搜索支持不区分大小写匹配图片 ocr_text", () => {
  const { context, dom } = setupClipboardEnv();
  context.clipboardEntries = [
    { id: "txt-1", content: "普通笔记", pinned: false },
    {
      id: "img-ocr",
      kind: "image",
      content: "[image]",
      pinned: false,
      media: {
        sha256: "d".repeat(64),
        width: 640,
        height: 480,
        byte_len: 4096,
        source_name: "invoice.png",
        blob_path: "/data/blobs/d.png",
        ocr_text: "Vitral Invoice #2026 发票抬头",
      },
    },
  ];

  dom["#clip-search"].value = "invoice #2026";
  context.renderClipboard();
  assert.equal(dom["#entries"].children.length, 1);

  dom["#clip-search"].value = "发票抬头";
  context.renderClipboard();
  assert.equal(dom["#entries"].children.length, 1);

  dom["#clip-search"].value = "不存在的词";
  context.renderClipboard();
  assert.equal(dom["#entries"].children.length, 0);
});

test("HTML 条目展示 HTML 徽标并支持纯文本与富文本复制", async () => {
  const written = [];
  const { context, created, calls, notices } = setupClipboardEnv({
    clipboardWrite: text => written.push(text),
  });
  const htmlItem = {
    id: "html-1",
    kind: "html",
    content: "Vitral 富文本正文",
    pinned: false,
  };
  context.clipboardEntries = [htmlItem];
  context.createClipRow(htmlItem);

  const badge = created.find(el => el.className === "clip-kind-pill" && el.textContent === "HTML");
  assert.ok(badge, "HTML 条目应展示紧凑 HTML 徽标");

  // Default copy promotes HTML without overwriting clipboard via writeText
  const copyBtn = created.find(el => el.tag === "button" && el.textContent === "复制");
  assert.ok(copyBtn);
  await copyBtn.onclick();
  assert.deepEqual(calls.at(-1), { command: "clipboard-promote", id: "html-1" });
  assert.deepEqual(written, [], "HTML 富文本 promote 成功后不应被纯文本 writeText 覆盖");

  // Plain-text copy sends as_plain_text: true and writes plain text to clipboard
  const plainBtn = created.find(el => el.tag === "button" && el.textContent === "复制纯文本");
  assert.ok(plainBtn);
  await plainBtn.onclick();
  assert.deepEqual(calls.at(-1), { command: "clipboard-promote", id: "html-1", as_plain_text: true });
  assert.deepEqual(written, ["Vitral 富文本正文"]);
  assert.deepEqual(notices.at(-1), ["已复制纯文本", "ok"]);
});

test("图片卡片 OCR 识字加载态、防重入、结果安全渲染、复制识字与错误提示", async () => {
  const written = [];
  let resolveOcr;
  let ocrAttempt = 0;
  const sha = "e".repeat(64);
  const baseItem = {
    id: "img-ocr-1",
    kind: "image",
    content: "[image]",
    pinned: false,
    media: {
      sha256: sha,
      width: 1024,
      height: 768,
      byte_len: 8192,
      source_name: "notes.png",
      blob_path: "/data/blobs/e.png",
    },
  };

  const { context, created, calls, notices } = setupClipboardEnv({
    clipboardWrite: text => written.push(text),
    apiMock: async (cmd, args) => {
      if (cmd === "clipboard-ocr-image") {
        ocrAttempt += 1;
        if (ocrAttempt === 1) {
          return new Promise(resolve => {
            resolveOcr = resolve;
          });
        }
        throw new Error("未安装 tesseract");
      }
      return { ring: [] };
    },
  });

  context.clipboardEntries = [baseItem];
  context.renderClipboard();

  const ocrBtn = created.find(el => el.tag === "button" && el.textContent === "OCR 识字");
  assert.ok(ocrBtn, "本地原图就绪时应显示 OCR 识字按钮");

  // Trigger OCR and verify in-flight disabled state + duplicate click protection
  const pending = ocrBtn.onclick();
  assert.equal(ocrBtn.disabled, true);
  assert.equal(ocrBtn.textContent, "识字中…");
  await ocrBtn.onclick();
  assert.equal(calls.filter(c => c.command === "clipboard-ocr-image").length, 1, "识字进行中应阻止重复请求");

  const xssText = "<script>alert(1)</script> 识别成功";
  const updatedItem = {
    ...baseItem,
    media: { ...baseItem.media, ocr_text: xssText },
  };
  resolveOcr({
    text: xssText,
    sha256: sha,
    state: { capacity: 50, pinned_count: 0, ring: [updatedItem] },
  });
  await pending;

  assert.equal(notices.at(-1)[1], "ok");
  const ocrSnippet = created.find(el => el.className === "clip-ocr-text");
  assert.ok(ocrSnippet);
  assert.equal(ocrSnippet.textContent, xssText);
  assert.equal(ocrSnippet.innerHTML, undefined, "应严格通过 textContent 渲染识字文本");

  const copyOcrBtn = created.find(el => el.tag === "button" && el.textContent === "复制识字");
  assert.ok(copyOcrBtn);
  await copyOcrBtn.onclick();
  assert.deepEqual(written, [xssText]);
  assert.deepEqual(notices.at(-1), ["已复制识字文本", "ok"]);

  // Second OCR failure shows explicit error notice and re-enables button
  const refreshedOcrBtn = [...created].reverse().find(el => el.tag === "button" && el.textContent === "OCR 识字");
  assert.ok(refreshedOcrBtn);
  await refreshedOcrBtn.onclick();
  assert.equal(refreshedOcrBtn.disabled, false);
  assert.equal(refreshedOcrBtn.textContent, "OCR 识字");
  assert.deepEqual(notices.at(-1), ["未安装 tesseract", "error"]);
});

test("Lightbox OCR 同步刷新与切换/关闭后的过期回调保护", async () => {
  const written = [];
  const resolvers = new Map();
  const imgA = {
    id: "img-a",
    kind: "image",
    content: "[image]",
    pinned: false,
    media: {
      sha256: "1".repeat(64),
      source_name: "a.png",
      blob_path: "/data/blobs/a.png",
    },
  };
  const imgB = {
    id: "img-b",
    kind: "image",
    content: "[image]",
    pinned: false,
    media: {
      sha256: "2".repeat(64),
      source_name: "b.png",
      blob_path: "/data/blobs/b.png",
      ocr_text: "图片 B 原有文字",
    },
  };

  const { context, dom, lightboxClosers } = setupClipboardEnv({
    clipboardWrite: text => written.push(text),
    apiMock: async (cmd, args) => {
      if (cmd === "clipboard-ocr-image") {
        return new Promise(resolve => {
          resolvers.set(args.id, resolve);
        });
      }
      return { ring: [] };
    },
  });

  context.clipboardEntries = [imgA, imgB];

  // Open Lightbox on imgA, start OCR, then switch to imgB before imgA finishes
  context.openImageLightbox(imgA);
  assert.equal(dom["#lightbox-ocr"].hidden, false);
  assert.equal(dom["#lightbox-ocr-box"].hidden, true);

  const pendingA = dom["#lightbox-ocr"].click();
  assert.equal(dom["#lightbox-ocr"].disabled, true);
  assert.equal(dom["#lightbox-ocr"].textContent, "识字中…");

  context.openImageLightbox(imgB);
  assert.equal(dom["#lightbox-ocr"].disabled, false);
  assert.equal(dom["#lightbox-ocr"].textContent, "OCR 识字");
  assert.equal(dom["#lightbox-ocr-box"].hidden, false);
  assert.equal(dom["#lightbox-ocr-text"].textContent, "图片 B 原有文字");

  // Copy OCR text from Lightbox for imgB
  await dom["#lightbox-ocr-copy"].click();
  assert.deepEqual(written, ["图片 B 原有文字"]);

  // Now imgA's stale OCR callback finishes: must NOT pollute imgB's Lightbox
  const updatedA = { ...imgA, media: { ...imgA.media, ocr_text: "图片 A 迟到的结果" } };
  resolvers.get("img-a")({
    text: "图片 A 迟到的结果",
    sha256: imgA.media.sha256,
    state: { capacity: 50, pinned_count: 0, ring: [updatedA, imgB] },
  });
  await pendingA;
  assert.equal(dom["#lightbox-title"].textContent, "b.png");
  assert.equal(dom["#lightbox-ocr-text"].textContent, "图片 B 原有文字");

  // Re-open imgA (updated) and verify fresh OCR result is shown; start another OCR then close before completion
  context.openImageLightbox(updatedA);
  assert.equal(dom["#lightbox-ocr-text"].textContent, "图片 A 迟到的结果");

  const pendingClose = dom["#lightbox-ocr"].click();
  lightboxClosers[0].click();
  assert.equal(dom["#clip-lightbox"].hidden, true);
  resolvers.get("img-a")({
    text: "关闭后返回",
    sha256: imgA.media.sha256,
    state: {
      capacity: 50,
      pinned_count: 0,
      ring: [{ ...imgA, media: { ...imgA.media, ocr_text: "关闭后返回" } }, imgB],
    },
  });
  await pendingClose;
  assert.equal(dom["#clip-lightbox"].hidden, true);
  assert.equal(dom["#lightbox-ocr-box"].hidden, true);
  assert.equal(dom["#lightbox-ocr-text"].textContent, "");
});

test("多选按顺序合并复制、写入失败提示与删除后自动清理选择", async () => {
  const written = [];
  let failClipboardWrite = false;
  const { context, dom, created, calls, notices } = setupClipboardEnv({
    clipboardWrite: async text => {
      if (failClipboardWrite) throw new Error("剪贴板被占用");
      written.push(text);
    },
    apiMock: async (cmd, args) => {
      if (cmd === "clipboard-merge-paste") {
        const byId = new Map(context.clipboardEntries.map(e => [e.id, e.content]));
        const text = args.ids.map(id => byId.get(id)).join(args.separator);
        return { text, count: args.ids.length };
      }
      if (cmd === "clipboard-delete") {
        return { ring: context.clipboardEntries.filter(e => e.id !== args.id) };
      }
      return { ring: [] };
    },
  });

  context.clipboardEntries = [
    { id: "a", content: "第一条", pinned: false },
    { id: "b", content: "第二条", pinned: false },
    { id: "c", content: "第三条", pinned: false },
  ];
  context.renderClipboard();

  const checkboxes = created.filter(el => el.tag === "input" && el.type === "checkbox");
  assert.equal(checkboxes.length, 3);
  assert.ok(checkboxes[0].getAttribute("aria-label"));

  // Verify checkbox click stops propagation
  let stopped = false;
  checkboxes[2].onclick({ stopPropagation() { stopped = true; } });
  assert.equal(stopped, true);

  // Select in order: c -> a -> b, then uncheck a => ["c", "b"]
  checkboxes[2].checked = true;
  checkboxes[2].onchange();
  assert.equal(dom["#clip-merge-bar"].hidden, true, "仅选 1 项时不显示合并操作栏");

  checkboxes[0].checked = true;
  checkboxes[0].onchange();
  assert.equal(dom["#clip-merge-bar"].hidden, false);
  assert.equal(dom["#clip-merge-count"].textContent, "已选 2 项");

  checkboxes[1].checked = true;
  checkboxes[1].onchange();
  assert.equal(dom["#clip-merge-count"].textContent, "已选 3 项");

  checkboxes[0].checked = false;
  checkboxes[0].onchange();
  assert.deepEqual(JSON.parse(JSON.stringify(context.selectedClipIds)), ["c", "b"]);
  assert.equal(dom["#clip-merge-count"].textContent, "已选 2 项");

  // Clipboard write failure keeps selection and surfaces error
  failClipboardWrite = true;
  await dom["#btn-clip-merge-copy"].click();
  assert.deepEqual(JSON.parse(JSON.stringify(calls.at(-1))), {
    command: "clipboard-merge-paste",
    ids: ["c", "b"],
    separator: "\n",
  });
  assert.equal(notices.at(-1)[1], "error");
  assert.match(notices.at(-1)[0], /剪贴板被占用/);
  assert.deepEqual(JSON.parse(JSON.stringify(context.selectedClipIds)), ["c", "b"]);

  // Successful merge copy writes ordered text, clears selection, hides bar, keeps ring intact
  failClipboardWrite = false;
  await dom["#btn-clip-merge-copy"].click();
  assert.deepEqual(written, ["第三条\n第二条"]);
  assert.deepEqual(JSON.parse(JSON.stringify(context.selectedClipIds)), []);
  assert.equal(dom["#clip-merge-bar"].hidden, true);
  assert.equal(context.clipboardEntries.length, 3, "合并复制不应改变历史环");
  assert.deepEqual(notices.at(-1), ["已合并复制 2 项", "ok"]);

  // Select a & b, then delete b => selectedClipIds auto-prunes b and hides merge bar
  const latestBoxes = dom["#entries"].children.map(li => li.children[0]);
  latestBoxes[0].checked = true;
  latestBoxes[0].onchange();
  latestBoxes[1].checked = true;
  latestBoxes[1].onchange();
  assert.equal(dom["#clip-merge-bar"].hidden, false);

  const rowBActions = dom["#entries"].children[1].children[2];
  const deleteB = rowBActions.children.find(el => el.textContent === "删除");
  await deleteB.onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(context.selectedClipIds)), ["a"]);
  assert.equal(dom["#clip-merge-bar"].hidden, true);

  // Clear selection button clears remaining selection
  await dom["#btn-clip-merge-clear"].click();
  assert.deepEqual(JSON.parse(JSON.stringify(context.selectedClipIds)), []);
});

test("暂停同步时点击 HTML 复制主动写入系统剪贴板（双格式、降级纯文本与失败报错）", async () => {
  // 1. Paused + ClipboardItem/write available -> writes text/html + text/plain
  const writtenItems = [];
  const writtenText = [];
  class FakeClipboardItem {
    constructor(data) {
      this.data = data;
    }
  }
  const env1 = setupClipboardEnv({
    clipboardWriteItems: items => writtenItems.push(items),
    clipboardWrite: text => writtenText.push(text),
    ClipboardItemCtor: FakeClipboardItem,
  });
  env1.context.clipboardPaused = true;
  const htmlItem = {
    id: "html-paused",
    kind: "html",
    content: "富文本内容",
    html_content: "<b>富文本内容</b>",
    pinned: false,
  };
  env1.context.createClipRow(htmlItem);
  const copyBtn1 = env1.created.find(el => el.tag === "button" && el.textContent === "复制");
  await copyBtn1.onclick();
  assert.equal(writtenItems.length, 1);
  assert.equal(writtenText.length, 0);
  assert.equal(await writtenItems[0][0].data["text/html"].text(), "<b>富文本内容</b>");
  assert.equal(await writtenItems[0][0].data["text/plain"].text(), "富文本内容");
  assert.equal(copyBtn1.textContent, "已复制");

  // 2. Paused + no ClipboardItem -> falls back to writeText
  const fallbackText = [];
  const env2 = setupClipboardEnv({
    clipboardWrite: text => fallbackText.push(text),
  });
  env2.context.clipboardPaused = true;
  env2.context.createClipRow(htmlItem);
  const copyBtn2 = env2.created.find(el => el.tag === "button" && el.textContent === "复制");
  await copyBtn2.onclick();
  assert.deepEqual(fallbackText, ["富文本内容"]);
  assert.equal(copyBtn2.textContent, "已复制");

  // 3. Paused + clipboard write fails (even though clipboard-promote succeeds) -> error notice, not "已复制"
  const env3 = setupClipboardEnv({
    clipboardWrite: async () => {
      throw new Error("denied");
    },
  });
  env3.context.clipboardPaused = true;
  env3.context.createClipRow(htmlItem);
  const copyBtn3 = env3.created.find(el => el.tag === "button" && el.textContent === "复制");
  await copyBtn3.onclick();
  assert.equal(copyBtn3.textContent, "复制");
  assert.deepEqual(env3.notices.at(-1), ["无法写入系统剪贴板", "error"]);
});

test("后台 OCR 异步完成重绘列表时保留另一张卡片未保存的编辑草稿与光标焦点", async () => {
  let resolveOcr;
  const imgItem = {
    id: "img-bg",
    kind: "image",
    content: "[image]",
    pinned: false,
    media: {
      sha256: "f".repeat(64),
      source_name: "scan.png",
      blob_path: "/data/blobs/f.png",
    },
  };
  const txtItem = {
    id: "txt-draft",
    content: "原始内容",
    pinned: false,
  };

  const { context, dom, created } = setupClipboardEnv({
    apiMock: async cmd => {
      if (cmd === "clipboard-ocr-image") {
        return new Promise(resolve => {
          resolveOcr = resolve;
        });
      }
      return { ring: [] };
    },
  });

  context.clipboardEntries = [imgItem, txtItem];
  context.renderClipboard();

  // Start OCR on image card
  const ocrBtn = created.find(el => el.tag === "button" && el.textContent === "OCR 识字");
  const pendingOcr = ocrBtn.onclick();

  // While OCR is running, open inline editor on txtItem, type draft, set caret
  const editBtn = created.find(el => el.tag === "button" && el.textContent === "编辑");
  editBtn.onclick();
  const areaBefore = created.find(el => el.tag === "textarea");
  assert.ok(areaBefore);
  areaBefore.value = "正在编辑的未保存草稿";
  areaBefore.oninput();
  areaBefore.focus();
  areaBefore.setSelectionRange(2, 6, "forward");

  // OCR finishes and triggers full renderClipboard()
  const updatedImg = { ...imgItem, media: { ...imgItem.media, ocr_text: "扫描文字" } };
  resolveOcr({
    text: "扫描文字",
    sha256: imgItem.media.sha256,
    state: { capacity: 50, pinned_count: 0, ring: [updatedImg, txtItem] },
  });
  await pendingOcr;

  // Text card's inline editor must remain open with unsaved draft, focus and caret preserved
  const restoredAreas = created.filter(el => el.tag === "textarea");
  assert.equal(restoredAreas.length, 2);
  const areaAfter = restoredAreas[1];
  assert.equal(areaAfter.value, "正在编辑的未保存草稿");
  assert.equal(areaAfter.focused, true);
  assert.equal(areaAfter.selectionStart, 2);
  assert.equal(areaAfter.selectionEnd, 6);
  assert.equal(areaAfter.selectionDirection, "forward");

  // Cancelling clears draft so subsequent re-renders do not reopen the editor
  const cancelBtn = [...created].reverse().find(el => el.tag === "button" && el.textContent === "取消");
  cancelBtn.onclick();
  const countBeforeRender = created.filter(el => el.tag === "textarea").length;
  context.renderClipboard();
  assert.equal(created.filter(el => el.tag === "textarea").length, countBeforeRender);
});

test("多选上限 64 项拦截且合并期间新增勾选不被清空", async () => {
  let resolveMerge;
  const { context, dom, notices } = setupClipboardEnv({
    apiMock: async (cmd, args) => {
      if (cmd === "clipboard-merge-paste") {
        return new Promise(resolve => {
          resolveMerge = () => resolve({ text: args.ids.join("\n"), count: args.ids.length });
        });
      }
      return { ring: [] };
    },
  });

  // 65 entries: 65th selection must be rejected
  context.clipboardEntries = Array.from({ length: 65 }, (_, i) => ({
    id: `item-${i}`,
    content: `内容 ${i}`,
    pinned: false,
  }));
  context.selectedClipIds = context.clipboardEntries.slice(0, 64).map(e => e.id);
  context.renderClipboard();

  const box65 = dom["#entries"].children[64].children[0];
  box65.checked = true;
  box65.onchange();
  assert.equal(box65.checked, false);
  assert.equal(context.selectedClipIds.length, 64);
  assert.equal(notices.at(-1)[1], "error");
  assert.match(notices.at(-1)[0], /64/);

  // Selecting an extra item while merge is in-flight keeps that item selected after merge completes
  context.selectedClipIds = ["item-0", "item-1"];
  context.renderClipboard();
  const pendingMerge = dom["#btn-clip-merge-copy"].click();
  const box2 = dom["#entries"].children[2].children[0];
  box2.checked = true;
  box2.onchange();
  resolveMerge();
  await pendingMerge;
  assert.deepEqual(JSON.parse(JSON.stringify(context.selectedClipIds)), ["item-2"]);
  assert.equal(dom["#clip-merge-bar"].hidden, true);
});
