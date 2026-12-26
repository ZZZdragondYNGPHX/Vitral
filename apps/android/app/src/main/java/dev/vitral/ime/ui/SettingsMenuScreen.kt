package dev.vitral.ime.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.Image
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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.R
import dev.vitral.ime.core.Core
import dev.vitral.ime.theme.VitralTokens as T

@Composable
fun SettingsMenuScreen(
    settingsRevision: Int,
    imeEnabled: Boolean,
    imeDefault: Boolean,
    onRefreshImeStatus: () -> Unit,
    onNavigate: (AppRoute) -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    var sandboxVisible by remember { mutableStateOf(false) }
    var sandboxText by remember { mutableStateOf("") }

    val cfg = remember(settingsRevision) { Core.settings(context) }
    val flypy = cfg.optString("schema", "double_pinyin_flypy") == "double_pinyin_flypy"
    val openccLabel =
        when (cfg.optString("opencc_mode", "simplified")) {
            "traditional" -> "繁體"
            "taiwan_standard" -> "臺灣正體"
            "hong_kong" -> "香港"
            else -> "简体"
        }
    val fontSize = cfg.optInt("candidate_font_px", T.Typography.candidateFontSizeDefaultPx)
    val themeLabel =
        when (cfg.optString("theme", "system")) {
            "dark" -> "深色晶透"
            "light" -> "浅色冰晶"
            else -> "跟随系统"
        }
    val heightLabel =
        when (cfg.optString("mobile_keyboard_height", "standard")) {
            "compact" -> "紧凑"
            "comfort" -> "舒适"
            else -> "标准"
        }
    val offline = cfg.optBoolean("pure_offline", false)
    val cloudConfigured = isWebDavConfigured(cfg)
    val aiPreferLocal = cfg.optBoolean("ai_prefer_local", true)
    val clipCap = cfg.optInt("clipboard_ring_capacity", 50)
    val clipPaused = cfg.optBoolean("clipboard_paused", false)

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 112.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // Brand Header
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 2.dp, vertical = 2.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(11.dp),
            ) {
                Image(
                    painter = painterResource(id = R.drawable.vitral),
                    contentDescription = "Vitral",
                    modifier =
                        Modifier.size(36.dp)
                            .clip(RoundedCornerShape(11.dp))
                            .border(1.dp, g.borderTop, RoundedCornerShape(11.dp)),
                )
                Column {
                    Text(
                        "Vitral 设置",
                        fontSize = 19.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = (-0.4).sp,
                        color = g.textPrimary,
                    )
                    Text(
                        "按主题分类，每页专注一件事",
                        fontSize = 11.5.sp,
                        color = g.textSecondary,
                    )
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (offline) {
                    GlassPillBadge("纯离线", g.warning, g.warningSoft)
                }
                if (imeDefault) {
                    GlassPillBadge(
                        if (sandboxVisible) "收起试打" else "试打",
                        g.accentText,
                        g.accentSoft,
                        Modifier.clickable { sandboxVisible = !sandboxVisible },
                    )
                }
            }
        }

        // Conditional 2-step IME activation banner
        ImeActivationBanner(
            context = context,
            imeEnabled = imeEnabled,
            imeDefault = imeDefault,
            onRefreshStatus = onRefreshImeStatus,
            onNotice = onNotice,
        )

        AnimatedVisibility(visible = sandboxVisible) {
            GlassPanel(tinted = true, padding = PaddingValues(14.dp)) {
                GlassTextField(
                    value = sandboxText,
                    onValueChange = { sandboxText = it },
                    label = "实时试打区",
                    placeholder = "点此唤起 Vitral 键盘，体验双拼、手写与候选字号…",
                    singleLine = false,
                    minLines = 2,
                )
            }
        }

        // Group 1: Keyboard & Input
        GlassPanel(padding = PaddingValues(horizontal = 16.dp, vertical = 14.dp)) {
            GroupTitle("键盘与输入")
            GlassSettingRow(
                icon = SettingRowIcon.KEYBOARD,
                title = "输入方案与纠错",
                summary = "${if (flypy) "小鹤双拼" else "雾凇全拼"} · 模糊音与纠错 · $openccLabel",
                showDivider = false,
                onClick = { onNavigate(AppRoute.InputScheme) },
            )
            GlassSettingRow(
                icon = SettingRowIcon.APPEARANCE,
                title = "外观与键位手感",
                summary = "${fontSize} px · $themeLabel · ${heightLabel}高度",
                onClick = { onNavigate(AppRoute.AppearanceFeel) },
            )
            GlassSettingRow(
                icon = SettingRowIcon.SHORTCUTS,
                title = "快捷键与功能输入码",
                summary = "实体按键组合与字母功能码",
                onClick = { onNavigate(AppRoute.Shortcuts) },
            )
        }

        // Group 2: Intelligence & Data
        GlassPanel(padding = PaddingValues(horizontal = 16.dp, vertical = 14.dp)) {
            GroupTitle("智能与数据")
            GlassSettingRow(
                icon = SettingRowIcon.LEXICON,
                title = "词库与个人记忆",
                summary = "词库直导 · 懂你引擎 · 术语记忆与画像",
                showDivider = false,
                onClick = { onNavigate(AppRoute.LexiconMemory) },
            )
            GlassSettingRow(
                icon = SettingRowIcon.MODELS,
                title = "本机模型中心",
                summary = "语法 · 手写 · 语音 · 端侧 Qwen3 离线管理",
                onClick = { onNavigate(AppRoute.ModelCenter()) },
            )
            GlassSettingRow(
                icon = SettingRowIcon.WORKBENCH,
                title = "离线录音与 AI 工作台",
                summary = "语音听写 · 翻译 · 润色 · 摘要",
                onClick = { onNavigate(AppRoute.AiWorkbench) },
            )
            GlassSettingRow(
                icon = SettingRowIcon.AI_PRIVACY,
                title = "AI 服务与隐私审计",
                summary = if (aiPreferLocal) "优先本机 Qwen3 · 远端配置与外发审计" else "远端 API 优先 · 语音规整与审计",
                onClick = { onNavigate(AppRoute.AiPrivacy) },
            )
        }

        // Group 3: Cloud Sync & Continuum
        GlassPanel(padding = PaddingValues(horizontal = 16.dp, vertical = 14.dp)) {
            GroupTitle("云同步与协同")
            GlassSettingRow(
                icon = SettingRowIcon.SYNC_NETWORK,
                title = "同步与网络",
                summary =
                    when {
                        offline -> "纯离线模式已阻断网络"
                        cloudConfigured -> "WebDAV 已配置 · 局域网直连 Friends"
                        else -> "未配置 WebDAV · 可用局域网直连"
                    },
                showDivider = false,
                onClick = { onNavigate(AppRoute.SyncNetwork) },
            )
            GlassSettingRow(
                icon = SettingRowIcon.CLIPBOARD_POLICY,
                title = "剪贴板策略",
                summary = "上限 $clipCap 条 · ${if (clipPaused) "同步已暂停" else "同步运行中"}",
                onClick = { onNavigate(AppRoute.ClipboardPolicy) },
            )
            GlassSettingRow(
                icon = SettingRowIcon.CONTINUUM,
                title = "协同输到电脑",
                summary = if (offline) "纯离线模式下暂停协同" else "Continuum · 无线麦、手写板与草稿接力",
                onClick = { onNavigate(AppRoute.Continuum) },
            )
        }
    }
}

@Composable
private fun GroupTitle(title: String) {
    val g = LocalGlass.current
    Text(
        title,
        fontSize = 12.sp,
        fontWeight = FontWeight.SemiBold,
        color = g.accentText,
        modifier = Modifier.padding(bottom = 4.dp),
    )
}
