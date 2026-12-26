package dev.vitral.ime.ui

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.core.Core
import dev.vitral.ime.filebox.formatFileSize
import java.util.Locale
import org.json.JSONObject

fun summarizeNotice(raw: String): String {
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

fun isWebDavConfigured(cfg: JSONObject): Boolean =
    cfg.optString("koofr_endpoint").trim().isNotEmpty() ||
        cfg.optString("webdav_url").trim().isNotEmpty()

fun loadSettingsWithDefaults(context: Context): JSONObject =
    Core.settings(context).apply {
        if (!has("koofr_endpoint") || isNull("koofr_endpoint")) {
            put("koofr_endpoint", "https://app.koofr.net/dav/Koofr")
        }
    }

/**
 * Applies a targeted patch inside [Core.updateSettings]'s single serialized config writer
 * so rapid or concurrent edits never overwrite each other and runtime identity is preserved.
 */
fun saveSettingsPatch(
    context: Context,
    patch: JSONObject.() -> Unit,
    updateClipboardPaused: Boolean = false,
    feedback: String? = null,
    onNotice: (String) -> Unit,
    onSaved: (() -> Unit)? = null,
) {
    Core.updateSettings(
        ctx = context,
        updateClipboardPaused = updateClipboardPaused,
        patch = { merged ->
            if (!merged.has("koofr_endpoint") || merged.isNull("koofr_endpoint")) {
                merged.put("koofr_endpoint", "https://app.koofr.net/dav/Koofr")
            }
            merged.patch()
            for ((key, title, default) in listOf(
                Triple("clipboard_media_quota_mb", "媒体配额", 200),
                Triple("clipboard_media_ttl_days", "媒体保留天数", 14),
                Triple("clipboard_cloud_image_max_mb", "云端图片自动下载上限", 10),
                Triple("localsend_port", "局域网端口", 53317),
            )) {
                val raw = if (merged.isNull(key)) default.toString() else merged.optString(key, default.toString())
                val value = raw.trim().toLongOrNull()
                if (value == null || value < 0L || (key == "localsend_port" && value !in 1L..65535L)) {
                    throw IllegalArgumentException(
                        if (key == "localsend_port") "端口应为 1–65535" else "$title 应为非负整数"
                    )
                }
                merged.put(key, value)
            }
            for (trimKey in listOf("koofr_endpoint", "koofr_username", "ai_endpoint", "ai_model")) {
                if (merged.has(trimKey) && !merged.isNull(trimKey)) {
                    merged.put(trimKey, merged.optString(trimKey).trim())
                }
            }
            if (merged.has("koofr_password") && !merged.isNull("koofr_password")) {
                merged.put("koofr_password", merged.optString("koofr_password").trim('\r', '\n'))
            }
        },
        done = { res ->
            res.onSuccess {
                if (!feedback.isNullOrBlank()) onNotice(feedback)
                onSaved?.invoke()
            }.onFailure {
                onNotice(it.message.orEmpty())
            }
        },
    )
}

/**
 * Single source of truth for updating WebDAV endpoint + credentials on a merged config JSONObject.
 * If the endpoint changes while password is left blank, clears the previous service's password
 * so credentials are never leaked to a different WebDAV server.
 */
fun applyCloudEndpointAndCredentials(
    merged: JSONObject,
    endpoint: String,
    username: String,
    password: String,
    syncKey: String,
) {
    val cleanEndpoint = endpoint.trim()
    val prevEndpoint =
        merged.optString("koofr_endpoint").trim()
            .ifEmpty { merged.optString("webdav_url").trim() }
    val endpointChanged =
        cleanEndpoint.trimEnd('/') != prevEndpoint.trimEnd('/')
    merged.put("koofr_endpoint", cleanEndpoint)
    merged.remove("webdav_url")
    merged.put("koofr_username", username.trim())
    val cleanPwd = password.trim('\r', '\n')
    if (cleanPwd.isNotEmpty()) {
        merged.put("koofr_password", cleanPwd)
    } else if (endpointChanged) {
        merged.remove("koofr_password")
    }
    val cleanKey = syncKey.trim()
    if (cleanKey.isNotEmpty()) merged.put("sync_key", cleanKey)
}

fun persistCloudCredentials(
    context: Context,
    endpoint: String,
    username: String,
    password: String,
    syncKey: String,
    onNotice: (String) -> Unit,
    onSaved: () -> Unit,
) {
    val cleanEndpoint = endpoint.trim()
    val uri = Uri.parse(cleanEndpoint)
    if (uri.scheme !in listOf("http", "https") || uri.host.isNullOrBlank()) {
        onNotice("请填写有效的 WebDAV 地址")
        return
    }
    Core.updateSettings(
        ctx = context,
        patch = { merged ->
            applyCloudEndpointAndCredentials(merged, cleanEndpoint, username, password, syncKey)
        },
        done = { result ->
            result.onSuccess { onSaved() }
                .onFailure { onNotice(it.message.orEmpty()) }
        },
    )
}

@Composable
fun UsageTile(label: String, value: String, modifier: Modifier = Modifier) {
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
        Text(
            value,
            fontSize = 13.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
            color = g.textPrimary,
            maxLines = 1,
        )
    }
}

@Composable
fun ImeActivationBanner(
    context: Context,
    imeEnabled: Boolean,
    imeDefault: Boolean,
    onRefreshStatus: () -> Unit,
    onNotice: (String) -> Unit,
) {
    if (imeEnabled && imeDefault) return
    val g = LocalGlass.current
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
                    color = g.textPrimary,
                )
                Spacer(Modifier.height(2.dp))
                Text(
                    if (!imeEnabled) "第 1 步：在系统键盘列表中打开 Vitral 开关"
                    else "第 2 步：已开启，点击下方按钮即可设为默认",
                    fontSize = 12.sp,
                    color = g.textSecondary,
                )
            }
            GlassPillBadge(
                if (!imeEnabled) "1 / 2" else "2 / 2",
                if (!imeEnabled) g.warning else g.accentText,
                if (!imeEnabled) g.warningSoft else g.accentSoft,
            )
        }
        Spacer(Modifier.height(12.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (!imeEnabled) {
                GlassButton(
                    text = "前往系统开启",
                    style = GlassButtonStyle.Primary,
                    modifier = Modifier.weight(1f),
                    onClick = { context.startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS)) },
                )
                GlassButton(
                    text = "切换键盘",
                    style = GlassButtonStyle.Ghost,
                    onClick = {
                        onRefreshStatus()
                        if (!imeEnabled) {
                            onNotice("请先开启 Vitral 开关")
                            context.startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS))
                        } else {
                            context.getSystemService(InputMethodManager::class.java).showInputMethodPicker()
                        }
                    },
                )
            } else {
                GlassButton(
                    text = "立即切换为 Vitral",
                    style = GlassButtonStyle.Primary,
                    modifier = Modifier.weight(1f),
                    onClick = {
                        context.getSystemService(InputMethodManager::class.java).showInputMethodPicker()
                    },
                )
                GlassButton(
                    text = "系统管理",
                    style = GlassButtonStyle.Ghost,
                    onClick = { context.startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS)) },
                )
            }
        }
    }
}

fun formatStorageSize(bytes: Long): String = formatFileSize(bytes)
