package dev.vitral.ime.ui

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.PersistableBundle
import androidx.compose.foundation.Image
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
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.CLIPBOARD_COPY_MARKER
import dev.vitral.ime.ClipboardFileProvider
import dev.vitral.ime.ClipboardItemSnapshot
import dev.vitral.ime.canEditClipboardShortcut
import dev.vitral.ime.clipboardPreviewText
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import dev.vitral.ime.filebox.formatFileSize
import dev.vitral.ime.filterClipboardItems
import dev.vitral.ime.normalizeShortcutCode
import dev.vitral.ime.parseClipboardRing
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject

@Composable
fun ClipboardScreen(
    settingsRevision: Int,
    onOpenPolicy: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()

    var items by remember { mutableStateOf<List<ClipboardItemSnapshot>>(emptyList()) }
    var searchQuery by remember { mutableStateOf("") }
    var filterPreset by remember { mutableStateOf("all") }
    var paused by remember(settingsRevision) {
        mutableStateOf(Core.settings(context).optBoolean("clipboard_paused", false))
    }
    var loading by remember { mutableStateOf(false) }
    var fetchingBlobShas by remember { mutableStateOf<Set<String>>(emptySet()) }
    var editingShortcutId by remember { mutableStateOf<String?>(null) }
    var editingShortcutDraft by remember { mutableStateOf("") }

    fun refreshState(silent: Boolean = true) {
        paused = Core.settings(context).optBoolean("clipboard_paused", paused)
        loading = true
        Core.call(context, "clipboard-state", background = true) { res ->
            loading = false
            res.onSuccess { raw ->
                val obj = raw as? JSONObject ?: return@onSuccess
                items = parseClipboardRing(obj)
                if (!silent) onNotice("剪贴板已刷新")
            }.onFailure { err ->
                if (!silent) onNotice(err.message.orEmpty().ifBlank { "读取剪贴板失败" })
            }
        }
    }

    LaunchedEffect(settingsRevision) {
        refreshState(silent = true)
    }

    val filtered = remember(items, searchQuery, filterPreset) {
        filterClipboardItems(items, searchQuery, filterPreset)
    }
    val pinnedItems = remember(filtered) { filtered.filter { it.pinned } }
    val recentItems = remember(filtered) { filtered.filter { !it.pinned } }

    fun copyItem(item: ClipboardItemSnapshot) {
        val cm = context.getSystemService(ClipboardManager::class.java)
        if (item.kind == "image") {
            val sha = item.sha256
            if (sha.isNullOrBlank() || ClipboardFileProvider.imageFile(context, sha) == null) {
                onNotice("请先点击「拉取原图」后再复制")
                return
            }
            val uri = ClipboardFileProvider.imageUri(context, sha)
            val clip =
                ClipData(
                    ClipDescription(
                        item.sourceName ?: "Vitral 图片",
                        arrayOf("image/png"),
                    ).apply {
                        extras = PersistableBundle().apply { putString(CLIPBOARD_COPY_MARKER, item.id) }
                    },
                    ClipData.Item(uri),
                )
            cm.setPrimaryClip(clip)
            onNotice("已复制图片到系统剪贴板")
        } else {
            val clip =
                ClipData.newPlainText("Vitral", item.content).apply {
                    description.extras =
                        PersistableBundle().apply { putString(CLIPBOARD_COPY_MARKER, item.id) }
                }
            cm.setPrimaryClip(clip)
            onNotice("已复制到系统剪贴板")
        }
    }

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 112.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        GlassTopBar(
            title = "剪贴板",
            subtitle = if (paused) "采集与同步已暂停 · 历史记录仍可用" else "跨端加密剪贴板历史",
            trailing = {
                GlassButton(
                    text = if (paused) "恢复同步" else "暂停同步",
                    style = if (paused) GlassButtonStyle.AccentSoft else GlassButtonStyle.Ghost,
                    compact = true,
                    onClick = {
                        val next = !paused
                        paused = next
                        saveSettingsPatch(
                            context = context,
                            patch = { put("clipboard_paused", next) },
                            updateClipboardPaused = true,
                            feedback = if (next) "剪贴板同步已暂停" else "剪贴板同步已恢复",
                            onNotice = onNotice,
                        )
                    },
                )
                GlassButton(
                    text = "⚙",
                    style = GlassButtonStyle.Ghost,
                    compact = true,
                    onClick = onOpenPolicy,
                )
            },
        )

        // Search & Filter Capsule Card
        GlassPanel(padding = PaddingValues(14.dp)) {
            GlassTextField(
                value = searchQuery,
                onValueChange = { searchQuery = it },
                label = "",
                placeholder = "搜索文字、简码或图片识别文字…",
            )
            Spacer(Modifier.height(10.dp))
            GlassSegmentedControl(
                options =
                    listOf(
                        "all" to "全部",
                        "pinned" to "置顶",
                        "images" to "图片",
                        "links" to "链接",
                    ),
                selected = filterPreset,
                onSelect = { filterPreset = it },
            )
            Spacer(Modifier.height(10.dp))
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "共 ${filtered.size} 条（置顶 ${pinnedItems.size}）",
                    fontSize = 12.sp,
                    color = g.textSecondary,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    GlassButton(
                        text = if (loading) "刷新中" else "刷新",
                        style = GlassButtonStyle.Ghost,
                        compact = true,
                        enabled = !loading,
                        onClick = { refreshState(silent = false) },
                    )
                    GlassButton(
                        text = "清空未置顶",
                        style = GlassButtonStyle.DangerGhost,
                        compact = true,
                        enabled = items.any { !it.pinned },
                        onClick = {
                            Core.call(context, "clipboard-clear-unpinned", background = true) { res ->
                                res.onSuccess { raw ->
                                    (raw as? JSONObject)?.let { items = parseClipboardRing(it) }
                                    onNotice("已清空未置顶记录")
                                }.onFailure { onNotice(it.message.orEmpty()) }
                            }
                        },
                    )
                }
            }
        }

        if (filtered.isEmpty()) {
            GlassPanel {
                Column(
                    Modifier.fillMaxWidth().padding(vertical = 18.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Text(
                        if (items.isEmpty()) "暂无剪贴板记录" else "没有匹配的剪贴板条目",
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = g.textPrimary,
                    )
                    Text(
                        if (items.isEmpty()) "在任意应用中复制内容，或通过系统分享「复制到 Vitral 剪贴板」即可同步"
                        else "请尝试更换筛选分类或搜索关键词",
                        fontSize = 12.sp,
                        color = g.textSecondary,
                    )
                }
            }
        }

        @Composable
        fun renderGroup(title: String, groupItems: List<ClipboardItemSnapshot>) {
            if (groupItems.isEmpty()) return
            GlassPanel {
                GlassSectionHeader(title, "点按内容即可复制")
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    groupItems.forEachIndexed { idx, item ->
                        if (idx > 0) GlassHairline()
                        val sha = item.sha256
                        val isFetching = sha != null && sha in fetchingBlobShas
                        ClipboardItemRow(
                            item = item,
                            fetchingImage = isFetching,
                            editingShortcut = editingShortcutId == item.id,
                            shortcutDraft = if (editingShortcutId == item.id) editingShortcutDraft else "",
                            onShortcutDraftChange = { editingShortcutDraft = normalizeShortcutCode(it) },
                            onCopy = { copyItem(item) },
                            onTogglePin = {
                                val cmd = if (item.pinned) "clipboard-unpin" else "clipboard-pin"
                                Core.call(context, cmd, json("id" to item.id), background = true) { res ->
                                    res.onSuccess { raw ->
                                        (raw as? JSONObject)?.let { items = parseClipboardRing(it) }
                                        if (editingShortcutId == item.id) editingShortcutId = null
                                        onNotice(if (item.pinned) "已取消置顶" else "已置顶收藏")
                                    }.onFailure { onNotice(it.message.orEmpty()) }
                                }
                            },
                            onStartEditShortcut = {
                                editingShortcutId = item.id
                                editingShortcutDraft = item.shortcutCode.orEmpty()
                            },
                            onSaveShortcut = {
                                val normalized = normalizeShortcutCode(editingShortcutDraft).ifEmpty { null }
                                Core.call(
                                    context,
                                    "clipboard-pin",
                                    json("id" to item.id, "shortcut_code" to normalized),
                                    background = true,
                                ) { res ->
                                    res.onSuccess { raw ->
                                        (raw as? JSONObject)?.let { items = parseClipboardRing(it) }
                                        editingShortcutId = null
                                        onNotice(if (normalized != null) "简码已设为 $normalized" else "已清除简码")
                                    }.onFailure { onNotice(it.message.orEmpty()) }
                                }
                            },
                            onCancelEditShortcut = { editingShortcutId = null },
                            onFetchImage = {
                                if (!sha.isNullOrBlank() && !isFetching) {
                                    fetchingBlobShas = fetchingBlobShas + sha
                                    Core.call(
                                        context,
                                        "clipboard-fetch-blob",
                                        json("sha256" to sha),
                                        background = true,
                                    ) { res ->
                                        fetchingBlobShas = fetchingBlobShas - sha
                                        res.onSuccess {
                                            refreshState(silent = true)
                                            onNotice("原图已下载到本地")
                                        }.onFailure {
                                            onNotice("拉取原图失败：${it.message.orEmpty()}")
                                        }
                                    }
                                }
                            },
                            onDelete = {
                                Core.call(
                                    context,
                                    "clipboard-delete",
                                    json("id" to item.id),
                                    background = true,
                                ) { res ->
                                    res.onSuccess { raw ->
                                        (raw as? JSONObject)?.let { items = parseClipboardRing(it) }
                                        if (editingShortcutId == item.id) editingShortcutId = null
                                        onNotice("已删除该条记录")
                                    }.onFailure { onNotice(it.message.orEmpty()) }
                                }
                            },
                        )
                    }
                }
            }
        }

        renderGroup("置顶收藏", pinnedItems)
        renderGroup("最近记录", recentItems)
    }
}

@Composable
private fun ClipboardItemRow(
    item: ClipboardItemSnapshot,
    fetchingImage: Boolean,
    editingShortcut: Boolean,
    shortcutDraft: String,
    onShortcutDraftChange: (String) -> Unit,
    onCopy: () -> Unit,
    onTogglePin: () -> Unit,
    onStartEditShortcut: () -> Unit,
    onSaveShortcut: () -> Unit,
    onCancelEditShortcut: () -> Unit,
    onFetchImage: () -> Unit,
    onDelete: () -> Unit,
) {
    val g = LocalGlass.current
    val isImage = item.kind == "image"
    val previewPath = item.thumbPath ?: item.blobPath
    var bitmap by remember(previewPath) { mutableStateOf<Bitmap?>(null) }

    LaunchedEffect(previewPath) {
        bitmap =
            if (!isImage || previewPath.isNullOrBlank()) null
            else withContext(Dispatchers.IO) {
                runCatching {
                    val f = File(previewPath)
                    if (f.isFile) BitmapFactory.decodeFile(f.absolutePath) else null
                }.getOrNull()
            }
    }

    Column(
        Modifier.fillMaxWidth().padding(vertical = 2.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            Modifier.fillMaxWidth()
                .clip(RoundedCornerShape(10.dp))
                .clickable(onClick = onCopy)
                .padding(vertical = 2.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.Top,
        ) {
            if (isImage && bitmap != null) {
                Image(
                    bitmap = bitmap!!.asImageBitmap(),
                    contentDescription = item.sourceName ?: "剪贴板图片",
                    contentScale = ContentScale.Crop,
                    modifier =
                        Modifier.size(60.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .border(1.dp, g.hairline, RoundedCornerShape(10.dp)),
                )
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                if (isImage) {
                    val title = item.sourceName?.takeIf { it.isNotBlank() } ?: "图片"
                    Text(
                        title,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.Medium,
                        color = g.textPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    val meta =
                        buildList {
                            if (item.width > 0 && item.height > 0) add("${item.width}×${item.height}")
                            if (item.byteLen > 0L) add(formatFileSize(item.byteLen))
                            if (item.blobPath == null) add("仅云端缩略图")
                        }.joinToString(" · ")
                    if (meta.isNotEmpty()) {
                        Text(meta, fontSize = 11.5.sp, color = g.textSecondary)
                    }
                    if (!item.ocrText.isNullOrBlank()) {
                        Text(
                            clipboardPreviewText(item.ocrText, 90),
                            fontSize = 12.sp,
                            color = g.textSecondary,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                } else {
                    Text(
                        clipboardPreviewText(item.content, 200),
                        fontSize = 13.5.sp,
                        lineHeight = 19.sp,
                        color = g.textPrimary,
                        maxLines = 3,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (item.pinned) {
                        GlassPillBadge("置顶", g.accentText, g.accentSoft)
                    }
                    if (!item.shortcutCode.isNullOrBlank()) {
                        GlassPillBadge("简码: ${item.shortcutCode}", g.success, g.successSoft)
                    }
                    if (!item.sourceDevice.isNullOrBlank()) {
                        Text(
                            item.sourceDevice,
                            fontSize = 11.sp,
                            color = g.textSecondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
        }

        if (editingShortcut) {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                GlassTextField(
                    value = shortcutDraft,
                    onValueChange = onShortcutDraftChange,
                    label = "",
                    placeholder = "纯英文字母简码（留空清除）",
                    modifier = Modifier.weight(1f),
                )
                GlassButton("保存", style = GlassButtonStyle.Primary, compact = true, onClick = onSaveShortcut)
                GlassButton("取消", style = GlassButtonStyle.Ghost, compact = true, onClick = onCancelEditShortcut)
            }
        }

        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            GlassButton("复制", style = GlassButtonStyle.AccentSoft, compact = true, onClick = onCopy)
            GlassButton(
                if (item.pinned) "取消置顶" else "置顶",
                style = GlassButtonStyle.Ghost,
                compact = true,
                onClick = onTogglePin,
            )
            if (canEditClipboardShortcut(item)) {
                GlassButton(
                    if (item.shortcutCode.isNullOrBlank()) "简码" else "改简码",
                    style = GlassButtonStyle.Ghost,
                    compact = true,
                    onClick = onStartEditShortcut,
                )
            }
            if (isImage && item.blobPath == null && !item.sha256.isNullOrBlank()) {
                GlassButton(
                    if (fetchingImage) "拉取中…" else "拉原图",
                    style = GlassButtonStyle.AccentSoft,
                    compact = true,
                    enabled = !fetchingImage,
                    onClick = onFetchImage,
                )
            }
            Spacer(Modifier.weight(1f))
            GlassButton("删除", style = GlassButtonStyle.DangerGhost, compact = true, onClick = onDelete)
        }
    }
}
