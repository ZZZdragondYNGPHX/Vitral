package dev.vitral.ime.ui.settings

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import dev.vitral.ime.ContinuumOffer
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import dev.vitral.ime.theme.VitralTokens as T
import dev.vitral.ime.ui.*
import org.json.JSONArray
import org.json.JSONObject

@Composable
fun SyncNetworkScreen(
    onBack: () -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val initial = remember { loadSettingsWithDefaults(context) }

    var offline by remember { mutableStateOf(initial.optBoolean("pure_offline", false)) }
    var endpoint by remember { mutableStateOf(initial.optString("koofr_endpoint", "https://app.koofr.net/dav/Koofr")) }
    var username by remember { mutableStateOf(initial.optString("koofr_username")) }
    var password by remember { mutableStateOf("") }
    var syncKey by remember { mutableStateOf("") }
    var passwordPlaceholder by remember {
        mutableStateOf(if (initial.optString("koofr_password").isNotEmpty()) "已保存（留空保持不变）" else "留空保持不变")
    }
    var syncKeyPlaceholder by remember {
        mutableStateOf(if (initial.optString("sync_key").isNotEmpty()) "已保存（留空保持不变）" else "跨设备一致即可还原")
    }

    var friendsText by remember {
        mutableStateOf(
            initial.optJSONArray("clipboard_lan_friends")?.let { arr ->
                (0 until arr.length()).joinToString("\n") { arr.optString(it) }
            }.orEmpty()
        )
    }
    var portText by remember {
        mutableStateOf(if (initial.isNull("localsend_port")) "53317" else initial.optString("localsend_port", "53317"))
    }

    var dirty by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var syncHealth by remember { mutableStateOf<JSONObject?>(null) }
    var storageUsage by remember { mutableStateOf<Triple<Long, Long, Long>?>(null) }

    fun refreshHealth() {
        Core.call(context, "sync-status", background = true) { r ->
            r.onSuccess { syncHealth = it as? JSONObject }
        }
    }

    LaunchedEffect(Unit) { refreshHealth() }

    fun saveAllFields(feedback: String = "同步与网络配置已保存") {
        saveSettingsPatch(
            context = context,
            patch = {
                put("pure_offline", offline)
                applyCloudEndpointAndCredentials(this, endpoint, username, password, syncKey)
                put(
                    "clipboard_lan_friends",
                    JSONArray(
                        friendsText
                            .split(',', '，', '\n', '\r')
                            .map(String::trim)
                            .filter(String::isNotEmpty)
                            .distinct()
                    ),
                )
                put("localsend_port", portText.trim())
            },
            feedback = feedback,
            onNotice = onNotice,
            onSaved = {
                val saved = loadSettingsWithDefaults(context)
                if (password.trim('\r', '\n').isNotEmpty()) password = ""
                passwordPlaceholder =
                    if (saved.optString("koofr_password").trim('\r', '\n').isNotEmpty()) {
                        "已保存（留空保持不变）"
                    } else {
                        "应用专用密码"
                    }
                if (syncKey.trim().isNotEmpty()) syncKey = ""
                syncKeyPlaceholder =
                    if (saved.optString("sync_key").trim().isNotEmpty()) {
                        "已保存（留空保持不变）"
                    } else {
                        "跨设备一致即可还原"
                    }
                dirty = false
                onSettingsChanged()
                refreshHealth()
            },
        )
    }

    fun runWithCloudSaved(action: () -> Unit) {
        busy = true
        persistCloudCredentials(
            context = context,
            endpoint = endpoint,
            username = username,
            password = password,
            syncKey = syncKey,
            onNotice = {
                busy = false
                onNotice(it)
            },
            onSaved = {
                val saved = loadSettingsWithDefaults(context)
                if (password.trim('\r', '\n').isNotEmpty()) password = ""
                passwordPlaceholder =
                    if (saved.optString("koofr_password").trim('\r', '\n').isNotEmpty()) {
                        "已保存（留空保持不变）"
                    } else {
                        "应用专用密码"
                    }
                if (syncKey.trim().isNotEmpty()) syncKey = ""
                syncKeyPlaceholder =
                    if (saved.optString("sync_key").trim().isNotEmpty()) {
                        "已保存（留空保持不变）"
                    } else {
                        "跨设备一致即可还原"
                    }
                onSettingsChanged()
                action()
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
        GlassTopBar(title = "同步与网络", subtitle = "纯离线、私有云 WebDAV 与局域网直连", onBack = onBack)

        // Pure Offline Toggle
        GlassPanel(tinted = offline) {
            GlassToggleRow(
                "纯离线模式",
                "物理阻断一切局域网与外部网络请求，本地输入与离线模型依然完整可用",
                checked = offline,
                showDivider = false,
                onCheckedChange = { next ->
                    offline = next
                    if (next) ContinuumOffer.pending?.stop()
                    Core.call(context, "set-pure-offline", json("enabled" to next), auxiliary = true)
                    saveSettingsPatch(
                        context = context,
                        patch = { put("pure_offline", next) },
                        feedback = if (next) "已进入纯离线模式" else "已恢复网络协同",
                        onNotice = onNotice,
                        onSaved = {
                            onSettingsChanged()
                            refreshHealth()
                        },
                    )
                },
            )
        }

        // Sync Link Diagnostics
        GlassPanel {
            GlassSectionHeader(
                "同步链路诊断",
                "实时查看局域网与私有云连通状态",
                trailing = {
                    GlassButton(
                        "检查连接",
                        style = GlassButtonStyle.Ghost,
                        compact = true,
                        enabled = !busy && !offline,
                        onClick = {
                            runWithCloudSaved {
                                Core.call(context, "cloud-check", background = true) { r ->
                                    busy = false
                                    refreshHealth()
                                    onNotice(r.fold({ "云端连接正常" }, { it.message.orEmpty() }))
                                }
                            }
                        },
                    )
                },
            )
            syncHealth?.let { st ->
                val lanErr = if (st.isNull("last_lan_error")) "" else st.optString("last_lan_error", "")
                val cloudErr = if (st.isNull("last_cloud_error")) "" else st.optString("last_cloud_error", "")
                val lanLabel =
                    when {
                        st.optBoolean("pure_offline") -> "纯离线阻断"
                        lanErr.isNotEmpty() -> "异常：$lanErr"
                        else -> "${st.optInt("lan_peer_count")} 台节点"
                    }
                val cloudLabel =
                    when {
                        st.optBoolean("pure_offline") -> "纯离线阻断"
                        !st.optBoolean("cloud_configured") -> "未配置"
                        cloudErr.isNotEmpty() -> "异常：$cloudErr"
                        st.optLong("last_cloud_sync_ms") > 0 -> "已同步"
                        else -> "已配置 · 待同步"
                    }
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    UsageTile("局域网", lanLabel, Modifier.weight(1f))
                    UsageTile("私有云", cloudLabel, Modifier.weight(1f))
                    UsageTile("本地快照", "${st.optInt("backup_count")} 份", Modifier.weight(1f))
                }
            }
        }

        // Koofr WebDAV Cloud Sync
        GlassPanel {
            GlassSectionHeader(
                "Koofr WebDAV 私有云同步",
                "端到端加密同步词频、词库、剪贴板与文件盒",
                trailing = { GlassPillBadge(T.Brand.cloudRoot, g.textSecondary, g.elevated) },
            )
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                GlassTextField(
                    value = endpoint,
                    onValueChange = {
                        endpoint = it
                        dirty = true
                    },
                    label = "WebDAV 端点",
                    placeholder = "https://app.koofr.net/dav/Koofr",
                )
                GlassTextField(
                    value = username,
                    onValueChange = {
                        username = it
                        dirty = true
                    },
                    label = "账户邮箱",
                    placeholder = "name@example.com",
                )
                GlassTextField(
                    value = password,
                    onValueChange = {
                        password = it
                        dirty = true
                    },
                    label = "独立应用密码",
                    placeholder = passwordPlaceholder,
                    secret = true,
                )
                GlassTextField(
                    value = syncKey,
                    onValueChange = {
                        syncKey = it
                        dirty = true
                    },
                    label = "端到端同步密钥",
                    placeholder = syncKeyPlaceholder,
                    secret = true,
                )
            }
            storageUsage?.let { (lex, clip, filebox) ->
                Spacer(Modifier.height(12.dp))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    UsageTile("词库", formatStorageSize(lex), Modifier.weight(1f))
                    UsageTile("剪贴板", formatStorageSize(clip), Modifier.weight(1f))
                    UsageTile("文件盒", formatStorageSize(filebox), Modifier.weight(1f))
                }
            }
            Spacer(Modifier.height(12.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    "立即同步",
                    style = GlassButtonStyle.AccentSoft,
                    enabled = !busy && !offline,
                    modifier = Modifier.weight(1f),
                    onClick = {
                        runWithCloudSaved {
                            Core.call(context, "sync-now", background = true) { r ->
                                busy = false
                                r.onSuccess { syncHealth = it as? JSONObject }
                                onNotice(r.fold({ "已完成云端同步" }, { it.message.orEmpty() }))
                            }
                        }
                    },
                )
                GlassButton(
                    "云端恢复",
                    style = GlassButtonStyle.Ghost,
                    enabled = !busy && !offline,
                    onClick = {
                        runWithCloudSaved {
                            val pauseVersionAtRestore = Core.currentClipboardPausedVersion()
                            Core.call(
                                context,
                                "restore-from-koofr",
                                json("config" to JSONObject()),
                                true,
                            ) { r ->
                                r.onSuccess { value ->
                                    val result = value as JSONObject
                                    val restored = result.getJSONObject("preferences")
                                    Core.updateSettings(
                                        ctx = context,
                                        patch = { merged ->
                                            for (key in restored.keys()) merged.put(key, restored.get(key))
                                            val preservedPaused =
                                                if (restored.has("clipboard_paused") &&
                                                    Core.currentClipboardPausedVersion() == pauseVersionAtRestore
                                                ) {
                                                    restored.optBoolean("clipboard_paused", false)
                                                } else {
                                                    Core.settings(context).optBoolean("clipboard_paused", false)
                                                }
                                            merged.put("clipboard_paused", preservedPaused)
                                        },
                                        done = { saved ->
                                            busy = false
                                            onSettingsChanged()
                                            onNotice(
                                                saved.fold(
                                                    { "已恢复 ${result.optInt("snapshots_applied")} 项" },
                                                    { it.message.orEmpty() },
                                                )
                                            )
                                        },
                                    )
                                }.onFailure {
                                    busy = false
                                    onNotice(it.message.orEmpty())
                                }
                            }
                        }
                    },
                )
                GlassButton(
                    "用量",
                    style = GlassButtonStyle.Ghost,
                    enabled = !busy && !offline,
                    onClick = {
                        runWithCloudSaved {
                            Core.call(context, "storage", background = true) { r ->
                                busy = false
                                r.onSuccess {
                                    val v = it as JSONObject
                                    storageUsage =
                                        Triple(
                                            v.optLong("lexicon"),
                                            v.optLong("clipboard"),
                                            v.optLong("filebox"),
                                        )
                                    onNotice("已刷新云端用量")
                                }.onFailure { onNotice(it.message.orEmpty()) }
                            }
                        }
                    },
                )
            }
        }

        // LAN Direct Clipboard Friends (explicitly preserved!)
        GlassPanel {
            GlassSectionHeader("局域网剪贴板直连（Friends）", "自动发现受限时，填写固定设备地址实现毫秒级直连")
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                GlassTextField(
                    value = friendsText,
                    onValueChange = {
                        friendsText = it
                        dirty = true
                    },
                    label = "固定直连地址（逗号或换行分隔）",
                    placeholder = "192.168.1.10:53317",
                    singleLine = false,
                    minLines = 2,
                )
                GlassTextField(
                    value = portText,
                    onValueChange = {
                        portText = it
                        dirty = true
                    },
                    label = "固定监听端口",
                    placeholder = "53317",
                )
            }
        }

        GlassSaveBar(
            visible = dirty,
            text = "网络与同步凭据尚未保存",
            onSave = { saveAllFields() },
        )
    }
}
