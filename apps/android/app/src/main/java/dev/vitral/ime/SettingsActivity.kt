package dev.vitral.ime

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.OpenableColumns
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.core.*
import dev.vitral.ime.theme.VitralTokens as T
import dev.vitral.ime.ui.*
import java.io.File
import java.util.Collections
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import org.json.JSONArray
import org.json.JSONObject

class SettingsActivity : ComponentActivity() {
    private companion object {
        const val KEY_DESTINATION = "relay_destination"
        const val KEY_EXPORT_ITEM_ID = "relay_export_item_id"
        const val KEY_EXPORT_ITEM_PATH = "relay_export_item_path"
        const val RELAY_STATUS_POLL_MS = 600L
        const val UPLOAD_CLEANUP_WATCHDOG_MS = 1500L

        val pendingUploadFolders = ConcurrentHashMap<String, File>()
        val observedActiveTaskIds: MutableSet<String> = Collections.synchronizedSet(mutableSetOf())
        val notifiedTerminalTaskIds: MutableSet<String> = Collections.synchronizedSet(mutableSetOf())
        val userTriggeredDownloadTaskIds: MutableSet<String> = Collections.synchronizedSet(mutableSetOf())
        val transferCopyExecutor =
            Executors.newSingleThreadExecutor { runnable ->
                Thread(runnable, "vitral-relay-copy").apply { isDaemon = true }
            }
        val cleanupHandler = Handler(Looper.getMainLooper())
        val cleanupScheduled = AtomicBoolean(false)
        val lastStatusPollElapsedMs = AtomicLong(0L)

        fun cleanupFinishedUploadFolders(
            tasks: List<RelayTransferTask>,
            trackedSnapshot: Set<String>,
        ) {
            val ready = findCleanupReadyUploadTaskIds(tasks, trackedSnapshot)
            for (taskId in ready) {
                pendingUploadFolders.remove(taskId)?.deleteRecursively()
            }
        }

        fun ensureBackgroundUploadCleanup(appContext: Context) {
            if (pendingUploadFolders.isEmpty()) return
            if (!cleanupScheduled.compareAndSet(false, true)) return
            val app = appContext.applicationContext
            cleanupHandler.postDelayed(
                object : Runnable {
                    override fun run() {
                        if (pendingUploadFolders.isEmpty()) {
                            cleanupScheduled.set(false)
                            if (pendingUploadFolders.isNotEmpty()) ensureBackgroundUploadCleanup(app)
                            return
                        }
                        val elapsedSincePoll = SystemClock.elapsedRealtime() - lastStatusPollElapsedMs.get()
                        if (elapsedSincePoll < UPLOAD_CLEANUP_WATCHDOG_MS - 200L) {
                            cleanupHandler.postDelayed(this, UPLOAD_CLEANUP_WATCHDOG_MS)
                            return
                        }
                        Core.run(
                            app,
                            true,
                            { handle ->
                                val snapshotPending = pendingUploadFolders.keys.toSet()
                                val payload =
                                    unpack(PlatformCommands.execute(handle, "relay-transfer-status", "{}")) as JSONObject
                                val tasks = parseRelayTransferTasks(payload)
                                lastStatusPollElapsedMs.set(SystemClock.elapsedRealtime())
                                cleanupFinishedUploadFolders(tasks, snapshotPending)
                                tasks.size
                            },
                        ) {
                            if (pendingUploadFolders.isNotEmpty()) {
                                cleanupHandler.postDelayed(this, UPLOAD_CLEANUP_WATCHDOG_MS)
                            } else {
                                cleanupScheduled.set(false)
                                if (pendingUploadFolders.isNotEmpty()) ensureBackgroundUploadCleanup(app)
                            }
                        }
                    }
                },
                UPLOAD_CLEANUP_WATCHDOG_MS,
            )
        }
    }

    private var toastText by mutableStateOf("")
    private var toastSeq by mutableIntStateOf(0)
    private var requestedTab by mutableIntStateOf(0)
    private var requestedModelGroup by mutableStateOf<String?>(null)
    private var requestedModelCap by mutableStateOf<String?>(null)
    private var busy by mutableStateOf(false)
    private var imeEnabled by mutableStateOf(false)
    private var imeDefault by mutableStateOf(false)
    private var storageUsage by mutableStateOf<Triple<Long, Long, Long>?>(null)
    private var aiOutput by mutableStateOf("")
    private var clipboardState by mutableStateOf<JSONObject?>(null)
    private var settingsRevision by mutableIntStateOf(0)

    private fun summarizeNotice(raw: String): String {
        val compact = raw.replace(Regex("\\s+"), " ").trim()
        if (compact.isEmpty()) return ""
        val lower = compact.lowercase(Locale.US)
        if ("401" in lower && ("webdav" in lower || "propfind" in lower || "authorization" in lower)) {
            return "WebDAV 认证失败 (401)：请检查账户、密码或端点路径"
        }
        if ("403" in lower && ("webdav" in lower || "propfind" in lower)) {
            return "WebDAV 权限被拒 (403)：请检查目录权限"
        }
        if ("404" in lower && ("webdav" in lower || "propfind" in lower)) {
            return "WebDAV 路径不存在 (404)：请检查端点路径"
        }
        val stripped = compact.substringBefore("<html").substringBefore("<!DOCTYPE").trim()
        val chosen = stripped.ifEmpty { compact }
        return if (chosen.length > 140) chosen.take(137) + "…" else chosen
    }

    private fun showToast(msg: String) {
        val clean = summarizeNotice(msg)
        if (clean.isBlank()) return
        toastText = clean
        toastSeq++
    }

    private val microphone =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            showToast(if (it) "麦克风已授权，长按空格即可语音输入" else "语音输入需要麦克风权限")
        }

    private val choose =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            if (uri == null) return@registerForActivityResult
            busy = true
            Core.run(
                this,
                true,
                { h ->
                    val name =
                        contentResolver
                            .query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                            ?.use { if (it.moveToFirst()) it.getString(0) else "" }
                            .orEmpty()
                    val hint =
                        when {
                            name.endsWith(".dict.yaml", true) -> "dict_yaml"
                            name.endsWith(".scel", true) -> "scel"
                            name.endsWith(".tsv", true) -> "tsv"
                            else -> "txt"
                        }
                    val file = File.createTempFile("lexicon-", ".txt", cacheDir)
                    try {
                        requireNotNull(contentResolver.openInputStream(uri)).use { src ->
                            file.outputStream().use { src.copyTo(it) }
                        }
                        unpack(
                            PlatformCommands.execute(
                                h,
                                "import-lexicon",
                                json("path" to file.absolutePath, "format_hint" to hint).toString(),
                            )
                        )
                    } finally {
                        file.delete()
                    }
                },
            ) { r ->
                busy = false
                showToast(
                    r.fold(
                        {
                            "已导入 " +
                                (it as JSONObject).optInt("imported_count") +
                                " 条，跳过 " +
                                it.optInt("skipped_count") +
                                " 条"
                        },
                        { it.message.orEmpty() },
                    )
                )
            }
        }

    private var pairingCode by mutableStateOf("")
    private val scanCode = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        if (result.resultCode == RESULT_OK && !Core.settings(this).optBoolean("pure_offline"))
            pairingCode = result.data?.getStringExtra("SCAN_RESULT").orEmpty().take(16384)
    }
    private val recorder = Microphone()
    private var recording by mutableStateOf(false)
    private var devices by mutableStateOf(listOf<JSONObject>())
    private var localRelayDevice by mutableStateOf<JSONObject?>(null)
    private var removingDeviceIds by mutableStateOf(setOf<String>())
    private var transferTasks by mutableStateOf(listOf<RelayTransferTask>())
    private var cancellingTaskIds by mutableStateOf(setOf<String>())
    private val transferStatusInFlight = AtomicBoolean(false)
    private val transferStatusRetryRequested = AtomicBoolean(false)
    private var destination = ""
    private data class InboxItem(
        val file: File,
        val name: String,
        val transferId: String? = null,
        val size: Long = file.length(),
        val source: String = "",
    )
    private val received = mutableStateListOf<InboxItem>()
    private var exportItem: InboxItem? = null
    private var exportItemId: String? = null
    private var exportItemPath: String? = null
    private val export =
        registerForActivityResult(
            ActivityResultContracts.CreateDocument("application/octet-stream")
        ) { uri ->
            val current = exportItem
            val savedId = exportItemId
            val savedPath = exportItemPath
            exportItem = null
            exportItemId = null
            exportItemPath = null
            if (uri != null && (current != null || savedId != null || savedPath != null)) {
                Core.run(
                    this,
                    true,
                    { handle ->
                        val file =
                            current
                                ?: loadInboxItems(handle).firstOrNull { item ->
                                    (savedId != null && item.transferId == savedId) ||
                                        (savedId == null && savedPath != null && item.file.canonicalPath == savedPath)
                                }
                                ?: error("暂存文件已失效，请重新选择")
                        check(file.file.length() == file.size) { "暂存文件大小已变化" }
                        requireNotNull(contentResolver.openOutputStream(uri)).use { out ->
                            file.file.inputStream().use { check(it.copyTo(out) == file.size) { "文件写入不完整" } }
                        }
                        // Never acknowledge a staged transfer before the destination has closed successfully.
                        if (file.transferId == null) check(file.file.delete())
                        else {
                            val args = json("transfer_id" to file.transferId)
                            val ack = unpack(PlatformCommands.execute(handle, "relay-discard-staged", args.toString()))
                            check((ack as JSONObject).getBoolean("discarded")) { "已保存，暂存副本未清理" }
                        }
                        file
                    },
                ) { result ->
                    result
                        .onSuccess { exported ->
                            val item = exported as InboxItem
                            received.removeAll {
                                it.file == item.file || (item.transferId != null && it.transferId == item.transferId)
                            }
                            showToast("文件已保存")
                        }
                        .onFailure { showToast(it.message.orEmpty()) }
                }
            }
        }
    private val transfer =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            val device = destination
            destination = ""
            if (uri == null) return@registerForActivityResult
            if (device.isBlank()) {
                showToast("发送目标已失效，请重新选择设备")
                return@registerForActivityResult
            }
            val appContext = applicationContext
            showToast("正在准备发送文件…")
            transferCopyExecutor.execute {
                val meta =
                    runCatching {
                        appContext.contentResolver
                            .query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
                            ?.use { cursor ->
                                if (cursor.moveToFirst()) {
                                    val displayName = if (cursor.isNull(0)) null else cursor.getString(0)
                                    val size = if (cursor.isNull(1)) null else cursor.getLong(1)
                                    displayName to size
                                } else {
                                    null to null
                                }
                            }
                    }.getOrNull() ?: (null to null)
                val (name, reportedSize) = meta
                if (reportedSize != null && reportedSize > MAX_RELAY_FILE_BYTES) {
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) showToast("发送失败：文件超过 8 GiB 上限")
                    }
                    return@execute
                }
                val folder =
                    runCatching {
                        kotlin.io.path.createTempDirectory(appContext.cacheDir.toPath(), "transfer-").toFile()
                    }.getOrElse { err ->
                        runOnUiThread {
                            if (!isFinishing && !isDestroyed) {
                                showToast("发送失败：${err.message.orEmpty().ifBlank { "无法创建临时目录" }}")
                            }
                        }
                        return@execute
                    }
                val file = File(folder, safeName(name))
                val copyResult =
                    runCatching {
                        requireNotNull(appContext.contentResolver.openInputStream(uri)) { "无法读取所选文件" }.use { input ->
                            file.outputStream().use { out ->
                                val buf = ByteArray(64 * 1024)
                                var copied = 0L
                                while (true) {
                                    val n = input.read(buf)
                                    if (n < 0) break
                                    copied += n
                                    if (copied > MAX_RELAY_FILE_BYTES) {
                                        error("文件超过 8 GiB 上限")
                                    }
                                    out.write(buf, 0, n)
                                }
                            }
                        }
                    }
                if (copyResult.isFailure) {
                    folder.deleteRecursively()
                    val reason = copyResult.exceptionOrNull()?.message.orEmpty().ifBlank { "无法读取所选文件" }
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) showToast("发送失败：$reason")
                    }
                    return@execute
                }
                val registered = AtomicBoolean(false)
                Core.run(
                    appContext,
                    true,
                    { handle ->
                        try {
                            val args =
                                json(
                                    "device_id" to device,
                                    "path_or_text" to file.absolutePath,
                                    "is_file" to true,
                                )
                            val started =
                                unpack(PlatformCommands.execute(handle, "relay-send-start", args.toString())) as JSONObject
                            val taskId = started.optString("task_id").trim()
                            check(taskId.isNotEmpty()) { "启动传输失败：未返回任务 ID" }
                            // Keep the staged temp folder intact until relay-transfer-status reports state != "running".
                            pendingUploadFolders[taskId] = folder
                            registered.set(true)
                            observedActiveTaskIds.add(taskId)
                            ensureBackgroundUploadCleanup(appContext)
                            taskId
                        } catch (t: Throwable) {
                            if (!registered.get()) folder.deleteRecursively()
                            throw t
                        }
                    },
                ) { result ->
                    if (result.isFailure && !registered.get()) {
                        transferCopyExecutor.execute { folder.deleteRecursively() }
                    }
                    if (isFinishing || isDestroyed) return@run
                    result.onSuccess {
                        showToast("已开始流式发送，可在下方查看进度")
                        pollRelayTransferStatus(force = true)
                    }.onFailure { err ->
                        val reason = err.message.orEmpty().ifBlank { "启动传输失败" }
                        showToast("发送失败：$reason")
                    }
                }
            }
        }

    private fun refreshImeStatus() {
        val imm = getSystemService(InputMethodManager::class.java)
        imeEnabled =
            runCatching {
                imm.enabledInputMethodList.any { it.packageName == packageName }
            }.getOrDefault(false)
        imeDefault =
            runCatching {
                val active =
                    Settings.Secure.getString(contentResolver, Settings.Secure.DEFAULT_INPUT_METHOD)
                active?.startsWith("$packageName/") == true
            }.getOrDefault(false)
    }

    @Composable
    private fun ModelReadiness(model: JSONObject, refresh: () -> Unit) {
        val id = model.getString("id")
        var checking by remember(id) { mutableStateOf(false) }
        val role = when {
            id.startsWith("voice-sensevoice") -> "SenseVoice 预览 · "
            id.startsWith("voice-qwen3-asr") -> "Qwen3-ASR 定稿 · "
            else -> ""
        }
        val stage = when (model.optString("readiness")) {
            "verified" -> "已校验"
            "loadable" -> "可加载"
            "self_checked" -> "自检通过"
            "warmed" -> "已预热"
            else -> "未安装"
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(role + stage, fontSize = 13.sp, modifier = Modifier.weight(1f))
            GlassButton(if (checking) "自检中…" else "自检并预热", onClick = {
                checking = true
                Core.call(this@SettingsActivity, "models-check-readiness",
                    json("id" to id, "target" to "warmed"), background = true) { result ->
                    checking = false
                    result.onFailure { showToast(it.message.orEmpty()) }
                    refresh()
                }
            }, enabled = !checking && model.optBoolean("enabled") && (model.optBoolean("installed") || model.optBoolean("bundled")))
        }
        if (!model.isNull("readiness_error")) Text(model.getString("readiness_error"), fontSize = 12.sp)
    }

    @Composable
    private fun MemoryPanel(cleared: () -> Unit) {
        var terms by remember { mutableStateOf(emptyList<JSONObject>()) }
        var word by remember { mutableStateOf("") }
        var reading by remember { mutableStateOf("") }
        var scope by remember { mutableStateOf("global") }
        var owner by remember { mutableStateOf("") }
        var editing by remember { mutableStateOf<JSONObject?>(null) }
        var confirmClear by remember { mutableStateOf(false) }
        var saving by remember { mutableStateOf(false) }
        fun refresh() {
            Core.call(this, "memory-state", background = true) { result ->
                result.onSuccess {
                    val all = (it as JSONObject).getJSONObject("terms")
                    terms = all.keys().asSequence().map(all::getJSONObject)
                        .filterNot { term -> term.optBoolean("deleted") }.toList()
                }.onFailure { showToast(it.message.orEmpty()) }
            }
        }
        fun save(command: String, args: JSONObject) {
            saving = true
            Core.call(this, command, args, background = true) { result ->
                saving = false
                result.onSuccess {
                    if (command == "personalization-clear") cleared()
                    word = ""
                    reading = ""
                    editing = null
                    confirmClear = false
                    refresh()
                    showToast("个人记忆已更新")
                }.onFailure { showToast(it.message.orEmpty()) }
            }
        }
        LaunchedEffect(Unit) { refresh() }
        GlassPanel {
            GlassSectionHeader("个人记忆", "按全局、应用或项目管理术语")
            GlassTextField(word, { word = it }, "术语")
            GlassTextField(reading, { reading = it }, "读音（可选，多个读音用逗号隔开）")
            if (editing == null) {
                GlassSegmentedControl(listOf("global" to "全局", "app" to "应用", "project" to "项目"),
                    scope, { scope = it })
                if (scope != "global") GlassTextField(owner, { owner = it }, if (scope == "app") "应用包名" else "项目名")
            }
            Row {
                GlassButton(if (editing == null) "添加术语" else "保存修改", onClick = {
                    val term = editing?.let { JSONObject(it.toString()).apply { remove("updated_at_ms") } }
                        ?: json("id" to java.util.UUID.randomUUID().toString(),
                            "scope" to if (scope == "global") scope else json(scope to owner.trim()))
                    term.put("canonical", word.trim()).put("source", "manual_entry")
                        .put("readings", JSONArray(reading.split(',', '，').map { it.trim() }.filter { it.isNotEmpty() }))
                    save("memory-upsert-term", json("term" to term))
                }, enabled = !saving && word.isNotBlank() && (editing != null || scope == "global" || owner.isNotBlank()))
                if (editing != null) GlassButton("取消", { editing = null; word = ""; reading = "" })
            }
            terms.forEach { term ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    val target = term.optJSONObject("scope")
                    val location = when {
                        target == null -> "全局"
                        target.has("app") -> "应用 · " + target.getString("app")
                        else -> "项目 · " + target.optString("project")
                    }
                    Text(term.getString("canonical") + " · " + location, modifier = Modifier.weight(1f))
                    GlassButton("编辑", {
                        editing = term
                        word = term.getString("canonical")
                        val readings = term.getJSONArray("readings")
                        reading = (0 until readings.length()).joinToString(", ") { readings.getString(it) }
                    }, enabled = !saving)
                    GlassButton("删除", { save("memory-delete-term", json("id" to term.getString("id"))) },
                        style = GlassButtonStyle.DangerGhost, enabled = !saving)
                }
            }
            GlassButton(if (confirmClear) "确认清空全部学习习惯和画像" else "清空全部学习习惯", {
                if (confirmClear) save("personalization-clear", JSONObject()) else confirmClear = true
            }, style = GlassButtonStyle.DangerGhost, enabled = !saving)
            if (confirmClear) GlassButton("取消清空", { confirmClear = false })
        }
    }

    @Composable
    private fun ContinuumPanel() {
        var phone by remember { mutableStateOf("") }
        var paired by remember { mutableStateOf(emptyList<JSONObject>()) }
        var candidate by remember { mutableStateOf<ContinuumOffer?>(null) }
        val focus = androidx.compose.ui.platform.LocalFocusManager.current
        fun refresh() {
            Core.call(this, "continuum-state") { result ->
                result.onSuccess {
                    val state = it as JSONObject
                    phone = state.getString("device_id")
                    val devices = state.getJSONArray("grants")
                    paired = List(devices.length()) { i -> devices.getJSONObject(i) }.filterNot { it.getBoolean("revoked") }
                }.onFailure { showToast(it.message.orEmpty()) }
            }
        }
        LaunchedEffect(Unit) { refresh() }
        DisposableEffect(Unit) { onDispose { pairingCode = "" } }
        GlassPanel {
            GlassSectionHeader("协同输到电脑 · Continuum", "在电脑上授权此手机，再导入电脑签发的会话码。确认后从键盘工具栏开始。")
            androidx.compose.foundation.text.selection.SelectionContainer { Text("本机 ID · $phone", fontSize = 12.sp) }
            paired.forEach { device ->
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(device.getString("device_name"), modifier = Modifier.weight(1f))
                    GlassButton("解除配对", {
                        val id = device.getString("device_id")
                        ContinuumOffer.pending?.takeIf { it.computer == id }?.stop()
                        Core.call(this@SettingsActivity, "continuum-revoke-device", json("device_id" to id)) {
                            it.onFailure { error -> showToast(error.message.orEmpty()) }
                            refresh()
                        }
                    })
                }
            }
            GlassTextField(pairingCode, { pairingCode = it.take(16384); candidate = null },
                "一次性会话票据", "粘贴电脑签发的 ticket 或完整 JSON", secret = true)
            Row {
                GlassButton("扫码导入", {
                    val scan = Intent("com.google.zxing.client.android.SCAN").putExtra("SCAN_MODE", "QR_CODE_MODE")
                    candidate = null
                    runCatching { scanCode.launch(scan) }.onFailure { showToast("未找到兼容的扫码应用，请输入会话码") }
                })
                GlassButton("核对会话码", {
                    focus.clearFocus()
                    candidate = ContinuumOffer.parse(pairingCode, phone)
                    pairingCode = ""
                    if (candidate == null) showToast("授权无效、已过期或不属于本机")
                }, enabled = pairingCode.isNotBlank() && phone.isNotEmpty())
            }
            candidate?.let { offer ->
                Text(offer.name + " · " + offer.computer + " · " + continuumModes[offer.capability])
                Text(offer.baseUrl, fontSize = 12.sp)
                GlassButton("确认本次协同", {
                    if (!offer.live) {
                        showToast("会话已过期")
                        candidate = null
                        return@GlassButton
                    }
                    if (offer.phone != phone || Core.settings(this@SettingsActivity).optBoolean("pure_offline")) return@GlassButton
                    ContinuumOffer.pending?.stop()
                    ContinuumOffer.pending = offer
                    android.os.Handler(mainLooper).postDelayed({ offer.stop() }, offer.expires - System.currentTimeMillis())
                    candidate = null
                    showToast("请在键盘工具中打开「协同输到电脑」")
                })
            }
        }
    }

    private fun safeName(name: String?) =
        name?.substringAfterLast('/')?.takeUnless { it.isBlank() || it == "." || it == ".." }
            ?: "Vitral.bin"

    private val inboxDir
        get() = File(noBackupFilesDir, "inbox")

    private fun refreshLocalRelayDevice() {
        Core.call(this, "relay-local-device", JSONObject(), background = true) { result ->
            result.onSuccess { value ->
                val obj = value as? JSONObject ?: return@onSuccess
                if (obj.optString("device_id").isNotBlank() || obj.optString("device_name").isNotBlank()) {
                    localRelayDevice = obj
                }
            }
        }
    }

    private fun removeRelayDevice(deviceId: String) {
        if (deviceId.isBlank() || deviceId in removingDeviceIds) return
        removingDeviceIds = removingDeviceIds + deviceId
        Core.call(
            this,
            "relay-remove-device",
            json("device_id" to deviceId),
            background = true,
        ) { result ->
            removingDeviceIds = removingDeviceIds - deviceId
            result.onSuccess { data ->
                val removed = (data as? JSONObject)?.optBoolean("removed", false) == true
                if (removed) {
                    devices = devices.filterNot { it.optString("device_id") == deviceId }
                    showToast("已移除设备")
                    refreshRelayDevices(syncRemote = false, silent = true)
                } else {
                    showToast("未找到可移除的设备")
                }
            }.onFailure { err ->
                showToast(err.message.orEmpty().ifBlank { "移除设备失败" })
            }
        }
    }

    private fun refreshRelayDevices(syncRemote: Boolean, silent: Boolean = true) {
        refreshLocalRelayDevice()
        Core.call(this, "relay-devices-mru", background = true) { mruResult ->
            mruResult.onSuccess { value ->
                val entries = value as? JSONArray ?: return@onSuccess
                devices = List(entries.length()) { entries.getJSONObject(it) }
            }
        }
        val pureOffline = Core.settings(this).optBoolean("pure_offline", false)
        if (!syncRemote || pureOffline) {
            if (!silent && pureOffline) showToast("当前为纯离线模式，仅展示本地缓存设备")
            return
        }
        if (!silent) busy = true
        Core.call(this, "relay-sync-devices", background = true) { syncResult ->
            if (!silent) busy = false
            syncResult.onSuccess { value ->
                val entries = value as? JSONArray
                if (entries != null) {
                    devices = List(entries.length()) { entries.getJSONObject(it) }
                }
                Core.call(this, "relay-devices-mru", background = true) { mru ->
                    mru.onSuccess { latest ->
                        val list = latest as? JSONArray ?: return@onSuccess
                        devices = List(list.length()) { list.getJSONObject(it) }
                    }
                    if (!silent) {
                        showToast(
                            if (devices.isEmpty()) "已完成设备同步，暂无可用设备"
                            else "已同步 ${devices.size} 台常驻设备"
                        )
                    }
                }
            }.onFailure { err ->
                Core.call(this, "relay-devices-mru", background = true) { mru ->
                    mru.onSuccess { latest ->
                        val list = latest as? JSONArray ?: return@onSuccess
                        devices = List(list.length()) { list.getJSONObject(it) }
                    }
                }
                if (!silent) showToast(err.message.orEmpty().ifBlank { "刷新设备失败" })
            }
        }
    }

    private fun pollRelayTransferStatus(force: Boolean = false) {
        if (!transferStatusInFlight.compareAndSet(false, true)) {
            if (force) transferStatusRetryRequested.set(true)
            return
        }
        Core.run(
            this,
            true,
            { handle ->
                val snapshotPending = pendingUploadFolders.keys.toSet()
                val payload =
                    unpack(PlatformCommands.execute(handle, "relay-transfer-status", "{}")) as JSONObject
                val parsed = parseRelayTransferTasks(payload)
                lastStatusPollElapsedMs.set(SystemClock.elapsedRealtime())
                cleanupFinishedUploadFolders(parsed, snapshotPending)
                parsed
            },
        ) { result ->
            transferStatusInFlight.set(false)
            result.onSuccess { raw ->
                val parsed = (raw as List<*>).filterIsInstance<RelayTransferTask>()
                transferTasks = parsed
                val runningIds = parsed.asSequence().filter { it.isRunning }.map { it.taskId }.toSet()
                if (cancellingTaskIds.isNotEmpty()) {
                    cancellingTaskIds = cancellingTaskIds.intersect(runningIds)
                }
                for (task in parsed) {
                    if (task.isRunning) {
                        observedActiveTaskIds.add(task.taskId)
                    } else if (observedActiveTaskIds.contains(task.taskId) && notifiedTerminalTaskIds.add(task.taskId)) {
                        if (task.isDownload) {
                            if (task.state == "completed" || task.receivedCount > 0) {
                                refreshInbox()
                            }
                            val showEmpty = userTriggeredDownloadTaskIds.remove(task.taskId)
                            formatRelayTransferTerminalToast(task, showEmptyDownloadNotice = showEmpty)
                                ?.let(::showToast)
                        } else {
                            formatRelayTransferTerminalToast(task)?.let(::showToast)
                            refreshRelayDevices(syncRemote = false, silent = true)
                        }
                    } else {
                        notifiedTerminalTaskIds.add(task.taskId)
                        userTriggeredDownloadTaskIds.remove(task.taskId)
                    }
                }
            }
            if (transferStatusRetryRequested.getAndSet(false) && !isFinishing && !isDestroyed) {
                pollRelayTransferStatus()
            }
        }
    }

    private fun cancelRelayTransfer(taskId: String) {
        if (taskId.isBlank() || taskId in cancellingTaskIds) return
        cancellingTaskIds = cancellingTaskIds + taskId
        Core.call(
            this,
            "relay-transfer-cancel",
            json("task_id" to taskId),
            background = true,
        ) { result ->
            result.onSuccess { data ->
                val cancelled = (data as? JSONObject)?.optBoolean("cancelled", false) == true
                if (cancelled) {
                    notifiedTerminalTaskIds.add(taskId)
                    showToast("已取消传输")
                }
                pollRelayTransferStatus(force = true)
            }.onFailure { err ->
                cancellingTaskIds = cancellingTaskIds - taskId
                showToast(err.message.orEmpty().ifBlank { "取消传输失败" })
            }
        }
    }

    private fun readInbox(silent: Boolean = false) {
        val pureOffline = Core.settings(this).optBoolean("pure_offline", false)
        if (pureOffline) {
            refreshInbox()
            if (!silent) showToast("纯离线模式：仅展示本地暂存文件")
            return
        }
        Core.call(this, "relay-poll-start", JSONObject(), background = true) { result ->
            result.onSuccess { data ->
                val taskId = (data as? JSONObject)?.optString("task_id").orEmpty().trim()
                if (taskId.isNotEmpty()) {
                    observedActiveTaskIds.add(taskId)
                    if (!silent) userTriggeredDownloadTaskIds.add(taskId)
                }
                pollRelayTransferStatus(force = true)
            }.onFailure { err ->
                refreshInbox()
                if (!silent) showToast(err.message.orEmpty().ifBlank { "刷新收件箱失败" })
            }
        }
    }

    private fun discardInboxItem(file: InboxItem) {
        Core.run(
            this,
            true,
            { handle ->
                if (file.transferId == null) {
                    check(!file.file.exists() || file.file.delete()) { "清除暂存文件失败" }
                } else {
                    val args = json("transfer_id" to file.transferId)
                    val ack = unpack(PlatformCommands.execute(handle, "relay-discard-staged", args.toString()))
                    check((ack as JSONObject).optBoolean("discarded", false)) { "清除暂存文件失败" }
                }
            },
        ) { result ->
            result
                .onSuccess {
                    received.remove(file)
                    showToast("已清除暂存文件")
                }
                .onFailure { showToast(it.message.orEmpty().ifBlank { "清除暂存文件失败" }) }
        }
    }

    private fun loadInboxItems(handle: Long): List<InboxItem> {
        val response = unpack(PlatformCommands.execute(handle, "relay-list-staged", "{}")) as JSONObject
        val items = response.getJSONArray("files")
        val root = File(noBackupFilesDir, "relay-staged").canonicalFile
        return buildList {
            // Existing unsaved downloads remain accessible after an upgrade.
            inboxDir.walkTopDown().filter { it.isFile }.forEach { add(InboxItem(it, it.name)) }
            for (i in 0 until items.length()) {
                val item = items.getJSONObject(i)
                val file = File(item.getString("local_path")).canonicalFile
                check(file.parentFile == root && file.isFile) { "暂存文件不可用" }
                add(
                    InboxItem(
                        file = file,
                        name = safeName(item.getString("file_name")),
                        transferId = item.getString("transfer_id"),
                        size = item.getLong("size_bytes"),
                        source = item.optString("source"),
                    )
                )
            }
        }
    }

    private fun refreshInbox() {
        Core.run(this, true, { handle -> loadInboxItems(handle) }) { result ->
            result.onSuccess { files ->
                received.clear()
                received.addAll((files as List<*>).filterIsInstance<InboxItem>())
            }.onFailure { showToast(it.message.orEmpty()) }
        }
    }

    override fun onResume() {
        super.onResume()
        settingsRevision++
        refreshImeStatus()
        refreshInbox()
        refreshLocalRelayDevice()
        pollRelayTransferStatus(force = true)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) refreshImeStatus()
    }

    override fun onDestroy() {
        recorder.cancel()
        super.onDestroy()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        if (intent.hasExtra("tab")) {
            requestedTab = intent.getIntExtra("tab", 0).coerceIn(0, 3)
        }
        if (intent.hasExtra("model_group")) {
            requestedModelGroup = intent.getStringExtra("model_group")
            requestedModelCap = intent.getStringExtra("model_cap")
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString(KEY_DESTINATION, destination)
        (exportItem?.transferId ?: exportItemId)?.let { outState.putString(KEY_EXPORT_ITEM_ID, it) }
        (exportItem?.file?.canonicalPath ?: exportItemPath)?.let { outState.putString(KEY_EXPORT_ITEM_PATH, it) }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        destination = savedInstanceState?.getString(KEY_DESTINATION).orEmpty()
        exportItemId = savedInstanceState?.getString(KEY_EXPORT_ITEM_ID)
        exportItemPath = savedInstanceState?.getString(KEY_EXPORT_ITEM_PATH)
        requestedTab = intent.getIntExtra("tab", 0).coerceIn(0, 3)
        requestedModelGroup = intent.getStringExtra("model_group")
        requestedModelCap = intent.getStringExtra("model_cap")
        refreshInbox()
        refreshImeStatus()

        setContent {
            val config = remember {
                Core.settings(this@SettingsActivity).apply {
                    if (!has("koofr_endpoint") || isNull("koofr_endpoint")) {
                        put("koofr_endpoint", "https://app.koofr.net/dav/Koofr")
                    }
                }
            }
            var tab by remember { mutableIntStateOf(requestedTab) }
            var modelGroup by remember { mutableStateOf(requestedModelGroup) }
            var modelCap by remember { mutableStateOf(requestedModelCap) }
            LaunchedEffect(requestedTab, requestedModelGroup, requestedModelCap) {
                tab = requestedTab
                if (requestedModelGroup != null) {
                    modelGroup = requestedModelGroup
                    modelCap = requestedModelCap
                }
            }
            var themeMode by remember { mutableStateOf(config.optString("theme", "system")) }
            val systemDark = isSystemInDarkTheme()
            val dark =
                when (themeMode) {
                    "dark" -> true
                    "light" -> false
                    else -> systemDark
                }
            val palette = remember(dark) { glassPalette(dark) }

            LaunchedEffect(dark) {
                enableEdgeToEdge(
                    statusBarStyle =
                        if (dark) SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
                        else SystemBarStyle.light(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT),
                    navigationBarStyle =
                        if (dark) SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
                        else SystemBarStyle.light(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT),
                )
            }

            // Input & Feel State
            var flypy by remember {
                mutableStateOf(
                    config.optString("schema", "double_pinyin_flypy") == "double_pinyin_flypy"
                )
            }
            var fuzzyPinyin by remember { mutableStateOf(config.optBoolean("fuzzy_pinyin", false)) }
            var fuzzyPairs by remember {
                val arr = config.optJSONArray("fuzzy_pinyin_pairs")
                val initial = LinkedHashSet<String>()
                if (arr != null) {
                    for (i in 0 until arr.length()) {
                        arr.optString(i).takeIf { it.isNotEmpty() }?.let { initial.add(it) }
                    }
                }
                mutableStateOf(initial.toSet())
            }
            var mobileBackspaceUndoCommit by remember {
                mutableStateOf(config.optBoolean("mobile_backspace_undo_commit", false))
            }
            var mobileAutoCap by remember {
                mutableStateOf(config.optBoolean("mobile_auto_cap", false))
            }
            var typoLevel by remember { mutableStateOf(config.optString("typo_correction_level", "standard")) }
            var quoteStyle by remember { mutableStateOf(config.optString("quote_style", "curly")) }
            var autoMicroSpace by remember { mutableStateOf(config.optBoolean("auto_micro_space", false)) }
            var hapticStrength by remember { mutableStateOf(config.optString("mobile_haptic_strength", "medium")) }
            var openccMode by remember { mutableStateOf(config.optString("opencc_mode", "simplified")) }
            var sublabelMode by remember { mutableStateOf(config.optString("mobile_sublabel_mode", "dual")) }
            var keyboardHeight by remember { mutableStateOf(config.optString("mobile_keyboard_height", "standard")) }
            var aeviouHand by remember { mutableStateOf(config.optString("mobile_aeviou_hand", "right")) }
            var size by remember {
                mutableFloatStateOf(
                    config.optInt("candidate_font_px", T.Typography.candidateFontSizeDefaultPx).toFloat()
                )
            }
            var activePreviewIdx by remember { mutableIntStateOf(0) }
            var sandboxVisible by remember { mutableStateOf(false) }
            var sandboxText by remember { mutableStateOf("") }

            // Personalization & Sync State
            var adaptive by remember { mutableStateOf(config.optBoolean("adaptive_learning", true)) }
            var predictionEnabled by remember { mutableStateOf(config.optBoolean("prediction_enabled", true)) }
            var predictionSkipDevApps by remember { mutableStateOf(config.optBoolean("prediction_skip_dev_apps", true)) }
            var profileDistillEnabled by remember { mutableStateOf(config.optBoolean("profile_distill_enabled", true)) }
            var profileState by remember { mutableStateOf<JSONObject?>(null) }
            var offline by remember { mutableStateOf(config.optBoolean("pure_offline")) }
            var syncHealth by remember { mutableStateOf<JSONObject?>(null) }
            var capacity by remember { mutableFloatStateOf(config.optInt("clipboard_ring_capacity", 50).toFloat()) }
            var clipboardRespectSensitive by remember { mutableStateOf(config.optBoolean("clipboard_respect_sensitive", false)) }
            var clipboardPaused by remember { mutableStateOf(config.optBoolean("clipboard_paused", false)) }
            LaunchedEffect(settingsRevision) {
                clipboardPaused = Core.settings(this@SettingsActivity).optBoolean("clipboard_paused", clipboardPaused)
                config.put("clipboard_paused", clipboardPaused)
            }

            // Models & AI State
            var modelsState by remember { mutableStateOf<JSONObject?>(null) }
            var confirmDeleteModelId by remember { mutableStateOf<String?>(null) }
            var aiPreferLocal by remember { mutableStateOf(config.optBoolean("ai_prefer_local", true)) }
            var aiTier3 by remember { mutableStateOf(config.optBoolean("ai_tier3_enabled")) }
            var voiceCleanupMode by remember {
                mutableStateOf(
                    config.optString("voice_cleanup_mode", "light").takeIf { it in listOf("off", "light", "polish") }
                        ?: "light"
                )
            }
            var privacyAppsText by remember {
                mutableStateOf(
                    buildList {
                        val arr = config.optJSONArray("privacy_apps")
                        if (arr != null) {
                            for (i in 0 until arr.length()) {
                                val s = arr.optString(i).trim()
                                if (s.isNotEmpty()) add(s)
                            }
                        }
                    }.joinToString(", ")
                )
            }
            var targetLang by remember { mutableStateOf("en") }
            var source by remember { mutableStateOf("") }
            var voiceRawSource by remember { mutableStateOf("") }
            var voiceCleanedSource by remember { mutableStateOf("") }
            var prevAppliedSource by remember { mutableStateOf("") }
            var aiOutputRoute by remember { mutableStateOf("") }
            var aiStreamId by remember { mutableStateOf(0L) }
            var privacyAudit by remember { mutableStateOf<JSONObject?>(null) }
            var textFieldsDirty by remember { mutableStateOf(false) }

            fun persistConfig(feedback: String? = null, saveClipboardPaused: Boolean = false, onSaved: (() -> Unit)? = null) {
                for ((key, title, default) in listOf(
                    Triple("clipboard_media_quota_mb", "媒体配额", 200),
                    Triple("clipboard_media_ttl_days", "媒体保留天数", 14),
                    Triple("clipboard_cloud_image_max_mb", "云端图片自动下载上限", 10),
                    Triple("localsend_port", "局域网端口", 53317),
                )) {
                    val raw = if (config.isNull(key)) default.toString() else config.optString(key, default.toString())
                    val value = raw.trim().toLongOrNull()
                    if (value == null || value < 0L || (key == "localsend_port" && value !in 1L..65535L)) {
                        showToast(if (key == "localsend_port") "端口应为 1–65535" else "$title 应为非负整数")
                        return
                    }
                    config.put(key, value)
                }
                for (trimKey in listOf("koofr_endpoint", "koofr_username", "ai_endpoint", "ai_model")) {
                    if (config.has(trimKey) && !config.isNull(trimKey)) {
                        config.put(trimKey, config.optString(trimKey).trim())
                    }
                }
                if (config.has("koofr_password") && !config.isNull("koofr_password")) {
                    config.put(
                        "koofr_password",
                        config.optString("koofr_password").trim('\r', '\n'),
                    )
                }
                val diskCfg = Core.settings(this@SettingsActivity)
                if (!saveClipboardPaused) clipboardPaused = diskCfg.optBoolean("clipboard_paused", clipboardPaused)
                if (diskCfg.has("mobile_experimental_aeviou")) {
                    config.put(
                        "mobile_experimental_aeviou",
                        diskCfg.optBoolean("mobile_experimental_aeviou", false),
                    )
                }
                config
                    .put("schema", if (flypy) "double_pinyin_flypy" else "rime_ice")
                    .put("fuzzy_pinyin", fuzzyPinyin)
                    .put("fuzzy_pinyin_pairs", JSONArray(fuzzyPairs.toList()))
                    .put("undo_commit_on_backspace", true)
                    .put("mobile_backspace_undo_commit", mobileBackspaceUndoCommit)
                    .put("mobile_auto_cap", mobileAutoCap)
                    .put("typo_correction_level", typoLevel)
                    .put("quote_style", quoteStyle)
                    .put("auto_micro_space", autoMicroSpace)
                    .put("mobile_haptic_strength", hapticStrength)
                    .put("opencc_mode", openccMode)
                    .put("theme", themeMode)
                    .put("mobile_sublabel_mode", sublabelMode)
                    .put("mobile_keyboard_height", keyboardHeight)
                    .put("mobile_aeviou_hand", aeviouHand)
                    .put("pure_offline", offline)
                    .put("adaptive_learning", adaptive)
                    .put("prediction_enabled", predictionEnabled)
                    .put("prediction_skip_dev_apps", predictionSkipDevApps)
                    .put("profile_distill_enabled", profileDistillEnabled)
                    .put("ai_prefer_local", aiPreferLocal)
                    .put("ai_tier3_enabled", aiTier3)
                    .put("voice_cleanup_mode", voiceCleanupMode)
                    .put(
                        "privacy_apps",
                        JSONArray(
                            privacyAppsText
                                .split(',', '，', '、', ';', '；')
                                .map { it.trim() }
                                .filter { it.isNotEmpty() }
                                .distinct()
                        ),
                    )
                    .put("candidate_font_px", size.roundToInt())
                    .put("clipboard_ring_capacity", capacity.roundToInt())
                    .put("clipboard_respect_sensitive", clipboardRespectSensitive)
                    .put("clipboard_paused", clipboardPaused)
                Core.save(this@SettingsActivity, config, updateClipboardPaused = saveClipboardPaused) { r ->
                    r.onSuccess {
                        textFieldsDirty = false
                        if (!feedback.isNullOrBlank()) showToast(feedback)
                        onSaved?.invoke()
                    }.onFailure {
                        busy = false
                        showToast(it.message.orEmpty())
                    }
                }
            }

            fun persistCloudConfig(onSaved: () -> Unit) {
                val endpoint = config.optString("koofr_endpoint").trim()
                val uri = android.net.Uri.parse(endpoint)
                if (uri.scheme !in listOf("http", "https") || uri.host.isNullOrBlank()) {
                    showToast("请填写有效的 WebDAV 地址")
                    return
                }
                busy = true
                val merged = Core.settings(this@SettingsActivity)
                for (key in listOf("koofr_endpoint", "koofr_username", "koofr_password", "sync_key")) {
                    if (!config.has(key) || config.isNull(key)) continue
                    val value = config.optString(key).let {
                        if (key == "koofr_password") it.trim('\r', '\n') else it.trim()
                    }
                    if (key in listOf("koofr_password", "sync_key") && value.isEmpty()) continue
                    merged.put(key, value)
                }
                Core.save(this@SettingsActivity, merged) { result ->
                    result.onSuccess {
                        textFieldsDirty = config.keys().asSequence().any { key ->
                            config.opt(key)?.toString() != merged.opt(key)?.toString()
                        }
                        onSaved()
                    }.onFailure {
                        busy = false
                        showToast(it.message.orEmpty())
                    }
                }
            }

            fun refreshModels(silent: Boolean = true) {
                Core.call(this@SettingsActivity, "models-state", background = true) { r ->
                    r.onSuccess { value ->
                        modelsState = value as? JSONObject
                        if (!silent) showToast("已刷新模型状态")
                    }.onFailure {
                        if (!silent) showToast(it.message.orEmpty())
                    }
                }
            }

            fun refreshClipboard() {
                clipboardPaused = Core.settings(this@SettingsActivity).optBoolean("clipboard_paused", clipboardPaused)
                config.put("clipboard_paused", clipboardPaused)
                Core.call(this@SettingsActivity, "clipboard-state", background = true) { r ->
                    r.onSuccess { clipboardState = it as? JSONObject }
                }
                Core.call(this@SettingsActivity, "sync-status", background = true) { r ->
                    r.onSuccess { syncHealth = it as? JSONObject }
                }
            }

            LaunchedEffect(toastSeq) {
                if (toastSeq > 0) {
                    delay(if (toastText.length > 24) 3600 else 2400)
                    toastText = ""
                }
            }

            LaunchedEffect(aiStreamId) {
                val streamId = aiStreamId
                if (streamId <= 0L) return@LaunchedEffect
                while (aiStreamId == streamId) {
                    delay(90)
                    val done =
                        kotlinx.coroutines.suspendCancellableCoroutine<Boolean> { cont ->
                            Core.call(
                                this@SettingsActivity,
                                "ai-inline-poll",
                                json("id" to streamId),
                                auxiliary = true,
                            ) { res ->
                                if (!cont.isActive) return@call
                                if (aiStreamId != streamId) {
                                    cont.resumeWith(Result.success(true))
                                    return@call
                                }
                                res.onSuccess { v ->
                                    val obj = v as JSONObject
                                    val st = obj.optString("status")
                                    val route = obj.optString("route")
                                    if (route.isNotEmpty()) aiOutputRoute = route
                                    val out = obj.optString("output_text")
                                    if (out.isNotEmpty()) aiOutput = out
                                    when (st) {
                                        "running" -> cont.resumeWith(Result.success(false))
                                        "done" -> {
                                            aiStreamId = 0L
                                            busy = false
                                            Core.call(this@SettingsActivity, "privacy-audit", background = true) { a ->
                                                a.onSuccess { privacyAudit = it as? JSONObject }
                                            }
                                            showToast(if (route == "local") "本机离线处理完成" else "远端 AI 处理完成")
                                            cont.resumeWith(Result.success(true))
                                        }
                                        "cancelled" -> {
                                            aiStreamId = 0L
                                            busy = false
                                            Core.call(this@SettingsActivity, "privacy-audit", background = true) { a ->
                                                a.onSuccess { privacyAudit = it as? JSONObject }
                                            }
                                            showToast("已停止生成")
                                            cont.resumeWith(Result.success(true))
                                        }
                                        else -> {
                                            aiStreamId = 0L
                                            busy = false
                                            Core.call(this@SettingsActivity, "privacy-audit", background = true) { a ->
                                                a.onSuccess { privacyAudit = it as? JSONObject }
                                            }
                                            showToast(obj.optString("error").ifBlank { "AI 处理失败" })
                                            cont.resumeWith(Result.success(true))
                                        }
                                    }
                                }.onFailure { err ->
                                    aiStreamId = 0L
                                    busy = false
                                    showToast(err.message.orEmpty())
                                    cont.resumeWith(Result.success(true))
                                }
                            }
                        }
                    if (done) break
                }
            }

            LaunchedEffect(tab) {
                when (tab) {
                    0 -> Core.call(this@SettingsActivity, "profile-state", background = true) { r ->
                        r.onSuccess { profileState = it as? JSONObject }
                    }
                    1 -> {
                        refreshClipboard()
                        refreshRelayDevices(syncRemote = !offline, silent = true)
                        refreshInbox()
                        pollRelayTransferStatus()
                    }
                    2 -> refreshModels(true)
                    3 -> Core.call(this@SettingsActivity, "privacy-audit", background = true) { r ->
                        r.onSuccess { privacyAudit = it as? JSONObject }
                    }
                }
            }

            val hasRunningTransfers = remember(transferTasks) { transferTasks.any { it.isRunning } }
            LaunchedEffect(tab, offline, hasRunningTransfers) {
                while (hasRunningTransfers || (tab == 1 && !offline)) {
                    delay(if (hasRunningTransfers) RELAY_STATUS_POLL_MS else 3_000L)
                    pollRelayTransferStatus()
                }
            }

            LaunchedEffect(tab, modelsState) {
                if (tab != 2) return@LaunchedEffect
                val arr = modelsState?.optJSONArray("models") ?: return@LaunchedEffect
                var downloading = false
                for (i in 0 until arr.length()) {
                    if (arr.optJSONObject(i)?.optJSONObject("download")?.optString("status") == "downloading") {
                        downloading = true
                        break
                    }
                }
                if (downloading) {
                    delay(700)
                    refreshModels(true)
                }
            }

            val m3Scheme =
                if (dark) darkColorScheme(primary = palette.accent, background = palette.canvas, surface = palette.panelTop)
                else lightColorScheme(primary = palette.accent, background = palette.canvas, surface = palette.panelTop)

            CompositionLocalProvider(LocalGlass provides palette) {
                MaterialTheme(colorScheme = m3Scheme) {
                    Box(Modifier.fillMaxSize()) {
                        LiquidGlassBackdrop()

                        Column(
                            Modifier.fillMaxSize()
                                .statusBarsPadding()
                                .verticalScroll(rememberScrollState())
                                .padding(horizontal = 16.dp)
                                .padding(top = 12.dp, bottom = 112.dp),
                            verticalArrangement = Arrangement.spacedBy(14.dp),
                        ) {
                            // Top Brand Bar — sleek, airy, uncluttered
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
                                            Modifier.size(38.dp)
                                                .clip(RoundedCornerShape(12.dp))
                                                .border(1.dp, palette.borderTop, RoundedCornerShape(12.dp)),
                                    )
                                    Column {
                                        Text(
                                            "Vitral",
                                            fontSize = 20.sp,
                                            fontWeight = FontWeight.Bold,
                                            letterSpacing = (-0.5).sp,
                                            color = palette.textPrimary,
                                        )
                                        Text(
                                            when (tab) {
                                                0 -> "键盘与液态晶透外观"
                                                1 -> "词库 · 剪贴板 · 私有云同步"
                                                2 -> "本机离线模型中心"
                                                else -> "离线语音 · AI 工作台 · 快捷键"
                                            },
                                            fontSize = 11.5.sp,
                                            color = palette.textSecondary,
                                        )
                                    }
                                }
                                Row(
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    if (offline) {
                                        GlassPillBadge("纯离线", palette.warning, palette.warningSoft)
                                    }
                                    if (imeDefault) {
                                        GlassPillBadge(
                                            if (sandboxVisible) "收起试打" else "试打",
                                            palette.accentText,
                                            palette.accentSoft,
                                            Modifier.clickable { sandboxVisible = !sandboxVisible },
                                        )
                                    }
                                }
                            }

                            // Smart Activation Banner: prominent 2-step guide ONLY until active;
                            // once active, stays out of the way unless user opens Sandbox!
                            if (!imeEnabled || !imeDefault) {
                                GlassPanel(tinted = true, padding = PaddingValues(16.dp)) {
                                    Row(
                                        Modifier.fillMaxWidth(),
                                        horizontalArrangement = Arrangement.SpaceBetween,
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Column(Modifier.weight(1f).padding(end = 10.dp)) {
                                            Text(
                                                if (!imeEnabled) "启用 Vitral 键盘" else "切换为默认键盘",
                                                fontSize = 15.sp,
                                                fontWeight = FontWeight.SemiBold,
                                                color = palette.textPrimary,
                                            )
                                            Spacer(Modifier.height(2.dp))
                                            Text(
                                                if (!imeEnabled) "第 1 步：在系统键盘列表中打开 Vitral 开关"
                                                else "第 2 步：已开启，点击下方按钮即可设为默认",
                                                fontSize = 12.sp,
                                                color = palette.textSecondary,
                                            )
                                        }
                                        GlassPillBadge(
                                            if (!imeEnabled) "1 / 2" else "2 / 2",
                                            if (!imeEnabled) palette.warning else palette.accentText,
                                            if (!imeEnabled) palette.warningSoft else palette.accentSoft,
                                        )
                                    }
                                    Spacer(Modifier.height(12.dp))
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        if (!imeEnabled) {
                                            GlassButton(
                                                text = "前往系统开启",
                                                style = GlassButtonStyle.Primary,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS))
                                                },
                                            )
                                            GlassButton(
                                                text = "切换键盘",
                                                style = GlassButtonStyle.Ghost,
                                                onClick = {
                                                    refreshImeStatus()
                                                    if (!imeEnabled) {
                                                        showToast("请先开启 Vitral 开关")
                                                        startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS))
                                                    } else {
                                                        getSystemService(InputMethodManager::class.java)
                                                            .showInputMethodPicker()
                                                    }
                                                },
                                            )
                                        } else {
                                            GlassButton(
                                                text = "立即切换为 Vitral",
                                                style = GlassButtonStyle.Primary,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    getSystemService(InputMethodManager::class.java)
                                                        .showInputMethodPicker()
                                                },
                                            )
                                            GlassButton(
                                                text = "系统管理",
                                                style = GlassButtonStyle.Ghost,
                                                onClick = {
                                                    startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS))
                                                },
                                            )
                                        }
                                    }
                                }
                            }

                            AnimatedVisibility(visible = sandboxVisible) {
                                GlassPanel(tinted = true, padding = PaddingValues(14.dp)) {
                                    GlassTextField(
                                        value = sandboxText,
                                        onValueChange = { sandboxText = it },
                                        label = "实时试打区",
                                        placeholder = "点此唤起 Vitral 键盘，立即体验双拼、手写与候选字号…",
                                        singleLine = false,
                                        minLines = 2,
                                    )
                                }
                            }

                            when (tab) {
                                0 -> {
                                    // ==================== TAB 0: KEYBOARD & APPEARANCE ====================
                                    // Desktop-grade Liquid Glass Live Preview Stage
                                    GlassPanel(tinted = true, padding = PaddingValues(16.dp)) {
                                        Row(
                                            Modifier.fillMaxWidth(),
                                            horizontalArrangement = Arrangement.SpaceBetween,
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            Text(
                                                "候选面板实时预览",
                                                fontSize = 12.5.sp,
                                                fontWeight = FontWeight.SemiBold,
                                                color = palette.accentText,
                                            )
                                            Text(
                                                "${size.roundToInt()} px · 点击体验高亮",
                                                fontSize = 11.5.sp,
                                                color = palette.textSecondary,
                                            )
                                        }
                                        Spacer(Modifier.height(14.dp))
                                        Column(
                                            Modifier.fillMaxWidth(),
                                            horizontalAlignment = Alignment.CenterHorizontally,
                                            verticalArrangement = Arrangement.spacedBy(8.dp),
                                        ) {
                                            // Preedit monospace pill
                                            Box(
                                                Modifier.clip(RoundedCornerShape(8.dp))
                                                    .background(palette.elevated)
                                                    .border(1.dp, palette.hairline, RoundedCornerShape(8.dp))
                                                    .padding(horizontal = 10.dp, vertical = 3.dp)
                                            ) {
                                                Text(
                                                    if (flypy) "jr" else "jin'ri",
                                                    fontFamily = FontFamily.Monospace,
                                                    fontSize = 12.5.sp,
                                                    color = palette.textPrimary,
                                                )
                                            }
                                            // Floating Liquid Glass Candidate Capsule
                                            Row(
                                                Modifier.shadow(if (dark) 12.dp else 8.dp, RoundedCornerShape(16.dp))
                                                    .clip(RoundedCornerShape(16.dp))
                                                    .background(if (dark) T.Dark.surfacePopover else T.Light.surfacePopover)
                                                    .border(
                                                        1.dp,
                                                        Brush.verticalGradient(listOf(palette.borderTop, palette.borderBottom)),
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
                                                            .background(if (active) palette.accentSoft else Color.Transparent)
                                                            .border(
                                                                1.dp,
                                                                if (active) palette.accentBorder else Color.Transparent,
                                                                RoundedCornerShape(10.dp),
                                                            )
                                                            .clickable { activePreviewIdx = idx }
                                                            .padding(horizontal = 10.dp, vertical = 4.dp)
                                                    ) {
                                                        Text(
                                                            w,
                                                            fontSize = size.sp,
                                                            fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                                                            color = if (active) palette.accentText else palette.textPrimary,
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
                                            Text("候选字号", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                            GlassPresetChips(
                                                presets = listOf(14, 16, 18),
                                                current = size.roundToInt(),
                                                onSelect = {
                                                    size = it.toFloat()
                                                    persistConfig("字号已调整为 ${it} px")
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
                                            onValueChangeFinished = { persistConfig("字号已保存") },
                                            contentDesc = "候选字号",
                                        )
                                    }

                                    // Typing & Ergonomics Card
                                    GlassPanel {
                                        GlassSectionHeader("输入方案与键位手感", "修改后即时生效，无需手动点击保存")

                                        Text("拼音方案", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf(true to "小鹤双拼（4排）", false to "雾凇全拼（5排）"),
                                            selected = flypy,
                                            onSelect = {
                                                flypy = it
                                                persistConfig(if (it) "已切换小鹤双拼" else "已切换雾凇全拼")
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
                                                persistConfig(if (it) "已开启模糊音容错" else "已关闭模糊音容错")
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
                                                    Row(
                                                        Modifier.fillMaxWidth(),
                                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                                    ) {
                                                        rowPairs.forEach { (id, labelText) ->
                                                            val active = id in fuzzyPairs
                                                            Box(
                                                                modifier =
                                                                    Modifier
                                                                        .weight(1f)
                                                                        .clip(RoundedCornerShape(10.dp))
                                                                        .background(
                                                                            if (active) palette.accentSoft
                                                                            else palette.elevated,
                                                                        )
                                                                        .clickable {
                                                                            fuzzyPairs =
                                                                                if (active) fuzzyPairs - id
                                                                                else fuzzyPairs + id
                                                                            persistConfig("模糊音分组已更新")
                                                                        }
                                                                        .padding(vertical = 7.dp),
                                                                contentAlignment = Alignment.Center,
                                                            ) {
                                                                Text(
                                                                    labelText,
                                                                    fontSize = 12.sp,
                                                                    fontWeight = if (active) FontWeight.SemiBold else FontWeight.Normal,
                                                                    color = if (active) palette.accentText else palette.textSecondary,
                                                                )
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        Spacer(Modifier.height(10.dp))
                                        GlassToggleRow(
                                            "退格键自动还原候选框",
                                            "关闭时按退格正常删除单字，选词后候选栏提供「↩ 重选」按需还原；开启后选词 5 秒内按退格直接还原原拼音",
                                            checked = mobileBackspaceUndoCommit,
                                            showDivider = false,
                                            onCheckedChange = {
                                                mobileBackspaceUndoCommit = it
                                                persistConfig(if (it) "已开启退格自动还原候选框" else "已关闭退格自动还原，保留候选栏重选")
                                            },
                                        )

                                        Spacer(Modifier.height(10.dp))
                                        GlassToggleRow(
                                            "英文首字母自动大写",
                                            "关闭时英文输入默认保持小写，仅在手动按 Shift 时切换大写",
                                            checked = mobileAutoCap,
                                            showDivider = false,
                                            onCheckedChange = {
                                                mobileAutoCap = it
                                                persistConfig(if (it) "已开启英文首字母自动大写" else "已关闭英文首字母自动大写")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("拼写纠错强度", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Text(
                                            "自动纠正邻键误触、相邻字母打反、多按或少按键",
                                            fontSize = 11.5.sp,
                                            color = palette.textSecondary,
                                        )
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf(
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
                                                persistConfig("拼写纠错已设为$name")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("中文引号风格", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf("curly" to "弯引号（“”）", "corner" to "直角引号（「」）"),
                                            selected = quoteStyle,
                                            onSelect = {
                                                quoteStyle = it
                                                persistConfig(if (it == "corner") "已切换直角引号" else "已切换弯引号")
                                            },
                                        )

                                        Spacer(Modifier.height(10.dp))
                                        GlassToggleRow(
                                            "中英自动微空格",
                                            "在中英文混输切换边界自动插入半角空格（不影响网址直通）",
                                            checked = autoMicroSpace,
                                            showDivider = false,
                                            onCheckedChange = {
                                                autoMicroSpace = it
                                                persistConfig(if (it) "已开启中英自动微空格" else "已关闭中英自动微空格")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("键帽副标风格", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf("dual" to "对角双副标", "symbols" to "仅上滑符号", "clean" to "纯净无副标"),
                                            selected = sublabelMode,
                                            onSelect = {
                                                sublabelMode = it
                                                persistConfig("键帽样式已更新")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("按键震动反馈", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf("off" to "关闭", "light" to "轻柔", "medium" to "标准", "strong" to "强劲"),
                                            selected = hapticStrength,
                                            onSelect = {
                                                hapticStrength = it
                                                persistConfig("震动反馈已更新")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("键盘停靠高度", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf("compact" to "紧凑", "standard" to "标准", "comfort" to "舒适"),
                                            selected = keyboardHeight,
                                            onSelect = {
                                                keyboardHeight = it
                                                persistConfig("键盘高度已更新")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("蜂窝键位持握习惯", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Text(
                                            "自动避开对应拇指视线，优化实验性蜂窝键盘的边距与花瓣展开方向",
                                            fontSize = 11.5.sp,
                                            color = palette.textSecondary,
                                        )
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf("right" to "右手模式", "left" to "左手模式"),
                                            selected = aeviouHand,
                                            onSelect = {
                                                aeviouHand = it
                                                persistConfig(if (it == "left") "蜂窝键盘已切换为左手模式" else "蜂窝键盘已切换为右手模式")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("晶透主题", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf("system" to "跟随系统", "dark" to "深色晶透", "light" to "浅色冰晶"),
                                            selected = themeMode,
                                            onSelect = {
                                                themeMode = it
                                                persistConfig("主题已切换")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        Text("输出字形（OpenCC）", fontSize = 13.sp, fontWeight = FontWeight.Medium, color = palette.textPrimary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf(
                                                "simplified" to "简体",
                                                "traditional" to "繁體",
                                                "taiwan_standard" to "臺灣正體",
                                                "hong_kong" to "香港",
                                            ),
                                            selected = openccMode,
                                            onSelect = {
                                                openccMode = it
                                                persistConfig("输出字形已更新")
                                            },
                                        )

                                        Spacer(Modifier.height(14.dp))
                                        GlassHairline()
                                        Spacer(Modifier.height(12.dp))
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            GlassButton(
                                                text = "切换系统键盘",
                                                style = GlassButtonStyle.AccentSoft,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    getSystemService(InputMethodManager::class.java)
                                                        .showInputMethodPicker()
                                                },
                                            )
                                            GlassButton(
                                                text = "授权麦克风",
                                                style = GlassButtonStyle.Ghost,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    microphone.launch(Manifest.permission.RECORD_AUDIO)
                                                },
                                            )
                                        }
                                    }

                                    // Personalization Engine Card
                                    GlassPanel {
                                        GlassSectionHeader(
                                            "懂你引擎 · 越用越顺手",
                                            "纯本地实时学习与语境预测，随时可清空",
                                        )
                                        GlassToggleRow(
                                            "个人专属排序与上下文学习",
                                            "按应用隔离词频、近期高频优先与错词纠偏",
                                            checked = adaptive,
                                            showDivider = false,
                                            onCheckedChange = {
                                                adaptive = it
                                                persistConfig()
                                            },
                                        )
                                        GlassToggleRow(
                                            "本地语境预测输入",
                                            "先以毫秒级本地记忆首显草稿，再限时由本地 Qwen3 升级",
                                            checked = predictionEnabled,
                                            onCheckedChange = {
                                                predictionEnabled = it
                                                persistConfig()
                                            },
                                        )
                                        GlassToggleRow(
                                            "IDE 与终端自动避让预测",
                                            "在代码编辑器与终端中自动暂停预测（密码管理器始终自动跳过）",
                                            checked = predictionSkipDevApps,
                                            onCheckedChange = {
                                                predictionSkipDevApps = it
                                                persistConfig()
                                            },
                                        )
                                        GlassToggleRow(
                                            "本地用户画像蒸馏",
                                            "脱敏蒸馏个人常用表达风格，仅存本地",
                                            checked = profileDistillEnabled,
                                            onCheckedChange = {
                                                profileDistillEnabled = it
                                                persistConfig()
                                            },
                                        )
                                        Spacer(Modifier.height(6.dp))
                                        GlassTextField(
                                            value = privacyAppsText,
                                            onValueChange = {
                                                privacyAppsText = it
                                                textFieldsDirty = true
                                            },
                                            label = "隐私免打扰应用（逗号分隔，自动暂停学习与预测）",
                                            placeholder = "如：com.bank.app, org.keepassdx",
                                        )

                                        val prof = profileState?.optJSONObject("profile")
                                        val summary = prof?.optString("summary").orEmpty()
                                        val accepted = prof?.optLong("accepted_count", 0L) ?: 0L
                                        val dismissed = prof?.optLong("dismissed_count", 0L) ?: 0L
                                        Box(
                                            Modifier.fillMaxWidth()
                                                .clip(RoundedCornerShape(12.dp))
                                                .background(palette.elevated)
                                                .border(1.dp, palette.hairline, RoundedCornerShape(12.dp))
                                                .padding(12.dp)
                                        ) {
                                            Text(
                                                if (summary.isNotBlank()) {
                                                    "画像摘要：$summary（采纳 $accepted · 忽略 $dismissed）"
                                                } else {
                                                    "尚未生成画像摘要（采纳 $accepted · 忽略 $dismissed）"
                                                },
                                                fontSize = 12.sp,
                                                lineHeight = 17.sp,
                                                color = palette.textSecondary,
                                            )
                                        }
                                        Spacer(Modifier.height(10.dp))
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            GlassButton(
                                                text = "立即蒸馏画像",
                                                style = GlassButtonStyle.AccentSoft,
                                                enabled = !busy,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    busy = true
                                                    Core.call(
                                                        this@SettingsActivity,
                                                        "profile-distill",
                                                        background = true,
                                                    ) { r ->
                                                        busy = false
                                                        r.onSuccess {
                                                            profileState = it as? JSONObject
                                                            showToast("已完成本地画像蒸馏")
                                                        }.onFailure { showToast(it.message.orEmpty()) }
                                                    }
                                                },
                                            )
                                            GlassButton(
                                                text = "仅清空画像",
                                                style = GlassButtonStyle.DangerGhost,
                                                enabled = !busy,
                                                onClick = {
                                                    busy = true
                                                    Core.call(
                                                        this@SettingsActivity,
                                                        "profile-clear",
                                                        background = true,
                                                    ) { r ->
                                                        busy = false
                                                        r.onSuccess {
                                                            profileState = it as? JSONObject
                                                            showToast("已清空画像")
                                                        }.onFailure { showToast(it.message.orEmpty()) }
                                                    }
                                                },
                                            )
                                        }
                                    }
                                    MemoryPanel { profileState = null }
                                }

                                1 -> {
                                    // ==================== TAB 1: LEXICON, CLIPBOARD & SYNC ====================
                                    // Lexicon Drop Zone
                                    GlassPanel {
                                        GlassSectionHeader(
                                            "多格式词库直导",
                                            "导入词条同时参与拼音解码与连续手写重排",
                                        )
                                        Box(
                                            Modifier.fillMaxWidth()
                                                .clip(RoundedCornerShape(14.dp))
                                                .background(palette.accentSoft)
                                                .border(1.dp, palette.accentBorder, RoundedCornerShape(14.dp))
                                                .clickable(enabled = !busy) { choose.launch(arrayOf("*/*")) }
                                                .padding(vertical = 18.dp, horizontal = 14.dp),
                                            contentAlignment = Alignment.Center,
                                        ) {
                                            Column(
                                                horizontalAlignment = Alignment.CenterHorizontally,
                                                verticalArrangement = Arrangement.spacedBy(5.dp),
                                            ) {
                                                Text(
                                                    "+ 点击选择词库文件导入",
                                                    fontSize = 14.sp,
                                                    fontWeight = FontWeight.SemiBold,
                                                    color = palette.accentText,
                                                )
                                                Text(
                                                    "支持搜狗 .scel · Rime .dict.yaml · .tsv · .txt 自动注音",
                                                    fontSize = 11.5.sp,
                                                    color = palette.textSecondary,
                                                )
                                            }
                                        }
                                    }

                                    // Clipboard Ring & Retention
                                    GlassPanel {
                                        GlassSectionHeader(
                                            "剪贴板历史与容量",
                                            "置顶收藏不受环形上限淘汰，可绑定简码直出",
                                            trailing = {
                                                GlassPillBadge("${capacity.roundToInt()} 条", palette.accentText, palette.accentSoft)
                                            },
                                        )
                                        GlassSlider(
                                            value = capacity,
                                            valueRange = 20f..200f,
                                            onValueChange = { capacity = it },
                                            onValueChangeFinished = { persistConfig("剪贴板上限已更新") },
                                            contentDesc = "历史容量",
                                        )
                                        for ((key, title, default) in listOf(
                                            Triple("clipboard_media_quota_mb", "图片媒体配额（MiB）", 200),
                                            Triple("clipboard_media_ttl_days", "图片保留天数", 14),
                                            Triple("clipboard_cloud_image_max_mb", "云端图片自动下载上限（MiB）", 10),
                                        )) {
                                            var value by remember(key) { mutableStateOf(config.optString(key, default.toString())) }
                                            GlassTextField(value = value, onValueChange = {
                                                value = it
                                                config.put(key, it)
                                                textFieldsDirty = true
                                            }, label = title, placeholder = default.toString())
                                        }
                                        GlassToggleRow(
                                            "跳过敏感剪贴板", "默认全同步；开启后跳过系统标记的敏感内容",
                                            checked = clipboardRespectSensitive,
                                            onCheckedChange = {
                                                clipboardRespectSensitive = it
                                                persistConfig("剪贴板隐私设置已更新")
                                            },
                                        )
                                        GlassToggleRow(
                                            "暂停剪贴板同步", "暂停采集与同步，历史记录仍可使用",
                                            checked = clipboardPaused,
                                            onCheckedChange = {
                                                clipboardPaused = it
                                                persistConfig(if (it) "剪贴板同步已暂停" else "剪贴板同步已恢复", saveClipboardPaused = true)
                                            },
                                        )
                                        val ring = clipboardState?.optJSONArray("ring")
                                        if (ring != null && ring.length() > 0) {
                                            Spacer(Modifier.height(6.dp))
                                            val previewCount = ring.length().coerceAtMost(4)
                                            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                                for (i in 0 until previewCount) {
                                                    val item = ring.getJSONObject(i)
                                                    val pinned = item.optBoolean("pinned")
                                                    Row(
                                                        Modifier.fillMaxWidth()
                                                            .clip(RoundedCornerShape(10.dp))
                                                            .background(palette.elevated)
                                                            .border(1.dp, palette.hairline, RoundedCornerShape(10.dp))
                                                            .padding(horizontal = 11.dp, vertical = 8.dp),
                                                        horizontalArrangement = Arrangement.SpaceBetween,
                                                        verticalAlignment = Alignment.CenterVertically,
                                                    ) {
                                                        Text(
                                                            if (item.optString("kind") == "image") {
                                                                item.optJSONObject("media")?.optString("source_name")?.takeIf { it.isNotBlank() }
                                                                    ?: "图片"
                                                            } else item.optString("content").replace('\n', ' '),
                                                            fontSize = 12.5.sp,
                                                            maxLines = 1,
                                                            overflow = TextOverflow.Ellipsis,
                                                            color = palette.textPrimary,
                                                            modifier = Modifier.weight(1f).padding(end = 8.dp),
                                                        )
                                                        if (pinned) {
                                                            GlassPillBadge("置顶", palette.accentText, palette.accentSoft)
                                                        }
                                                    }
                                                }
                                            }
                                            Spacer(Modifier.height(10.dp))
                                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                                GlassButton("刷新", style = GlassButtonStyle.Ghost, compact = true, onClick = { refreshClipboard() })
                                                GlassButton(
                                                    "清空未置顶",
                                                    style = GlassButtonStyle.DangerGhost,
                                                    compact = true,
                                                    onClick = {
                                                        Core.call(this@SettingsActivity, "clipboard-clear-unpinned", background = true) { r ->
                                                            r.onSuccess {
                                                                clipboardState = it as? JSONObject
                                                                showToast("已清空未置顶记录")
                                                            }
                                                        }
                                                    },
                                                )
                                            }
                                        }
                                    }

                                    // Offline Mode Toggle
                                    GlassPanel {
                                        GlassSectionHeader("局域网直连（Friends）", "自动发现受限时，填写固定设备地址")
                                        var friendsText by remember {
                                            mutableStateOf(config.optJSONArray("clipboard_lan_friends")?.let { array ->
                                                (0 until array.length()).joinToString("\n") { array.optString(it) }
                                            }.orEmpty())
                                        }
                                        GlassTextField(
                                            value = friendsText,
                                            onValueChange = {
                                                friendsText = it
                                                config.put("clipboard_lan_friends", JSONArray(it.split(',', '，', '\n', '\r')
                                                    .map(String::trim).filter(String::isNotEmpty).distinct()))
                                                textFieldsDirty = true
                                            },
                                            label = "固定直连地址（逗号或换行分隔）",
                                            placeholder = "192.168.1.10:53317",
                                            singleLine = false,
                                            minLines = 2,
                                        )
                                        var portText by remember {
                                            mutableStateOf(if (config.isNull("localsend_port")) "53317" else config.optString("localsend_port", "53317"))
                                        }
                                        GlassTextField(value = portText, onValueChange = {
                                            portText = it
                                            config.put("localsend_port", it)
                                            textFieldsDirty = true
                                        }, label = "固定监听端口", placeholder = "53317")
                                    }

                                    GlassPanel(tinted = offline) {
                                        GlassToggleRow(
                                            "纯离线模式",
                                            "物理阻断一切局域网与外部网络请求，本地输入与离线模型依然完整可用",
                                            checked = offline,
                                            showDivider = false,
                                            onCheckedChange = {
                                                offline = it
                                                if (it) ContinuumOffer.pending?.stop()
                                                Core.call(
                                                    this@SettingsActivity,
                                                    "set-pure-offline",
                                                    json("enabled" to it),
                                                    auxiliary = true,
                                                )
                                                persistConfig(if (it) "已进入纯离线模式" else "已恢复网络协同")
                                            },
                                        )
                                    }

                                    // Sync Health & Android 10+ Background Helper Card
                                    GlassPanel {
                                        GlassSectionHeader(
                                            "跨端同步链路与后台增强",
                                            "Android 10+ 后台复制限制：可将「Vitral 剪贴板同步」添加到下拉快捷磁贴，或通过系统分享菜单直发跨端",
                                            trailing = {
                                                GlassButton(
                                                    "检查连接",
                                                    style = GlassButtonStyle.Ghost,
                                                    enabled = !busy && !offline,
                                                    onClick = {
                                                        persistCloudConfig {
                                                            Core.call(this@SettingsActivity, "cloud-check", background = true) { r ->
                                                                busy = false
                                                                refreshClipboard()
                                                                showToast(r.fold({ "云端连接正常" }, { it.message.orEmpty() }))
                                                            }
                                                        }
                                                    },
                                                )
                                            },
                                        )
                                        syncHealth?.let { st ->
                                            val lanErr =
                                                if (st.isNull("last_lan_error")) ""
                                                else st.optString("last_lan_error", "")
                                            val cloudErr =
                                                if (st.isNull("last_cloud_error")) ""
                                                else st.optString("last_cloud_error", "")
                                            val lanLabel =
                                                when {
                                                    st.optBoolean("pure_offline") -> "纯离线阻断"
                                                    lanErr.isNotEmpty() -> "异常：$lanErr"
                                                    else -> "${st.optInt("lan_peer_count")} 台节点"
                                                }
                                            val cloudLabel =
                                                when {
                                                    st.optBoolean("pure_offline") -> "纯离线阻断"
                                                    !st.optBoolean("cloud_configured") -> "未配置"
                                                    cloudErr.isNotEmpty() -> "异常：$cloudErr"
                                                    st.optLong("last_cloud_sync_ms") > 0 -> "已同步"
                                                    else -> "已配置 · 尚未同步"
                                                }
                                            Row(
                                                Modifier.fillMaxWidth(),
                                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                            ) {
                                                UsageTile("局域网", lanLabel, Modifier.weight(1f))
                                                UsageTile("私有云", cloudLabel, Modifier.weight(1f))
                                                UsageTile(
                                                    "本地快照",
                                                    "${st.optInt("backup_count")} 份",
                                                    Modifier.weight(1f),
                                                )
                                            }
                                        }
                                    }

                                    // Koofr WebDAV Sync
                                    GlassPanel {
                                        GlassSectionHeader(
                                            "Koofr WebDAV 私有云同步",
                                            "端到端加密同步词频、词库与置顶剪贴板",
                                            trailing = {
                                                GlassPillBadge(T.Brand.cloudRoot, palette.textSecondary, palette.elevated)
                                            },
                                        )
                                        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                            ConfigField(config, "koofr_endpoint", "WebDAV 端点", "输入 WebDAV 地址") {
                                                textFieldsDirty = true
                                            }
                                            ConfigField(config, "koofr_username", "账户邮箱", "name@example.com") {
                                                textFieldsDirty = true
                                            }
                                            ConfigField(config, "koofr_password", "独立应用密码", "留空保持不变", secret = true) {
                                                textFieldsDirty = true
                                            }
                                            ConfigField(config, "sync_key", "端到端同步密钥", "跨设备一致即可还原", secret = true) {
                                                textFieldsDirty = true
                                            }
                                        }
                                        storageUsage?.let { (lex, clip, relay) ->
                                            Spacer(Modifier.height(12.dp))
                                            Row(
                                                Modifier.fillMaxWidth(),
                                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                            ) {
                                                UsageTile("词库", formatBytes(lex), Modifier.weight(1f))
                                                UsageTile("剪贴板", formatBytes(clip), Modifier.weight(1f))
                                                UsageTile("中转区", formatBytes(relay), Modifier.weight(1f))
                                            }
                                        }
                                        Spacer(Modifier.height(12.dp))
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            GlassButton(
                                                "立即同步",
                                                style = GlassButtonStyle.AccentSoft,
                                                enabled = !busy && !offline,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    persistCloudConfig {
                                                        Core.call(this@SettingsActivity, "sync-now", background = true) { r ->
                                                            busy = false
                                                            r.onSuccess { syncHealth = it as? JSONObject }
                                                            showToast(r.fold({ "已完成云端同步" }, { it.message.orEmpty() }))
                                                        }
                                                    }
                                                },
                                            )
                                            GlassButton(
                                                "云端恢复",
                                                style = GlassButtonStyle.Ghost,
                                                enabled = !busy && !offline,
                                                onClick = {
                                                    persistCloudConfig {
                                                        val pauseVersionAtRestore = Core.currentClipboardPausedVersion()
                                                        Core.call(
                                                            this@SettingsActivity,
                                                            "restore-from-koofr",
                                                            json("config" to JSONObject()),
                                                            true,
                                                        ) { r ->
                                                            r.onSuccess { value ->
                                                                val result = value as JSONObject
                                                                val restored = result.getJSONObject("preferences")
                                                                for (key in restored.keys()) config.put(key, restored.get(key))
                                                                clipboardPaused =
                                                                    if (restored.has("clipboard_paused") &&
                                                                        Core.currentClipboardPausedVersion() == pauseVersionAtRestore
                                                                    ) {
                                                                        restored.optBoolean("clipboard_paused", false)
                                                                    } else {
                                                                        Core.settings(this@SettingsActivity).optBoolean("clipboard_paused", clipboardPaused)
                                                                    }
                                                                config.put("clipboard_paused", clipboardPaused)
                                                                flypy = config.optString("schema") == "double_pinyin_flypy"
                                                                capacity = config.optInt("clipboard_ring_capacity", 50).toFloat()
                                                                Core.save(this@SettingsActivity, config) { saved ->
                                                                    busy = false
                                                                    showToast(
                                                                        saved.fold(
                                                                            { "已恢复 ${result.optInt("snapshots_applied")} 项" },
                                                                            { it.message.orEmpty() },
                                                                        )
                                                                    )
                                                                }
                                                            }.onFailure {
                                                                busy = false
                                                                showToast(it.message.orEmpty())
                                                            }
                                                        }
                                                    }
                                                },
                                            )
                                            GlassButton(
                                                "用量",
                                                style = GlassButtonStyle.Ghost,
                                                enabled = !busy && !offline,
                                                onClick = {
                                                    persistCloudConfig {
                                                        Core.call(this@SettingsActivity, "storage", background = true) { r ->
                                                            busy = false
                                                            r.onSuccess {
                                                                val v = it as JSONObject
                                                                storageUsage = Triple(v.optLong("lexicon"), v.optLong("clipboard"), v.optLong("relay"))
                                                                showToast("已刷新云端用量")
                                                            }.onFailure { showToast(it.message.orEmpty()) }
                                                        }
                                                    }
                                                },
                                            )
                                        }
                                    }

                                    if (!offline) ContinuumPanel()

                                    // Air Transfer
                                    GlassPanel {
                                        val visibleTransferTasks =
                                            remember(transferTasks) { selectVisibleRelayTransferTasks(transferTasks) }
                                        GlassSectionHeader(
                                            "常驻设备与隔空闪传",
                                            "支持最高 8 GiB 流式传输，同网局域网直连、跨网分片加密经云端投递与后台收件",
                                        )
                                        localRelayDevice?.let { local ->
                                            val localSummary =
                                                formatLocalRelayDeviceSummary(
                                                    deviceName = local.optString("device_name"),
                                                    platform = local.optString("platform"),
                                                    deviceId = local.optString("device_id"),
                                                )
                                            Box(
                                                Modifier.fillMaxWidth()
                                                    .clip(RoundedCornerShape(10.dp))
                                                    .background(palette.fieldBg)
                                                    .border(1.dp, palette.hairline, RoundedCornerShape(10.dp))
                                                    .padding(horizontal = 12.dp, vertical = 8.dp),
                                            ) {
                                                Text(
                                                    localSummary,
                                                    fontSize = 12.sp,
                                                    color = palette.textSecondary,
                                                    maxLines = 1,
                                                    overflow = TextOverflow.Ellipsis,
                                                )
                                            }
                                            Spacer(Modifier.height(8.dp))
                                        }
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            GlassButton(
                                                "刷新设备",
                                                style = GlassButtonStyle.AccentSoft,
                                                enabled = !busy && !offline,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    refreshRelayDevices(syncRemote = true, silent = false)
                                                },
                                            )
                                            GlassButton(
                                                "刷新收件箱",
                                                style = GlassButtonStyle.Ghost,
                                                enabled = !busy && !offline,
                                                onClick = { readInbox(silent = false) },
                                            )
                                        }
                                        if (devices.isEmpty() && visibleTransferTasks.isEmpty() && received.isEmpty()) {
                                            Spacer(Modifier.height(8.dp))
                                            Text(
                                                if (offline) "纯离线模式下暂停设备同步与自动收件"
                                                else "暂无常驻设备或待保存文件，点击刷新以同步局域网与云端名片",
                                                fontSize = 12.sp,
                                                color = palette.textSecondary,
                                            )
                                        }
                                        if (devices.isNotEmpty() || visibleTransferTasks.isNotEmpty() || received.isNotEmpty()) {
                                            Spacer(Modifier.height(10.dp))
                                            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                                                devices.forEach { device ->
                                                    val cloudConfigured =
                                                        !offline &&
                                                            (syncHealth?.optBoolean("cloud_configured")
                                                                ?: (config.optString("koofr_endpoint").isNotBlank() &&
                                                                    config.optString("koofr_username").isNotBlank()))
                                                    val channel =
                                                        formatRelayDeviceChannel(device, cloudConfigured = cloudConfigured)
                                                    val deviceId = device.optString("device_id")
                                                    val shortId = formatRelayShortDeviceId(deviceId)
                                                    val platformLabel =
                                                        formatRelayPlatformLabel(device.optString("platform"))
                                                    val removing = deviceId in removingDeviceIds
                                                    val canSend = !busy && !offline && !removing && deviceId.isNotBlank()
                                                    val triggerSend: () -> Unit = {
                                                        destination = deviceId
                                                        transfer.launch(arrayOf("*/*"))
                                                    }
                                                    Row(
                                                        Modifier.fillMaxWidth()
                                                            .clip(RoundedCornerShape(12.dp))
                                                            .background(palette.elevated)
                                                            .border(1.dp, palette.hairline, RoundedCornerShape(12.dp))
                                                            .padding(horizontal = 12.dp, vertical = 10.dp),
                                                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                                                        verticalAlignment = Alignment.CenterVertically,
                                                    ) {
                                                        Column(
                                                            modifier =
                                                                Modifier.weight(1f)
                                                                    .clip(RoundedCornerShape(8.dp))
                                                                    .clickable(enabled = canSend, onClick = triggerSend)
                                                                    .padding(vertical = 2.dp),
                                                            verticalArrangement = Arrangement.spacedBy(5.dp),
                                                        ) {
                                                            Row(
                                                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                                                verticalAlignment = Alignment.CenterVertically,
                                                            ) {
                                                                Text(
                                                                    device.optString("device_name")
                                                                        .ifBlank { shortId.ifBlank { deviceId } },
                                                                    fontWeight = FontWeight.Medium,
                                                                    color = palette.textPrimary,
                                                                    maxLines = 1,
                                                                    overflow = TextOverflow.Ellipsis,
                                                                    modifier = Modifier.weight(1f, fill = false),
                                                                )
                                                                GlassPillBadge(
                                                                    platformLabel,
                                                                    palette.textSecondary,
                                                                    palette.fieldBg,
                                                                )
                                                            }
                                                            Row(
                                                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                                                verticalAlignment = Alignment.CenterVertically,
                                                            ) {
                                                                GlassPillBadge(
                                                                    channel.label,
                                                                    when {
                                                                        channel.lanAvailable -> palette.success
                                                                        channel.wanDeliverable -> palette.accentText
                                                                        else -> palette.textSecondary
                                                                    },
                                                                    when {
                                                                        channel.lanAvailable -> palette.successSoft
                                                                        channel.wanDeliverable -> palette.accentSoft
                                                                        else -> palette.fieldBg
                                                                    },
                                                                )
                                                                if (shortId.isNotEmpty()) {
                                                                    Text(
                                                                        "ID $shortId",
                                                                        fontSize = 11.sp,
                                                                        color = palette.textSecondary,
                                                                        fontFamily = FontFamily.Monospace,
                                                                        maxLines = 1,
                                                                        overflow = TextOverflow.Ellipsis,
                                                                    )
                                                                }
                                                            }
                                                        }
                                                        Column(
                                                            horizontalAlignment = Alignment.End,
                                                            verticalArrangement = Arrangement.spacedBy(6.dp),
                                                        ) {
                                                            GlassPillBadge(
                                                                "发送文件 ›",
                                                                palette.accentText,
                                                                palette.accentSoft,
                                                                modifier = Modifier.clickable(enabled = canSend, onClick = triggerSend),
                                                            )
                                                            GlassButton(
                                                                "移除",
                                                                style = GlassButtonStyle.DangerGhost,
                                                                compact = true,
                                                                enabled = !busy && !removing && deviceId.isNotBlank(),
                                                                onClick = { removeRelayDevice(deviceId) },
                                                            )
                                                        }
                                                    }
                                                }
                                                if (visibleTransferTasks.isNotEmpty()) {
                                                    Text(
                                                        "传输任务",
                                                        fontSize = 12.sp,
                                                        fontWeight = FontWeight.Medium,
                                                        color = palette.textSecondary,
                                                    )
                                                    visibleTransferTasks.forEach { task ->
                                                        val progress = task.progressFraction
                                                        val barColor =
                                                            when (task.state) {
                                                                "completed" -> palette.success
                                                                "failed" -> palette.danger
                                                                "cancelled" -> palette.warning
                                                                else -> palette.accent
                                                            }
                                                        Column(
                                                            Modifier.fillMaxWidth()
                                                                .clip(RoundedCornerShape(12.dp))
                                                                .background(palette.elevated)
                                                                .border(1.dp, palette.hairline, RoundedCornerShape(12.dp))
                                                                .padding(horizontal = 12.dp, vertical = 10.dp),
                                                            verticalArrangement = Arrangement.spacedBy(6.dp),
                                                        ) {
                                                            Row(
                                                                Modifier.fillMaxWidth(),
                                                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                                                verticalAlignment = Alignment.CenterVertically,
                                                            ) {
                                                                Text(
                                                                    "${formatRelayTransferDirection(task)} · ${formatRelayTransferTitle(task)}",
                                                                    fontWeight = FontWeight.Medium,
                                                                    color = palette.textPrimary,
                                                                    maxLines = 1,
                                                                    overflow = TextOverflow.Ellipsis,
                                                                    modifier = Modifier.weight(1f),
                                                                )
                                                                if (task.isRunning) {
                                                                    GlassButton(
                                                                        "取消",
                                                                        style = GlassButtonStyle.DangerGhost,
                                                                        compact = true,
                                                                        enabled = task.taskId !in cancellingTaskIds,
                                                                        onClick = { cancelRelayTransfer(task.taskId) },
                                                                    )
                                                                }
                                                            }
                                                            Row(
                                                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                                                verticalAlignment = Alignment.CenterVertically,
                                                            ) {
                                                                GlassPillBadge(
                                                                    formatRelayTransferTransport(task.transport),
                                                                    when (task.transport) {
                                                                        "lan" -> palette.success
                                                                        "webdav" -> palette.accentText
                                                                        else -> palette.textSecondary
                                                                    },
                                                                    when (task.transport) {
                                                                        "lan" -> palette.successSoft
                                                                        "webdav" -> palette.accentSoft
                                                                        else -> palette.fieldBg
                                                                    },
                                                                )
                                                                GlassPillBadge(
                                                                    formatRelayTransferState(task.state),
                                                                    when (task.state) {
                                                                        "running" -> palette.accentText
                                                                        "completed" -> palette.success
                                                                        "cancelled" -> palette.warning
                                                                        "failed" -> palette.danger
                                                                        else -> palette.textSecondary
                                                                    },
                                                                    when (task.state) {
                                                                        "running" -> palette.accentSoft
                                                                        "completed" -> palette.successSoft
                                                                        "cancelled" -> palette.warningSoft
                                                                        "failed" -> palette.dangerSoft
                                                                        else -> palette.fieldBg
                                                                    },
                                                                )
                                                            }
                                                            if (task.isRunning && progress == null) {
                                                                LinearProgressIndicator(
                                                                    modifier =
                                                                        Modifier.fillMaxWidth()
                                                                            .height(6.dp)
                                                                            .clip(CircleShape),
                                                                    color = barColor,
                                                                    trackColor = palette.fieldBg,
                                                                )
                                                            } else {
                                                                LinearProgressIndicator(
                                                                    progress = { (progress ?: 0f).coerceIn(0f, 1f) },
                                                                    modifier =
                                                                        Modifier.fillMaxWidth()
                                                                            .height(6.dp)
                                                                            .clip(CircleShape),
                                                                    color = barColor,
                                                                    trackColor = palette.fieldBg,
                                                                    gapSize = 0.dp,
                                                                    drawStopIndicator = {},
                                                                )
                                                            }
                                                            Text(
                                                                formatRelayTransferProgress(task),
                                                                fontSize = 11.5.sp,
                                                                fontFamily = FontFamily.Monospace,
                                                                color = palette.textSecondary,
                                                            )
                                                            if (task.state == "failed" && !task.error.isNullOrBlank()) {
                                                                Text(
                                                                    "失败原因：${summarizeNotice(task.error)}",
                                                                    fontSize = 11.5.sp,
                                                                    color = palette.danger,
                                                                )
                                                            }
                                                        }
                                                    }
                                                }
                                                if (received.isNotEmpty()) {
                                                    Text(
                                                        "已收暂存文件（${received.size}）",
                                                        fontSize = 12.sp,
                                                        fontWeight = FontWeight.Medium,
                                                        color = palette.textSecondary,
                                                    )
                                                }
                                                received.forEach { file ->
                                                    val srcTag =
                                                        when (file.source.lowercase()) {
                                                            "lan" -> "局域网直连"
                                                            "webdav", "cloud" -> "云端投递"
                                                            else -> "已暂存"
                                                        }
                                                    Row(
                                                        Modifier.fillMaxWidth()
                                                            .clip(RoundedCornerShape(12.dp))
                                                            .background(palette.elevated)
                                                            .border(1.dp, palette.hairline, RoundedCornerShape(12.dp))
                                                            .padding(horizontal = 12.dp, vertical = 10.dp),
                                                        verticalAlignment = Alignment.CenterVertically,
                                                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                                                    ) {
                                                        Column(modifier = Modifier.weight(1f)) {
                                                            Text(
                                                                file.name,
                                                                fontWeight = FontWeight.Medium,
                                                                color = palette.textPrimary,
                                                            )
                                                            Text(
                                                                "${formatBytes(file.size)} · $srcTag",
                                                                fontSize = 12.sp,
                                                                color = palette.textSecondary,
                                                            )
                                                        }
                                                        GlassButton(
                                                            "保存",
                                                            style = GlassButtonStyle.AccentSoft,
                                                            enabled = !busy,
                                                            onClick = {
                                                                exportItem = file
                                                                exportItemId = file.transferId
                                                                exportItemPath = file.file.canonicalPath
                                                                export.launch(file.name)
                                                            },
                                                        )
                                                        GlassButton(
                                                            "清除",
                                                            style = GlassButtonStyle.DangerGhost,
                                                            enabled = !busy,
                                                            onClick = { discardInboxItem(file) },
                                                        )
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                2 -> {
                                    // ==================== TAB 2: LOCAL MODEL CENTER ====================
                                    val state = modelsState
                                    val totalRamMb = state?.optLong("total_ram_mb", 0L) ?: 0L
                                    val ramTier = state?.optString("ram_tier", "unknown").orEmpty()
                                    val tierLabel =
                                        when (ramTier) {
                                            "low" -> "轻量档位"
                                            "standard" -> "标准档位"
                                            "high" -> "高性能档位"
                                            else -> "检测中"
                                        }
                                    val ramBadge =
                                        if (totalRamMb > 0L)
                                            String.format(Locale.US, "%.1f GB · %s", totalRamMb / 1024.0, tierLabel)
                                        else "检测内存中…"

                                    GlassPanel(tinted = true) {
                                        GlassSectionHeader(
                                            "本机模型中心",
                                            if (offline) "纯离线模式已开启：可自由启停已下载的本地模型"
                                            else "语法、手写、重排与离线语音按需下载并热加载",
                                            trailing = {
                                                GlassPillBadge(ramBadge, palette.accentText, palette.accentSoft)
                                            },
                                        )
                                        ConfigField(config, "model_catalog_url", "自定义模型目录地址（可选）", "留空使用官方目录") {
                                            textFieldsDirty = true
                                        }
                                        Spacer(Modifier.height(10.dp))
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            GlassButton("刷新状态", style = GlassButtonStyle.Ghost, enabled = !busy, onClick = { refreshModels(false) })
                                            GlassButton(
                                                "检查目录更新",
                                                style = GlassButtonStyle.AccentSoft,
                                                enabled = !busy && !offline,
                                                modifier = Modifier.weight(1f),
                                                onClick = {
                                                    busy = true
                                                    val url = config.optString("model_catalog_url").trim()
                                                    val payload = if (url.isNotEmpty()) json("url" to url) else JSONObject()
                                                    Core.call(this@SettingsActivity, "models-refresh-catalog", payload, true) { r ->
                                                        busy = false
                                                        r.onSuccess {
                                                            modelsState = it as? JSONObject
                                                            showToast("模型目录已更新")
                                                        }.onFailure { showToast(it.message.orEmpty()) }
                                                    }
                                                },
                                            )
                                        }
                                    }

                                    val models = state?.optJSONArray("models")
                                    if (models == null || models.length() == 0) {
                                        GlassPanel {
                                            Text("正在读取本机模型状态…", fontSize = 13.sp, color = palette.textSecondary)
                                        }
                                    } else {
                                        data class ModelGroupDef(
                                            val id: String,
                                            val title: String,
                                            val subtitle: String,
                                            val caps: List<String>,
                                        )
                                        data class CapDef(
                                            val id: String,
                                            val title: String,
                                            val subtitle: String,
                                        )
                                        val groupDefs =
                                            listOf(
                                                ModelGroupDef(
                                                    "input",
                                                    "输入与语言增强",
                                                    "万象长句语法解码与上下文语义重排",
                                                    listOf("grammar", "reranker"),
                                                ),
                                                ModelGroupDef(
                                                    "multimodal",
                                                    "多模态交互",
                                                    "离线手写认字与本地语音转写",
                                                    listOf("handwriting", "voice"),
                                                ),
                                                ModelGroupDef(
                                                    "ai",
                                                    "本地大模型与智能预测",
                                                    "端侧语境预测、用户画像蒸馏与离线 AI 工具",
                                                    listOf("local_llm"),
                                                ),
                                            )
                                        val capDefs =
                                            mapOf(
                                                "grammar" to CapDef("grammar", "中文语法模型", "提升全拼与双拼长句切分及语境排序"),
                                                "reranker" to CapDef("reranker", "语义重排模型", "连续手写模糊字位重排与语义增强"),
                                                "handwriting" to CapDef("handwriting", "离线手写识别", "单字查音与连续手写联句（含生僻字索引）"),
                                                "voice" to CapDef("voice", "离线语音转写", "SenseVoice 实时预览和 Qwen3-ASR 定稿可同时启用"),
                                                "local_llm" to CapDef("local_llm", "本地 Qwen3 推理", "按内存档位选择低 / 中 / 高精端侧预测与 AI"),
                                            )
                                        val allModels = (0 until models.length()).map { models.getJSONObject(it) }
                                        fun modelCapOf(m: JSONObject) =
                                            m.optString("capability").ifEmpty {
                                                m.optJSONObject("model")?.optString("capability").orEmpty()
                                            }
                                        fun modelTierLabel(m: JSONObject): String {
                                            val rec = m.optLong("recommended_ram_mb", 0L)
                                            return when {
                                                rec <= 2048L -> "低配 · 轻量档"
                                                rec <= 6144L -> "中配 · 均衡档"
                                                else -> "高配 · 旗舰档"
                                            }
                                        }
                                        val knownCaps = groupDefs.flatMap { it.caps }.toSet()
                                        val extraCaps = allModels.map(::modelCapOf).filter { it.isNotEmpty() && it !in knownCaps }.distinct()
                                        val effectiveGroups =
                                            if (extraCaps.isEmpty()) groupDefs
                                            else groupDefs + ModelGroupDef("other", "扩展模型", "自定义目录中的扩展能力模型", extraCaps)

                                        // Active downloads summary strip on root/mid levels
                                        val activeDls = allModels.filter { it.optJSONObject("download")?.optString("status") == "downloading" }
                                        if (activeDls.isNotEmpty() && modelCap == null) {
                                            GlassPanel(tinted = true) {
                                                Text("正在下载 (${activeDls.size})", fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold, color = palette.accentText)
                                                Spacer(Modifier.height(6.dp))
                                                activeDls.forEach { dm ->
                                                    val dl = dm.optJSONObject("download")
                                                    val total = dl?.optLong("total_bytes", 1L)?.coerceAtLeast(1L) ?: 1L
                                                    val done = dl?.optLong("downloaded_bytes", 0L)?.coerceIn(0L, total) ?: 0L
                                                    val pct = ((done * 100L) / total).toInt()
                                                    Row(
                                                        Modifier.fillMaxWidth().padding(vertical = 3.dp),
                                                        horizontalArrangement = Arrangement.SpaceBetween,
                                                    ) {
                                                        Text(dm.optString("name"), fontSize = 12.sp, color = palette.textPrimary, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                                        Text("$pct%", fontSize = 12.sp, fontFamily = FontFamily.Monospace, color = palette.accentText)
                                                    }
                                                }
                                            }
                                        }

                                        // Breadcrumb navigation when drilled into a category
                                        if (modelGroup != null) {
                                            val curGroup = effectiveGroups.find { it.id == modelGroup }
                                            val curCapDef = modelCap?.let { capDefs[it] ?: CapDef(it, it, "") }
                                            GlassPanel(padding = PaddingValues(horizontal = 14.dp, vertical = 10.dp)) {
                                                Row(
                                                    Modifier.fillMaxWidth(),
                                                    horizontalArrangement = Arrangement.SpaceBetween,
                                                    verticalAlignment = Alignment.CenterVertically,
                                                ) {
                                                    Row(
                                                        verticalAlignment = Alignment.CenterVertically,
                                                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                                                        modifier = Modifier.weight(1f),
                                                    ) {
                                                        Text(
                                                            "模型目录",
                                                            fontSize = 12.5.sp,
                                                            color = palette.accentText,
                                                            fontWeight = FontWeight.Medium,
                                                            modifier = Modifier.clickable {
                                                                modelGroup = null
                                                                modelCap = null
                                                            },
                                                        )
                                                        if (curGroup != null) {
                                                            Text("›", fontSize = 12.5.sp, color = palette.textSecondary)
                                                            Text(
                                                                curGroup.title,
                                                                fontSize = 12.5.sp,
                                                                color = if (curCapDef != null) palette.accentText else palette.textPrimary,
                                                                fontWeight = FontWeight.SemiBold,
                                                                modifier = Modifier.clickable { modelCap = null },
                                                            )
                                                        }
                                                        if (curCapDef != null) {
                                                            Text("›", fontSize = 12.5.sp, color = palette.textSecondary)
                                                            Text(
                                                                curCapDef.title,
                                                                fontSize = 12.5.sp,
                                                                color = palette.textPrimary,
                                                                fontWeight = FontWeight.SemiBold,
                                                                maxLines = 1,
                                                                overflow = TextOverflow.Ellipsis,
                                                            )
                                                        }
                                                    }
                                                    GlassButton(
                                                        "← 返回",
                                                        style = GlassButtonStyle.Ghost,
                                                        compact = true,
                                                        onClick = {
                                                            if (modelCap != null) modelCap = null
                                                            else modelGroup = null
                                                        },
                                                    )
                                                }
                                            }
                                        }

                                        when {
                                            // Level 1: Primary Categories
                                            modelGroup == null -> {
                                                effectiveGroups.forEach { grp ->
                                                    val grpModels = allModels.filter { modelCapOf(it) in grp.caps }
                                                    if (grpModels.isEmpty()) return@forEach
                                                    val activeCnt = grpModels.count { it.optBoolean("active") }
                                                    val installedCnt = grpModels.count { it.optBoolean("installed") || it.optBoolean("bundled") }
                                                    GlassPanel {
                                                        Row(
                                                            Modifier.fillMaxWidth().clickable {
                                                                modelGroup = grp.id
                                                                val availCaps = grp.caps.filter { cap -> grpModels.any { modelCapOf(it) == cap } }
                                                                modelCap = if (availCaps.size == 1) availCaps.first() else null
                                                            },
                                                            horizontalArrangement = Arrangement.SpaceBetween,
                                                            verticalAlignment = Alignment.CenterVertically,
                                                        ) {
                                                            Column(Modifier.weight(1f).padding(end = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                                                Text(grp.title, fontSize = 15.5.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary)
                                                                Text(grp.subtitle, fontSize = 12.sp, lineHeight = 17.sp, color = palette.textSecondary)
                                                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                                                    GlassPillBadge(
                                                                        if (activeCnt > 0) "已启用 $activeCnt 项" else "共 ${grpModels.size} 个模型",
                                                                        if (activeCnt > 0) palette.success else palette.textSecondary,
                                                                        if (activeCnt > 0) palette.successSoft else palette.elevated,
                                                                    )
                                                                    if (installedCnt > 0) {
                                                                        GlassPillBadge("已安装 $installedCnt", palette.accentText, palette.accentSoft)
                                                                    }
                                                                }
                                                            }
                                                            Text("›", fontSize = 22.sp, color = palette.textSecondary)
                                                        }
                                                    }
                                                }
                                            }

                                            // Level 2: Sub-feature Categories within Selected Primary Category
                                            modelCap == null -> {
                                                val grp = effectiveGroups.find { it.id == modelGroup }
                                                val subCaps = grp?.caps.orEmpty().filter { cap -> allModels.any { modelCapOf(it) == cap } }
                                                subCaps.forEach { cap ->
                                                    val capDef = capDefs[cap] ?: CapDef(cap, cap, "")
                                                    val capModels = allModels.filter { modelCapOf(it) == cap }.sortedBy { it.optLong("recommended_ram_mb", 0L) }
                                                    val activeCnt = capModels.count { it.optBoolean("active") }
                                                    val tiers = capModels.map(::modelTierLabel).distinct().joinToString(" / ")
                                                    GlassPanel {
                                                        Row(
                                                            Modifier.fillMaxWidth().clickable { modelCap = cap },
                                                            horizontalArrangement = Arrangement.SpaceBetween,
                                                            verticalAlignment = Alignment.CenterVertically,
                                                        ) {
                                                            Column(Modifier.weight(1f).padding(end = 10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                                                Text(capDef.title, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, color = palette.textPrimary)
                                                                if (capDef.subtitle.isNotBlank()) {
                                                                    Text(capDef.subtitle, fontSize = 12.sp, lineHeight = 17.sp, color = palette.textSecondary)
                                                                }
                                                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                                                    GlassPillBadge(
                                                                        if (activeCnt > 0) "已启用" else "未启用",
                                                                        if (activeCnt > 0) palette.success else palette.textSecondary,
                                                                        if (activeCnt > 0) palette.successSoft else palette.elevated,
                                                                    )
                                                                    GlassPillBadge(tiers, palette.accentText, palette.accentSoft)
                                                                }
                                                            }
                                                            Text("›", fontSize = 22.sp, color = palette.textSecondary)
                                                        }
                                                    }
                                                }
                                            }

                                            // Level 3: Tiered Models (Low / Mid / High) under Selected Sub-feature
                                            else -> {
                                                if (modelCap == "local_llm") {
                                                    GlassPanel {
                                                        GlassSectionHeader(
                                                            "低配 · 内置算法预测引擎",
                                                            "无需下载大模型，基于本地词典前缀续写与个人习惯记忆实现零延迟预测",
                                                            trailing = { GlassPillBadge("内置已启用", palette.success, palette.successSoft) },
                                                        )
                                                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                                            GlassPillBadge("低配 · 零体积", palette.accentText, palette.accentSoft)
                                                            GlassPillBadge("0 MB", palette.textSecondary, palette.elevated)
                                                            GlassPillBadge("全机型推荐", palette.success, palette.successSoft)
                                                        }
                                                    }
                                                }
                                                val tiered =
                                                    allModels
                                                        .filter { modelCapOf(it) == modelCap }
                                                        .sortedBy { it.optLong("recommended_ram_mb", 0L) }
                                                tiered.forEach { m ->
                                                    val id = m.getString("id")
                                                    val name = m.getString("name")
                                                    val desc = m.optString("description")
                                                    val version = m.optString("version")
                                                    val fit = m.optString("fit")
                                                    val installed = m.optBoolean("installed")
                                                    val bundled = m.optBoolean("bundled")
                                                    val enabled = m.optBoolean("enabled")
                                                    val active = m.optBoolean("active")
                                                    val minRam = m.optLong("min_ram_mb", 0L)
                                                    val recRam = m.optLong("recommended_ram_mb", 0L)
                                                    val files = m.optJSONArray("files")
                                                    var totalBytes = 0L
                                                    if (files != null) {
                                                        for (fi in 0 until files.length()) {
                                                            totalBytes += files.getJSONObject(fi).optLong("size", 0L)
                                                        }
                                                    }
                                                    val dl = m.optJSONObject("download")
                                                    val dlStatus = dl?.optString("status").orEmpty()
                                                    val downloading = dlStatus == "downloading"
                                                    val statusText =
                                                        when {
                                                            downloading -> "下载中"
                                                            active && installed -> "已启用"
                                                            active && bundled -> "内置启用"
                                                            installed -> "已下载"
                                                            bundled -> "本地内置"
                                                            else -> "未下载"
                                                        }
                                                    val (badgeFg, badgeBg) =
                                                        when {
                                                            downloading -> palette.accentText to palette.accentSoft
                                                            active -> palette.success to palette.successSoft
                                                            fit == "exceeds_ram" -> palette.warning to palette.warningSoft
                                                            installed || bundled -> palette.accentText to palette.accentSoft
                                                            else -> palette.textSecondary to palette.elevated
                                                        }

                                                    GlassPanel {
                                                        GlassSectionHeader(
                                                            name,
                                                            desc,
                                                            trailing = { GlassPillBadge(statusText, badgeFg, badgeBg) },
                                                        )
                                                        ModelReadiness(m) { refreshModels() }
                                                        Row(
                                                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                                                            verticalAlignment = Alignment.CenterVertically,
                                                        ) {
                                                            GlassPillBadge(modelTierLabel(m), palette.accentText, palette.accentSoft)
                                                            GlassPillBadge(formatBytes(totalBytes), palette.textSecondary, palette.elevated)
                                                            GlassPillBadge(
                                                                when (fit) {
                                                                    "recommended" -> "内存推荐"
                                                                    "compatible" -> "内存兼容"
                                                                    "exceeds_ram" -> "超出推荐内存"
                                                                    else -> fit
                                                                },
                                                                if (fit == "exceeds_ram") palette.warning else palette.success,
                                                                if (fit == "exceeds_ram") palette.warningSoft else palette.successSoft,
                                                            )
                                                        }
                                                        Spacer(Modifier.height(6.dp))
                                                        Text(
                                                            String.format(
                                                                Locale.US,
                                                                "版本 v%s · 内存要求：最低 %.1f GB · 推荐 %.1f GB",
                                                                version,
                                                                minRam / 1024.0,
                                                                recRam / 1024.0,
                                                            ),
                                                            fontSize = 11.5.sp,
                                                            color = palette.textSecondary,
                                                        )

                                                        if (downloading && dl != null) {
                                                            val dlTotal = dl.optLong("total_bytes", totalBytes).coerceAtLeast(1L)
                                                            val dlDone = dl.optLong("downloaded_bytes", 0L).coerceIn(0L, dlTotal)
                                                            val prog = dlDone.toFloat() / dlTotal.toFloat()
                                                            Spacer(Modifier.height(10.dp))
                                                            Box(
                                                                Modifier.fillMaxWidth()
                                                                    .height(6.dp)
                                                                    .clip(CircleShape)
                                                                    .background(palette.elevated)
                                                            ) {
                                                                Box(
                                                                    Modifier.fillMaxWidth(prog)
                                                                        .fillMaxHeight()
                                                                        .clip(CircleShape)
                                                                        .background(palette.accent)
                                                                )
                                                            }
                                                            Spacer(Modifier.height(4.dp))
                                                            Text(
                                                                "${formatBytes(dlDone)} / ${formatBytes(dlTotal)} (${(prog * 100).roundToInt()}%)",
                                                                fontSize = 11.5.sp,
                                                                fontFamily = FontFamily.Monospace,
                                                                color = palette.textSecondary,
                                                            )
                                                        } else if (dlStatus == "failed") {
                                                            val err = dl?.optString("error").orEmpty()
                                                            if (err.isNotBlank()) {
                                                                Spacer(Modifier.height(6.dp))
                                                                Text("下载失败：$err", fontSize = 12.sp, color = palette.danger)
                                                            }
                                                        }

                                                        Spacer(Modifier.height(10.dp))
                                                        GlassHairline()
                                                        Spacer(Modifier.height(10.dp))
                                                        Row(
                                                            Modifier.fillMaxWidth(),
                                                            horizontalArrangement = Arrangement.SpaceBetween,
                                                            verticalAlignment = Alignment.CenterVertically,
                                                        ) {
                                                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                                                if (downloading) {
                                                                    GlassButton(
                                                                        "取消下载",
                                                                        style = GlassButtonStyle.Ghost,
                                                                        compact = true,
                                                                        enabled = !busy,
                                                                        onClick = {
                                                                            Core.call(this@SettingsActivity, "models-cancel", json("id" to id), true) { r ->
                                                                                r.onSuccess {
                                                                                    modelsState = it as? JSONObject
                                                                                    showToast("已取消下载")
                                                                                }.onFailure { showToast(it.message.orEmpty()) }
                                                                            }
                                                                        },
                                                                    )
                                                                } else if (!installed) {
                                                                    GlassButton(
                                                                        when {
                                                                            dlStatus == "failed" -> "重试下载"
                                                                            fit == "exceeds_ram" -> "仍要下载"
                                                                            else -> "下载并启用"
                                                                        },
                                                                        style = GlassButtonStyle.AccentSoft,
                                                                        compact = true,
                                                                        enabled = !busy && !offline,
                                                                        onClick = {
                                                                            busy = true
                                                                            Core.call(this@SettingsActivity, "models-download", json("id" to id), true) { r ->
                                                                                busy = false
                                                                                r.onSuccess {
                                                                                    modelsState = it as? JSONObject
                                                                                    showToast("开始下载「$name」")
                                                                                }.onFailure { showToast(it.message.orEmpty()) }
                                                                            }
                                                                        },
                                                                    )
                                                                }
                                                                if (installed && !downloading) {
                                                                    GlassButton(
                                                                        if (confirmDeleteModelId == id) "确认删除" else "删除",
                                                                        style = GlassButtonStyle.DangerGhost,
                                                                        compact = true,
                                                                        enabled = !busy,
                                                                        onClick = {
                                                                            if (confirmDeleteModelId != id) {
                                                                                confirmDeleteModelId = id
                                                                                showToast("再次点击「确认删除」以清理「$name」")
                                                                                return@GlassButton
                                                                            }
                                                                            confirmDeleteModelId = null
                                                                            busy = true
                                                                            Core.call(this@SettingsActivity, "models-delete", json("id" to id), true) { r ->
                                                                                busy = false
                                                                                r.onSuccess {
                                                                                    modelsState = it as? JSONObject
                                                                                    showToast("已删除「$name」")
                                                                                }.onFailure { showToast(it.message.orEmpty()) }
                                                                            }
                                                                        },
                                                                    )
                                                                }
                                                            }
                                                            GlassSwitch(
                                                                checked = enabled && (installed || bundled),
                                                                enabled = !busy && !downloading && (installed || bundled),
                                                                contentDesc = "启用$name",
                                                                onCheckedChange = { next ->
                                                                    val replacedPeer =
                                                                        if (next) {
                                                                            tiered
                                                                                .firstOrNull {
                                                                                    it.optString("id") != id &&
                                                                                        it.optBoolean("active")
                                                                                }
                                                                                ?.optString("name")
                                                                                .orEmpty()
                                                                        } else ""
                                                                    busy = true
                                                                    Core.call(
                                                                        this@SettingsActivity,
                                                                        "models-set-enabled",
                                                                        json("id" to id, "enabled" to next),
                                                                        true,
                                                                    ) { r ->
                                                                        busy = false
                                                                        r.onSuccess {
                                                                            modelsState = it as? JSONObject
                                                                            showToast(
                                                                                when {
                                                                                    next && replacedPeer.isNotEmpty() ->
                                                                                        "已切换为「$name」，已自动关闭「$replacedPeer」"
                                                                                    next -> "已启用「$name」"
                                                                                    else -> "已停用「$name」"
                                                                                }
                                                                            )
                                                                        }.onFailure { showToast(it.message.orEmpty()) }
                                                                    }
                                                                },
                                                            )
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                else -> {
                                    // ==================== TAB 3: VOICE, AI & SHORTCUTS ====================
                                    GlassPanel(tinted = true) {
                                        GlassSectionHeader(
                                            "离线录音与文本工作台",
                                            "SenseVoice / Qwen3-ASR 语音转写 · 本地 Qwen3 离线翻译与润色",
                                            trailing = {
                                                if (recording) {
                                                    GlassPillBadge("录音中", palette.danger, palette.dangerSoft)
                                                }
                                            },
                                        )
                                        GlassTextField(
                                            value = source,
                                            onValueChange = {
                                                source = it
                                                if (it != voiceCleanedSource && it != voiceRawSource) {
                                                    voiceCleanedSource = ""
                                                    voiceRawSource = ""
                                                }
                                            },
                                            label = "",
                                            placeholder = "输入原文，或点击下方「开始录音」进行本机离线听写…",
                                            singleLine = false,
                                            minLines = 3,
                                        )
                                        if (
                                            (voiceRawSource.isNotEmpty() && voiceCleanedSource.isNotEmpty() && voiceRawSource != voiceCleanedSource) ||
                                                prevAppliedSource.isNotEmpty()
                                        ) {
                                            Spacer(Modifier.height(6.dp))
                                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                                if (voiceRawSource.isNotEmpty() && voiceCleanedSource.isNotEmpty() && voiceRawSource != voiceCleanedSource) {
                                                    val isRaw = source == voiceRawSource
                                                    GlassButton(
                                                        if (isRaw) "切回规整" else "还原原话",
                                                        style = GlassButtonStyle.Ghost,
                                                        compact = true,
                                                        onClick = {
                                                            source = if (isRaw) voiceCleanedSource else voiceRawSource
                                                            showToast(if (isRaw) "已恢复轻度规整文本" else "已切回原始听写文本")
                                                        },
                                                    )
                                                }
                                                if (prevAppliedSource.isNotEmpty()) {
                                                    GlassButton(
                                                        "撤销替换",
                                                        style = GlassButtonStyle.Ghost,
                                                        compact = true,
                                                        onClick = {
                                                            source = prevAppliedSource
                                                            prevAppliedSource = ""
                                                            showToast("已恢复替换前原文")
                                                        },
                                                    )
                                                }
                                            }
                                        }
                                        Spacer(Modifier.height(10.dp))
                                        GlassSegmentedControl(
                                            options = listOf("en" to "译为英语", "zh" to "译为中文", "ja" to "译为日语"),
                                            selected = targetLang,
                                            onSelect = { targetLang = it },
                                        )
                                        Spacer(Modifier.height(10.dp))
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            GlassButton(
                                                if (recording) "停止转写" else "开始录音",
                                                style = if (recording) GlassButtonStyle.DangerGhost else GlassButtonStyle.Primary,
                                                enabled = !busy || recording,
                                                modifier = Modifier.weight(1.2f),
                                                onClick = {
                                                    if (recording) {
                                                        recording = false
                                                        recorder.stop()
                                                    } else if (
                                                        checkSelfPermission(Manifest.permission.RECORD_AUDIO) !=
                                                            PackageManager.PERMISSION_GRANTED
                                                    ) {
                                                        microphone.launch(Manifest.permission.RECORD_AUDIO)
                                                    } else {
                                                        recording = true
                                                        busy = true
                                                        recorder.start(this@SettingsActivity) { result ->
                                                            recording = false
                                                            busy = false
                                                            result.onSuccess { outcome ->
                                                                source = outcome.transcript
                                                                voiceCleanedSource = outcome.transcript
                                                                voiceRawSource = if (outcome.cleaned) outcome.rawTranscript else ""
                                                                showToast(
                                                                    when {
                                                                        outcome.transcript.isBlank() -> "未识别到语音"
                                                                        outcome.cleaned -> "本机转写并完成轻度规整（可还原原话）"
                                                                        else -> "本机转写完成"
                                                                    }
                                                                )
                                                            }.onFailure { showToast(it.message.orEmpty()) }
                                                        }
                                                    }
                                                },
                                            )
                                            listOf("translate" to "翻译", "polish" to "润色", "summary" to "摘要").forEach { (m, label) ->
                                                GlassButton(
                                                    label,
                                                    style = GlassButtonStyle.Ghost,
                                                    compact = true,
                                                    enabled = !busy && aiStreamId == 0L && source.isNotBlank(),
                                                    onClick = {
                                                        busy = true
                                                        aiOutput = ""
                                                        aiOutputRoute = ""
                                                        Core.call(
                                                            this@SettingsActivity,
                                                            "ai-inline-start",
                                                            json("mode" to m, "text" to source, "target_lang" to targetLang),
                                                            auxiliary = true,
                                                        ) { r ->
                                                            r.onSuccess {
                                                                val obj = it as JSONObject
                                                                val st = obj.optString("status")
                                                                aiOutputRoute = obj.optString("route")
                                                                val out = obj.optString("output_text")
                                                                if (out.isNotEmpty()) aiOutput = out
                                                                if (st == "running") {
                                                                    aiStreamId = obj.optLong("id", 0L)
                                                                } else {
                                                                    busy = false
                                                                    Core.call(this@SettingsActivity, "privacy-audit", background = true) { auditRes ->
                                                                        auditRes.onSuccess { a -> privacyAudit = a as? JSONObject }
                                                                    }
                                                                    if (st == "done") {
                                                                        showToast(if (aiOutputRoute == "local") "本机离线处理完成" else "远端 AI 处理完成")
                                                                    } else {
                                                                        showToast(obj.optString("error").ifBlank { "AI 处理失败" })
                                                                    }
                                                                }
                                                            }.onFailure {
                                                                busy = false
                                                                showToast(it.message.orEmpty())
                                                            }
                                                        }
                                                    },
                                                )
                                            }
                                            if (aiStreamId > 0L) {
                                                GlassButton(
                                                    "停止",
                                                    style = GlassButtonStyle.DangerGhost,
                                                    compact = true,
                                                    onClick = {
                                                        val id = aiStreamId
                                                        if (id > 0L) {
                                                            Core.call(
                                                                this@SettingsActivity,
                                                                "ai-inline-cancel",
                                                                json("id" to id),
                                                                auxiliary = true,
                                                            )
                                                        }
                                                    },
                                                )
                                            }
                                        }
                                        if (aiOutput.isNotBlank()) {
                                            Spacer(Modifier.height(12.dp))
                                            Column(
                                                Modifier.fillMaxWidth()
                                                    .clip(RoundedCornerShape(14.dp))
                                                    .background(palette.accentSoft)
                                                    .border(1.dp, palette.accentBorder, RoundedCornerShape(14.dp))
                                                    .padding(12.dp),
                                                verticalArrangement = Arrangement.spacedBy(8.dp),
                                            ) {
                                                Row(
                                                    Modifier.fillMaxWidth(),
                                                    horizontalArrangement = Arrangement.SpaceBetween,
                                                    verticalAlignment = Alignment.CenterVertically,
                                                ) {
                                                    Row(
                                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                                        verticalAlignment = Alignment.CenterVertically,
                                                    ) {
                                                        Text("处理结果", fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = palette.accentText)
                                                        if (aiOutputRoute.isNotEmpty()) {
                                                            GlassPillBadge(
                                                                if (aiOutputRoute == "local") "本机离线" else "远端 API",
                                                                if (aiOutputRoute == "local") palette.success else palette.warning,
                                                                if (aiOutputRoute == "local") palette.successSoft else palette.warningSoft,
                                                            )
                                                        }
                                                    }
                                                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                                        GlassButton(
                                                            "复制",
                                                            style = GlassButtonStyle.Ghost,
                                                            compact = true,
                                                            onClick = {
                                                                getSystemService(ClipboardManager::class.java)
                                                                    .setPrimaryClip(ClipData.newPlainText("Vitral", aiOutput))
                                                                showToast("已复制到剪贴板")
                                                            },
                                                        )
                                                        GlassButton(
                                                            "替换原文",
                                                            style = GlassButtonStyle.Ghost,
                                                            compact = true,
                                                            onClick = {
                                                                prevAppliedSource = source
                                                                source = aiOutput
                                                                showToast("已替换原文（可撤销替换）")
                                                            },
                                                        )
                                                    }
                                                }
                                                Text(aiOutput, fontSize = 13.5.sp, lineHeight = 20.sp, color = palette.textPrimary)
                                            }
                                        }
                                    }

                                    GlassPanel {
                                        GlassSectionHeader("语音规整与 AI 服务", "本机 Qwen3 纯离线执行，也可选配远端兼容接口")
                                        Text("语音直出规整模式", fontSize = 12.sp, color = palette.textSecondary)
                                        Spacer(Modifier.height(6.dp))
                                        GlassSegmentedControl(
                                            options = listOf("off" to "原话", "light" to "轻度规整", "polish" to "保真润色"),
                                            selected = voiceCleanupMode,
                                            onSelect = {
                                                voiceCleanupMode = it
                                                persistConfig()
                                            },
                                        )
                                        Spacer(Modifier.height(10.dp))
                                        GlassToggleRow(
                                            "优先使用本机 Qwen3 模型",
                                            "纯离线模式下同样可执行翻译、润色与摘要",
                                            checked = aiPreferLocal,
                                            showDivider = false,
                                            onCheckedChange = {
                                                aiPreferLocal = it
                                                persistConfig()
                                            },
                                        )
                                        GlassToggleRow(
                                            "AI 辅助连续手写消歧",
                                            "仅在已有模糊字位候选中择优",
                                            checked = aiTier3,
                                            onCheckedChange = {
                                                aiTier3 = it
                                                persistConfig()
                                            },
                                        )
                                        Spacer(Modifier.height(8.dp))
                                        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                                            ConfigField(config, "ai_endpoint", "服务地址", "http://localhost:11434") { textFieldsDirty = true }
                                            ConfigField(config, "ai_model", "模型名称", "qwen2.5:7b") { textFieldsDirty = true }
                                            ConfigField(config, "ai_api_key", "API 密钥", "本地模型可留空", secret = true) { textFieldsDirty = true }
                                        }
                                    }

                                    GlassPanel {
                                        val loadedAudit = privacyAudit
                                        val totalOut = loadedAudit?.optLong("total_outbound_bytes", 0L) ?: 0L
                                        val auditCount = loadedAudit?.optJSONArray("entries")?.length() ?: 0
                                        GlassSectionHeader(
                                            "本地隐私活动审计",
                                            "纯内存核验本机 AI / 语音路由与外发字节，绝不记录原文",
                                            trailing = {
                                                GlassPillBadge(
                                                    if (loadedAudit == null) "读取中…" else "外发 ${totalOut} B",
                                                    if (loadedAudit == null || totalOut == 0L) palette.success else palette.warning,
                                                    if (loadedAudit == null || totalOut == 0L) palette.successSoft else palette.warningSoft,
                                                )
                                            },
                                        )
                                        Text(
                                            if (loadedAudit == null) {
                                                "正在读取本会话隐私活动审计…"
                                            } else {
                                                "当前会话已记录 $auditCount 条活动 · 纯离线模式下外发严格为 0 B"
                                            },
                                            fontSize = 12.sp,
                                            color = palette.textSecondary,
                                        )
                                        Spacer(Modifier.height(8.dp))
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            GlassButton(
                                                "刷新审计",
                                                style = GlassButtonStyle.Ghost,
                                                compact = true,
                                                onClick = {
                                                    Core.call(this@SettingsActivity, "privacy-audit", background = true) { res ->
                                                        res.onSuccess {
                                                            privacyAudit = it as? JSONObject
                                                            showToast("已刷新本地隐私审计")
                                                        }.onFailure { showToast(it.message.orEmpty()) }
                                                    }
                                                },
                                            )
                                            GlassButton(
                                                "清空记录",
                                                style = GlassButtonStyle.Ghost,
                                                compact = true,
                                                onClick = {
                                                    Core.call(this@SettingsActivity, "privacy-audit-clear", background = true) { res ->
                                                        res.onSuccess {
                                                            privacyAudit =
                                                                JSONObject()
                                                                    .put("pure_offline", offline)
                                                                    .put("total_outbound_bytes", 0L)
                                                                    .put("entries", JSONArray())
                                                            showToast("已清空隐私审计记录")
                                                        }.onFailure { showToast(it.message.orEmpty()) }
                                                    }
                                                },
                                            )
                                        }
                                    }

                                    ShortcutSettings(
                                        config = config,
                                        onDirty = { textFieldsDirty = true },
                                        onNotice = { showToast(it) },
                                    )
                                }
                            }
                        }

                        // Floating Contextual Save Pill (ONLY shown when text credentials/shortcuts edited)
                        AnimatedVisibility(
                            visible = textFieldsDirty,
                            enter = fadeIn(),
                            exit = fadeOut(),
                            modifier =
                                Modifier.align(Alignment.BottomCenter)
                                    .navigationBarsPadding()
                                    .padding(bottom = 86.dp, start = 20.dp, end = 20.dp),
                        ) {
                            Row(
                                Modifier.shadow(12.dp, CircleShape)
                                    .clip(CircleShape)
                                    .background(if (dark) Color(0xF0182235) else Color(0xFAFFFFFF))
                                    .border(1.dp, palette.accentBorder, CircleShape)
                                    .padding(start = 16.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp),
                            ) {
                                Text("有未保存的文本配置", fontSize = 12.5.sp, color = palette.textPrimary)
                                GlassButton(
                                    "立即保存",
                                    style = GlassButtonStyle.Primary,
                                    compact = true,
                                    onClick = { persistConfig("配置已保存并生效") },
                                )
                            }
                        }

                        // Floating Translucent Toast Banner (compact rounded card, never expands into a giant oval)
                        AnimatedVisibility(
                            visible = toastText.isNotBlank() && !textFieldsDirty,
                            enter = fadeIn(),
                            exit = fadeOut(),
                            modifier =
                                Modifier.align(Alignment.BottomCenter)
                                    .navigationBarsPadding()
                                    .padding(bottom = 86.dp, start = 20.dp, end = 20.dp),
                        ) {
                            val toastShape = RoundedCornerShape(16.dp)
                            Box(
                                Modifier.widthIn(max = 336.dp)
                                    .shadow(10.dp, toastShape)
                                    .clip(toastShape)
                                    .background(if (dark) Color(0xEB1B2438) else Color(0xF5FFFFFF))
                                    .border(1.dp, palette.borderTop, toastShape)
                                    .clickable { toastText = "" }
                                    .padding(horizontal = 16.dp, vertical = 10.dp)
                            ) {
                                Text(
                                    toastText,
                                    fontSize = 12.5.sp,
                                    lineHeight = 18.sp,
                                    maxLines = 3,
                                    overflow = TextOverflow.Ellipsis,
                                    fontWeight = FontWeight.Medium,
                                    color = palette.textPrimary,
                                )
                            }
                        }

                        // Floating Liquid Glass Bottom Navigation Capsule
                        GlassBottomNavBar(
                            selectedIndex = tab,
                            onSelect = { tab = it },
                            modifier = Modifier.align(Alignment.BottomCenter),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun UsageTile(label: String, value: String, modifier: Modifier = Modifier) {
    val g = LocalGlass.current
    Column(
        modifier
            .clip(RoundedCornerShape(12.dp))
            .background(g.elevated)
            .border(1.dp, g.hairline, RoundedCornerShape(12.dp))
            .padding(horizontal = 10.dp, vertical = 9.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(label, fontSize = 11.sp, color = g.textSecondary)
        Text(value, fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold, fontFamily = FontFamily.Monospace, color = g.textPrimary)
    }
}

@Composable
private fun ConfigField(
    config: JSONObject,
    key: String,
    title: String,
    placeholder: String = "",
    secret: Boolean = false,
    onEdit: () -> Unit,
) {
    var value by remember(key) { mutableStateOf(config.optString(key)) }
    GlassTextField(
        value = value,
        onValueChange = {
            value = it
            config.put(key, it)
            onEdit()
        },
        label = title,
        placeholder = placeholder,
        secret = secret,
    )
}
