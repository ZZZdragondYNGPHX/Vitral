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
import kotlin.math.roundToInt

@Composable
fun ClipboardPolicyScreen(
    settingsRevision: Int,
    onBack: () -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val initial = remember { loadSettingsWithDefaults(context) }

    var capacity by remember { mutableFloatStateOf(initial.optInt("clipboard_ring_capacity", 50).toFloat()) }
    var mediaQuotaMb by remember { mutableStateOf(initial.optString("clipboard_media_quota_mb", "200")) }
    var mediaTtlDays by remember { mutableStateOf(initial.optString("clipboard_media_ttl_days", "14")) }
    var cloudImgMaxMb by remember { mutableStateOf(initial.optString("clipboard_cloud_image_max_mb", "10")) }
    var respectSensitive by remember { mutableStateOf(initial.optBoolean("clipboard_respect_sensitive", false)) }
    var clipboardPaused by remember(settingsRevision) {
        mutableStateOf(Core.settings(context).optBoolean("clipboard_paused", false))
    }
    var dirty by remember { mutableStateOf(false) }

    fun saveQuotas() {
        saveSettingsPatch(
            context = context,
            patch = {
                put("clipboard_media_quota_mb", mediaQuotaMb.trim())
                put("clipboard_media_ttl_days", mediaTtlDays.trim())
                put("clipboard_cloud_image_max_mb", cloudImgMaxMb.trim())
            },
            feedback = "剪贴板媒体配额已保存",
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
        GlassTopBar(title = "剪贴板策略", subtitle = "容量上限、图片配额与隐私控制", onBack = onBack)

        GlassPanel {
            GlassSectionHeader(
                "历史容量与媒体配额",
                "置顶收藏不受环形上限淘汰，可绑定简码直出",
                trailing = { GlassPillBadge("${capacity.roundToInt()} 条", g.accentText, g.accentSoft) },
            )
            GlassSlider(
                value = capacity,
                valueRange = 20f..200f,
                onValueChange = { capacity = it },
                onValueChangeFinished = {
                    saveSettingsPatch(
                        context = context,
                        patch = { put("clipboard_ring_capacity", capacity.roundToInt()) },
                        feedback = "剪贴板上限已更新",
                        onNotice = onNotice,
                        onSaved = onSettingsChanged,
                    )
                },
                contentDesc = "历史容量",
            )
            Spacer(Modifier.height(10.dp))
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                GlassTextField(
                    value = mediaQuotaMb,
                    onValueChange = {
                        mediaQuotaMb = it
                        dirty = true
                    },
                    label = "图片媒体配额（MiB）",
                    placeholder = "200",
                )
                GlassTextField(
                    value = mediaTtlDays,
                    onValueChange = {
                        mediaTtlDays = it
                        dirty = true
                    },
                    label = "图片保留天数",
                    placeholder = "14",
                )
                GlassTextField(
                    value = cloudImgMaxMb,
                    onValueChange = {
                        cloudImgMaxMb = it
                        dirty = true
                    },
                    label = "云端图片自动下载上限（MiB）",
                    placeholder = "10",
                )
            }
            if (dirty) {
                Spacer(Modifier.height(10.dp))
                GlassSaveBar(
                    visible = true,
                    text = "配额参数尚未保存",
                    onSave = ::saveQuotas,
                )
            }
        }

        GlassPanel {
            GlassSectionHeader("隐私与采集控制")
            GlassToggleRow(
                "跳过敏感剪贴板",
                "默认全同步；开启后跳过系统标记的敏感内容",
                checked = respectSensitive,
                showDivider = false,
                onCheckedChange = { next ->
                    respectSensitive = next
                    saveSettingsPatch(
                        context = context,
                        patch = { put("clipboard_respect_sensitive", next) },
                        feedback = "剪贴板隐私设置已更新",
                        onNotice = onNotice,
                        onSaved = onSettingsChanged,
                    )
                },
            )
            GlassToggleRow(
                "暂停剪贴板同步",
                "暂停采集与同步，历史记录仍可使用",
                checked = clipboardPaused,
                onCheckedChange = { next ->
                    clipboardPaused = next
                    saveSettingsPatch(
                        context = context,
                        patch = { put("clipboard_paused", next) },
                        updateClipboardPaused = true,
                        feedback = if (next) "剪贴板同步已暂停" else "剪贴板同步已恢复",
                        onNotice = onNotice,
                        onSaved = onSettingsChanged,
                    )
                },
            )
        }

        GlassPanel(tinted = true) {
            GlassSectionHeader("Android 10+ 后台增强指南")
            Text(
                "由于系统限制后台读取剪贴板，在未呼出键盘时：\n" +
                    "1. 可将「Vitral 剪贴板同步」添加到系统下拉快捷磁贴，一键抓取当前剪贴板同步到电脑；\n" +
                    "2. 或在任意应用选中文字/图片后，点击系统分享 →「复制到 Vitral 剪贴板」。",
                fontSize = 12.5.sp,
                lineHeight = 19.sp,
                color = g.textSecondary,
            )
        }
    }
}
