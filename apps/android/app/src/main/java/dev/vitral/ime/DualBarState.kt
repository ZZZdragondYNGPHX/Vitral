package dev.vitral.ime

import java.util.Locale
import org.json.JSONArray
import org.json.JSONObject

/** Pure model for an item emitted in `InputAction.utility_items`. */
internal data class UtilityItemModel(
    val id: String,
    val kind: String,
    val label: String,
    val text: String,
    val dismissible: Boolean,
    val action: String?,
)

/** Quick Paste capsule rendered exclusively in the top Utility Bar. */
internal data class QuickPasteCapsule(
    val id: String,
    val text: String,
    val dismissible: Boolean = true,
)

/** Pure typing candidate rendered exclusively in the bottom Typing Candidate Bar. */
internal data class TypingCandidateModel(
    val index: Int,
    val text: String,
    val comment: String,
    val kind: String,
    val isUserPhrase: Boolean,
    val candidateId: Long,
    val snapshotRevision: Long,
    val raw: JSONObject,
) {
    val isIdiomSuggestion: Boolean
        get() = kind == CANDIDATE_KIND_IDIOM_SUGGESTION
}

internal data class CandidateDisplaySpec(
    val mainText: String,
    val badgeText: String?,
    val contentDescription: String,
)

internal enum class IdleBackspaceAction {
    UNDO_LAST_COMMIT,
    DELETE_EDITOR_TEXT,
}

internal data class RelaySendFeedback(
    val success: Boolean,
    val message: String,
    val status: String,
)

internal data class RelayDeviceChannel(
    val label: String,
    val lanAvailable: Boolean,
    val wanDeliverable: Boolean,
)

internal data class StagedInboxSummary(
    val transferId: String,
    val fileName: String,
    val sizeBytes: Long,
    val source: String,
)

internal const val MAX_RELAY_FILE_BYTES: Long = 8L * 1024L * 1024L * 1024L

internal data class RelayTransferTask(
    val taskId: String,
    val direction: String,
    val deviceId: String,
    val fileName: String,
    val transport: String,
    val state: String,
    val bytesDone: Long,
    val bytesTotal: Long,
    val chunksDone: Int,
    val chunksTotal: Int,
    val transferStatus: String?,
    val receivedCount: Int,
    val error: String?,
) {
    val isRunning: Boolean
        get() = state == "running"

    val isUpload: Boolean
        get() = direction == "upload"

    val isDownload: Boolean
        get() = direction == "download"

    /** Normalized progress in `[0f, 1f]`, or `null` when indeterminate. */
    val progressFraction: Float?
        get() =
            when {
                bytesTotal > 0L -> bytesDone.coerceIn(0L, bytesTotal).toFloat() / bytesTotal.toFloat()
                chunksTotal > 0 -> chunksDone.coerceIn(0, chunksTotal).toFloat() / chunksTotal.toFloat()
                state == "completed" -> 1f
                else -> null
            }
}

internal const val CANDIDATE_KIND_TYPING = "typing"
internal const val CANDIDATE_KIND_IDIOM_SUGGESTION = "idiom_suggestion"
internal const val CANDIDATE_KIND_ENGLISH = "english"
internal const val CANDIDATE_KIND_RADICAL_LOOKUP = "radical_lookup"
internal const val CANDIDATE_KIND_CLIPBOARD_SHORTCUT = "clipboard_shortcut"
internal const val CANDIDATE_KIND_FUNCTION_ACTION = "function_action"

internal const val UTILITY_KIND_QUICK_PASTE = "quick_paste"

private val ALLOWED_TYPING_CANDIDATE_KINDS =
    setOf(
        "",
        CANDIDATE_KIND_TYPING,
        CANDIDATE_KIND_IDIOM_SUGGESTION,
        CANDIDATE_KIND_ENGLISH,
        CANDIDATE_KIND_RADICAL_LOOKUP,
        CANDIDATE_KIND_CLIPBOARD_SHORTCUT,
    )

internal fun parseUtilityItems(raw: JSONArray?): List<UtilityItemModel> {
    if (raw == null || raw.length() == 0) return emptyList()
    val out = ArrayList<UtilityItemModel>(raw.length())
    for (i in 0 until raw.length()) {
        val obj = raw.optJSONObject(i) ?: continue
        val kind = obj.optString("kind").trim()
        if (kind.isEmpty()) continue
        out.add(
            UtilityItemModel(
                id = obj.optString("id"),
                kind = kind,
                label = obj.optString("label"),
                text = obj.optString("text"),
                dismissible = obj.optBoolean("dismissible", true),
                action = obj.optString("action").takeIf { it.isNotEmpty() && !obj.isNull("action") },
            )
        )
    }
    return out
}

/**
 * Strictly filters raw `InputAction.candidates` into pure typing candidates.
 *
 * Invariant: `quick_paste_id` items and `function_action` items can NEVER enter the bottom
 * Typing Candidate Bar or candidate grid.
 */
internal fun filterTypingCandidates(raw: JSONArray?): List<TypingCandidateModel> {
    if (raw == null || raw.length() == 0) return emptyList()
    val out = ArrayList<TypingCandidateModel>(raw.length())
    for (i in 0 until raw.length()) {
        val item = raw.optJSONObject(i) ?: continue
        if (item.has("quick_paste_id") && !item.isNull("quick_paste_id")) continue
        if (item.has("function_action") && !item.isNull("function_action")) continue
        val kind = item.optString("kind").trim()
        if (kind == CANDIDATE_KIND_FUNCTION_ACTION) continue
        if (kind !in ALLOWED_TYPING_CANDIDATE_KINDS) continue
        val text = item.optString("text")
        if (text.isEmpty()) continue
        out.add(
            TypingCandidateModel(
                index = item.optInt("index", i),
                text = text,
                comment = item.optString("comment"),
                kind = if (kind.isEmpty()) CANDIDATE_KIND_TYPING else kind,
                isUserPhrase = item.optBoolean("is_user_phrase", false),
                candidateId = item.optLong("candidate_id", 0L),
                snapshotRevision = item.optLong("snapshot_revision", 0L),
                raw = item,
            )
        )
    }
    return out
}

/** Formats visual badge metadata for a pure typing candidate. */
internal fun formatCandidateDisplay(
    candidate: TypingCandidateModel,
    showUserPhraseDot: Boolean = false,
): CandidateDisplaySpec {
    val base = if (showUserPhraseDot && candidate.isUserPhrase) "${candidate.text} ·" else candidate.text
    return if (candidate.isIdiomSuggestion) {
        CandidateDisplaySpec(
            mainText = base,
            badgeText = "建议",
            contentDescription = "${candidate.text}（容错建议）",
        )
    } else {
        CandidateDisplaySpec(
            mainText = base,
            badgeText = null,
            contentDescription = if (showUserPhraseDot && candidate.isUserPhrase) "${candidate.text}（自学习词）" else candidate.text,
        )
    }
}

/** Resolves a Quick Paste capsule from `InputAction.utility_items` (`kind == "quick_paste"`). */
internal fun quickPasteFromUtilityItems(
    utilityItems: List<UtilityItemModel>,
    sensitive: Boolean,
    clipboardPaused: Boolean,
): QuickPasteCapsule? {
    if (sensitive || clipboardPaused) return null
    val item = utilityItems.firstOrNull { it.kind == UTILITY_KIND_QUICK_PASTE && it.text.isNotEmpty() }
        ?: return null
    return QuickPasteCapsule(
        id = item.id,
        text = item.text,
        dismissible = item.dismissible,
    )
}

/** Resolves a Quick Paste capsule from `quick-paste-state` / `on-ime-open` / `clipboard-poll-fast`. */
internal fun quickPasteFromState(
    state: JSONObject?,
    sensitive: Boolean,
    clipboardPaused: Boolean,
): QuickPasteCapsule? {
    if (state == null || sensitive || clipboardPaused) return null
    if (!state.optBoolean("candidate_visible", false)) return null
    val entry = state.optJSONObject("quick_paste") ?: return null
    if (entry.optString("kind") == "image") return null
    val id = entry.optString("id")
    val content = entry.optString("content")
    if (id.isEmpty() || content.isEmpty()) return null
    return QuickPasteCapsule(id = id, text = content, dismissible = true)
}

/**
 * Decides what an idle Backspace keypress does under the Stage 4B contract.
 *
 * Invariant (B1 fix): Backspace NEVER dismisses or inspects quick paste. Quick paste is dismissed
 * exclusively via its dedicated `×` close button (`dismiss-quick-paste`) or consumed via clicking
 * the capsule (`consume-quick-paste`).
 */
internal fun resolveIdleBackspaceAction(
    undoCommitEnabled: Boolean,
    hasUndoCommitAnchor: Boolean,
    isRepeatDelete: Boolean,
): IdleBackspaceAction =
    if (undoCommitEnabled && hasUndoCommitAnchor && !isRepeatDelete) {
        IdleBackspaceAction.UNDO_LAST_COMMIT
    } else {
        IdleBackspaceAction.DELETE_EDITOR_TEXT
    }

/**
 * Holds independent state for the Top Utility Bar and Bottom Typing Candidate Bar.
 *
 * Core invariant: mutating utility state (quick paste appearing/dismissing, staged files arriving)
 * NEVER mutates or shifts `typingCandidates`.
 */
internal class DualBarState {
    var quickPaste: QuickPasteCapsule? = null
        private set
    var utilityItems: List<UtilityItemModel> = emptyList()
        private set
    var typingCandidates: List<TypingCandidateModel> = emptyList()
        private set
    var stagedFiles: List<StagedInboxSummary> = emptyList()
        private set
    private var dismissedStagedSignature: String = ""

    fun updateFromInputAction(
        action: JSONObject,
        sensitive: Boolean,
        clipboardPaused: Boolean,
    ) {
        typingCandidates = filterTypingCandidates(action.optJSONArray("candidates"))
        utilityItems = parseUtilityItems(action.optJSONArray("utility_items"))
        val fromAction = quickPasteFromUtilityItems(utilityItems, sensitive, clipboardPaused)
        if (fromAction != null) {
            quickPaste = fromAction
        } else if (action.optJSONObject("preedit")?.optString("text").orEmpty().isNotEmpty()) {
            // Core hides quick paste for the input session when typing begins.
            quickPaste = null
        }
    }

    /**
     * Updates ONLY the Utility Bar's quick paste capsule from `quick-paste-state` / `clipboard-poll-fast`.
     * Never modifies `typingCandidates`.
     */
    fun updateQuickPasteState(
        state: JSONObject?,
        sensitive: Boolean,
        clipboardPaused: Boolean,
    ): Boolean {
        val next = quickPasteFromState(state, sensitive, clipboardPaused)
        val changed = next != quickPaste
        quickPaste = next
        return changed
    }

    /** Clears Quick Paste when explicitly dismissed via `×` or consumed via tap. */
    fun clearQuickPaste() {
        quickPaste = null
        utilityItems = utilityItems.filterNot { it.kind == UTILITY_KIND_QUICK_PASTE }
    }

    /** Clears only typing candidates (e.g., on mode switch or editor reset). */
    fun clearTypingCandidates() {
        typingCandidates = emptyList()
    }

    /** Updates staged received files list without touching typing candidates. */
    fun updateStagedFiles(files: List<StagedInboxSummary>): Boolean {
        val changed = files != stagedFiles
        stagedFiles = files
        val sig = stagedSignature(files)
        if (files.isEmpty()) {
            dismissedStagedSignature = ""
        } else if (sig != dismissedStagedSignature && changed) {
            // New file(s) arrived; allow banner to show again.
            dismissedStagedSignature = ""
        }
        return changed
    }

    fun hasVisibleStagedBanner(): Boolean =
        stagedFiles.isNotEmpty() && stagedSignature(stagedFiles) != dismissedStagedSignature

    fun dismissStagedBanner() {
        dismissedStagedSignature = stagedSignature(stagedFiles)
    }

    private fun stagedSignature(files: List<StagedInboxSummary>): String =
        files.joinToString("|") { it.transferId }
}

/** Parses `relay-list-staged` / `relay-poll-auto` JSON into `StagedInboxSummary` items. */
internal fun parseStagedInboxFiles(response: JSONObject?): List<StagedInboxSummary> {
    val arr = response?.optJSONArray("files") ?: return emptyList()
    val out = ArrayList<StagedInboxSummary>(arr.length())
    for (i in 0 until arr.length()) {
        val item = arr.optJSONObject(i) ?: continue
        val id = item.optString("transfer_id")
        val name = item.optString("file_name")
        if (id.isEmpty() && name.isEmpty()) continue
        out.add(
            StagedInboxSummary(
                transferId = id,
                fileName = name.ifBlank { "Vitral.bin" },
                sizeBytes = item.optLong("size_bytes", 0L),
                source = item.optString("source"),
            )
        )
    }
    return out
}

/**
 * Strictly maps `relay-send` / `VitralNative.relaySend` results to user-facing feedback.
 * Never falsely reports success on missing/failed `transfer_status` or exceptions.
 */
internal fun formatRelaySendFeedback(result: Result<Any>): RelaySendFeedback {
    val error = result.exceptionOrNull()
    if (error != null) {
        val reason = error.message?.trim().orEmpty().ifEmpty { "未知错误" }
        return RelaySendFeedback(success = false, message = "发送失败：$reason", status = "failed")
    }
    val payload = result.getOrNull() as? JSONObject
        ?: return RelaySendFeedback(success = false, message = "发送失败：返回结果无效", status = "failed")
    return formatRelaySendObject(payload)
}

internal fun formatRelaySendObject(payload: JSONObject): RelaySendFeedback {
    val status = payload.optString("transfer_status").trim().lowercase()
    val errDetail = payload.optString("error").takeIf { !payload.isNull("error") }?.trim().orEmpty()
    return when (status) {
        "received" ->
            RelaySendFeedback(
                success = true,
                message = "对方已接收（局域网直连）",
                status = "received",
            )
        "delivered" ->
            RelaySendFeedback(
                success = true,
                message = "已投递云端，对方上线将自动接收",
                status = "delivered",
            )
        "uploading" ->
            RelaySendFeedback(
                success = true,
                message = "正在上传至云端中转…",
                status = "uploading",
            )
        "failed" ->
            RelaySendFeedback(
                success = false,
                message = "发送失败：${errDetail.ifEmpty { "传输未完成" }}",
                status = "failed",
            )
        else ->
            RelaySendFeedback(
                success = false,
                message = "发送失败：${errDetail.ifEmpty { "未确认传输状态" }}",
                status = status.ifEmpty { "unknown" },
            )
    }
}

/** Maps a relay device `platform` string to its localized display label. */
internal fun formatRelayPlatformLabel(platform: String): String =
    when (platform.trim().lowercase(Locale.US)) {
        "linux" -> "Linux"
        "android" -> "Android"
        "windows" -> "Windows"
        "macos" -> "macOS"
        "mobile", "phone" -> "手机"
        "desktop" -> "桌面"
        else -> "设备"
    }

/** Formats a relay `device_id` into a short identifier (up to 8 characters). */
internal fun formatRelayShortDeviceId(deviceId: String): String {
    val trimmed = deviceId.trim()
    return if (trimmed.length > 8) trimmed.substring(0, 8) else trimmed
}

/** Formats the local device identity summary bar text. */
internal fun formatLocalRelayDeviceSummary(
    deviceName: String,
    platform: String,
    deviceId: String,
): String {
    val shortId = formatRelayShortDeviceId(deviceId)
    val displayName = deviceName.trim().ifEmpty { shortId }
    return "本机：$displayName · ${formatRelayPlatformLabel(platform)} · ID $shortId"
}

/** Maps a `RelayDevice` JSON object to its channel reachability label. */
internal fun formatRelayDeviceChannel(
    device: JSONObject,
    cloudConfigured: Boolean = true,
): RelayDeviceChannel {
    val tier = device.optString("tier").trim().lowercase()
    val hasExplicitLanOnline = device.has("lan_online") && !device.isNull("lan_online")
    val lanOnline =
        if (hasExplicitLanOnline) {
            device.optBoolean("lan_online", false)
        } else {
            tier == "lan"
        }
    val wanOnline =
        if (device.has("wan_online") && !device.isNull("wan_online")) {
            device.optBoolean("wan_online", false)
        } else {
            tier == "wan"
        }
    return when {
        lanOnline ->
            RelayDeviceChannel(
                label = "同网直连可用",
                lanAvailable = true,
                wanDeliverable = cloudConfigured && wanOnline,
            )
        cloudConfigured && (wanOnline || tier == "wan") ->
            RelayDeviceChannel(label = "云端可投递", lanAvailable = false, wanDeliverable = true)
        cloudConfigured ->
            RelayDeviceChannel(label = "离线 · 云端可投递", lanAvailable = false, wanDeliverable = false)
        else ->
            RelayDeviceChannel(label = "离线", lanAvailable = false, wanDeliverable = false)
    }
}

internal fun formatBytes(bytes: Long): String =
    when {
        bytes <= 0L -> "0 B"
        bytes < 1024L -> "$bytes B"
        bytes < 1024L * 1024L -> String.format(Locale.US, "%.1f KB", bytes / 1024.0)
        bytes < 1024L * 1024L * 1024L -> String.format(Locale.US, "%.1f MB", bytes / (1024.0 * 1024.0))
        else -> String.format(Locale.US, "%.1f GB", bytes / (1024.0 * 1024.0 * 1024.0))
    }

/** Parses `relay-transfer-status` JSON (`{"tasks":[...]}`) into typed task snapshots. */
internal fun parseRelayTransferTasks(response: JSONObject?): List<RelayTransferTask> {
    val arr = response?.optJSONArray("tasks") ?: return emptyList()
    val out = ArrayList<RelayTransferTask>(arr.length())
    for (i in 0 until arr.length()) {
        val obj = arr.optJSONObject(i) ?: continue
        val taskId = obj.optString("task_id").trim()
        if (taskId.isEmpty()) continue
        val transferStatus =
            obj.optString("transfer_status")
                .takeIf { !obj.isNull("transfer_status") && it.isNotBlank() }
                ?.trim()
                ?.lowercase(Locale.US)
        val error =
            obj.optString("error")
                .takeIf { !obj.isNull("error") && it.isNotBlank() }
                ?.trim()
        out.add(
            RelayTransferTask(
                taskId = taskId,
                direction = obj.optString("direction").trim().lowercase(Locale.US),
                deviceId = obj.optString("device_id").trim(),
                fileName = obj.optString("file_name").trim(),
                transport = obj.optString("transport").trim().lowercase(Locale.US),
                state = obj.optString("state").trim().lowercase(Locale.US),
                bytesDone = obj.optLong("bytes_done", 0L).coerceAtLeast(0L),
                bytesTotal = obj.optLong("bytes_total", 0L).coerceAtLeast(0L),
                chunksDone = obj.optInt("chunks_done", 0).coerceAtLeast(0),
                chunksTotal = obj.optInt("chunks_total", 0).coerceAtLeast(0),
                transferStatus = transferStatus,
                receivedCount = obj.optInt("received_count", 0).coerceAtLeast(0),
                error = error,
            )
        )
    }
    return out
}

internal fun formatRelayTransferDirection(task: RelayTransferTask): String =
    if (task.isDownload) "接收" else "发送"

internal fun formatRelayTransferTitle(task: RelayTransferTask): String {
    if (task.fileName.isNotBlank()) return task.fileName
    if (task.isDownload) {
        return when {
            task.isRunning -> "检查收件箱"
            task.state == "completed" && task.receivedCount > 0 -> "已接收 ${task.receivedCount} 个文件"
            task.state == "completed" -> "收件箱检查"
            else -> "收件箱"
        }
    }
    return "未命名文件"
}

internal fun formatRelayTransferTransport(transport: String): String =
    when (transport.trim().lowercase(Locale.US)) {
        "lan" -> "局域网直连"
        "webdav" -> "WebDAV 云端"
        else -> "准备传输"
    }

internal fun formatRelayTransferState(state: String): String =
    when (state.trim().lowercase(Locale.US)) {
        "running" -> "传输中"
        "completed" -> "已完成"
        "cancelled" -> "已取消"
        "failed" -> "失败"
        else -> "准备中"
    }

internal fun formatRelayTransferProgress(task: RelayTransferTask): String {
    val bytesPart =
        when {
            task.bytesTotal > 0L -> "${formatBytes(task.bytesDone)} / ${formatBytes(task.bytesTotal)}"
            task.bytesDone > 0L -> formatBytes(task.bytesDone)
            task.isDownload && task.state == "completed" ->
                if (task.receivedCount > 0) "已接收 ${task.receivedCount} 个文件" else "暂无新收件"
            else -> "准备中…"
        }
    val chunksPart = if (task.chunksTotal > 0) " · 分片 ${task.chunksDone}/${task.chunksTotal}" else ""
    return bytesPart + chunksPart
}

internal fun formatRelayTransferTerminalToast(
    task: RelayTransferTask,
    showEmptyDownloadNotice: Boolean = true,
): String? =
    when (task.state) {
        "running" -> null
        "cancelled" -> "已取消传输"
        "failed" -> "传输失败：${task.error.orEmpty().ifBlank { "传输未完成" }}"
        "completed" ->
            if (task.isDownload) {
                when {
                    task.receivedCount > 0 -> "新接收 ${task.receivedCount} 个文件"
                    showEmptyDownloadNotice -> "暂无新收件"
                    else -> null
                }
            } else {
                when (task.transferStatus) {
                    "received" -> "对方已接收（局域网直连）"
                    "delivered" -> "已投递至云端收件箱，对方上线后自动接收"
                    else -> "传输已完成"
                }
            }
        else -> null
    }

/**
 * Selects tasks to display in the Settings transfer card list:
 * all running tasks first, followed by up to [maxRecentFinished] recent finished tasks
 * (excluding trivial empty completed inbox checks).
 */
internal fun selectVisibleRelayTransferTasks(
    tasks: List<RelayTransferTask>,
    maxRecentFinished: Int = 5,
): List<RelayTransferTask> {
    if (tasks.isEmpty()) return emptyList()
    val running = tasks.filter { it.isRunning }
    val recentFinished =
        tasks
            .asSequence()
            .filterNot { it.isRunning }
            .filterNot {
                it.direction == "download" &&
                    it.state == "completed" &&
                    it.receivedCount == 0 &&
                    it.bytesTotal == 0L
            }
            .take(maxRecentFinished.coerceAtLeast(0))
            .toList()
    return running + recentFinished
}

/**
 * Returns tracked upload `task_id`s whose temporary staged folders are safe to delete
 * (`state != "running"` or evicted after finishing).
 *
 * Core invariant: a `task_id` currently in `state == "running"` is NEVER returned.
 */
internal fun findCleanupReadyUploadTaskIds(
    tasks: List<RelayTransferTask>,
    trackedTaskIds: Set<String>,
): Set<String> {
    if (trackedTaskIds.isEmpty()) return emptySet()
    val runningIds = tasks.asSequence().filter { it.isRunning }.map { it.taskId }.toSet()
    return trackedTaskIds.filterTo(LinkedHashSet()) { it !in runningIds }
}
