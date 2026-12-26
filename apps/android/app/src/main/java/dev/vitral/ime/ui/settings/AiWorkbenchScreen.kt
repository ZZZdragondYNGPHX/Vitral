package dev.vitral.ime.ui.settings

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.pm.PackageManager
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.LifecycleOwner
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.Microphone
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import dev.vitral.ime.ui.*
import kotlinx.coroutines.delay
import kotlinx.coroutines.suspendCancellableCoroutine
import org.json.JSONObject

/**
 * Activity-scoped state holder for [AiWorkbenchScreen] so drafts, target language, AI output,
 * and running stream state survive navigating into [AiPrivacyScreen] and returning.
 */
@Stable
class AiWorkbenchState {
    var targetLang by mutableStateOf("en")
    var source by mutableStateOf("")
    var voiceRawSource by mutableStateOf("")
    var voiceCleanedSource by mutableStateOf("")
    var prevAppliedSource by mutableStateOf("")
    var aiOutput by mutableStateOf("")
    var aiOutputRoute by mutableStateOf("")
    var aiStreamId by mutableLongStateOf(0L)
    var busy by mutableStateOf(false)
    var recording by mutableStateOf(false)
}

@Composable
fun AiWorkbenchScreen(
    state: AiWorkbenchState,
    onBack: () -> Unit,
    onOpenAiPrivacy: () -> Unit,
    onRequestMicrophone: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val recorder = remember { Microphone() }

    val lifecycleOwner = context as? LifecycleOwner
    val stopRecordingIfActive: () -> Unit = {
        if (state.recording) {
            recorder.cancel()
            state.recording = false
            if (state.aiStreamId == 0L) state.busy = false
        }
    }

    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_STOP) stopRecordingIfActive()
        }
        lifecycleOwner?.lifecycle?.addObserver(observer)
        onDispose {
            lifecycleOwner?.lifecycle?.removeObserver(observer)
            stopRecordingIfActive()
        }
    }

    LaunchedEffect(state.aiStreamId) {
        val streamId = state.aiStreamId
        if (streamId <= 0L) return@LaunchedEffect
        while (state.aiStreamId == streamId) {
            delay(90)
            val done =
                suspendCancellableCoroutine<Boolean> { cont ->
                    Core.call(
                        context,
                        "ai-inline-poll",
                        json("id" to streamId),
                        auxiliary = true,
                    ) { res ->
                        if (!cont.isActive) return@call
                        if (state.aiStreamId != streamId) {
                            cont.resumeWith(Result.success(true))
                            return@call
                        }
                        res.onSuccess { v ->
                            val obj = v as JSONObject
                            val st = obj.optString("status")
                            val route = obj.optString("route")
                            if (route.isNotEmpty()) state.aiOutputRoute = route
                            val out = obj.optString("output_text")
                            if (out.isNotEmpty()) state.aiOutput = out
                            when (st) {
                                "running" -> cont.resumeWith(Result.success(false))
                                "done" -> {
                                    state.aiStreamId = 0L
                                    state.busy = false
                                    onNotice(if (route == "local") "本机离线处理完成" else "远端 AI 处理完成")
                                    cont.resumeWith(Result.success(true))
                                }
                                "cancelled" -> {
                                    state.aiStreamId = 0L
                                    state.busy = false
                                    onNotice("已停止生成")
                                    cont.resumeWith(Result.success(true))
                                }
                                else -> {
                                    state.aiStreamId = 0L
                                    state.busy = false
                                    onNotice(obj.optString("error").ifBlank { "AI 处理失败" })
                                    cont.resumeWith(Result.success(true))
                                }
                            }
                        }.onFailure { err ->
                            state.aiStreamId = 0L
                            state.busy = false
                            onNotice(err.message.orEmpty())
                            cont.resumeWith(Result.success(true))
                        }
                    }
                }
            if (done) break
        }
    }

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 36.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        GlassTopBar(
            title = "离线录音与 AI 工作台",
            subtitle = "本机语音听写 · 翻译 · 润色 · 摘要",
            onBack = onBack,
            trailing = {
                GlassButton(
                    text = "AI 配置",
                    style = GlassButtonStyle.Ghost,
                    compact = true,
                    onClick = onOpenAiPrivacy,
                )
            },
        )

        GlassPanel(tinted = true) {
            GlassSectionHeader(
                "语音听写与文本处理",
                "SenseVoice / Qwen3-ASR 语音转写 · 本地 Qwen3 离线翻译与润色",
                trailing = {
                    if (state.recording) {
                        GlassPillBadge("录音中", g.danger, g.dangerSoft)
                    }
                },
            )
            GlassTextField(
                value = state.source,
                onValueChange = {
                    state.source = it
                    if (it != state.voiceCleanedSource && it != state.voiceRawSource) {
                        state.voiceCleanedSource = ""
                        state.voiceRawSource = ""
                    }
                },
                label = "",
                placeholder = "输入原文，或点击下方「开始录音」进行本机离线听写…",
                singleLine = false,
                minLines = 4,
            )
            if (
                (state.voiceRawSource.isNotEmpty() &&
                    state.voiceCleanedSource.isNotEmpty() &&
                    state.voiceRawSource != state.voiceCleanedSource) ||
                    state.prevAppliedSource.isNotEmpty()
            ) {
                Spacer(Modifier.height(6.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (
                        state.voiceRawSource.isNotEmpty() &&
                            state.voiceCleanedSource.isNotEmpty() &&
                            state.voiceRawSource != state.voiceCleanedSource
                    ) {
                        val isRaw = state.source == state.voiceRawSource
                        GlassButton(
                            if (isRaw) "切回规整" else "还原原话",
                            style = GlassButtonStyle.Ghost,
                            compact = true,
                            onClick = {
                                state.source = if (isRaw) state.voiceCleanedSource else state.voiceRawSource
                                onNotice(if (isRaw) "已恢复轻度规整文本" else "已切回原始听写文本")
                            },
                        )
                    }
                    if (state.prevAppliedSource.isNotEmpty()) {
                        GlassButton(
                            "撤销替换",
                            style = GlassButtonStyle.Ghost,
                            compact = true,
                            onClick = {
                                state.source = state.prevAppliedSource
                                state.prevAppliedSource = ""
                                onNotice("已恢复替换前原文")
                            },
                        )
                    }
                }
            }
            Spacer(Modifier.height(10.dp))
            GlassSegmentedControl(
                options = listOf("en" to "译为英语", "zh" to "译为中文", "ja" to "译为日语"),
                selected = state.targetLang,
                onSelect = { state.targetLang = it },
            )
            Spacer(Modifier.height(10.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    if (state.recording) "停止转写" else "开始录音",
                    style = if (state.recording) GlassButtonStyle.DangerGhost else GlassButtonStyle.Primary,
                    enabled = !state.busy || state.recording,
                    modifier = Modifier.weight(1.2f),
                    onClick = {
                        if (state.recording) {
                            state.recording = false
                            recorder.stop()
                        } else if (
                            context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) !=
                                PackageManager.PERMISSION_GRANTED
                        ) {
                            onRequestMicrophone()
                        } else {
                            state.recording = true
                            state.busy = true
                            recorder.start(context) { result ->
                                state.recording = false
                                state.busy = false
                                result.onSuccess { outcome ->
                                    state.source = outcome.transcript
                                    state.voiceCleanedSource = outcome.transcript
                                    state.voiceRawSource = if (outcome.cleaned) outcome.rawTranscript else ""
                                    onNotice(
                                        when {
                                            outcome.transcript.isBlank() -> "未识别到语音"
                                            outcome.cleaned -> "本机转写并完成轻度规整（可还原原话）"
                                            else -> "本机转写完成"
                                        }
                                    )
                                }.onFailure { onNotice(it.message.orEmpty()) }
                            }
                        }
                    },
                )
                listOf("translate" to "翻译", "polish" to "润色", "summary" to "摘要").forEach { (m, label) ->
                    GlassButton(
                        label,
                        style = GlassButtonStyle.Ghost,
                        compact = true,
                        enabled = !state.busy && state.aiStreamId == 0L && state.source.isNotBlank(),
                        onClick = {
                            state.busy = true
                            state.aiOutput = ""
                            state.aiOutputRoute = ""
                            Core.call(
                                context,
                                "ai-inline-start",
                                json("mode" to m, "text" to state.source, "target_lang" to state.targetLang),
                                auxiliary = true,
                            ) { r ->
                                r.onSuccess {
                                    val obj = it as JSONObject
                                    val st = obj.optString("status")
                                    state.aiOutputRoute = obj.optString("route")
                                    val out = obj.optString("output_text")
                                    if (out.isNotEmpty()) state.aiOutput = out
                                    if (st == "running") {
                                        state.aiStreamId = obj.optLong("id", 0L)
                                    } else {
                                        state.busy = false
                                        if (st == "done") {
                                            onNotice(
                                                if (state.aiOutputRoute == "local") "本机离线处理完成"
                                                else "远端 AI 处理完成"
                                            )
                                        } else {
                                            onNotice(obj.optString("error").ifBlank { "AI 处理失败" })
                                        }
                                    }
                                }.onFailure {
                                    state.busy = false
                                    onNotice(it.message.orEmpty())
                                }
                            }
                        },
                    )
                }
                if (state.aiStreamId > 0L) {
                    GlassButton(
                        "停止",
                        style = GlassButtonStyle.DangerGhost,
                        compact = true,
                        onClick = {
                            val id = state.aiStreamId
                            if (id > 0L) {
                                Core.call(
                                    context,
                                    "ai-inline-cancel",
                                    json("id" to id),
                                    auxiliary = true,
                                )
                            }
                        },
                    )
                }
            }

            if (state.aiOutput.isNotBlank()) {
                Spacer(Modifier.height(12.dp))
                Column(
                    Modifier.fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(g.accentSoft)
                        .border(1.dp, g.accentBorder, RoundedCornerShape(14.dp))
                        .padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("处理结果", fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = g.accentText)
                            if (state.aiOutputRoute.isNotEmpty()) {
                                GlassPillBadge(
                                    if (state.aiOutputRoute == "local") "本机离线" else "远端 API",
                                    if (state.aiOutputRoute == "local") g.success else g.warning,
                                    if (state.aiOutputRoute == "local") g.successSoft else g.warningSoft,
                                )
                            }
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            GlassButton(
                                "复制",
                                style = GlassButtonStyle.Ghost,
                                compact = true,
                                onClick = {
                                    context.getSystemService(ClipboardManager::class.java)
                                        .setPrimaryClip(ClipData.newPlainText("Vitral", state.aiOutput))
                                    onNotice("已复制到剪贴板")
                                },
                            )
                            GlassButton(
                                "替换原文",
                                style = GlassButtonStyle.Ghost,
                                compact = true,
                                onClick = {
                                    state.prevAppliedSource = state.source
                                    state.source = state.aiOutput
                                    onNotice("已替换原文（可撤销替换）")
                                },
                            )
                        }
                    }
                    Text(state.aiOutput, fontSize = 13.5.sp, lineHeight = 20.sp, color = g.textPrimary)
                }
            }
        }
    }
}
