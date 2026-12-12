const invoke = window.__TAURI__?.core.invoke;
const OWNER_ID = "desktop_recorder";
const BAR_WEIGHTS = [0.46, 0.72, 0.94, 1.0, 0.92, 0.7, 0.44];

const shell = document.querySelector("#shell");
const capture = document.querySelector("#capture");
const cancelCapture = document.querySelector("#cancel-capture");
const restoreRaw = document.querySelector("#restore-raw");
const commitDictation = document.querySelector("#commit-dictation");
const copyBtn = document.querySelector("#copy");
const summary = document.querySelector("#summary");
const cancelSummary = document.querySelector("#cancel-summary");
const transcript = document.querySelector("#transcript");
const state = document.querySelector("#state");
const clock = document.querySelector("#clock");
const waveBars = [...document.querySelectorAll("#wave i")];
const rmsLabel = document.querySelector("#rms-level-label");
const factWarningsBox = document.querySelector("#fact-warnings");
const backendBadge = document.querySelector("#voice-backend-badge");
const modeButtons = [...document.querySelectorAll("#recorder-mode button")];

let recorderMode = "summary"; // "summary" | "dictation"
let captureState = "idle"; // "idle" | "starting" | "recording" | "stopping"
let recordingToken = 0;
let summarizing = false;
let offline = true;
let settingsKnown = false;
let modelsKnown = false;
let liveRoute = null;
let syncSeq = 0;
let activeVoiceLabel = "本机离线语音";
let lastCleanedTranscript = "";
let lastRawTranscript = "";
let lastSessionId = 0;
let lastFactWarnings = [];
let showingRaw = false;
let activeAiStreamId = 0;
let transcriptRevision = 0;
let summaryRevision = null;
let startedAt = 0;
let timer = null;
let rmsTimer = null;
let smoothedRms = 0;

function prefersReducedMotion() {
  return Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);
}

function applyTheme(mode = "system") {
  const resolved =
    mode === "system"
      ? matchMedia("(prefers-color-scheme: dark)").matches
        ? "dark"
        : "light"
      : mode;
  document.documentElement.dataset.theme = resolved;
}

function setClock(sec) {
  const mm = String(Math.floor(sec / 60)).padStart(2, "0");
  const ss = String(sec % 60).padStart(2, "0");
  clock.textContent = `${mm}:${ss}`;
}

function renderRmsMeter(rms) {
  const raw = Math.max(0, Math.min(1, Number(rms) || 0));
  const silent = raw < 0.008;
  smoothedRms = silent ? smoothedRms * 0.45 : smoothedRms * 0.35 + raw * 0.65;
  if (smoothedRms < 0.006) smoothedRms = 0;

  // Perceptual boost so normal speech (RMS 0.03 - 0.25) maps cleanly across 0.16..1.0
  const visual = smoothedRms <= 0 ? 0 : Math.min(1, Math.pow(smoothedRms * 4.2, 0.72));
  const reduced = prefersReducedMotion();
  waveBars.forEach((bar, i) => {
    const scale = visual <= 0.02
      ? 0.16
      : reduced
        ? Math.max(0.16, Math.min(1, visual * 0.85))
        : Math.max(0.16, Math.min(1, 0.16 + visual * BAR_WEIGHTS[i] * 0.84));
    bar.style.transform = `scaleY(${scale.toFixed(3)})`;
    bar.style.opacity = visual <= 0.02 ? "0.38" : String(Math.min(1, 0.52 + visual * 0.48).toFixed(2));
  });
  if (rmsLabel) {
    if (captureState !== "recording") {
      rmsLabel.textContent = captureState === "idle" ? "待机" : "处理中";
    } else if (visual <= 0.02) {
      rmsLabel.textContent = "静音";
    } else {
      rmsLabel.textContent = `${Math.round(visual * 100)}%`;
    }
  }
}

function stopRmsPolling() {
  clearInterval(rmsTimer);
  rmsTimer = null;
  smoothedRms = 0;
  renderRmsMeter(0);
}

function startRmsPolling(token) {
  stopRmsPolling();
  if (!invoke) return;
  let inFlight = false;
  rmsTimer = setInterval(async () => {
    if (captureState !== "recording" || token !== recordingToken || inFlight) return;
    inFlight = true;
    try {
      const res = await invoke("get_recording_rms");
      if (captureState !== "recording" || token !== recordingToken) return;
      if (res?.recording === false) {
        captureState = "idle";
        stopClock();
        stopRmsPolling();
        shell.dataset.phase = transcript.value.trim() ? "done" : "idle";
        refresh();
        return;
      }
      renderRmsMeter(res?.rms_level ?? 0);
      if (res?.limit_reached === true) {
        stopAndTranscribe(true);
      }
    } catch {
      // Ignore transient poll errors while recording
    } finally {
      inFlight = false;
    }
  }, 80);
}

function startClock() {
  startedAt = Date.now();
  setClock(0);
  clearInterval(timer);
  timer = setInterval(() => {
    setClock(Math.floor((Date.now() - startedAt) / 1000));
  }, 500);
}

function ensureClockRunning() {
  if (timer) return;
  if (!startedAt) startedAt = Date.now();
  setClock(Math.floor((Date.now() - startedAt) / 1000));
  timer = setInterval(() => {
    setClock(Math.floor((Date.now() - startedAt) / 1000));
  }, 500);
}

function stopClock() {
  clearInterval(timer);
  timer = null;
}

async function reconcileCaptureState(expectedToken = null) {
  if (!invoke) {
    captureState = "idle";
    stopClock();
    stopRmsPolling();
    return false;
  }
  try {
    const res = await invoke("get_recording_rms");
    if (expectedToken !== null && expectedToken !== recordingToken) {
      return captureState === "recording";
    }
    if (res?.recording === true) {
      const token = expectedToken ?? ++recordingToken;
      captureState = "recording";
      ensureClockRunning();
      startRmsPolling(token);
      renderRmsMeter(res?.rms_level ?? 0);
      shell.dataset.phase = "recording";
      return true;
    }
    captureState = "idle";
    stopClock();
    stopRmsPolling();
    shell.dataset.phase = transcript.value.trim() ? "done" : "idle";
    return false;
  } catch {
    if (expectedToken !== null && expectedToken !== recordingToken) {
      return captureState === "recording";
    }
    if (captureState === "stopping") {
      // Cannot confirm backend stopped; keep cancel/stop reachable instead of masking an active capture.
      captureState = "recording";
      shell.dataset.phase = "recording";
      return true;
    }
    captureState = "idle";
    stopClock();
    stopRmsPolling();
    shell.dataset.phase = transcript.value.trim() ? "done" : "idle";
    return false;
  }
}

const FACT_KIND_LABELS = {
  number: "数字",
  money: "金额",
  date: "日期",
  entity: "专名",
  negation: "否定词",
  locked_span: "锁定片段",
};

function renderFactWarnings(warnings = [], corrections = []) {
  if (!factWarningsBox) return;
  const parts = [];
  if (Array.isArray(warnings) && warnings.length > 0) {
    const items = warnings.map(w => {
      const k = FACT_KIND_LABELS[w.kind] || w.kind || "事实项";
      const sev = w.severity === "high" ? "[高风险]" : "[提示]";
      return `${sev} ${k}：「${w.before || ""}」→「${w.after || ""}」`;
    });
    parts.push(`事实护栏差异提示（请核对或点「还原原话」）：\n${items.join("\n")}`);
  }
  if (Array.isArray(corrections) && corrections.length > 0) {
    const corr = corrections.map(([a, b]) => `「${a}」→「${b}」`).join("、");
    parts.push(`已应用口语改口/术语纠偏：${corr}`);
  }
  if (!parts.length) {
    factWarningsBox.hidden = true;
    factWarningsBox.textContent = "";
    return;
  }
  factWarningsBox.hidden = false;
  factWarningsBox.textContent = parts.join("\n");
}

function setMode(mode) {
  recorderMode = mode === "dictation" ? "dictation" : "summary";
  for (const btn of modeButtons) {
    const selected = btn.dataset.mode === recorderMode;
    btn.classList.toggle("is-selected", selected);
    btn.setAttribute("aria-pressed", String(selected));
  }
  refresh();
}

for (const btn of modeButtons) {
  btn.onclick = () => setMode(btn.dataset.mode);
}

async function syncRuntimeState() {
  if (!invoke) return false;
  const seq = ++syncSeq;
  let status;
  try {
    status = await invoke("probe_engine", { includeModels: true });
  } catch {
    if (seq === syncSeq) {
      settingsKnown = false;
      modelsKnown = false;
      liveRoute = null;
      refresh();
    }
    return false;
  }
  if (seq !== syncSeq) {
    return settingsKnown && modelsKnown;
  }
  const settings = status?.settings;
  if (settings) {
    offline =
      typeof status.live_pure_offline === "boolean"
        ? status.live_pure_offline
        : Boolean(settings.pure_offline);
    settingsKnown = Boolean(status.connected && typeof status.live_pure_offline === "boolean");
    window._themeMode = settings.theme || "system";
    applyTheme(window._themeMode);
  } else {
    settingsKnown = false;
  }
  if (status?.connected && status.models_state?.models) {
    const models = status.models_state.models;
    const activeVoices = models.filter(m => m.capability === "voice" && m.active);
    const finalModel = activeVoices.find(m => m.id === "voice-qwen3-asr-0.6b");
    const previewModel = activeVoices.find(m => m.id === "voice-sensevoice-small");
    activeVoiceLabel = finalModel?.name || previewModel?.name || activeVoices[0]?.name || "本机离线语音";
    if (backendBadge) {
      if (finalModel && previewModel) {
        backendBadge.hidden = false;
        backendBadge.textContent = "双引擎协同";
        backendBadge.className = "badge is-ok";
      } else if (activeVoices.length) {
        backendBadge.hidden = false;
        backendBadge.textContent = activeVoiceLabel;
        backendBadge.className = "badge is-accent";
      } else {
        backendBadge.hidden = true;
      }
    }
    liveRoute = typeof status.ai_route === "string" ? status.ai_route : null;
    modelsKnown = true;
  } else {
    liveRoute = null;
    modelsKnown = false;
  }
  refresh();
  return settingsKnown && modelsKnown;
}

function summaryRoute() {
  if (!settingsKnown || !modelsKnown) return "unknown";
  if (liveRoute === "local" || liveRoute === "remote" || liveRoute === "none") {
    return liveRoute;
  }
  return "unknown";
}

function refresh() {
  const hasText = Boolean(transcript.value.trim());
  const route = summaryRoute();
  const canSummary = route === "local" || route === "remote";
  const streaming = activeAiStreamId > 0 || summarizing;
  const isRecording = captureState === "recording";
  const isTransitioning = captureState === "starting" || captureState === "stopping";

  capture.disabled = !invoke || isTransitioning || streaming;
  capture.textContent =
    captureState === "starting"
      ? "启动中…"
      : captureState === "recording"
        ? "停止并转写"
        : captureState === "stopping"
          ? "转写中…"
          : "开始录音";

  // Cancel recording is always reachable while recording; disabled during transitions to prevent reentry.
  cancelCapture.hidden = captureState === "idle";
  cancelCapture.disabled = !invoke || !isRecording;

  copyBtn.disabled = !hasText;

  const isDictation = recorderMode === "dictation";
  commitDictation.hidden = !isDictation || captureState !== "idle";
  commitDictation.disabled = !hasText || captureState !== "idle";

  summary.hidden = isDictation || streaming;
  summary.disabled = !invoke || captureState !== "idle" || !hasText || !canSummary;

  cancelSummary.hidden = !streaming;
  cancelSummary.disabled = !activeAiStreamId;

  const hasToggleRaw = Boolean(
    lastRawTranscript && lastCleanedTranscript && lastRawTranscript !== lastCleanedTranscript
  );
  restoreRaw.hidden = !hasToggleRaw || captureState !== "idle";
  restoreRaw.disabled = captureState !== "idle";
  restoreRaw.textContent = showingRaw ? "切回规整" : "还原原话";

  summary.title =
    route === "local"
      ? "将使用本机 Qwen3 离线提炼摘要"
      : route === "remote"
        ? "将使用已配置的远端 AI 服务提炼摘要"
        : route === "unknown"
          ? "无法确认当前模型与离线状态，请确认 Vitral 输入服务已运行"
          : offline
            ? "纯离线模式下请先在模型中心启用本地 Qwen3，或关闭纯离线后配置远端 AI"
            : "请先在模型中心启用本地 Qwen3 或配置远端 AI 服务地址";

  if (isRecording) shell.dataset.phase = "recording";
  else if (isTransitioning || streaming) shell.dataset.phase = "busy";
  else if (shell.dataset.phase === "busy" || shell.dataset.phase === "recording") {
    shell.dataset.phase = hasText ? "done" : "idle";
  }
}

async function commitDictationText(auto = false) {
  const text = transcript.value.trim();
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    if (invoke && lastSessionId > 0) {
      await invoke("engine", {
        command: "commit-receipt",
        payload: {
          source: "voice",
          session_id: lastSessionId,
          text,
          committed: true,
          status: "Applied",
        },
      }).catch(() => {});
      lastSessionId = 0;
    }
    state.classList.remove("is-summary");
    state.textContent = auto
      ? "听写完成并已自动复制到剪贴板，可直接粘贴到目标光标"
      : "已提交并复制到剪贴板，可直接粘贴到目标光标";
  } catch {
    state.textContent = "无法写入剪贴板，请手动复制";
  }
}

async function startCapture() {
  if (!invoke || captureState !== "idle" || summarizing) return;
  const token = ++recordingToken;
  captureState = "starting";
  state.classList.remove("is-summary");
  lastCleanedTranscript = "";
  lastRawTranscript = "";
  lastSessionId = 0;
  lastFactWarnings = [];
  showingRaw = false;
  renderFactWarnings([], []);
  shell.dataset.phase = "busy";
  state.textContent = "正在初始化麦克风与独立录音会话…";
  refresh();

  try {
    await invoke("start_recording");
    if (token !== recordingToken) return;
    captureState = "recording";
    startClock();
    startRmsPolling(token);
    shell.dataset.phase = "recording";
    state.textContent = "正在录音…（静音归静，说话跳动；可随时取消）";
  } catch (error) {
    if (token !== recordingToken) return;
    const stillRecording = await reconcileCaptureState(token);
    state.classList.remove("is-summary");
    state.textContent = stillRecording
      ? `${error}（检测到后台仍在录音，可直接停止或取消）`
      : String(error);
  } finally {
    if (token === recordingToken) refresh();
  }
}

async function stopAndTranscribe(autoReachedLimit = false) {
  if (!invoke || captureState !== "recording" || summarizing) return;
  const token = ++recordingToken;
  captureState = "stopping";
  stopClock();
  stopRmsPolling();
  state.classList.remove("is-summary");
  shell.dataset.phase = "busy";
  state.textContent = autoReachedLimit
    ? `已达 5 分钟录音上限，正在通过 ${activeVoiceLabel} 优雅定稿转写…`
    : `正在通过 ${activeVoiceLabel} 离线转写…`;
  refresh();

  try {
    const result = await invoke("stop_recording");
    if (token !== recordingToken) return;
    captureState = "idle";
    const text = result.transcript || "";
    const hitLimit = Boolean(autoReachedLimit || result.limit_reached);
    lastCleanedTranscript = text;
    lastRawTranscript = result.cleaned ? (result.raw_transcript || "") : "";
    lastSessionId = Number(result.session_id) || 0;
    lastFactWarnings = Array.isArray(result.fact_warnings) ? result.fact_warnings : [];
    showingRaw = false;
    transcript.value = text;
    transcriptRevision += 1;
    summaryRevision = null;
    renderFactWarnings(lastFactWarnings, result.applied_corrections || []);
    shell.dataset.phase = text ? "done" : "idle";

    const fallbackNote = result.fallback_reason ? `（已自动回退：${result.fallback_reason}）` : "";
    const limitNote = result.truncated
      ? "（超过 5 分钟上限，已保留前 5 分钟录音）"
      : hitLimit
        ? "（已达 5 分钟上限并自动完成转写）"
        : "";
    if (!text) {
      state.textContent = hitLimit ? "已达 5 分钟上限，未识别到有效语音" : "未识别到有效语音";
    } else if (recorderMode === "dictation") {
      const hasHighRisk = lastFactWarnings.some(w => w.severity === "high");
      if (!hasHighRisk) {
        await commitDictationText(true);
        if (hitLimit) {
          state.textContent = `${state.textContent}${limitNote}`;
        }
      } else {
        state.textContent = `听写完成${limitNote}${fallbackNote}，检测到事实差异提示，请核对后点击「提交并复制」或「还原原话」`;
      }
    } else {
      state.textContent = result.cleaned
        ? `本机离线转写并完成规整${limitNote}${fallbackNote}（可随时还原原话）`
        : `本机离线转写完成${limitNote}${fallbackNote}`;
    }
    syncRuntimeState().catch(() => {});
  } catch (error) {
    if (token !== recordingToken) return;
    const stillRecording = await reconcileCaptureState(token);
    state.classList.remove("is-summary");
    state.textContent = stillRecording
      ? `停止转写失败：${error}（后台仍在录音，可重试停止或取消）`
      : String(error);
  } finally {
    if (token === recordingToken) refresh();
  }
}

capture.onclick = () => {
  if (!invoke || summarizing) return;
  if (captureState === "idle") {
    startCapture();
  } else if (captureState === "recording") {
    stopAndTranscribe(false);
  }
};

cancelCapture.onclick = async () => {
  if (!invoke || captureState !== "recording") return;
  const token = ++recordingToken;
  captureState = "stopping";
  stopClock();
  stopRmsPolling();
  shell.dataset.phase = "busy";
  state.classList.remove("is-summary");
  state.textContent = "正在取消录音并释放音频缓冲…";
  refresh();
  try {
    await invoke("cancel_recording");
    if (token !== recordingToken) return;
    captureState = "idle";
    shell.dataset.phase = transcript.value.trim() ? "done" : "idle";
    state.classList.remove("is-summary");
    state.textContent = "已取消录音并释放音频缓冲";
  } catch (error) {
    if (token !== recordingToken) return;
    const stillRecording = await reconcileCaptureState(token);
    state.textContent = stillRecording
      ? `取消录音失败：${error}（后台仍在录音，请重试取消）`
      : `取消录音失败：${error}`;
  } finally {
    if (token === recordingToken) refresh();
  }
};

restoreRaw.onclick = () => {
  if (!lastRawTranscript || !lastCleanedTranscript) return;
  showingRaw = !showingRaw;
  transcript.value = showingRaw ? lastRawTranscript : lastCleanedTranscript;
  transcriptRevision += 1;
  state.classList.remove("is-summary");
  state.textContent = showingRaw ? "已切回原始听写文本" : "已恢复规整文本";
  refresh();
};

commitDictation.onclick = () => commitDictationText(false);

copyBtn.onclick = async () => {
  const text = transcript.value.trim();
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    const old = copyBtn.textContent;
    copyBtn.textContent = "已复制";
    setTimeout(() => (copyBtn.textContent = old), 1200);
  } catch {
    state.textContent = "无法写入剪贴板";
  }
};

cancelSummary.onclick = () => {
  const id = activeAiStreamId;
  if (!id || !invoke) return;
  cancelSummary.disabled = true;
  invoke("engine", { command: "ai-inline-cancel", payload: { id, owner_id: OWNER_ID } })
    .then(res => {
      if (!res?.cancelled && activeAiStreamId === id) {
        cancelSummary.disabled = false;
      }
    })
    .catch(() => {
      if (activeAiStreamId === id) cancelSummary.disabled = false;
    });
};

summary.onclick = async () => {
  if (!invoke || summarizing || captureState !== "idle") return;
  summarizing = true;
  refresh();
  const capturedRev = transcriptRevision;
  try {
    const synced = await syncRuntimeState();
    const route = summaryRoute();
    if (!synced || (route !== "local" && route !== "remote")) {
      shell.dataset.phase = transcript.value.trim() ? "done" : "idle";
      state.classList.remove("is-summary");
      state.textContent = summary.title || "当前无法确认可用的本地或远端 AI 摘要服务";
      return;
    }
    state.classList.remove("is-summary");
    const routeTag = route === "local" ? "[本机离线]" : "[远端 API]";
    state.textContent = `${routeTag} 正在提炼摘要…`;
    const started = await invoke("engine", {
      command: "ai-inline-start",
      payload: {
        mode: "summary",
        text: transcript.value,
        target_lang: "zh",
        owner_id: OWNER_ID,
      },
    });
    activeAiStreamId = Number(started.id) || 0;
    refresh();
    let current = started;
    let partialDraft = "";
    while (current.status === "running" && activeAiStreamId > 0) {
      if (current.output_text) {
        partialDraft = current.output_text;
        state.classList.add("is-summary");
        state.textContent = `${current.route === "local" ? "[本机离线 · 草稿]" : "[远端 API · 草稿]"}\n${current.output_text}`;
      }
      await new Promise(resolve => setTimeout(resolve, 90));
      current = await invoke("engine", {
        command: "ai-inline-poll",
        payload: { id: activeAiStreamId, owner_id: OWNER_ID },
      });
    }
    activeAiStreamId = 0;
    if (current.status === "cancelled") {
      shell.dataset.phase = transcript.value.trim() ? "done" : "idle";
      if (partialDraft) {
        state.classList.add("is-summary");
        state.textContent = `[未完成草稿 · 已手动停止]\n${partialDraft}`;
      } else {
        state.classList.remove("is-summary");
        state.textContent = "已停止生成摘要";
      }
      return;
    }
    if (current.status === "error") {
      throw new Error(current.error || "摘要生成失败");
    }
    summaryRevision = capturedRev;
    const finalTag = current.route === "local" ? "[本机离线 · 最终摘要]" : "[远端 API · 最终摘要]";
    const notes = [];
    if (current.truncated) notes.push("⚠ 输出已触达长度上限，内容可能被截断");
    if (capturedRev !== transcriptRevision) notes.push("⚠ 转写原文在生成期间已改动，摘要基于旧版本");
    renderFactWarnings(current.fact_warnings || [], []);
    shell.dataset.phase = "done";
    state.classList.add("is-summary");
    const header = notes.length ? `${finalTag}\n${notes.join("\n")}\n` : `${finalTag}\n`;
    state.textContent = current.output_text ? `${header}${current.output_text}` : "未返回摘要";
  } catch (error) {
    activeAiStreamId = 0;
    shell.dataset.phase = transcript.value.trim() ? "done" : "idle";
    state.classList.remove("is-summary");
    state.textContent = String(error);
  } finally {
    summarizing = false;
    refresh();
  }
};

transcript.oninput = () => {
  transcriptRevision += 1;
  if (transcript.value !== lastCleanedTranscript && transcript.value !== lastRawTranscript) {
    lastCleanedTranscript = "";
    lastRawTranscript = "";
    showingRaw = false;
  }
  if (summaryRevision !== null && summaryRevision !== transcriptRevision && state.classList.contains("is-summary")) {
    if (!state.textContent.startsWith("[已过期]")) {
      state.textContent = `[已过期 · 原文已修改]\n${state.textContent}`;
    }
  }
  refresh();
};

applyTheme("system");
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () =>
  applyTheme(window._themeMode || "system")
);
renderRmsMeter(0);
refresh();

if (invoke) {
  reconcileCaptureState().then(() => refresh()).catch(() => {});
  syncRuntimeState().catch(error => (state.textContent = String(error)));
  window.addEventListener("focus", () => {
    if (captureState === "idle" && !summarizing) syncRuntimeState().catch(() => {});
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && captureState === "idle" && !summarizing) {
      syncRuntimeState().catch(() => {});
    }
  });
} else {
  state.textContent = "请在 Vitral 桌面应用中打开录音笔。";
}
