package dev.vitral.ime.core

import android.content.Context
import android.os.Handler
import android.os.Looper
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong
import org.json.JSONObject

object VitralNative {
    init {
        runCatching { System.loadLibrary("onnxruntime") }
        System.loadLibrary("vitral_jni")
    }

    @JvmStatic external fun abiVersion(): Int

    @JvmStatic external fun nativeInit(configJson: String): Long

    @JvmStatic external fun shutdown(handle: Long)

    @JvmStatic external fun setPureOffline(handle: Long, enabled: Boolean): Int

    @JvmStatic external fun isPureOffline(handle: Long): Boolean

    @JvmStatic external fun setSchema(handle: Long, schemaId: Int): Int

    @JvmStatic external fun setOpenccMode(handle: Long, mode: Int): Int

    @JvmStatic external fun reloadAssets(handle: Long): String

    @JvmStatic external fun onAppFocus(handle: Long, appId: String): String

    @JvmStatic
    external fun processKey(handle: Long, keycode: Int, modifiers: Int, swipeDir: Int): String

    @JvmStatic external fun processTextChar(handle: Long, codepoint: Int, modifiers: Int, swipeDir: Int): String

    @JvmStatic external fun processBatchSyllables(handle: Long, syllablesJson: String): String

    @JvmStatic
    external fun processTouchKey(
        handle: Long,
        keycode: Int,
        modifiers: Int,
        swipeDir: Int,
        alt1Char: Int,
        alt1Penalty: Float,
        alt2Char: Int,
        alt2Penalty: Float,
    ): String

    @JvmStatic external fun selectCandidate(handle: Long, index: Int): String

    @JvmStatic external fun pinCandidate(handle: Long, index: Int): String

    @JvmStatic external fun eraseCandidate(handle: Long, index: Int): String

    @JvmStatic external fun hwBegin(handle: Long, mode: Int): Int

    @JvmStatic
    external fun hwPushStroke(
        handle: Long,
        xs: FloatArray,
        ys: FloatArray,
        timestampsMs: LongArray,
        penUp: Boolean,
    ): String

    @JvmStatic external fun hwEnd(handle: Long): String

    @JvmStatic external fun hwClear(handle: Long): Int

    @JvmStatic external fun hwOverrideSlot(handle: Long, slotIdx: Int, candidateIdx: Int): String

    @JvmStatic external fun importLexicon(handle: Long, path: String, formatHint: Int): String

    @JvmStatic external fun clipboardPush(handle: Long, payloadJson: String): String

    @JvmStatic external fun clipboardState(handle: Long): String

    @JvmStatic
    external fun clipboardIngestRemote(
        handle: Long,
        payloadJson: String,
        isColdBoot: Boolean,
    ): String

    @JvmStatic external fun quickPasteState(handle: Long): String

    @JvmStatic external fun consumeQuickPaste(handle: Long): String

    @JvmStatic external fun onImeOpen(handle: Long): String

    @JvmStatic external fun onImeClose(handle: Long): String

    @JvmStatic external fun dismissQuickPaste(handle: Long): String

    @JvmStatic
    external fun clipboardPin(handle: Long, itemId: String, shortcutCode: String?): String

    @JvmStatic external fun clipboardClearUnpinned(handle: Long): String

    @JvmStatic
    external fun fileboxUploadFromFd(
        handle: Long,
        fd: Int,
        fileName: String,
        sizeBytes: Long,
    ): String

    @JvmStatic
    external fun fileboxDownloadToFd(
        handle: Long,
        id: String,
        fd: Int,
    ): String

    @JvmStatic external fun voiceStart(handle: Long): Int

    @JvmStatic external fun voicePushPcm(handle: Long, pcm: ShortArray, len: Int): Int

    @JvmStatic external fun voicePushPcmWithRms(handle: Long, pcm: ShortArray, len: Int): String

    @JvmStatic external fun voiceCancel(handle: Long): String

    @JvmStatic external fun voiceStop(handle: Long): String

    @JvmStatic
    external fun aiInline(handle: Long, mode: Int, text: String, targetLang: String): String

    @JvmStatic external fun restoreFromKoofr(handle: Long, webdavCfgJson: String): String
}

internal object PlatformCommands {
    @JvmStatic external fun execute(handle: Long, name: String, json: String): String
}

fun json(vararg fields: Pair<String, Any?>) =
    JSONObject().apply { for ((key, value) in fields) put(key, value ?: JSONObject.NULL) }

fun unpack(raw: String): Any {
    val result = JSONObject(raw)
    check(result.getInt("status") == 0) { result.optString("error") }
    return result.get("data")
}

object Core {
    internal val clipboardPausedVersion = AtomicLong()

    fun currentClipboardPausedVersion(): Long = clipboardPausedVersion.get()

    fun bumpClipboardPausedVersion(): Long = clipboardPausedVersion.incrementAndGet()

    private val input = Executors.newSingleThreadExecutor()
    private val auxiliary = Executors.newSingleThreadExecutor()
    private val voice = Executors.newSingleThreadExecutor()
    private val clipboardFast =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "vitral-clipboard-fast").apply { isDaemon = true }
        }
    private val configWriter =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "vitral-config-writer").apply { isDaemon = true }
        }
    private val services = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())
    private var handle = 0L

    fun settings(ctx: Context) =
        JSONObject(ctx.getSharedPreferences("vitral", 0).getString("settings", "{}") ?: "{}")

    private fun deviceId(ctx: Context): String {
        val preferences = ctx.getSharedPreferences("vitral", 0)
        return preferences.getString("deviceId", null)
            ?: java.util.UUID.randomUUID().toString().also {
                preferences.edit().putString("deviceId", it).apply()
            }
    }

    private fun injectRuntimeIdentity(ctx: Context, cfg: JSONObject): JSONObject =
        cfg
            .put("undo_commit_on_backspace", true)
            .put("platform", "android")
            .put("device_id", deviceId(ctx))
            .put("device_name", android.os.Build.MODEL)

    @Synchronized
    private fun engine(ctx: Context): Long {
        if (handle != 0L) return handle
        val version =
            runCatching {
                ctx.assets.open("models/fingerprint.txt").bufferedReader().use { it.readText().trim() }
            }
                .getOrNull()
                ?.takeIf { it.isNotEmpty() && it.all { ch -> ch in '0'..'9' || ch in 'a'..'f' } }
                ?: ctx.packageManager.getPackageInfo(ctx.packageName, 0).lastUpdateTime.toString()
        val base = File(ctx.noBackupFilesDir, "models").apply { mkdirs() }
        val dir = File(base, version)
        if (!dir.isDirectory) {
            val temp = File(base, "staging")
            temp.deleteRecursively()
            fun extract(path: String, file: File) {
                val children = ctx.assets.list(path).orEmpty()
                if (children.isEmpty()) {
                    ctx.assets.open(path).use { source ->
                        file.outputStream().use { source.copyTo(it) }
                    }
                } else {
                    check(file.mkdirs() || file.isDirectory)
                    for (name in children) extract("$path/$name", File(file, name))
                }
            }
            try {
                extract("models", temp)
                check(temp.renameTo(dir)) { "无法安装离线模型" }
            } finally {
                temp.deleteRecursively()
            }
            base.listFiles()?.filter { it != dir }?.forEach { it.deleteRecursively() }
            ctx.noBackupFilesDir
                .listFiles { f ->
                    f.isFile && f.name.startsWith("rime-corpus-") && f.name.endsWith(".bin")
                }
                ?.forEach { it.delete() }
        }
        val cfg =
            injectRuntimeIdentity(appContextOrSelf(ctx), settings(ctx))
                .put("background_sync", true)
                .put("assets_dir", dir.absolutePath)
                .put("data_dir", ctx.noBackupFilesDir.absolutePath)
        handle = VitralNative.nativeInit(cfg.toString())
        check(handle != 0L) { "输入引擎初始化失败" }
        return handle
    }

    private fun dispatch(
        ctx: Context,
        executor: java.util.concurrent.ExecutorService,
        operation: (Long) -> Any,
        done: (Result<Any>) -> Unit,
    ) {
        val app = ctx.applicationContext
        executor.execute {
            val result = runCatching { operation(engine(app)) }
            main.post { done(result) }
        }
    }

    fun run(
        ctx: Context,
        background: Boolean = false,
        operation: (Long) -> Any,
        done: (Result<Any>) -> Unit = {},
    ) = dispatch(ctx, if (background) services else input, operation, done)

    fun runVoice(
        ctx: Context,
        operation: (Long) -> Any,
        done: (Result<Any>) -> Unit = {},
    ) = dispatch(ctx, voice, operation, done)

    fun callClipboardFast(
        ctx: Context,
        name: String,
        data: JSONObject = JSONObject(),
        done: (Result<Any>) -> Unit = {},
    ) =
        dispatch(
            ctx,
            clipboardFast,
            { h -> unpack(PlatformCommands.execute(h, name, data.toString())) },
            done,
        )

    /**
     * Executes a platform command synchronously on the caller's dedicated background thread
     * (used by the long-poll `sync-wait-event` loop so it never blocks other executors).
     */
    fun executeBlocking(
        ctx: Context,
        name: String,
        data: JSONObject = JSONObject(),
    ): Result<Any> {
        val app = ctx.applicationContext
        return runCatching { unpack(PlatformCommands.execute(engine(app), name, data.toString())) }
    }

    fun call(
        ctx: Context,
        name: String,
        data: JSONObject = JSONObject(),
        background: Boolean = false,
        auxiliary: Boolean = false,
        done: (Result<Any>) -> Unit = {},
    ) =
        dispatch(
            ctx,
            when {
                background -> services
                auxiliary -> this.auxiliary
                else -> input
            },
            { h -> unpack(PlatformCommands.execute(h, name, data.toString())) },
            done,
        )

    private fun appContextOrSelf(ctx: Context): Context = ctx.applicationContext ?: ctx

    /**
     * Single serialized settings update entry point:
     * reads the latest persisted settings on a dedicated single-thread executor, applies [patch],
     * preserves runtime `device_id`/`device_name`, calls Rust `configure`, and commits synchronously
     * to SharedPreferences before the next queued update runs.
     */
    fun updateSettings(
        ctx: Context,
        updateClipboardPaused: Boolean = false,
        patch: (JSONObject) -> Unit,
        done: (Result<Any>) -> Unit = {},
    ) {
        val app = appContextOrSelf(ctx)
        val versionAtCall = if (updateClipboardPaused) bumpClipboardPausedVersion() else clipboardPausedVersion.get()
        configWriter.execute {
            val result =
                runCatching {
                    val cfg = settings(app)
                    patch(cfg)
                    injectRuntimeIdentity(app, cfg)
                    if (!updateClipboardPaused && clipboardPausedVersion.get() != versionAtCall) {
                        cfg.put("clipboard_paused", settings(app).optBoolean("clipboard_paused", false))
                    }
                    val response = unpack(PlatformCommands.execute(engine(app), "configure", cfg.toString()))
                    (response as? JSONObject)?.optJSONArray("shortcuts")?.let { cfg.put("shortcuts", it) }
                    if (clipboardPausedVersion.get() != versionAtCall) {
                        cfg.put("clipboard_paused", settings(app).optBoolean("clipboard_paused", false))
                    }
                    app.getSharedPreferences("vitral", 0)
                        .edit()
                        .putString("settings", cfg.toString())
                        .commit()
                    response
                }
            main.post { done(result) }
        }
    }

    fun save(ctx: Context, cfg: JSONObject, updateClipboardPaused: Boolean = false, done: (Result<Any>) -> Unit) {
        val snapshot = JSONObject(cfg.toString())
        updateSettings(
            ctx = ctx,
            updateClipboardPaused = updateClipboardPaused,
            patch = { current ->
                for (key in snapshot.keys()) {
                    current.put(key, snapshot.get(key))
                }
            },
            done = done,
        )
    }
}
