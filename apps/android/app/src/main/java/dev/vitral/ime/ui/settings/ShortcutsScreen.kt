package dev.vitral.ime.ui.settings

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import dev.vitral.ime.ShortcutSettings
import dev.vitral.ime.ui.*

@Composable
fun ShortcutsScreen(
    onBack: () -> Unit,
    onSettingsChanged: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val scrollState = rememberScrollState()
    val localConfig = remember { loadSettingsWithDefaults(context) }
    var dirty by remember { mutableStateOf(false) }

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 36.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        GlassTopBar(title = "快捷键与功能输入码", subtitle = "实体按键组合与功能码", onBack = onBack)

        ShortcutSettings(
            config = localConfig,
            onDirty = { dirty = true },
            onNotice = onNotice,
        )

        GlassSaveBar(
            visible = dirty,
            text = "快捷键配置尚未保存",
            onSave = {
                val shortcuts = localConfig.optJSONArray("shortcuts")
                saveSettingsPatch(
                    context = context,
                    patch = {
                        if (shortcuts != null) put("shortcuts", shortcuts)
                    },
                    feedback = "快捷键配置已保存",
                    onNotice = onNotice,
                    onSaved = {
                        dirty = false
                        onSettingsChanged()
                    },
                )
            },
        )
    }
}
