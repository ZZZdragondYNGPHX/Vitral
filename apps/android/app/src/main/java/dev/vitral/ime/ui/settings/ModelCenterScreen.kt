package dev.vitral.ime.ui.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import dev.vitral.ime.filebox.formatFileSize
import dev.vitral.ime.ui.*
import java.util.Locale
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import org.json.JSONObject

private data class ModelGroupDef(
    val id: String,
    val title: String,
    val subtitle: String,
    val caps: List<String>,
)

private data class CapDef(
    val id: String,
    val title: String,
    val subtitle: String,
)

@Composable
fun ModelCenterScreen(
    initialGroup: String?,
    initialCap: String?,
    onBack: () -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val initialCfg = remember { loadSettingsWithDefaults(context) }

    val offline = remember { initialCfg.optBoolean("pure_offline", false) }
    var catalogUrl by remember { mutableStateOf(initialCfg.optString("model_catalog_url")) }
    var customUrlExpanded by remember { mutableStateOf(catalogUrl.isNotBlank()) }
    var urlDirty by remember { mutableStateOf(false) }

    var modelsState by remember { mutableStateOf<JSONObject?>(null) }
    var busy by remember { mutableStateOf(false) }
    var confirmDeleteModelId by remember { mutableStateOf<String?>(null) }

    var modelGroup by remember(initialGroup) { mutableStateOf(initialGroup) }
    var modelCap by remember(initialCap) { mutableStateOf(initialCap) }

    // Intercept system back gesture/button to step up the 3-level model hierarchy cleanly.
    BackHandler(enabled = modelGroup != null || modelCap != null) {
        if (modelCap != null) {
            modelCap = null
        } else {
            modelGroup = null
        }
    }

    fun handleBackAction() {
        when {
            modelCap != null -> modelCap = null
            modelGroup != null -> modelGroup = null
            else -> onBack()
        }
    }

    fun refreshModels(silent: Boolean = true) {
        Core.call(context, "models-state", background = true) { r ->
            r.onSuccess { value ->
                modelsState = value as? JSONObject
                if (!silent) onNotice("已刷新模型状态")
            }.onFailure {
                if (!silent) onNotice(it.message.orEmpty())
            }
        }
    }

    LaunchedEffect(Unit) { refreshModels(true) }

    LaunchedEffect(modelsState) {
        val arr = modelsState?.optJSONArray("models") ?: return@LaunchedEffect
        var downloading = false
        for (i in 0 until arr.length()) {
            if (arr.optJSONObject(i)?.optJSONObject("download")?.optString("status") == "downloading") {
                downloading = true
                break
            }
        }
        if (downloading) {
            delay(700)
            refreshModels(true)
        }
    }

    val state = modelsState
    val totalRamMb = state?.optLong("total_ram_mb", 0L) ?: 0L
    val ramTier = state?.optString("ram_tier", "unknown").orEmpty()
    val tierLabel =
        when (ramTier) {
            "low" -> "轻量档位"
            "standard" -> "标准档位"
            "high" -> "高性能档位"
            else -> "检测中"
        }
    val ramBadge =
        if (totalRamMb > 0L) String.format(Locale.US, "%.1f GB · %s", totalRamMb / 1024.0, tierLabel)
        else "检测内存中…"

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 36.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        GlassTopBar(
            title = "本机模型中心",
            subtitle = if (offline) "纯离线模式：可启停已下载模型" else "语法 · 手写 · 语音 · 本地 Qwen3",
            onBack = ::handleBackAction,
            trailing = { GlassPillBadge(ramBadge, g.accentText, g.accentSoft) },
        )

        GlassPanel(tinted = true) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    "刷新状态",
                    style = GlassButtonStyle.Ghost,
                    enabled = !busy,
                    onClick = { refreshModels(false) },
                )
                GlassButton(
                    "检查目录更新",
                    style = GlassButtonStyle.AccentSoft,
                    enabled = !busy && !offline,
                    modifier = Modifier.weight(1f),
                    onClick = {
                        busy = true
                        val url = catalogUrl.trim()
                        val payload = if (url.isNotEmpty()) json("url" to url) else JSONObject()
                        Core.call(context, "models-refresh-catalog", payload, true) { r ->
                            busy = false
                            r.onSuccess {
                                modelsState = it as? JSONObject
                                onNotice("模型目录已更新")
                            }.onFailure { onNotice(it.message.orEmpty()) }
                        }
                    },
                )
            }
            Spacer(Modifier.height(10.dp))
            Row(
                Modifier.fillMaxWidth()
                    .clickable { customUrlExpanded = !customUrlExpanded }
                    .padding(vertical = 2.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("自定义模型目录地址（高级）", fontSize = 12.sp, color = g.textSecondary)
                Text(if (customUrlExpanded) "收起" else "展开", fontSize = 12.sp, color = g.accentText)
            }
            if (customUrlExpanded) {
                Spacer(Modifier.height(8.dp))
                GlassTextField(
                    value = catalogUrl,
                    onValueChange = {
                        catalogUrl = it
                        urlDirty = true
                    },
                    label = "",
                    placeholder = "留空使用官方目录",
                )
                if (urlDirty) {
                    Spacer(Modifier.height(8.dp))
                    GlassSaveBar(
                        visible = true,
                        text = "目录地址已修改",
                        onSave = {
                            saveSettingsPatch(
                                context = context,
                                patch = { put("model_catalog_url", catalogUrl.trim()) },
                                feedback = "目录地址已保存",
                                onNotice = onNotice,
                                onSaved = {
                                    urlDirty = false
                                    onSettingsChanged()
                                },
                            )
                        },
                    )
                }
            }
        }

        val models = state?.optJSONArray("models")
        if (models == null || models.length() == 0) {
            GlassPanel {
                Text("正在读取本机模型状态…", fontSize = 13.sp, color = g.textSecondary)
            }
        } else {
            val groupDefs =
                listOf(
                    ModelGroupDef(
                        "input",
                        "输入与语言增强",
                        "万象长句语法解码与上下文语义重排",
                        listOf("grammar", "reranker"),
                    ),
                    ModelGroupDef(
                        "multimodal",
                        "多模态交互",
                        "离线手写认字与本地语音转写",
                        listOf("handwriting", "voice"),
                    ),
                    ModelGroupDef(
                        "ai",
                        "本地大模型与智能预测",
                        "端侧语境预测、用户画像蒸馏与离线 AI 工具",
                        listOf("local_llm"),
                    ),
                )
            val capDefs =
                mapOf(
                    "grammar" to CapDef("grammar", "中文语法模型", "提升全拼与双拼长句切分及语境排序"),
                    "reranker" to CapDef("reranker", "语义重排模型", "连续手写模糊字位重排与语义增强"),
                    "handwriting" to CapDef("handwriting", "离线手写识别", "单字查音与连续手写联句（含生僻字索引）"),
                    "voice" to CapDef("voice", "离线语音转写", "SenseVoice 实时预览和 Qwen3-ASR 定稿可同时启用"),
                    "local_llm" to CapDef("local_llm", "本地 Qwen3 推理", "按内存档位选择低 / 中 / 高精端侧预测与 AI"),
                )
            val allModels = (0 until models.length()).map { models.getJSONObject(it) }
            fun modelCapOf(m: JSONObject) =
                m.optString("capability").ifEmpty {
                    m.optJSONObject("model")?.optString("capability").orEmpty()
                }
            fun modelTierLabel(m: JSONObject): String {
                val rec = m.optLong("recommended_ram_mb", 0L)
                return when {
                    rec <= 2048L -> "低配 · 轻量档"
                    rec <= 6144L -> "中配 · 均衡档"
                    else -> "高配 · 旗舰档"
                }
            }
            val knownCaps = groupDefs.flatMap { it.caps }.toSet()
            val extraCaps = allModels.map(::modelCapOf).filter { it.isNotEmpty() && it !in knownCaps }.distinct()
            val effectiveGroups =
                if (extraCaps.isEmpty()) groupDefs
                else groupDefs + ModelGroupDef("other", "扩展模型", "自定义目录中的扩展能力模型", extraCaps)

            val activeDls =
                allModels.filter { it.optJSONObject("download")?.optString("status") == "downloading" }
            if (activeDls.isNotEmpty() && modelCap == null) {
                GlassPanel(tinted = true) {
                    Text(
                        "正在下载 (${activeDls.size})",
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = g.accentText,
                    )
                    Spacer(Modifier.height(6.dp))
                    activeDls.forEach { dm ->
                        val dl = dm.optJSONObject("download")
                        val total = dl?.optLong("total_bytes", 1L)?.coerceAtLeast(1L) ?: 1L
                        val done = dl?.optLong("downloaded_bytes", 0L)?.coerceIn(0L, total) ?: 0L
                        val pct = ((done * 100L) / total).toInt()
                        Row(
                            Modifier.fillMaxWidth().padding(vertical = 3.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Text(
                                dm.optString("name"),
                                fontSize = 12.sp,
                                color = g.textPrimary,
                                modifier = Modifier.weight(1f),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text("$pct%", fontSize = 12.sp, fontFamily = FontFamily.Monospace, color = g.accentText)
                        }
                    }
                }
            }

            if (modelGroup != null) {
                val curGroup = effectiveGroups.find { it.id == modelGroup }
                val curCapDef = modelCap?.let { capDefs[it] ?: CapDef(it, it, "") }
                GlassPanel(padding = PaddingValues(horizontal = 14.dp, vertical = 10.dp)) {
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(
                                "模型目录",
                                fontSize = 12.5.sp,
                                color = g.accentText,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier.clickable {
                                    modelGroup = null
                                    modelCap = null
                                },
                            )
                            if (curGroup != null) {
                                Text("›", fontSize = 12.5.sp, color = g.textSecondary)
                                Text(
                                    curGroup.title,
                                    fontSize = 12.5.sp,
                                    color = if (curCapDef != null) g.accentText else g.textPrimary,
                                    fontWeight = FontWeight.SemiBold,
                                    modifier = Modifier.clickable { modelCap = null },
                                )
                            }
                            if (curCapDef != null) {
                                Text("›", fontSize = 12.5.sp, color = g.textSecondary)
                                Text(
                                    curCapDef.title,
                                    fontSize = 12.5.sp,
                                    color = g.textPrimary,
                                    fontWeight = FontWeight.SemiBold,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                        GlassButton(
                            "上级",
                            style = GlassButtonStyle.Ghost,
                            compact = true,
                            onClick = {
                                if (modelCap != null) modelCap = null else modelGroup = null
                            },
                        )
                    }
                }
            }

            when {
                // Level 1
                modelGroup == null -> {
                    effectiveGroups.forEach { grp ->
                        val grpModels = allModels.filter { modelCapOf(it) in grp.caps }
                        if (grpModels.isEmpty()) return@forEach
                        val activeCnt = grpModels.count { it.optBoolean("active") }
                        val installedCnt = grpModels.count { it.optBoolean("installed") || it.optBoolean("bundled") }
                        GlassPanel {
                            Row(
                                Modifier.fillMaxWidth().clickable {
                                    modelGroup = grp.id
                                    val availCaps = grp.caps.filter { cap -> grpModels.any { modelCapOf(it) == cap } }
                                    modelCap = if (availCaps.size == 1) availCaps.first() else null
                                },
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(
                                    Modifier.weight(1f).padding(end = 10.dp),
                                    verticalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    Text(grp.title, fontSize = 15.5.sp, fontWeight = FontWeight.SemiBold, color = g.textPrimary)
                                    Text(grp.subtitle, fontSize = 12.sp, lineHeight = 17.sp, color = g.textSecondary)
                                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                        GlassPillBadge(
                                            if (activeCnt > 0) "已启用 $activeCnt 项" else "共 ${grpModels.size} 个模型",
                                            if (activeCnt > 0) g.success else g.textSecondary,
                                            if (activeCnt > 0) g.successSoft else g.elevated,
                                        )
                                        if (installedCnt > 0) {
                                            GlassPillBadge("已安装 $installedCnt", g.accentText, g.accentSoft)
                                        }
                                    }
                                }
                                Text("›", fontSize = 22.sp, color = g.textSecondary)
                            }
                        }
                    }
                }

                // Level 2
                modelCap == null -> {
                    val grp = effectiveGroups.find { it.id == modelGroup }
                    val subCaps = grp?.caps.orEmpty().filter { cap -> allModels.any { modelCapOf(it) == cap } }
                    subCaps.forEach { cap ->
                        val capDef = capDefs[cap] ?: CapDef(cap, cap, "")
                        val capModels =
                            allModels
                                .filter { modelCapOf(it) == cap }
                                .sortedBy { it.optLong("recommended_ram_mb", 0L) }
                        val activeCnt = capModels.count { it.optBoolean("active") }
                        val tiers = capModels.map(::modelTierLabel).distinct().joinToString(" / ")
                        GlassPanel {
                            Row(
                                Modifier.fillMaxWidth().clickable { modelCap = cap },
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(
                                    Modifier.weight(1f).padding(end = 10.dp),
                                    verticalArrangement = Arrangement.spacedBy(4.dp),
                                ) {
                                    Text(capDef.title, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, color = g.textPrimary)
                                    if (capDef.subtitle.isNotBlank()) {
                                        Text(capDef.subtitle, fontSize = 12.sp, lineHeight = 17.sp, color = g.textSecondary)
                                    }
                                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                        GlassPillBadge(
                                            if (activeCnt > 0) "已启用" else "未启用",
                                            if (activeCnt > 0) g.success else g.textSecondary,
                                            if (activeCnt > 0) g.successSoft else g.elevated,
                                        )
                                        GlassPillBadge(tiers, g.accentText, g.accentSoft)
                                    }
                                }
                                Text("›", fontSize = 22.sp, color = g.textSecondary)
                            }
                        }
                    }
                }

                // Level 3
                else -> {
                    if (modelCap == "local_llm") {
                        GlassPanel {
                            GlassSectionHeader(
                                "低配 · 内置算法预测引擎",
                                "无需下载大模型，基于本地词典前缀续写与个人习惯记忆实现零延迟预测",
                                trailing = { GlassPillBadge("内置已启用", g.success, g.successSoft) },
                            )
                            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                GlassPillBadge("低配 · 零体积", g.accentText, g.accentSoft)
                                GlassPillBadge("0 MB", g.textSecondary, g.elevated)
                                GlassPillBadge("全机型推荐", g.success, g.successSoft)
                            }
                        }
                    }
                    val tiered =
                        allModels
                            .filter { modelCapOf(it) == modelCap }
                            .sortedBy { it.optLong("recommended_ram_mb", 0L) }
                    tiered.forEach { m ->
                        val id = m.getString("id")
                        val name = m.getString("name")
                        val desc = m.optString("description")
                        val version = m.optString("version")
                        val fit = m.optString("fit")
                        val installed = m.optBoolean("installed")
                        val bundled = m.optBoolean("bundled")
                        val enabled = m.optBoolean("enabled")
                        val active = m.optBoolean("active")
                        val minRam = m.optLong("min_ram_mb", 0L)
                        val recRam = m.optLong("recommended_ram_mb", 0L)
                        val files = m.optJSONArray("files")
                        var totalBytes = 0L
                        if (files != null) {
                            for (fi in 0 until files.length()) {
                                totalBytes += files.getJSONObject(fi).optLong("size", 0L)
                            }
                        }
                        val dl = m.optJSONObject("download")
                        val dlStatus = dl?.optString("status").orEmpty()
                        val downloading = dlStatus == "downloading"
                        val statusText =
                            when {
                                downloading -> "下载中"
                                active && installed -> "已启用"
                                active && bundled -> "内置启用"
                                installed -> "已下载"
                                bundled -> "本地内置"
                                else -> "未下载"
                            }
                        val (badgeFg, badgeBg) =
                            when {
                                downloading -> g.accentText to g.accentSoft
                                active -> g.success to g.successSoft
                                fit == "exceeds_ram" -> g.warning to g.warningSoft
                                installed || bundled -> g.accentText to g.accentSoft
                                else -> g.textSecondary to g.elevated
                            }

                        GlassPanel {
                            GlassSectionHeader(
                                name,
                                desc,
                                trailing = { GlassPillBadge(statusText, badgeFg, badgeBg) },
                            )
                            ModelReadinessRow(model = m, onRefresh = { refreshModels() }, onNotice = onNotice)
                            Spacer(Modifier.height(6.dp))
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                GlassPillBadge(modelTierLabel(m), g.accentText, g.accentSoft)
                                GlassPillBadge(formatFileSize(totalBytes), g.textSecondary, g.elevated)
                                GlassPillBadge(
                                    when (fit) {
                                        "recommended" -> "内存推荐"
                                        "compatible" -> "内存兼容"
                                        "exceeds_ram" -> "超出推荐内存"
                                        else -> fit
                                    },
                                    if (fit == "exceeds_ram") g.warning else g.success,
                                    if (fit == "exceeds_ram") g.warningSoft else g.successSoft,
                                )
                            }
                            Spacer(Modifier.height(6.dp))
                            Text(
                                String.format(
                                    Locale.US,
                                    "版本 v%s · 内存要求：最低 %.1f GB · 推荐 %.1f GB",
                                    version,
                                    minRam / 1024.0,
                                    recRam / 1024.0,
                                ),
                                fontSize = 11.5.sp,
                                color = g.textSecondary,
                            )

                            if (downloading && dl != null) {
                                val dlTotal = dl.optLong("total_bytes", totalBytes).coerceAtLeast(1L)
                                val dlDone = dl.optLong("downloaded_bytes", 0L).coerceIn(0L, dlTotal)
                                val prog = dlDone.toFloat() / dlTotal.toFloat()
                                Spacer(Modifier.height(10.dp))
                                Box(
                                    Modifier.fillMaxWidth()
                                        .height(6.dp)
                                        .clip(CircleShape)
                                        .background(g.elevated)
                                ) {
                                    Box(
                                        Modifier.fillMaxWidth(prog)
                                            .fillMaxHeight()
                                            .clip(CircleShape)
                                            .background(g.accent)
                                    )
                                }
                                Spacer(Modifier.height(4.dp))
                                Text(
                                    "${formatFileSize(dlDone)} / ${formatFileSize(dlTotal)} (${(prog * 100).roundToInt()}%)",
                                    fontSize = 11.5.sp,
                                    fontFamily = FontFamily.Monospace,
                                    color = g.textSecondary,
                                )
                            } else if (dlStatus == "failed") {
                                val err = dl?.optString("error").orEmpty()
                                if (err.isNotBlank()) {
                                    Spacer(Modifier.height(6.dp))
                                    Text("下载失败：$err", fontSize = 12.sp, color = g.danger)
                                }
                            }

                            Spacer(Modifier.height(10.dp))
                            GlassHairline()
                            Spacer(Modifier.height(10.dp))
                            Row(
                                Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    if (downloading) {
                                        GlassButton(
                                            "取消下载",
                                            style = GlassButtonStyle.Ghost,
                                            compact = true,
                                            enabled = !busy,
                                            onClick = {
                                                Core.call(context, "models-cancel", json("id" to id), true) { r ->
                                                    r.onSuccess {
                                                        modelsState = it as? JSONObject
                                                        onNotice("已取消下载")
                                                    }.onFailure { onNotice(it.message.orEmpty()) }
                                                }
                                            },
                                        )
                                    } else if (!installed) {
                                        GlassButton(
                                            when {
                                                dlStatus == "failed" -> "重试下载"
                                                fit == "exceeds_ram" -> "仍要下载"
                                                else -> "下载并启用"
                                            },
                                            style = GlassButtonStyle.AccentSoft,
                                            compact = true,
                                            enabled = !busy && !offline,
                                            onClick = {
                                                busy = true
                                                Core.call(context, "models-download", json("id" to id), true) { r ->
                                                    busy = false
                                                    r.onSuccess {
                                                        modelsState = it as? JSONObject
                                                        onNotice("开始下载「$name」")
                                                    }.onFailure { onNotice(it.message.orEmpty()) }
                                                }
                                            },
                                        )
                                    }
                                    if (installed && !downloading) {
                                        GlassButton(
                                            if (confirmDeleteModelId == id) "确认删除" else "删除",
                                            style = GlassButtonStyle.DangerGhost,
                                            compact = true,
                                            enabled = !busy,
                                            onClick = {
                                                if (confirmDeleteModelId != id) {
                                                    confirmDeleteModelId = id
                                                    onNotice("再次点击「确认删除」以清理「$name」")
                                                    return@GlassButton
                                                }
                                                confirmDeleteModelId = null
                                                busy = true
                                                Core.call(context, "models-delete", json("id" to id), true) { r ->
                                                    busy = false
                                                    r.onSuccess {
                                                        modelsState = it as? JSONObject
                                                        onNotice("已删除「$name」")
                                                    }.onFailure { onNotice(it.message.orEmpty()) }
                                                }
                                            },
                                        )
                                    }
                                }
                                GlassSwitch(
                                    checked = enabled && (installed || bundled),
                                    enabled = !busy && !downloading && (installed || bundled),
                                    contentDesc = "启用$name",
                                    onCheckedChange = { next ->
                                        val replacedPeer =
                                            if (next) {
                                                tiered
                                                    .firstOrNull {
                                                        it.optString("id") != id && it.optBoolean("active")
                                                    }
                                                    ?.optString("name")
                                                    .orEmpty()
                                            } else ""
                                        busy = true
                                        Core.call(
                                            context,
                                            "models-set-enabled",
                                            json("id" to id, "enabled" to next),
                                            true,
                                        ) { r ->
                                            busy = false
                                            r.onSuccess {
                                                modelsState = it as? JSONObject
                                                onNotice(
                                                    when {
                                                        next && replacedPeer.isNotEmpty() ->
                                                            "已切换为「$name」，已自动关闭「$replacedPeer」"
                                                        next -> "已启用「$name」"
                                                        else -> "已停用「$name」"
                                                    }
                                                )
                                            }.onFailure { onNotice(it.message.orEmpty()) }
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ModelReadinessRow(
    model: JSONObject,
    onRefresh: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val id = model.getString("id")
    var checking by remember(id) { mutableStateOf(false) }
    val role =
        when {
            id.startsWith("voice-sensevoice") -> "SenseVoice 预览 · "
            id.startsWith("voice-qwen3-asr") -> "Qwen3-ASR 定稿 · "
            else -> ""
        }
    val stage =
        when (model.optString("readiness")) {
            "verified" -> "已校验"
            "loadable" -> "可加载"
            "self_checked" -> "自检通过"
            "warmed" -> "已预热"
            else -> "未安装"
        }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(role + stage, fontSize = 13.sp, color = g.textPrimary, modifier = Modifier.weight(1f))
        GlassButton(
            if (checking) "自检中…" else "自检并预热",
            style = GlassButtonStyle.Ghost,
            compact = true,
            enabled = !checking && model.optBoolean("enabled") && (model.optBoolean("installed") || model.optBoolean("bundled")),
            onClick = {
                checking = true
                Core.call(
                    context,
                    "models-check-readiness",
                    json("id" to id, "target" to "warmed"),
                    background = true,
                ) { result ->
                    checking = false
                    result.onFailure { onNotice(it.message.orEmpty()) }
                    onRefresh()
                }
            },
        )
    }
    if (!model.isNull("readiness_error")) {
        Text(model.getString("readiness_error"), fontSize = 12.sp, color = g.danger)
    }
}
