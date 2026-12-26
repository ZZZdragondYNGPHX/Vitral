package dev.vitral.ime.ui

import android.os.Build
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.LinearProgressIndicator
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
import dev.vitral.ime.filebox.*

@Composable
fun FileBoxScreen(
    settingsRevision: Int,
    notificationPermissionRev: Int,
    onRequestNotificationPermission: () -> Unit,
    onPickUploadFiles: () -> Unit,
    onOpenSyncSettings: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val scrollState = rememberScrollState()

    val cfg = remember(settingsRevision) { Core.settings(context) }
    val pureOffline = cfg.optBoolean("pure_offline", false)
    val cloudConfigured = isWebDavConfigured(cfg)

    var notifPromptDismissed by remember {
        mutableStateOf(FileBoxNotifier.isNotificationPromptDismissed(context))
    }
    val hasNotifPermission =
        remember(notificationPermissionRev) { FileBoxNotifier.hasNotificationPermission(context) }
    val showNotifGuide =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !hasNotifPermission &&
            !notifPromptDismissed &&
            cloudConfigured &&
            !pureOffline

    var confirmDeleteId by remember { mutableStateOf<String?>(null) }

    val items = FileBoxTransferManager.items
    val tasks = FileBoxTransferManager.tasks
    val refreshing = FileBoxTransferManager.refreshing
    val cancellingTaskIds = FileBoxTransferManager.cancellingTaskIds
    val deletingIds = FileBoxTransferManager.deletingIds
    val visibleTasks = remember(tasks) { selectVisibleFileBoxTasks(tasks) }
    val activeDownloadIds =
        remember(tasks) {
            tasks.asSequence().filter { it.isRunning && it.isDownload }.map { it.id }.toSet()
        }

    LaunchedEffect(settingsRevision) {
        FileBoxTransferManager.loadList(context)
        FileBoxTransferManager.syncStatusOnce(context, onNotice)
        if (!pureOffline && cloudConfigured) {
            FileBoxTransferManager.refresh(context, silent = true)
        }
    }

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 112.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        GlassTopBar(
            title = "文件盒",
            subtitle = "跨端随手传 · 按需下载到 Download/Vitral",
            trailing = {
                when {
                    pureOffline ->
                        GlassPillBadge("纯离线", g.warning, g.warningSoft)
                    !cloudConfigured ->
                        GlassPillBadge(
                            "未配置 · 去配置",
                            g.warning,
                            g.warningSoft,
                            Modifier.clickable { onOpenSyncSettings() },
                        )
                    else ->
                        GlassPillBadge("已连接", g.success, g.successSoft)
                }
                GlassButton(
                    text = if (refreshing) "刷新中" else "刷新",
                    style = GlassButtonStyle.Ghost,
                    compact = true,
                    enabled = !refreshing && !pureOffline && cloudConfigured,
                    onClick = { FileBoxTransferManager.refresh(context, silent = false, onNotice = onNotice) },
                )
            },
        )

        // Dismissible soft-glow notification guide on Android 13+
        if (showNotifGuide) {
            GlassPanel(tinted = true, padding = PaddingValues(14.dp)) {
                Text(
                    "开启通知，其他设备传文件时第一时间提醒",
                    fontSize = 13.sp,
                    fontWeight = FontWeight.Medium,
                    color = g.textPrimary,
                )
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    GlassButton(
                        text = "开启",
                        style = GlassButtonStyle.AccentSoft,
                        compact = true,
                        onClick = onRequestNotificationPermission,
                    )
                    GlassButton(
                        text = "暂不",
                        style = GlassButtonStyle.Ghost,
                        compact = true,
                        onClick = {
                            FileBoxNotifier.dismissNotificationPrompt(context)
                            notifPromptDismissed = true
                        },
                    )
                }
            }
        }

        // Primary Upload Action Card
        GlassPanel(tinted = true, padding = PaddingValues(16.dp)) {
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f).padding(end = 12.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    Text(
                        "上传到文件盒",
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = g.textPrimary,
                    )
                    Text(
                        if (!cloudConfigured) "配置 WebDAV 后即可多端随手互传（单文件上限 8 GiB）"
                        else "支持多选文件，也可从系统分享菜单直选「传到 Vitral 文件盒」",
                        fontSize = 12.sp,
                        lineHeight = 17.sp,
                        color = g.textSecondary,
                    )
                }
                if (!cloudConfigured) {
                    GlassButton(
                        text = "去配置",
                        style = GlassButtonStyle.Primary,
                        onClick = onOpenSyncSettings,
                    )
                } else {
                    GlassButton(
                        text = "上传文件",
                        style = GlassButtonStyle.Primary,
                        enabled = !pureOffline,
                        onClick = onPickUploadFiles,
                    )
                }
            }

            if (visibleTasks.isNotEmpty()) {
                Spacer(Modifier.height(14.dp))
                GlassHairline()
                Spacer(Modifier.height(10.dp))
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    visibleTasks.forEach { task ->
                        FileBoxTaskRow(
                            task = task,
                            cancelling = task.taskId in cancellingTaskIds,
                            onCancel = { FileBoxTransferManager.cancelTask(context, task.taskId, onNotice) },
                        )
                    }
                }
            }
        }

        // File Stream
        if (items.isEmpty()) {
            GlassPanel {
                Column(
                    Modifier.fillMaxWidth().padding(vertical = 18.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        when {
                            pureOffline -> "纯离线模式已开启"
                            !cloudConfigured -> "尚未配置私有云存储"
                            refreshing -> "正在同步文件盒…"
                            else -> "文件盒还是空的"
                        },
                        fontSize = 14.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = g.textPrimary,
                    )
                    Text(
                        when {
                            pureOffline -> "恢复网络连接后可上传或下载云端文件"
                            !cloudConfigured -> "前往「设置 → 同步与网络」配置 Koofr WebDAV 后即可使用"
                            else -> "点击上方「上传文件」或从其他设备上传，点击条目按需下载"
                        },
                        fontSize = 12.sp,
                        color = g.textSecondary,
                    )
                }
            }
        } else {
            GlassPanel {
                GlassSectionHeader(
                    "云端文件流",
                    "共 ${items.size} 个文件 · 点击按需下载至本机 Download/Vitral",
                )
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    items.forEachIndexed { idx, item ->
                        if (idx > 0) GlassHairline()
                        val downloaded = !item.localUri.isNullOrBlank()
                        val downloading = item.id in activeDownloadIds
                        val deleting = item.id in deletingIds
                        val confirmingDelete = confirmDeleteId == item.id
                        FileBoxItemRow(
                            item = item,
                            downloaded = downloaded,
                            downloading = downloading,
                            deleting = deleting,
                            confirmingDelete = confirmingDelete,
                            pureOffline = pureOffline,
                            onDownload = {
                                confirmDeleteId = null
                                FileBoxTransferManager.downloadItem(context, item, onNotice)
                            },
                            onOpen = {
                                confirmDeleteId = null
                                FileBoxTransferManager.openLocalFile(context, item, onNotice)
                            },
                            onShare = {
                                confirmDeleteId = null
                                FileBoxTransferManager.shareLocalFile(context, item, onNotice)
                            },
                            onDelete = {
                                if (!confirmingDelete) {
                                    confirmDeleteId = item.id
                                    onNotice(
                                        if (downloaded) "再次点击确认删除云端副本（不会删除本机文件）"
                                        else "再次点击确认删除云端文件「${item.fileName}」"
                                    )
                                } else {
                                    confirmDeleteId = null
                                    FileBoxTransferManager.deleteCloudItem(context, item, onNotice)
                                }
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun FileBoxTaskRow(
    task: FileBoxTransferTask,
    cancelling: Boolean,
    onCancel: () -> Unit,
) {
    val g = LocalGlass.current
    val dirLabel = if (task.isDownload) "下载" else "上传"
    val progress = task.progressFraction
    val barColor =
        when (task.state) {
            "completed" -> g.success
            "failed" -> g.danger
            "cancelled" -> g.warning
            else -> g.accent
        }
    Column(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(g.elevated)
            .border(1.dp, g.hairline, RoundedCornerShape(12.dp))
            .padding(horizontal = 12.dp, vertical = 9.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "$dirLabel · ${task.fileName.ifBlank { "文件传输" }}",
                fontSize = 13.sp,
                fontWeight = FontWeight.Medium,
                color = g.textPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (task.isRunning) {
                GlassButton(
                    text = if (cancelling) "取消中" else "取消",
                    style = GlassButtonStyle.DangerGhost,
                    compact = true,
                    enabled = !cancelling,
                    onClick = onCancel,
                )
            } else if (task.state == "failed") {
                GlassPillBadge("失败", g.danger, g.dangerSoft)
            }
        }
        if (task.isRunning && progress == null) {
            LinearProgressIndicator(
                modifier = Modifier.fillMaxWidth().height(5.dp).clip(CircleShape),
                color = barColor,
                trackColor = g.fieldBg,
            )
        } else {
            LinearProgressIndicator(
                progress = { (progress ?: 0f).coerceIn(0f, 1f) },
                modifier = Modifier.fillMaxWidth().height(5.dp).clip(CircleShape),
                color = barColor,
                trackColor = g.fieldBg,
                gapSize = 0.dp,
                drawStopIndicator = {},
            )
        }
        val detail =
            when {
                task.state == "failed" && !task.error.isNullOrBlank() ->
                    "失败：${summarizeNotice(task.error)}"
                task.bytesTotal > 0L ->
                    "${formatFileSize(task.bytesDone)} / ${formatFileSize(task.bytesTotal)}"
                else -> "准备传输…"
            }
        Text(
            detail,
            fontSize = 11.5.sp,
            fontFamily = FontFamily.Monospace,
            color = if (task.state == "failed") g.danger else g.textSecondary,
        )
    }
}

@Composable
private fun FileBoxItemRow(
    item: FileBoxItem,
    downloaded: Boolean,
    downloading: Boolean,
    deleting: Boolean,
    confirmingDelete: Boolean,
    pureOffline: Boolean,
    onDownload: () -> Unit,
    onOpen: () -> Unit,
    onShare: () -> Unit,
    onDelete: () -> Unit,
) {
    val g = LocalGlass.current
    val senderLabel =
        when {
            item.isOwn -> "本机上传"
            item.senderDeviceName.isNotBlank() -> "来自 ${item.senderDeviceName}"
            else -> "来自其他设备"
        }
    Column(
        Modifier.fillMaxWidth().padding(vertical = 2.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.Top,
        ) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    item.fileName,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Medium,
                    color = g.textPrimary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    "${formatFileSize(item.sizeBytes)} · ${formatFileBoxRelativeTime(item.createdAtMs)} · $senderLabel",
                    fontSize = 11.5.sp,
                    color = g.textSecondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (downloaded) {
                GlassPillBadge("已下载", g.success, g.successSoft)
            }
        }
        Row(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (downloaded) {
                GlassButton(
                    text = "打开",
                    style = GlassButtonStyle.AccentSoft,
                    compact = true,
                    onClick = onOpen,
                )
                GlassButton(
                    text = "分享",
                    style = GlassButtonStyle.Ghost,
                    compact = true,
                    onClick = onShare,
                )
                Spacer(Modifier.weight(1f))
                GlassButton(
                    text = if (confirmingDelete) "确认删云端" else "删云端",
                    style = GlassButtonStyle.DangerGhost,
                    compact = true,
                    enabled = !deleting && !pureOffline,
                    onClick = onDelete,
                )
            } else {
                GlassButton(
                    text = if (downloading) "下载中…" else "下载",
                    style = GlassButtonStyle.AccentSoft,
                    compact = true,
                    enabled = !downloading && !deleting && !pureOffline,
                    onClick = onDownload,
                )
                Spacer(Modifier.weight(1f))
                GlassButton(
                    text = if (confirmingDelete) "确认删除" else "删除",
                    style = GlassButtonStyle.DangerGhost,
                    compact = true,
                    enabled = !deleting && !downloading && !pureOffline,
                    onClick = onDelete,
                )
            }
        }
        if (confirmingDelete && downloaded) {
            Text(
                "仅删除云端文件，本机 Download/Vitral 中的副本不受影响",
                fontSize = 11.sp,
                color = g.warning,
            )
        }
    }
}
