package dev.vitral.ime

import android.app.Activity
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.widget.Toast
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import java.io.File
import java.util.UUID
import java.util.concurrent.Executors
import org.json.JSONObject

internal const val CLIPBOARD_COPY_MARKER = "dev.vitral.copy_id"
@Volatile internal var lastActiveAppId: String? = null
private const val MAX_CLIPBOARD_UPLOAD_BYTES = 20L * 1024 * 1024
private val clipboardImageUploads = Executors.newSingleThreadExecutor()

internal enum class ClipboardImageSkip(val message: String) {
    PAUSED("剪贴板同步已暂停"),
    SENSITIVE("已按敏感内容策略跳过图片"),
    POLICY("已按策略跳过同步"),
}

private fun clipboardAppPolicyBlocks(context: Context, settings: JSONObject, activePackageName: String?): Boolean {
    val appId = activePackageName?.trim()?.takeIf { it.isNotEmpty() }
        ?: lastActiveAppId?.trim()?.takeIf { it.isNotEmpty() }
        ?: context.getSharedPreferences("vitral", 0).getString("last_active_app_id", null)
            ?.trim()?.takeIf { it.isNotEmpty() }
        ?: return false
    fun matchesApps(key: String, substring: Boolean): Boolean {
        val apps = settings.optJSONArray(key) ?: return false
        return (0 until apps.length()).any { idx ->
            val rule = apps.optString(idx).trim()
            rule.isNotEmpty() && if (substring) appId.contains(rule, ignoreCase = true) else appId.equals(rule, ignoreCase = true)
        }
    }
    return matchesApps("clipboard_excluded_apps", substring = false) ||
        (settings.optBoolean("clipboard_respect_sensitive", false) && matchesApps("privacy_apps", substring = true))
}

internal fun clipboardImageUri(context: Context, clip: ClipData): Uri? {
    if (clip.itemCount == 0 || clip.description.extras?.getString(CLIPBOARD_COPY_MARKER) != null) return null
    val uri = clip.getItemAt(0).uri ?: return null
    if (uri.scheme != "content" || uri.authority == "${context.packageName}.clipboard") return null
    return uri.takeIf { clip.description.hasMimeType("image/*") }
}

internal fun pushClipboardImageUri(
    context: Context,
    uri: Uri,
    timestampMs: Long,
    rawClipStamp: Long,
    sensitive: Boolean = false,
    activePackageName: String? = null,
    done: (Result<Any>) -> Unit,
) {
    val app = context.applicationContext
    if (uri.scheme != "content" || uri.authority == "${app.packageName}.clipboard") {
        done(Result.failure(IllegalArgumentException("不能重复同步 Vitral 图片")))
        return
    }
    clipboardImageUploads.execute {
        val settings = Core.settings(app)
        val respectSensitive = settings.optBoolean("clipboard_respect_sensitive", false)
        val skip = when {
            settings.optBoolean("clipboard_paused", false) -> ClipboardImageSkip.PAUSED
            sensitive && respectSensitive -> ClipboardImageSkip.SENSITIVE
            clipboardAppPolicyBlocks(app, settings, activePackageName) -> ClipboardImageSkip.POLICY
            else -> null
        }
        if (skip != null) {
            Handler(Looper.getMainLooper()).post { done(Result.success(skip)) }
            return@execute
        }
        var temp: File? = null
        val prepared = runCatching {
            val resolver = app.contentResolver
            val displayName = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(it.getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME)) else null
            }
            val input = resolver.openInputStream(uri) ?: error("无法读取图片")
            input.use { source ->
                val header = ByteArray(12)
                var headerSize = 0
                while (headerSize < header.size) {
                    val count = source.read(header, headerSize, header.size - headerSize)
                    if (count < 0) break
                    headerSize += count
                }
                val prefix = header.copyOf(headerSize)
                val ext = clipboardImageExtension(prefix)
                    ?: error("不支持的图片格式")
                val upload = File(app.cacheDir, "vitral-clip-upload-${UUID.randomUUID()}.$ext")
                temp = upload
                upload.outputStream().use { target ->
                    target.write(prefix)
                    val buffer = ByteArray(16 * 1024)
                    var total = headerSize.toLong()
                    while (true) {
                        val count = source.read(buffer)
                        if (count < 0) break
                        total += count
                        check(total <= MAX_CLIPBOARD_UPLOAD_BYTES) { "图片不能超过 20 MiB" }
                        target.write(buffer, 0, count)
                    }
                }
            }
            json("file_path" to requireNotNull(temp).absolutePath, "source_name" to displayName,
                "timestamp_ms" to timestampMs, "sensitive" to sensitive)
        }
        prepared.fold(
            { args ->
                Core.call(app, "clipboard-push-image", args, background = true) { result ->
                    try {
                        val outcome = result.map { value ->
                            if ((value as? JSONObject)?.optBoolean("skipped", false) == true) {
                                ClipboardImageSkip.POLICY
                            } else {
                                val prefs = app.getSharedPreferences("vitral", 0).edit()
                                if (rawClipStamp > 0L) prefs.putLong("clipboard_stamp", rawClipStamp)
                                else prefs.putString("clipboard_last_image_uri", uri.toString())
                                prefs.apply()
                                value
                            }
                        }
                        done(outcome)
                    } finally {
                        temp?.delete()
                    }
                }
            },
            { error ->
                temp?.delete()
                Handler(Looper.getMainLooper()).post { done(Result.failure(error)) }
            },
        )
    }
}

internal fun pushClipboardImageAndFinish(
    activity: Activity, uri: Uri, timestampMs: Long = System.currentTimeMillis(), rawClipStamp: Long = 0L,
    sensitive: Boolean = false,
    activePackageName: String? = null,
) {
    pushClipboardImageUri(activity, uri, timestampMs, rawClipStamp, sensitive, activePackageName) { result ->
        val msg = result.fold(
            { if (it is ClipboardImageSkip) it.message
                else if (Core.settings(activity).optBoolean("pure_offline", false)) "图片已保存到本机剪贴板（纯离线未同步）"
                else "图片已加入跨端剪贴板队列" },
            { "图片同步失败：${it.message.orEmpty()}" },
        )
        Toast.makeText(activity.applicationContext, msg, Toast.LENGTH_SHORT).show()
        activity.finish()
    }
}

internal fun pushClipboardTextAndFinish(
    activity: Activity,
    text: String,
    sourceLabel: String,
    timestampMs: Long = System.currentTimeMillis(),
    rawClipStamp: Long = 0L,
    recordFallbackText: Boolean = false,
    sensitive: Boolean = false,
    activePackageName: String? = null,
) {
    val settings = Core.settings(activity)
    if (clipboardAppPolicyBlocks(activity, settings, activePackageName)) {
        Toast.makeText(activity.applicationContext, "已按策略跳过同步", Toast.LENGTH_SHORT).show()
        activity.finish()
        return
    }
    val pureOffline = settings.optBoolean("pure_offline", false)
    Core.call(
        activity,
        "clipboard-push",
        json(
            "sensitive" to sensitive,
            "payload" to
                json(
                    "content" to text,
                    "timestamp_ms" to timestampMs,
                )
        ),
        background = true,
    ) { result ->
        val msg =
            result.fold(
                { value ->
                    if ((value as? JSONObject)?.optBoolean("skipped", false) == true) {
                        "已按策略跳过同步"
                    } else {
                        val editor = activity.getSharedPreferences("vitral", 0).edit()
                        if (rawClipStamp > 0L) editor.putLong("clipboard_stamp", rawClipStamp)
                        if (recordFallbackText) editor.putString("clipboard_last_text", text)
                        editor.apply()
                        if (pureOffline) "已将${sourceLabel}保存到本机剪贴板（纯离线未同步）"
                        else "已将${sourceLabel}加入跨端剪贴板队列"
                    }
                },
                { "同步失败：${it.message.orEmpty()}" },
            )
        Toast.makeText(activity.applicationContext, msg, Toast.LENGTH_SHORT).show()
        activity.finish()
    }
}

/** Exported system Share-sheet target for text and image content URIs. */
class ClipboardShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (intent?.action != Intent.ACTION_SEND) {
            finish()
            return
        }
        val sourcePackage = referrer?.takeIf { it.scheme == "android-app" }?.host?.takeIf { it.isNotBlank() }
        if (intent.type?.startsWith("image/", ignoreCase = true) == true) {
            @Suppress("DEPRECATION")
            val uri = intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)
                ?: intent.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.uri
            if (uri == null) {
                Toast.makeText(this, "未收到可同步的图片", Toast.LENGTH_SHORT).show()
                finish()
            } else pushClipboardImageAndFinish(this, uri,
                sensitive = intent.clipData?.description?.extras?.getBoolean("android.content.extra.IS_SENSITIVE", false) == true,
                activePackageName = sourcePackage)
            return
        }
        if (intent.type?.startsWith("text/") != true) {
            finish()
            return
        }
        val shared =
            intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
                ?: intent.clipData?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()
                ?: ""
        if (shared.isEmpty()) {
            Toast.makeText(this, "未收到可同步的文本", Toast.LENGTH_SHORT).show()
            finish()
            return
        }
        pushClipboardTextAndFinish(this, shared, sourceLabel = "分享文本",
            sensitive = intent.clipData?.description?.extras?.getBoolean("android.content.extra.IS_SENSITIVE", false) == true,
            activePackageName = sourcePackage)
    }
}
