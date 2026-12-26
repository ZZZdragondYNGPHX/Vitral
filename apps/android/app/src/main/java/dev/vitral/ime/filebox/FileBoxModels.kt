package dev.vitral.ime.filebox

import java.util.Locale
import org.json.JSONObject

const val MAX_FILEBOX_FILE_BYTES: Long = 8L * 1024L * 1024L * 1024L

data class FileBoxItem(
    val id: String,
    val fileName: String,
    val sizeBytes: Long,
    val sha256: String,
    val senderDeviceId: String,
    val senderDeviceName: String,
    val createdAtMs: Long,
    val isOwn: Boolean,
    val localPath: String?,
    val localUri: String?,
) {
    val hasLocalCopy: Boolean
        get() = !localUri.isNullOrBlank() || !localPath.isNullOrBlank()
}

data class FileBoxTransferTask(
    val taskId: String,
    val id: String,
    val direction: String,
    val state: String,
    val fileName: String,
    val bytesDone: Long,
    val bytesTotal: Long,
    val errorCode: String?,
    val error: String?,
    val localPath: String?,
    val localUri: String?,
) {
    val isRunning: Boolean
        get() = state == "running"

    val isUpload: Boolean
        get() = direction == "upload"

    val isDownload: Boolean
        get() = direction == "download"

    val progressFraction: Float?
        get() =
            when {
                bytesTotal > 0L -> bytesDone.coerceIn(0L, bytesTotal).toFloat() / bytesTotal.toFloat()
                state == "completed" -> 1f
                else -> null
            }
}

data class FileBoxRefreshResult(
    val files: List<FileBoxItem>,
    val addedIds: List<String>,
    val removedIds: List<String>,
    val failedCount: Int,
)

const val ORPHAN_UPLOAD_CACHE_MAX_AGE_MS: Long = 3_600_000L

/**
 * Pure lightweight dedup over core-filtered `filebox-list({"arrivals_only":true})` arrivals.
 * Core owns the authoritative first-sync baseline; Android only deduplicates IDs it has already
 * notified to avoid duplicate banners/notifications across repeated polls.
 */
fun filterUnnotifiedArrivals(
    notifiedIds: Set<String>,
    arrivals: List<FileBoxItem>,
    maxTrackedIds: Int = 256,
): Pair<List<FileBoxItem>, Set<String>> {
    val fresh = arrivals.filter { !it.isOwn && it.id !in notifiedIds }
    if (fresh.isEmpty()) return emptyList<FileBoxItem>() to notifiedIds
    val updated = LinkedHashSet<String>(minOf(notifiedIds.size + fresh.size, maxTrackedIds))
    for (item in fresh) {
        if (updated.size >= maxTrackedIds) break
        updated.add(item.id)
    }
    for (id in notifiedIds) {
        if (updated.size >= maxTrackedIds) break
        updated.add(id)
    }
    return fresh to updated
}

/**
 * Resolves a tracked transfer's terminal state.
 * Invariant (H2): a missing/evicted/reset task (`task == null`) is NEVER treated as `"completed"`.
 */
fun resolveTerminalTransferOutcome(task: FileBoxTransferTask?): String =
    task?.state ?: "missing"

fun isOrphanUploadCacheDir(
    name: String,
    lastModifiedMs: Long,
    nowMs: Long,
    activeDirNames: Set<String>,
    maxAgeMs: Long = ORPHAN_UPLOAD_CACHE_MAX_AGE_MS,
): Boolean =
    name.startsWith("filebox-up-") &&
        name !in activeDirNames &&
        (nowMs - lastModifiedMs) >= maxAgeMs

fun formatFileBoxDeleteNotice(
    fileName: String,
    deleted: Boolean,
    cleanupPending: Boolean,
    hasLocalCopy: Boolean,
): String =
    when {
        !deleted -> "云端未找到「$fileName」，已刷新列表"
        cleanupPending && hasLocalCopy -> "已从云端移除「$fileName」（分片将在后台清理，本机文件保留）"
        cleanupPending -> "已移除「$fileName」（云端分片将在后台继续清理）"
        hasLocalCopy -> "已从云端删除「$fileName」（本机文件保留）"
        else -> "已删除「$fileName」"
    }

fun sanitizeFileBoxName(name: String?): String {
    val cleaned =
        name
            ?.substringAfterLast('/')
            ?.substringAfterLast('\\')
            ?.replace('\u0000', '_')
            ?.trim()
            ?.takeUnless { it.isBlank() || it == "." || it == ".." }
    return cleaned ?: "Vitral.bin"
}

fun formatFileSize(bytes: Long): String =
    when {
        bytes <= 0L -> "0 B"
        bytes < 1024L -> "$bytes B"
        bytes < 1024L * 1024L -> String.format(Locale.US, "%.1f KB", bytes / 1024.0)
        bytes < 1024L * 1024L * 1024L -> String.format(Locale.US, "%.1f MB", bytes / (1024.0 * 1024.0))
        else -> String.format(Locale.US, "%.1f GB", bytes / (1024.0 * 1024.0 * 1024.0))
    }

fun formatFileBoxRelativeTime(createdAtMs: Long, nowMs: Long = System.currentTimeMillis()): String {
    if (createdAtMs <= 0L) return "刚刚"
    val diffMs = (nowMs - createdAtMs).coerceAtLeast(0L)
    val sec = diffMs / 1_000L
    return when {
        sec < 60L -> "刚刚"
        sec < 3_600L -> "${sec / 60L} 分钟前"
        sec < 86_400L -> "${sec / 3_600L} 小时前"
        sec < 86_400L * 30L -> "${sec / 86_400L} 天前"
        else -> "${sec / (86_400L * 30L)} 个月前"
    }
}

private fun JSONObject.optNullableString(key: String): String? =
    if (!has(key) || isNull(key)) null else optString(key).trim().takeIf { it.isNotEmpty() }

fun parseFileBoxList(response: JSONObject?): List<FileBoxItem> {
    val arr = response?.optJSONArray("files") ?: return emptyList()
    val out = ArrayList<FileBoxItem>(arr.length())
    for (i in 0 until arr.length()) {
        val obj = arr.optJSONObject(i) ?: continue
        val id = obj.optString("id").trim()
        if (id.isEmpty()) continue
        out.add(
            FileBoxItem(
                id = id,
                fileName = sanitizeFileBoxName(obj.optString("file_name")),
                sizeBytes = obj.optLong("size_bytes", 0L).coerceAtLeast(0L),
                sha256 = obj.optString("sha256").trim(),
                senderDeviceId = obj.optString("sender_device_id").trim(),
                senderDeviceName = obj.optString("sender_device_name").trim(),
                createdAtMs = obj.optLong("created_at_ms", 0L).coerceAtLeast(0L),
                isOwn = obj.optBoolean("is_own", false),
                localPath = obj.optNullableString("local_path"),
                localUri = obj.optNullableString("local_uri"),
            )
        )
    }
    return out
}

fun parseFileBoxRefresh(response: JSONObject?): FileBoxRefreshResult {
    val files = parseFileBoxList(response)
    val added =
        response?.optJSONArray("added_ids")?.let { arr ->
            List(arr.length()) { arr.optString(it).trim() }.filter { it.isNotEmpty() }
        } ?: emptyList()
    val removed =
        response?.optJSONArray("removed_ids")?.let { arr ->
            List(arr.length()) { arr.optString(it).trim() }.filter { it.isNotEmpty() }
        } ?: emptyList()
    return FileBoxRefreshResult(
        files = files,
        addedIds = added,
        removedIds = removed,
        failedCount = response?.optInt("failed_count", 0)?.coerceAtLeast(0) ?: 0,
    )
}

fun parseFileBoxTransferTasks(response: JSONObject?): List<FileBoxTransferTask> {
    val arr = response?.optJSONArray("tasks") ?: return emptyList()
    val out = ArrayList<FileBoxTransferTask>(arr.length())
    for (i in 0 until arr.length()) {
        val obj = arr.optJSONObject(i) ?: continue
        val taskId = obj.optString("task_id").trim()
        if (taskId.isEmpty()) continue
        out.add(
            FileBoxTransferTask(
                taskId = taskId,
                id = obj.optString("id").trim(),
                direction = obj.optString("direction").trim().lowercase(Locale.US),
                state = obj.optString("state").trim().lowercase(Locale.US),
                fileName = obj.optString("file_name").trim(),
                bytesDone = obj.optLong("bytes_done", 0L).coerceAtLeast(0L),
                bytesTotal = obj.optLong("bytes_total", 0L).coerceAtLeast(0L),
                errorCode = obj.optNullableString("error_code"),
                error = obj.optNullableString("error"),
                localPath = obj.optNullableString("local_path"),
                localUri = obj.optNullableString("local_uri"),
            )
        )
    }
    return out
}

fun selectVisibleFileBoxTasks(
    tasks: List<FileBoxTransferTask>,
    maxRecentFinished: Int = 3,
): List<FileBoxTransferTask> {
    if (tasks.isEmpty()) return emptyList()
    val running = tasks.filter { it.isRunning }
    val recentErrors =
        tasks
            .asSequence()
            .filter { !it.isRunning && it.state == "failed" }
            .take(maxRecentFinished.coerceAtLeast(0))
            .toList()
    return running + recentErrors
}

fun findCleanupReadyFileBoxUploadIds(
    tasks: List<FileBoxTransferTask>,
    trackedTaskIds: Set<String>,
): Set<String> {
    if (trackedTaskIds.isEmpty()) return emptySet()
    val runningIds = tasks.asSequence().filter { it.isRunning }.map { it.taskId }.toSet()
    return trackedTaskIds.filterTo(LinkedHashSet()) { it !in runningIds }
}
