package dev.vitral.ime.ui.settings

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import dev.vitral.ime.ui.*
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

@Composable
fun LexiconMemoryScreen(
    busyImporting: Boolean,
    onBack: () -> Unit,
    onPickLexicon: () -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val initial = remember { loadSettingsWithDefaults(context) }

    var adaptive by remember { mutableStateOf(initial.optBoolean("adaptive_learning", true)) }
    var predictionEnabled by remember { mutableStateOf(initial.optBoolean("prediction_enabled", true)) }
    var predictionSkipDevApps by remember { mutableStateOf(initial.optBoolean("prediction_skip_dev_apps", true)) }
    var profileDistillEnabled by remember { mutableStateOf(initial.optBoolean("profile_distill_enabled", true)) }
    var privacyAppsText by remember {
        mutableStateOf(
            buildList {
                val arr = initial.optJSONArray("privacy_apps")
                if (arr != null) {
                    for (i in 0 until arr.length()) {
                        val s = arr.optString(i).trim()
                        if (s.isNotEmpty()) add(s)
                    }
                }
            }.joinToString(", ")
        )
    }
    var dirty by remember { mutableStateOf(false) }
    var profileState by remember { mutableStateOf<JSONObject?>(null) }
    var profileBusy by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        Core.call(context, "profile-state", background = true) { r ->
            r.onSuccess { profileState = it as? JSONObject }
        }
    }

    fun saveEngineSettings(feedback: String? = null) {
        saveSettingsPatch(
            context = context,
            patch = {
                put("adaptive_learning", adaptive)
                put("prediction_enabled", predictionEnabled)
                put("prediction_skip_dev_apps", predictionSkipDevApps)
                put("profile_distill_enabled", profileDistillEnabled)
                put(
                    "privacy_apps",
                    JSONArray(
                        privacyAppsText
                            .split(',', '，', '、', ';', '；')
                            .map { it.trim() }
                            .filter { it.isNotEmpty() }
                            .distinct()
                    ),
                )
            },
            feedback = feedback,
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
        GlassTopBar(title = "词库与个人记忆", subtitle = "多格式词库、懂你引擎与术语记忆", onBack = onBack)

        // Multi-format lexicon importer
        GlassPanel {
            GlassSectionHeader("多格式词库直导", "导入词条同时参与拼音解码与连续手写重排")
            Box(
                Modifier.fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(g.accentSoft)
                    .border(1.dp, g.accentBorder, RoundedCornerShape(14.dp))
                    .clickable(enabled = !busyImporting) { onPickLexicon() }
                    .padding(vertical = 18.dp, horizontal = 14.dp),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Text(
                        if (busyImporting) "正在导入词库…" else "+ 点击选择词库文件导入",
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = g.accentText,
                    )
                    Text(
                        "支持搜狗 .scel · Rime .dict.yaml · .tsv · .txt 自动注音",
                        fontSize = 11.5.sp,
                        color = g.textSecondary,
                    )
                }
            }
        }

        // Personalization Engine
        GlassPanel {
            GlassSectionHeader("懂你引擎 · 越用越顺手", "纯本地实时学习与语境预测，随时可清空")
            GlassToggleRow(
                "个人专属排序与上下文学习",
                "按应用隔离词频、近期高频优先与错词纠偏",
                checked = adaptive,
                showDivider = false,
                onCheckedChange = {
                    adaptive = it
                    saveEngineSettings()
                },
            )
            GlassToggleRow(
                "本地语境预测输入",
                "先以毫秒级本地记忆首显草稿，再限时由本地 Qwen3 升级",
                checked = predictionEnabled,
                onCheckedChange = {
                    predictionEnabled = it
                    saveEngineSettings()
                },
            )
            GlassToggleRow(
                "IDE 与终端自动避让预测",
                "在代码编辑器与终端中自动暂停预测（密码管理器始终自动跳过）",
                checked = predictionSkipDevApps,
                onCheckedChange = {
                    predictionSkipDevApps = it
                    saveEngineSettings()
                },
            )
            GlassToggleRow(
                "本地用户画像蒸馏",
                "脱敏蒸馏个人常用表达风格，仅存本地",
                checked = profileDistillEnabled,
                onCheckedChange = {
                    profileDistillEnabled = it
                    saveEngineSettings()
                },
            )
            Spacer(Modifier.height(6.dp))
            GlassTextField(
                value = privacyAppsText,
                onValueChange = {
                    privacyAppsText = it
                    dirty = true
                },
                label = "隐私免打扰应用（逗号分隔，自动暂停学习与预测）",
                placeholder = "如：com.bank.app, org.keepassdx",
            )
            if (dirty) {
                Spacer(Modifier.height(10.dp))
                GlassSaveBar(
                    visible = true,
                    text = "隐私应用名单尚未保存",
                    onSave = { saveEngineSettings("隐私免打扰名单已保存") },
                )
            }

            Spacer(Modifier.height(10.dp))
            val prof = profileState?.optJSONObject("profile")
            val summary = prof?.optString("summary").orEmpty()
            val accepted = prof?.optLong("accepted_count", 0L) ?: 0L
            val dismissed = prof?.optLong("dismissed_count", 0L) ?: 0L
            Box(
                Modifier.fillMaxWidth()
                    .clip(RoundedCornerShape(12.dp))
                    .background(g.elevated)
                    .border(1.dp, g.hairline, RoundedCornerShape(12.dp))
                    .padding(12.dp)
            ) {
                Text(
                    if (summary.isNotBlank()) "画像摘要：$summary（采纳 $accepted · 忽略 $dismissed）"
                    else "尚未生成画像摘要（采纳 $accepted · 忽略 $dismissed）",
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                    color = g.textSecondary,
                )
            }
            Spacer(Modifier.height(10.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    text = "立即蒸馏画像",
                    style = GlassButtonStyle.AccentSoft,
                    enabled = !profileBusy,
                    modifier = Modifier.weight(1f),
                    onClick = {
                        profileBusy = true
                        Core.call(context, "profile-distill", background = true) { r ->
                            profileBusy = false
                            r.onSuccess {
                                profileState = it as? JSONObject
                                onNotice("已完成本地画像蒸馏")
                            }.onFailure { onNotice(it.message.orEmpty()) }
                        }
                    },
                )
                GlassButton(
                    text = "仅清空画像",
                    style = GlassButtonStyle.DangerGhost,
                    enabled = !profileBusy,
                    onClick = {
                        profileBusy = true
                        Core.call(context, "profile-clear", background = true) { r ->
                            profileBusy = false
                            r.onSuccess {
                                profileState = it as? JSONObject
                                onNotice("已清空画像")
                            }.onFailure { onNotice(it.message.orEmpty()) }
                        }
                    },
                )
            }
        }

        // Personal Term Memory Panel
        MemoryTermsPanel(
            onClearedAll = { profileState = null },
            onNotice = onNotice,
        )
    }
}

@Composable
private fun MemoryTermsPanel(
    onClearedAll: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    var terms by remember { mutableStateOf(emptyList<JSONObject>()) }
    var word by remember { mutableStateOf("") }
    var reading by remember { mutableStateOf("") }
    var scope by remember { mutableStateOf("global") }
    var owner by remember { mutableStateOf("") }
    var editing by remember { mutableStateOf<JSONObject?>(null) }
    var confirmClear by remember { mutableStateOf(false) }
    var saving by remember { mutableStateOf(false) }

    fun refresh() {
        Core.call(context, "memory-state", background = true) { result ->
            result.onSuccess {
                val all = (it as JSONObject).getJSONObject("terms")
                terms =
                    all.keys()
                        .asSequence()
                        .map(all::getJSONObject)
                        .filterNot { term -> term.optBoolean("deleted") }
                        .toList()
            }.onFailure { onNotice(it.message.orEmpty()) }
        }
    }

    fun save(command: String, args: JSONObject) {
        saving = true
        Core.call(context, command, args, background = true) { result ->
            saving = false
            result.onSuccess {
                if (command == "personalization-clear") onClearedAll()
                word = ""
                reading = ""
                editing = null
                confirmClear = false
                refresh()
                onNotice("个人记忆已更新")
            }.onFailure { onNotice(it.message.orEmpty()) }
        }
    }

    LaunchedEffect(Unit) { refresh() }

    GlassPanel {
        GlassSectionHeader("个人术语记忆", "按全局、应用或项目管理术语")
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            GlassTextField(word, { word = it }, "术语")
            GlassTextField(reading, { reading = it }, "读音（可选，多个读音用逗号隔开）")
            if (editing == null) {
                GlassSegmentedControl(
                    listOf("global" to "全局", "app" to "应用", "project" to "项目"),
                    scope,
                    { scope = it },
                )
                if (scope != "global") {
                    GlassTextField(
                        owner,
                        { owner = it },
                        if (scope == "app") "应用包名" else "项目名",
                    )
                }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    if (editing == null) "添加术语" else "保存修改",
                    style = GlassButtonStyle.AccentSoft,
                    onClick = {
                        val term =
                            editing?.let { JSONObject(it.toString()).apply { remove("updated_at_ms") } }
                                ?: json(
                                    "id" to UUID.randomUUID().toString(),
                                    "scope" to if (scope == "global") scope else json(scope to owner.trim()),
                                )
                        term
                            .put("canonical", word.trim())
                            .put("source", "manual_entry")
                            .put(
                                "readings",
                                JSONArray(
                                    reading.split(',', '，').map { it.trim() }.filter { it.isNotEmpty() }
                                ),
                            )
                        save("memory-upsert-term", json("term" to term))
                    },
                    enabled = !saving && word.isNotBlank() && (editing != null || scope == "global" || owner.isNotBlank()),
                )
                if (editing != null) {
                    GlassButton("取消", style = GlassButtonStyle.Ghost, onClick = {
                        editing = null
                        word = ""
                        reading = ""
                    })
                }
            }

            terms.forEachIndexed { idx, term ->
                if (idx == 0) GlassHairline()
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val target = term.optJSONObject("scope")
                    val location =
                        when {
                            target == null -> "全局"
                            target.has("app") -> "应用 · " + target.getString("app")
                            else -> "项目 · " + target.optString("project")
                        }
                    Text(
                        term.getString("canonical") + " · " + location,
                        fontSize = 13.sp,
                        color = g.textPrimary,
                        modifier = Modifier.weight(1f),
                    )
                    GlassButton(
                        "编辑",
                        style = GlassButtonStyle.Ghost,
                        compact = true,
                        enabled = !saving,
                        onClick = {
                            editing = term
                            word = term.getString("canonical")
                            val readings = term.getJSONArray("readings")
                            reading = (0 until readings.length()).joinToString(", ") { readings.getString(it) }
                        },
                    )
                    GlassButton(
                        "删除",
                        style = GlassButtonStyle.DangerGhost,
                        compact = true,
                        enabled = !saving,
                        onClick = { save("memory-delete-term", json("id" to term.getString("id"))) },
                    )
                }
            }

            GlassHairline()
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    if (confirmClear) "确认清空全部学习习惯和画像" else "清空全部学习习惯",
                    style = GlassButtonStyle.DangerGhost,
                    enabled = !saving,
                    onClick = {
                        if (confirmClear) save("personalization-clear", JSONObject())
                        else confirmClear = true
                    },
                )
                if (confirmClear) {
                    GlassButton("取消", style = GlassButtonStyle.Ghost, onClick = { confirmClear = false })
                }
            }
        }
    }
}
