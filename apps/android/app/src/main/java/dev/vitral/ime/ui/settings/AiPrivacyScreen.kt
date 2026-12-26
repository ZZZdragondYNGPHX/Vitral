package dev.vitral.ime.ui.settings

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.core.Core
import dev.vitral.ime.ui.*
import org.json.JSONArray
import org.json.JSONObject

@Composable
fun AiPrivacyScreen(
    onBack: () -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val initial = remember { loadSettingsWithDefaults(context) }

    val offline = remember { initial.optBoolean("pure_offline", false) }
    var voiceCleanupMode by remember {
        mutableStateOf(
            initial.optString("voice_cleanup_mode", "light").takeIf { it in listOf("off", "light", "polish") }
                ?: "light"
        )
    }
    var aiPreferLocal by remember { mutableStateOf(initial.optBoolean("ai_prefer_local", true)) }
    var aiTier3 by remember { mutableStateOf(initial.optBoolean("ai_tier3_enabled", false)) }
    var aiEndpoint by remember { mutableStateOf(initial.optString("ai_endpoint")) }
    var aiModel by remember { mutableStateOf(initial.optString("ai_model")) }
    var aiApiKey by remember { mutableStateOf(initial.optString("ai_api_key")) }
    var dirty by remember { mutableStateOf(false) }
    var privacyAudit by remember { mutableStateOf<JSONObject?>(null) }

    LaunchedEffect(Unit) {
        Core.call(context, "privacy-audit", background = true) { r ->
            r.onSuccess { privacyAudit = it as? JSONObject }
        }
    }

    fun saveImmediate(feedback: String? = null) {
        saveSettingsPatch(
            context = context,
            patch = {
                put("voice_cleanup_mode", voiceCleanupMode)
                put("ai_prefer_local", aiPreferLocal)
                put("ai_tier3_enabled", aiTier3)
            },
            feedback = feedback,
            onNotice = onNotice,
            onSaved = onSettingsChanged,
        )
    }

    fun saveEndpointFields() {
        saveSettingsPatch(
            context = context,
            patch = {
                put("ai_endpoint", aiEndpoint.trim())
                put("ai_model", aiModel.trim())
                put("ai_api_key", aiApiKey)
            },
            feedback = "AI 服务配置已保存",
            onNotice = onNotice,
            onSaved = {
                dirty = false
                onSettingsChanged()
            },
        )
    }

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 36.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        GlassTopBar(title = "AI 服务与隐私审计", subtitle = "语音规整 · 本机/远端路由 · 外发核验", onBack = onBack)

        GlassPanel {
            GlassSectionHeader("语音规整与推理策略", "本机 Qwen3 纯离线执行，也可选配远端兼容接口")
            Text("语音直出规整模式", fontSize = 12.sp, color = g.textSecondary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf("off" to "原话", "light" to "轻度规整", "polish" to "保真润色"),
                selected = voiceCleanupMode,
                onSelect = {
                    voiceCleanupMode = it
                    saveImmediate("语音规整模式已更新")
                },
            )
            Spacer(Modifier.height(10.dp))
            GlassToggleRow(
                "优先使用本机 Qwen3 模型",
                "纯离线模式下同样可执行翻译、润色与摘要",
                checked = aiPreferLocal,
                showDivider = false,
                onCheckedChange = {
                    aiPreferLocal = it
                    saveImmediate()
                },
            )
            GlassToggleRow(
                "AI 辅助连续手写消歧",
                "仅在已有模糊字位候选中择优",
                checked = aiTier3,
                onCheckedChange = {
                    aiTier3 = it
                    saveImmediate()
                },
            )
            Spacer(Modifier.height(8.dp))
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                GlassTextField(
                    value = aiEndpoint,
                    onValueChange = {
                        aiEndpoint = it
                        dirty = true
                    },
                    label = "远端服务地址",
                    placeholder = "http://localhost:11434",
                )
                GlassTextField(
                    value = aiModel,
                    onValueChange = {
                        aiModel = it
                        dirty = true
                    },
                    label = "模型名称",
                    placeholder = "qwen2.5:7b",
                )
                GlassTextField(
                    value = aiApiKey,
                    onValueChange = {
                        aiApiKey = it
                        dirty = true
                    },
                    label = "API 密钥",
                    placeholder = "本地模型可留空",
                    secret = true,
                )
            }
            if (dirty) {
                Spacer(Modifier.height(10.dp))
                GlassSaveBar(
                    visible = true,
                    text = "AI 服务参数尚未保存",
                    onSave = ::saveEndpointFields,
                )
            }
        }

        GlassPanel {
            val loadedAudit = privacyAudit
            val totalOut = loadedAudit?.optLong("total_outbound_bytes", 0L) ?: 0L
            val auditCount = loadedAudit?.optJSONArray("entries")?.length() ?: 0
            GlassSectionHeader(
                "本地隐私活动审计",
                "纯内存核验本机 AI / 语音路由与外发字节，绝不记录原文",
                trailing = {
                    GlassPillBadge(
                        if (loadedAudit == null) "读取中…" else "外发 $totalOut B",
                        if (loadedAudit == null || totalOut == 0L) g.success else g.warning,
                        if (loadedAudit == null || totalOut == 0L) g.successSoft else g.warningSoft,
                    )
                },
            )
            Text(
                if (loadedAudit == null) "正在读取本会话隐私活动审计…"
                else "当前会话已记录 $auditCount 条活动 · 纯离线模式下外发严格为 0 B",
                fontSize = 12.sp,
                color = g.textSecondary,
            )
            Spacer(Modifier.height(8.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    "刷新审计",
                    style = GlassButtonStyle.Ghost,
                    compact = true,
                    onClick = {
                        Core.call(context, "privacy-audit", background = true) { res ->
                            res.onSuccess {
                                privacyAudit = it as? JSONObject
                                onNotice("已刷新本地隐私审计")
                            }.onFailure { onNotice(it.message.orEmpty()) }
                        }
                    },
                )
                GlassButton(
                    "清空记录",
                    style = GlassButtonStyle.Ghost,
                    compact = true,
                    onClick = {
                        Core.call(context, "privacy-audit-clear", background = true) { res ->
                            res.onSuccess {
                                privacyAudit =
                                    JSONObject()
                                        .put("pure_offline", offline)
                                        .put("total_outbound_bytes", 0L)
                                        .put("entries", JSONArray())
                                onNotice("已清空隐私审计记录")
                            }.onFailure { onNotice(it.message.orEmpty()) }
                        }
                    },
                )
            }
        }
    }
}
