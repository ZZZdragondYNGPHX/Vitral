package dev.vitral.ime.filebox

import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.PlatformCommands
import dev.vitral.ime.core.VitralNative
import dev.vitral.ime.core.json
import dev.vitral.ime.core.unpack
import dev.vitral.ime.ui.isWebDavConfigured
import java.io.File
import java.util.Collections
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import org.json.JSONObject

/**
 * Application-scoped FileBox transfer & MediaStore manager.
 * Survives Activity recreation / finish (including transparent `FileBoxShareActivity`).
 */
object FileBoxTransferManager {
    private const val POLL_INTERVAL_MS = 500L
    private const val PREFS_NAME = "vitral_filebox"
    private const val KEY_PENDING_DOWNLOAD_URIS = "pending_download_uris"

    private data class PendingDownload(
        val itemId: String,
        val fileName: String,
        val mediaUri: Uri,
    )

    private data class TrackedUpload(
        val fileName: String,
        val fromShareSheet: Boolean,
        val tempFolder: File? = null,
    )

    private val ioExecutor =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "vitral-filebox-io").apply { isDaemon = true }
        }
    private val main = Handler(Looper.getMainLooper())
    private val pendingPrefsLock = Any()

    private val pendingDownloads = ConcurrentHashMap<String, PendingDownload>()
    private val activeDownloadItemIds: MutableSet<String> = Collections.synchronizedSet(mutableSetOf())
    private val trackedUploads = ConcurrentHashMap<String, TrackedUpload>()
    private val notifiedTerminalTasks: MutableSet<String> = Collections.synchronizedSet(mutableSetOf())
    private val pollingActive = AtomicBoolean(false)
    private val pollInFlight = AtomicBoolean(false)
    private val coldStartCleaned = AtomicBoolean(false)

    @Volatile
    private var latestNoticeCallback: ((String) -> Unit)? = null

    var items by mutableStateOf<List<FileBoxItem>>(emptyList())
        private set
    var tasks by mutableStateOf<List<FileBoxTransferTask>>(emptyList())
        private set
    var refreshing by mutableStateOf(false)
        private set
    var cancellingTaskIds by mutableStateOf<Set<String>>(emptySet())
        private set
    var deletingIds by mutableStateOf<Set<String>>(emptySet())
        private set

    fun guessMimeType(fileName: String): String {
        val ext = fileName.substringAfterLast('.', "").lowercase(Locale.US)
        if (ext.isNotEmpty()) {
            MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)?.let { return it }
        }
        return "application/octet-stream"
    }

    fun isLocalUriAccessible(context: Context, uriString: String?): Boolean {
        if (uriString.isNullOrBlank()) return false
        return runCatching {
            val uri = Uri.parse(uriString)
            context.contentResolver.openAssetFileDescriptor(uri, "r")?.use { true } ?: false
        }.getOrDefault(false)
    }

    private fun recordPendingDownloadUri(app: Context, uri: Uri) {
        synchronized(pendingPrefsLock) {
            val prefs = app.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val next = HashSet(prefs.getStringSet(KEY_PENDING_DOWNLOAD_URIS, emptySet()).orEmpty())
            next.add(uri.toString())
            prefs.edit().putStringSet(KEY_PENDING_DOWNLOAD_URIS, next).commit()
        }
    }

    private fun clearPendingDownloadUri(app: Context, uri: Uri) {
        synchronized(pendingPrefsLock) {
            val prefs = app.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            val existing = prefs.getStringSet(KEY_PENDING_DOWNLOAD_URIS, emptySet()).orEmpty()
            val key = uri.toString()
            if (key !in existing) return
            val next = HashSet(existing)
            next.remove(key)
            prefs.edit().putStringSet(KEY_PENDING_DOWNLOAD_URIS, next).commit()
        }
    }

    /**
     * Lightweight cold-start cleanup (H3): removes unpublished `IS_PENDING` MediaStore entries
     * left over from a previous process kill, plus orphan `filebox-up-*` fallback cache dirs > 1h.
     */
    private fun ensureColdStartCleanup(app: Context) {
        if (!coldStartCleaned.compareAndSet(false, true)) return
        ioExecutor.execute {
            val staleUris =
                synchronized(pendingPrefsLock) {
                    val prefs = app.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    val activeUris = pendingDownloads.values.mapTo(HashSet()) { it.mediaUri.toString() }
                    val stored = prefs.getStringSet(KEY_PENDING_DOWNLOAD_URIS, emptySet()).orEmpty()
                    val toDelete = stored.filter { it !in activeUris }
                    if (toDelete.isNotEmpty()) {
                        val remaining = HashSet(stored).apply { removeAll(toDelete.toSet()) }
                        prefs.edit().putStringSet(KEY_PENDING_DOWNLOAD_URIS, remaining).commit()
                    }
                    toDelete
                }
            for (uriStr in staleUris) {
                runCatching { app.contentResolver.delete(Uri.parse(uriStr), null, null) }
            }

            val now = System.currentTimeMillis()
            val activeDirNames = trackedUploads.values.mapNotNullTo(HashSet()) { it.tempFolder?.name }
            app.cacheDir
                .listFiles { f -> f.isDirectory }
                ?.filter { dir -> isOrphanUploadCacheDir(dir.name, dir.lastModified(), now, activeDirNames) }
                ?.forEach { dir -> runCatching { dir.deleteRecursively() } }
        }
    }

    private fun reconcileLocalUris(app: Context, handle: Long, rawItems: List<FileBoxItem>): List<FileBoxItem> =
        rawItems.map { item ->
            val uri = item.localUri
            if (!uri.isNullOrBlank() && !isLocalUriAccessible(app, uri)) {
                runCatching {
                    PlatformCommands.execute(
                        handle,
                        "filebox-record-local",
                        json("id" to item.id, "local_path" to null, "local_uri" to null).toString(),
                    )
                }
                item.copy(localUri = null, localPath = null)
            } else {
                item
            }
        }

    fun loadList(context: Context, onNotice: ((String) -> Unit)? = null) {
        val app = context.applicationContext
        ensureColdStartCleanup(app)
        if (onNotice != null) latestNoticeCallback = onNotice
        Core.run(
            app,
            background = true,
            operation = { handle ->
                val raw = unpack(PlatformCommands.execute(handle, "filebox-list", "{}")) as JSONObject
                reconcileLocalUris(app, handle, parseFileBoxList(raw))
            },
        ) { result ->
            result.onSuccess { list ->
                @Suppress("UNCHECKED_CAST")
                items = list as List<FileBoxItem>
            }.onFailure { err ->
                onNotice?.invoke(err.message.orEmpty().ifBlank { "读取文件盒列表失败" })
            }
        }
    }

    fun refresh(context: Context, silent: Boolean = false, onNotice: ((String) -> Unit)? = null) {
        val app = context.applicationContext
        ensureColdStartCleanup(app)
        if (onNotice != null) latestNoticeCallback = onNotice
        val pureOffline = Core.settings(app).optBoolean("pure_offline", false)
        if (pureOffline) {
            loadList(app, onNotice)
            if (!silent) onNotice?.invoke("纯离线模式：仅显示本地缓存的文件盒列表")
            return
        }
        refreshing = true
        Core.run(
            app,
            background = true,
            operation = { handle ->
                val raw = unpack(PlatformCommands.execute(handle, "filebox-refresh", "{}")) as JSONObject
                val parsed = parseFileBoxRefresh(raw)
                val verified = reconcileLocalUris(app, handle, parsed.files)
                // User is actively viewing FileBox; mark visible items so background polls don't double-notify.
                FileBoxNotifier.markNotified(app, verified)
                parsed.copy(files = verified)
            },
        ) { result ->
            refreshing = false
            result.onSuccess { data ->
                val res = data as FileBoxRefreshResult
                items = res.files
                if (!silent) {
                    val msg =
                        when {
                            res.failedCount > 0 -> "已刷新，${res.failedCount} 个条目解析失败"
                            res.addedIds.isNotEmpty() -> "发现 ${res.addedIds.size} 个新文件"
                            else -> "文件盒已是最新"
                        }
                    onNotice?.invoke(msg)
                }
            }.onFailure { err ->
                loadList(app)
                if (!silent) onNotice?.invoke(err.message.orEmpty().ifBlank { "刷新文件盒失败" })
            }
        }
    }

    fun uploadUris(
        context: Context,
        uris: List<Uri>,
        fromShareSheet: Boolean = false,
        onNotice: ((String) -> Unit)? = null,
        onAllStarted: (() -> Unit)? = null,
    ) {
        val app = context.applicationContext
        ensureColdStartCleanup(app)
        if (onNotice != null) latestNoticeCallback = onNotice
        if (uris.isEmpty()) {
            onAllStarted?.let { main.post(it) }
            return
        }
        val settings = Core.settings(app)
        if (settings.optBoolean("pure_offline", false)) {
            val msg = "纯离线模式下无法上传到文件盒"
            notifyUser(app, msg, fromShareSheet, onNotice)
            onAllStarted?.let { main.post(it) }
            return
        }
        if (!isWebDavConfigured(settings)) {
            val msg = "请先在「设置 → 同步与网络」配置 WebDAV"
            notifyUser(app, msg, fromShareSheet, onNotice)
            onAllStarted?.let { main.post(it) }
            return
        }
        if (fromShareSheet) {
            Toast.makeText(
                app,
                if (uris.size == 1) "正在后台上传到 Vitral 文件盒…" else "正在后台上传 ${uris.size} 个文件到文件盒…",
                Toast.LENGTH_SHORT,
            ).show()
        }

        ioExecutor.execute {
            try {
                for (uri in uris) {
                    startSingleUpload(app, uri, fromShareSheet, onNotice)
                }
            } finally {
                onAllStarted?.let { main.post(it) }
            }
        }
    }

    private fun startSingleUpload(
        app: Context,
        uri: Uri,
        fromShareSheet: Boolean,
        onNotice: ((String) -> Unit)?,
    ) {
        val resolver = app.contentResolver
        var rawName: String? = null
        var queriedSize: Long? = null
        runCatching {
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
                ?.use { cursor ->
                    if (cursor.moveToFirst()) {
                        if (!cursor.isNull(0)) rawName = cursor.getString(0)
                        if (!cursor.isNull(1)) queriedSize = cursor.getLong(1)
                    }
                }
        }
        var fileName = sanitizeFileBoxName(rawName)
        if (rawName.isNullOrBlank()) {
            val mime = resolver.getType(uri)
            val ext = mime?.let { MimeTypeMap.getSingleton().getExtensionFromMimeType(it) }
            if (!ext.isNullOrBlank()) fileName = "Vitral.$ext"
        }

        var sizeBytes = queriedSize?.takeIf { it >= 0L }
        if (sizeBytes == null) {
            sizeBytes =
                runCatching {
                    resolver.openAssetFileDescriptor(uri, "r")?.use { afd ->
                        afd.length.takeIf { it >= 0L }
                    }
                }.getOrNull()
        }
        if (sizeBytes != null && sizeBytes > MAX_FILEBOX_FILE_BYTES) {
            notifyUser(app, "上传失败：「$fileName」超过 8 GiB 上限", fromShareSheet, onNotice)
            return
        }

        // Primary zero-double-copy path: open ParcelFileDescriptor and pass directly via JNI dup.
        val directPfd = runCatching { resolver.openFileDescriptor(uri, "r") }.getOrNull()
        if (directPfd != null) {
            val statSize = directPfd.statSize.takeIf { it >= 0L }
            val exactSize = statSize ?: sizeBytes
            if (statSize != null && exactSize != null && exactSize <= MAX_FILEBOX_FILE_BYTES) {
                val started =
                    runCatching {
                        directPfd.use { pfd ->
                            var taskId = ""
                            val latch = java.util.concurrent.CountDownLatch(1)
                            var callError: Throwable? = null
                            Core.run(
                                app,
                                background = true,
                                operation = { handle ->
                                    val raw =
                                        VitralNative.fileboxUploadFromFd(handle, pfd.fd, fileName, exactSize)
                                    val obj = unpack(raw) as JSONObject
                                    obj.optString("task_id").trim().also {
                                        check(it.isNotEmpty()) { "未返回上传任务 ID" }
                                    }
                                },
                            ) { res ->
                                res.onSuccess { taskId = it as String }
                                    .onFailure { callError = it }
                                latch.countDown()
                            }
                            latch.await()
                            callError?.let { throw it }
                            taskId
                        }
                    }
                started.onSuccess { taskId ->
                    trackedUploads[taskId] = TrackedUpload(fileName, fromShareSheet, tempFolder = null)
                    startPolling(app)
                    if (!fromShareSheet) {
                        main.post { onNotice?.invoke("开始上传「$fileName」") }
                    }
                    return
                }.onFailure { err ->
                    val msg = err.message.orEmpty()
                    if (msg.contains("WebDAV", ignoreCase = true) || msg.contains("离线")) {
                        notifyUser(app, "上传失败：$msg", fromShareSheet, onNotice)
                        return
                    }
                }
            } else {
                runCatching { directPfd.close() }
            }
        }

        // Fallback for non-seekable / stream / unknown-size URIs: copy once to cache, upload, clean on terminal state.
        val tempFolder =
            runCatching {
                kotlin.io.path.createTempDirectory(app.cacheDir.toPath(), "filebox-up-").toFile()
            }.getOrElse { err ->
                notifyUser(app, "上传失败：无法准备缓存（${err.message.orEmpty()}）", fromShareSheet, onNotice)
                return
            }
        val tempFile = File(tempFolder, fileName)
        val copied =
            runCatching {
                requireNotNull(resolver.openInputStream(uri)) { "无法读取所选文件" }.use { input ->
                    tempFile.outputStream().use { output ->
                        val buf = ByteArray(64 * 1024)
                        var total = 0L
                        while (true) {
                            val n = input.read(buf)
                            if (n < 0) break
                            total += n
                            check(total <= MAX_FILEBOX_FILE_BYTES) { "文件超过 8 GiB 上限" }
                            output.write(buf, 0, n)
                        }
                        total
                    }
                }
            }
        if (copied.isFailure) {
            tempFolder.deleteRecursively()
            val reason = copied.exceptionOrNull()?.message.orEmpty().ifBlank { "无法读取文件" }
            notifyUser(app, "上传失败：$reason", fromShareSheet, onNotice)
            return
        }

        Core.call(
            app,
            "filebox-upload-start",
            json("path" to tempFile.absolutePath),
            background = true,
        ) { res ->
            res.onSuccess { value ->
                val taskId = (value as? JSONObject)?.optString("task_id").orEmpty().trim()
                if (taskId.isNotEmpty()) {
                    trackedUploads[taskId] = TrackedUpload(fileName, fromShareSheet, tempFolder)
                    startPolling(app)
                    if (!fromShareSheet) onNotice?.invoke("开始上传「$fileName」")
                } else {
                    ioExecutor.execute { tempFolder.deleteRecursively() }
                    notifyUser(app, "上传失败：未返回任务 ID", fromShareSheet, onNotice)
                }
            }.onFailure { err ->
                ioExecutor.execute { tempFolder.deleteRecursively() }
                notifyUser(app, "上传失败：${err.message.orEmpty().ifBlank { "启动失败" }}", fromShareSheet, onNotice)
            }
        }
    }

    fun downloadItem(context: Context, item: FileBoxItem, onNotice: ((String) -> Unit)? = null) {
        val app = context.applicationContext
        ensureColdStartCleanup(app)
        if (onNotice != null) latestNoticeCallback = onNotice
        if (Core.settings(app).optBoolean("pure_offline", false)) {
            onNotice?.invoke("纯离线模式下无法下载云端文件")
            return
        }
        if (!activeDownloadItemIds.add(item.id)) {
            onNotice?.invoke("「${item.fileName}」正在下载中")
            return
        }

        ioExecutor.execute {
            val resolver = app.contentResolver
            val safeName = sanitizeFileBoxName(item.fileName)
            val values =
                ContentValues().apply {
                    put(MediaStore.Downloads.DISPLAY_NAME, safeName)
                    put(MediaStore.Downloads.MIME_TYPE, guessMimeType(safeName))
                    put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/Vitral")
                    put(MediaStore.Downloads.IS_PENDING, 1)
                }
            val mediaUri =
                runCatching {
                    resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                }.getOrNull()
            if (mediaUri == null) {
                activeDownloadItemIds.remove(item.id)
                main.post { onNotice?.invoke("下载失败：无法在 Download/Vitral 创建文件") }
                return@execute
            }
            recordPendingDownloadUri(app, mediaUri)

            val pfd = runCatching { resolver.openFileDescriptor(mediaUri, "w") }.getOrNull()
            if (pfd == null) {
                runCatching { resolver.delete(mediaUri, null, null) }
                clearPendingDownloadUri(app, mediaUri)
                activeDownloadItemIds.remove(item.id)
                main.post { onNotice?.invoke("下载失败：无法打开目标文件") }
                return@execute
            }

            val startResult =
                runCatching {
                    pfd.use { descriptor ->
                        var taskId = ""
                        val latch = java.util.concurrent.CountDownLatch(1)
                        var callError: Throwable? = null
                        Core.run(
                            app,
                            background = true,
                            operation = { handle ->
                                val raw = VitralNative.fileboxDownloadToFd(handle, item.id, descriptor.fd)
                                val obj = unpack(raw) as JSONObject
                                obj.optString("task_id").trim().also {
                                    check(it.isNotEmpty()) { "未返回下载任务 ID" }
                                }
                            },
                        ) { res ->
                            res.onSuccess { taskId = it as String }
                                .onFailure { callError = it }
                            latch.countDown()
                        }
                        latch.await()
                        callError?.let { throw it }
                        taskId
                    }
                }

            startResult.onSuccess { taskId ->
                val existing = pendingDownloads.putIfAbsent(taskId, PendingDownload(item.id, safeName, mediaUri))
                if (existing != null) {
                    runCatching { resolver.delete(mediaUri, null, null) }
                    clearPendingDownloadUri(app, mediaUri)
                }
                startPolling(app)
                main.post { onNotice?.invoke("开始下载「$safeName」") }
            }.onFailure { err ->
                runCatching { resolver.delete(mediaUri, null, null) }
                clearPendingDownloadUri(app, mediaUri)
                activeDownloadItemIds.remove(item.id)
                main.post {
                    onNotice?.invoke("下载失败：${err.message.orEmpty().ifBlank { "启动下载失败" }}")
                }
            }
        }
    }

    fun cancelTask(context: Context, taskId: String, onNotice: ((String) -> Unit)? = null) {
        val app = context.applicationContext
        if (onNotice != null) latestNoticeCallback = onNotice
        if (taskId.isBlank() || taskId in cancellingTaskIds) return
        cancellingTaskIds = cancellingTaskIds + taskId
        Core.call(app, "filebox-transfer-cancel", json("task_id" to taskId), background = true) { result ->
            result.onSuccess { value ->
                val cancelled = (value as? JSONObject)?.optBoolean("cancelled", false) == true
                if (cancelled) onNotice?.invoke("正在取消传输…")
                startPolling(app)
            }.onFailure { err ->
                cancellingTaskIds = cancellingTaskIds - taskId
                onNotice?.invoke(err.message.orEmpty().ifBlank { "取消失败" })
            }
        }
    }

    fun deleteCloudItem(context: Context, item: FileBoxItem, onNotice: ((String) -> Unit)? = null) {
        val app = context.applicationContext
        if (item.id in deletingIds) return
        deletingIds = deletingIds + item.id
        Core.call(app, "filebox-delete", json("id" to item.id), background = true) { result ->
            deletingIds = deletingIds - item.id
            result.onSuccess { raw ->
                val obj = raw as? JSONObject
                val deleted = obj?.optBoolean("deleted", false) == true
                val cleanupPending = obj?.optBoolean("cleanup_pending", false) == true
                if (deleted) {
                    items = items.filterNot { it.id == item.id }
                } else {
                    loadList(app)
                }
                onNotice?.invoke(
                    formatFileBoxDeleteNotice(
                        fileName = item.fileName,
                        deleted = deleted,
                        cleanupPending = cleanupPending,
                        hasLocalCopy = item.hasLocalCopy,
                    )
                )
            }.onFailure { err ->
                onNotice?.invoke("删除失败：${err.message.orEmpty()}")
            }
        }
    }

    fun openLocalFile(context: Context, item: FileBoxItem, onNotice: ((String) -> Unit)? = null) {
        val uriStr = item.localUri
        if (uriStr.isNullOrBlank() || !isLocalUriAccessible(context, uriStr)) {
            clearStaleLocalRef(context, item.id)
            onNotice?.invoke("本机文件已被移动或删除，请重新下载")
            return
        }
        val uri = Uri.parse(uriStr)
        val mime = guessMimeType(item.fileName)
        val viewIntent =
            Intent(Intent.ACTION_VIEW)
                .setDataAndType(uri, mime)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        runCatching { context.startActivity(viewIntent) }
            .onFailure {
                val chooser =
                    Intent.createChooser(
                        Intent(Intent.ACTION_VIEW)
                            .setDataAndType(uri, "*/*")
                            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
                        "打开 ${item.fileName}",
                    )
                runCatching { context.startActivity(chooser) }
                    .onFailure { onNotice?.invoke("未找到可打开此文件的应用") }
            }
    }

    fun shareLocalFile(context: Context, item: FileBoxItem, onNotice: ((String) -> Unit)? = null) {
        val uriStr = item.localUri
        if (uriStr.isNullOrBlank() || !isLocalUriAccessible(context, uriStr)) {
            clearStaleLocalRef(context, item.id)
            onNotice?.invoke("本机文件已被移动或删除，请重新下载")
            return
        }
        val uri = Uri.parse(uriStr)
        val mime = guessMimeType(item.fileName)
        val share =
            Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, uri)
                clipData = ClipData.newRawUri(item.fileName, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        runCatching { context.startActivity(Intent.createChooser(share, "分享 ${item.fileName}")) }
            .onFailure { onNotice?.invoke("无法打开系统分享") }
    }

    private fun clearStaleLocalRef(context: Context, itemId: String) {
        val app = context.applicationContext
        Core.call(
            app,
            "filebox-record-local",
            json("id" to itemId, "local_path" to null, "local_uri" to null),
            background = true,
        ) {
            loadList(app)
        }
    }

    fun syncStatusOnce(context: Context, onNotice: ((String) -> Unit)? = null) {
        val app = context.applicationContext
        ensureColdStartCleanup(app)
        if (onNotice != null) latestNoticeCallback = onNotice
        startPolling(app)
    }

    /**
     * Strictly 500ms-spaced status poll loop (H1 fix):
     * fires once immediately when transitioning from idle -> active, then schedules the next poll
     * exclusively via a single 500ms delayed callback after each poll finishes.
     */
    private fun startPolling(app: Context) {
        if (!pollingActive.compareAndSet(false, true)) return
        pollStatusOnce(app)
    }

    private fun pollStatusOnce(app: Context) {
        if (!pollInFlight.compareAndSet(false, true)) return
        Core.call(app, "filebox-transfer-status", JSONObject(), background = true) { result ->
            pollInFlight.set(false)
            result.onSuccess { raw ->
                val parsed = parseFileBoxTransferTasks(raw as? JSONObject)
                tasks = parsed
                val runningIds = parsed.asSequence().filter { it.isRunning }.map { it.taskId }.toSet()
                if (cancellingTaskIds.isNotEmpty()) {
                    cancellingTaskIds = cancellingTaskIds.intersect(runningIds)
                }
                handleTaskTransitions(app, parsed, latestNoticeCallback)
            }
            val needMore =
                tasks.any { it.isRunning } ||
                    pendingDownloads.isNotEmpty() ||
                    trackedUploads.isNotEmpty()
            if (needMore) {
                main.postDelayed({ pollStatusOnce(app) }, POLL_INTERVAL_MS)
            } else {
                pollingActive.set(false)
                if (pendingDownloads.isNotEmpty() || trackedUploads.isNotEmpty()) {
                    startPolling(app)
                }
            }
        }
    }

    private fun handleTaskTransitions(
        app: Context,
        parsed: List<FileBoxTransferTask>,
        onNotice: ((String) -> Unit)?,
    ) {
        val byTaskId = parsed.associateBy { it.taskId }

        // 1. Finalize tracked downloads (only explicit "completed" publishes; missing/failed/cancelled deletes pending).
        for (taskId in pendingDownloads.keys.toList()) {
            val task = byTaskId[taskId]
            if (task != null && task.isRunning) continue
            val pending = pendingDownloads.remove(taskId) ?: continue
            activeDownloadItemIds.remove(pending.itemId)
            val outcome = resolveTerminalTransferOutcome(task)
            ioExecutor.execute {
                if (outcome == "completed") {
                    val published =
                        runCatching {
                            val cv = ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }
                            val updatedRows = app.contentResolver.update(pending.mediaUri, cv, null, null)
                            updatedRows > 0 && isLocalUriAccessible(app, pending.mediaUri.toString())
                        }.getOrDefault(false)
                    if (published) {
                        clearPendingDownloadUri(app, pending.mediaUri)
                        Core.call(
                            app,
                            "filebox-record-local",
                            json("id" to pending.itemId, "local_uri" to pending.mediaUri.toString()),
                            background = true,
                        ) {
                            loadList(app)
                        }
                        if (notifiedTerminalTasks.add(taskId)) {
                            main.post { onNotice?.invoke("已保存到 Download/Vitral/${pending.fileName}") }
                        }
                    } else {
                        runCatching { app.contentResolver.delete(pending.mediaUri, null, null) }
                        clearPendingDownloadUri(app, pending.mediaUri)
                        if (notifiedTerminalTasks.add(taskId)) {
                            main.post { onNotice?.invoke("下载失败：无法发布到系统下载目录") }
                        }
                    }
                } else {
                    runCatching { app.contentResolver.delete(pending.mediaUri, null, null) }
                    clearPendingDownloadUri(app, pending.mediaUri)
                    if (notifiedTerminalTasks.add(taskId)) {
                        val msg =
                            when (outcome) {
                                "cancelled" -> "已取消下载「${pending.fileName}」"
                                "missing" -> "下载「${pending.fileName}」已中断或被重置"
                                else -> "下载失败：${task?.error.orEmpty().ifBlank { "传输未完成" }}"
                            }
                        main.post { onNotice?.invoke(msg) }
                    }
                }
            }
        }

        // 2. Finalize tracked uploads (never treat missing/evicted task as "completed").
        val readyUploadIds = findCleanupReadyFileBoxUploadIds(parsed, trackedUploads.keys.toSet())
        for (taskId in readyUploadIds) {
            val tracked = trackedUploads.remove(taskId) ?: continue
            tracked.tempFolder?.let { folder -> ioExecutor.execute { folder.deleteRecursively() } }
            val task = byTaskId[taskId]
            val outcome = resolveTerminalTransferOutcome(task)
            when (outcome) {
                "completed" -> {
                    loadList(app)
                    if (notifiedTerminalTasks.add(taskId)) {
                        val msg = "已上传「${tracked.fileName}」到文件盒"
                        if (tracked.fromShareSheet) {
                            FileBoxNotifier.notifyBackgroundTransfer(app, "上传完成", msg)
                            main.post { Toast.makeText(app, msg, Toast.LENGTH_SHORT).show() }
                        } else {
                            onNotice?.invoke(msg)
                        }
                    }
                }
                "cancelled" -> {
                    if (notifiedTerminalTasks.add(taskId)) {
                        val msg = "已取消上传「${tracked.fileName}」"
                        if (tracked.fromShareSheet) {
                            FileBoxNotifier.notifyBackgroundTransfer(app, "上传已取消", msg)
                            main.post { Toast.makeText(app, msg, Toast.LENGTH_SHORT).show() }
                        } else {
                            onNotice?.invoke(msg)
                        }
                    }
                }
                "missing" -> {
                    loadList(app)
                    if (notifiedTerminalTasks.add(taskId)) {
                        val msg = "上传「${tracked.fileName}」状态已中断，请刷新文件盒确认"
                        if (tracked.fromShareSheet) {
                            FileBoxNotifier.notifyBackgroundTransfer(app, "上传状态未知", msg)
                            main.post { Toast.makeText(app, msg, Toast.LENGTH_LONG).show() }
                        } else {
                            onNotice?.invoke(msg)
                        }
                    }
                }
                else -> {
                    if (notifiedTerminalTasks.add(taskId)) {
                        val msg = "上传失败：${task?.error.orEmpty().ifBlank { "传输未完成" }}"
                        if (tracked.fromShareSheet) {
                            FileBoxNotifier.notifyBackgroundTransfer(app, "上传未完成", msg)
                            main.post { Toast.makeText(app, msg, Toast.LENGTH_LONG).show() }
                        } else {
                            onNotice?.invoke(msg)
                        }
                    }
                }
            }
        }
    }

    private fun notifyUser(
        app: Context,
        message: String,
        fromShareSheet: Boolean,
        onNotice: ((String) -> Unit)?,
    ) {
        main.post {
            if (fromShareSheet) {
                Toast.makeText(app, message, Toast.LENGTH_LONG).show()
            } else {
                onNotice?.invoke(message)
            }
        }
    }
}
