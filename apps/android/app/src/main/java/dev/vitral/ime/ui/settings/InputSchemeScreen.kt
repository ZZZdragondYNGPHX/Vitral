package dev.vitral.ime.ui.settings

import android.view.inputmethod.InputMethodManager
import androidx.compose.foundation.background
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
import dev.vitral.ime.ui.*
import org.json.JSONArray

@Composable
fun InputSchemeScreen(
    onBack: () -> Unit,
    onRequestMicrophone: () -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()
    val initial = remember { loadSettingsWithDefaults(context) }

    var flypy by remember {
        mutableStateOf(initial.optString("schema", "double_pinyin_flypy") == "double_pinyin_flypy")
    }
    var fuzzyPinyin by remember { mutableStateOf(initial.optBoolean("fuzzy_pinyin", false)) }
    var fuzzyPairs by remember {
        val arr = initial.optJSONArray("fuzzy_pinyin_pairs")
        val set = LinkedHashSet<String>()
        if (arr != null) {
            for (i in 0 until arr.length()) {
                arr.optString(i).takeIf { it.isNotEmpty() }?.let(set::add)
            }
        }
        mutableStateOf(set.toSet())
    }
    var typoLevel by remember { mutableStateOf(initial.optString("typo_correction_level", "standard")) }
    var mobileBackspaceUndoCommit by remember {
        mutableStateOf(initial.optBoolean("mobile_backspace_undo_commit", false))
    }
    var mobileAutoCap by remember { mutableStateOf(initial.optBoolean("mobile_auto_cap", false)) }
    var quoteStyle by remember { mutableStateOf(initial.optString("quote_style", "curly")) }
    var autoMicroSpace by remember { mutableStateOf(initial.optBoolean("auto_micro_space", false)) }
    var openccMode by remember { mutableStateOf(initial.optString("opencc_mode", "simplified")) }

    fun save(feedback: String? = null) {
        saveSettingsPatch(
            context = context,
            patch = {
                put("schema", if (flypy) "double_pinyin_flypy" else "rime_ice")
                put("fuzzy_pinyin", fuzzyPinyin)
                put("fuzzy_pinyin_pairs", JSONArray(fuzzyPairs.toList()))
                put("typo_correction_level", typoLevel)
                put("mobile_backspace_undo_commit", mobileBackspaceUndoCommit)
                put("mobile_auto_cap", mobileAutoCap)
                put("quote_style", quoteStyle)
                put("auto_micro_space", autoMicroSpace)
                put("opencc_mode", openccMode)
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
        GlassTopBar(title = "输入方案与纠错", subtitle = "修改后即时生效", onBack = onBack)

        GlassPanel {
            GlassSectionHeader("拼音方案与容错")
            Text("拼音方案", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf(true to "小鹤双拼（4排）", false to "雾凇全拼（5排）"),
                selected = flypy,
                onSelect = {
                    flypy = it
                    save(if (it) "已切换小鹤双拼" else "已切换雾凇全拼")
                },
            )

            Spacer(Modifier.height(10.dp))
            GlassToggleRow(
                "模糊音容错（全拼 / 小鹤双拼）",
                "不勾选下方分组时默认全开，也可按个人口音只勾选需要的音对",
                checked = fuzzyPinyin,
                showDivider = false,
                onCheckedChange = {
                    fuzzyPinyin = it
                    save(if (it) "已开启模糊音容错" else "已关闭模糊音容错")
                },
            )
            if (fuzzyPinyin) {
                val allPairs =
                    listOf(
                        "zh_z" to "zh/z",
                        "ch_c" to "ch/c",
                        "sh_s" to "sh/s",
                        "n_l" to "n/l",
                        "f_h" to "f/h",
                        "an_ang" to "an/ang",
                        "en_eng" to "en/eng",
                        "in_ing" to "in/ing",
                    )
                Spacer(Modifier.height(6.dp))
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    allPairs.chunked(4).forEach { rowPairs ->
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            rowPairs.forEach { (id, labelText) ->
                                val active = id in fuzzyPairs
                                Box(
                                    modifier =
                                        Modifier.weight(1f)
                                            .clip(RoundedCornerShape(10.dp))
                                            .background(if (active) g.accentSoft else g.elevated)
                                            .clickable {
                                                fuzzyPairs = if (active) fuzzyPairs - id else fuzzyPairs + id
                                                save("模糊音分组已更新")
                                            }
                                            .padding(vertical = 7.dp),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Text(
                                        labelText,
                                        fontSize = 12.sp,
                                        fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                                        color = if (active) g.accentText else g.textSecondary,
                                    )
                                }
                            }
                        }
                    }
                }
            }

            Spacer(Modifier.height(14.dp))
            Text("拼写纠错强度", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Text(
                "自动纠正邻键误触、相邻字母打反、多按或少按键",
                fontSize = 11.5.sp,
                color = g.textSecondary,
            )
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options =
                    listOf(
                        "off" to "关闭",
                        "conservative" to "保守",
                        "standard" to "标准",
                        "aggressive" to "积极",
                    ),
                selected = typoLevel,
                onSelect = {
                    typoLevel = it
                    val name =
                        when (it) {
                            "off" -> "关闭"
                            "conservative" -> "保守"
                            "aggressive" -> "积极"
                            else -> "标准"
                        }
                    save("拼写纠错已设为$name")
                },
            )
        }

        GlassPanel {
            GlassSectionHeader("输入习惯与标点字形")
            GlassToggleRow(
                "退格键自动还原候选框",
                "关闭时按退格正常删除单字，选词后候选栏提供「↩ 重选」按需还原；开启后选词 5 秒内按退格直接还原原拼音",
                checked = mobileBackspaceUndoCommit,
                showDivider = false,
                onCheckedChange = {
                    mobileBackspaceUndoCommit = it
                    save(if (it) "已开启退格自动还原候选框" else "已关闭退格自动还原，保留候选栏重选")
                },
            )
            GlassToggleRow(
                "英文首字母自动大写",
                "关闭时英文输入默认保持小写，仅在手动按 Shift 时切换大写",
                checked = mobileAutoCap,
                onCheckedChange = {
                    mobileAutoCap = it
                    save(if (it) "已开启英文首字母自动大写" else "已关闭英文首字母自动大写")
                },
            )
            GlassToggleRow(
                "中英自动微空格",
                "在中英文混输切换边界自动插入半角空格（不影响网址直通）",
                checked = autoMicroSpace,
                onCheckedChange = {
                    autoMicroSpace = it
                    save(if (it) "已开启中英自动微空格" else "已关闭中英自动微空格")
                },
            )
            Spacer(Modifier.height(10.dp))
            Text("中文引号风格", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options = listOf("curly" to "弯引号（“”）", "corner" to "直角引号（「」）"),
                selected = quoteStyle,
                onSelect = {
                    quoteStyle = it
                    save(if (it == "corner") "已切换直角引号" else "已切换弯引号")
                },
            )
            Spacer(Modifier.height(14.dp))
            Text("输出字形（OpenCC）", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = g.textPrimary)
            Spacer(Modifier.height(6.dp))
            GlassSegmentedControl(
                options =
                    listOf(
                        "simplified" to "简体",
                        "traditional" to "繁體",
                        "taiwan_standard" to "臺灣正體",
                        "hong_kong" to "香港",
                    ),
                selected = openccMode,
                onSelect = {
                    openccMode = it
                    save("输出字形已更新")
                },
            )
        }

        GlassPanel {
            GlassSectionHeader("系统快捷入口")
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GlassButton(
                    text = "切换系统键盘",
                    style = GlassButtonStyle.AccentSoft,
                    modifier = Modifier.weight(1f),
                    onClick = {
                        context.getSystemService(InputMethodManager::class.java).showInputMethodPicker()
                    },
                )
                GlassButton(
                    text = "授权麦克风",
                    style = GlassButtonStyle.Ghost,
                    modifier = Modifier.weight(1f),
                    onClick = onRequestMicrophone,
                )
            }
        }
    }
}
