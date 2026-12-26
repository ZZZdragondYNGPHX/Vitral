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
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.theme.VitralTokens as T
import dev.vitral.ime.ui.*
import kotlin.math.roundToInt

@Composable
fun AppearanceFeelScreen(
    onBack: () -> Unit,
    onThemeChanged: (String) -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val initial = remember { loadSettingsWithDefaults(context) }

    val flypy = remember {
        initial.optString("schema", "double_pinyin_flypy") == "double_pinyin_flypy"
    }
    var size by remember {
        mutableFloatStateOf(
            initial.optInt("candidate_font_px", T.Typography.candidateFontSizeDefaultPx).toFloat()
        )
    }
    var activePreviewIdx by remember { mutableIntStateOf(0) }
    var themeMode by remember { mutableStateOf(initial.optString("theme", "system")) }
    var sublabelMode by remember { mutableStateOf(initial.optString("mobile_sublabel_mode", "dual")) }
    var hapticStrength by remember { mutableStateOf(initial.optString("mobile_haptic_strength", "medium")) }
    var keyboardHeight by remember { mutableStateOf(initial.optString("mobile_keyboard_height", "standard")) }
    var aeviouHand by remember { mutableStateOf(initial.optString("mobile_aeviou_hand", "right")) }

    fun save(feedback: String? = null) {
        saveSettingsPatch(
            context = context,
            patch = {
                put("candidate_font_px", size.roundToInt())
                put("theme", themeMode)
                put("mobile_sublabel_mode", sublabelMode)
                put("mobile_haptic_strength", hapticStrength)
                put("mobile_keyboard_height", keyboardHeight)
                put("mobile_aeviou_hand", aeviouHand)
            },
            feedback = feedback,
            onNotice = onNotice,
            onSaved = onSettingsChanged,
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
        GlassTopBar(title = "外观与键位手感", subtitle = "字号、晶透主题与触感反馈", onBack = onBack)

        // Liquid Glass Live Preview Stage
        GlassPanel(tinted = true, padding = PaddingValues(16.dp)) {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("候选面板实时预览", fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold, color = g.accentText)
                Text("${size.roundToInt()} px · 点击体验高亮", fontSize = 11.5.sp, color = g.textSecondary)
            }
            Spacer(Modifier.height(14.dp))
            Column(
                Modifier.fillMaxWidth(),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(
                    Modifier.clip(RoundedCornerShape(8.dp))
                        .background(g.elevated)
                        .border(1.dp, g.hairline, RoundedCornerShape(8.dp))
                        .padding(horizontal = 10.dp, vertical = 3.dp)
                ) {
                    Text(
                        if (flypy) "jr" else "jin'ri",
                        fontFamily = FontFamily.Monospace,
                        fontSize = 12.5.sp,
                        color = g.textPrimary,
                    )
                }
                Row(
                    Modifier.shadow(if (g.dark) 12.dp else 8.dp, RoundedCornerShape(16.dp))
                        .clip(RoundedCornerShape(16.dp))
                        .background(if (g.dark) T.Dark.surfacePopover else T.Light.surfacePopover)
                        .border(
                            1.dp,
                            Brush.verticalGradient(listOf(g.borderTop, g.borderBottom)),
                            RoundedCornerShape(16.dp),
                        )
                        .padding(horizontal = 8.dp, vertical = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    listOf("今日", "近日", "尽日", "金日").forEachIndexed { idx, w ->
                        val active = idx == activePreviewIdx
                        Box(
                            Modifier.clip(RoundedCornerShape(10.dp))
                                .background(if (active) g.accentSoft else Color.Transparent)
                                .border(
                                    1.dp,
                                    if (active) g.accentBorder else Color.Transparent,
                                    RoundedCornerShape(10.dp),
                                )
                                .clickable { activePreviewIdx = idx }
                                .padding(horizontal = 10.dp, vertical = 4.dp)
                        ) {
                            Text(
                                w,
                                fontSize = size.sp,
                                fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                                color = if (active) g.accentText else g.textPrimary,
                            )
                        }
                    }
                }
            }
            Spacer(Modifier.height(14.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("候选字号", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
                GlassPresetChips(
                    presets = listOf(14, 16, 18),
                    current = size.roundToInt(),
                    onSelect = {
                        size = it.toFloat()
                        save("字号已调整为 $it px")
                    },
                )
            }
            Spacer(Modifier.height(4.dp))
            GlassSlider(
                value = size,
                valueRange =
                    T.Typography.candidateFontSizeMinPx.toFloat()..T
                        .Typography
                        .candidateFontSizeMaxPx
                        .toFloat(),
                onValueChange = { size = it },
                onValueChangeFinished = { save("字号已保存") },
                contentDesc = "候选字号",
            )
        }

        GlassPanel {
            GlassSectionHeader("主题与键位手感")

            Text("晶透主题", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf("system" to "跟随系统", "dark" to "深色晶透", "light" to "浅色冰晶"),
                selected = themeMode,
                onSelect = {
                    themeMode = it
                    onThemeChanged(it)
                    save("主题已切换")
                },
            )

            Spacer(Modifier.height(14.dp))
            Text("键帽副标风格", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf("dual" to "对角双副标", "symbols" to "仅上滑符号", "clean" to "纯净无副标"),
                selected = sublabelMode,
                onSelect = {
                    sublabelMode = it
                    save("键帽样式已更新")
                },
            )

            Spacer(Modifier.height(14.dp))
            Text("按键震动反馈", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf("off" to "关闭", "light" to "轻柔", "medium" to "标准", "strong" to "强劲"),
                selected = hapticStrength,
                onSelect = {
                    hapticStrength = it
                    save("震动反馈已更新")
                },
            )

            Spacer(Modifier.height(14.dp))
            Text("键盘停靠高度", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf("compact" to "紧凑", "standard" to "标准", "comfort" to "舒适"),
                selected = keyboardHeight,
                onSelect = {
                    keyboardHeight = it
                    save("键盘高度已更新")
                },
            )

            Spacer(Modifier.height(14.dp))
            Text("蜂窝键位持握习惯", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Text(
                "自动避开对应拇指视线，优化实验性蜂窝键盘的边距与花瓣展开方向",
                fontSize = 11.5.sp,
                color = g.textSecondary,
            )
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf("right" to "右手模式", "left" to "左手模式"),
                selected = aeviouHand,
                onSelect = {
                    aeviouHand = it
                    save(if (it == "left") "蜂窝键盘已切换为左手模式" else "蜂窝键盘已切换为右手模式")
                },
            )
        }
    }
}
