package dev.vitral.ime.filebox

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import dev.vitral.ime.R
import dev.vitral.ime.SettingsActivity
import dev.vitral.ime.ui.EXTRA_ROUTE
import dev.vitral.ime.ui.ROUTE_FILEBOX

object FileBoxNotifier {
    const val CHANNEL_ID = "vitral_filebox"
    private const val CHANNEL_NAME = "文件盒新文件"
    private const val PREFS_NAME = "vitral_filebox"
    private const val KEY_NOTIFIED_IDS = "notified_filebox_ids"
    private const val KEY_PROMPT_DISMISSED = "notif_prompt_dismissed"
    private const val NOTIF_ID_NEW_FILES = 4101
    private const val NOTIF_ID_TRANSFER = 4102

    fun hasNotificationPermission(context: Context): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED

    fun isNotificationPromptDismissed(context: Context): Boolean =
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getBoolean(KEY_PROMPT_DISMISSED, false)

    fun dismissNotificationPrompt(context: Context) {
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_PROMPT_DISMISSED, true)
            .apply()
    }

    private fun ensureChannel(context: Context): NotificationManager? {
        val nm = context.getSystemService(NotificationManager::class.java) ?: return null
        val channel =
            NotificationChannel(CHANNEL_ID, CHANNEL_NAME, NotificationManager.IMPORTANCE_DEFAULT).apply {
                description = "其他设备上传文件到文件盒时提醒"
            }
        nm.createNotificationChannel(channel)
        return nm
    }

    private fun fileBoxPendingIntent(context: Context, requestCode: Int): PendingIntent {
        val intent =
            Intent(context, SettingsActivity::class.java)
                .putExtra(EXTRA_ROUTE, ROUTE_FILEBOX)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        return PendingIntent.getActivity(
            context,
            requestCode,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    /**
     * Marks items already viewed on-screen as notified so background polls do not re-alert them.
     */
    @Synchronized
    fun markNotified(context: Context, items: List<FileBoxItem>) {
        if (items.isEmpty()) return
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val existing = prefs.getStringSet(KEY_NOTIFIED_IDS, emptySet()).orEmpty()
        val (_, updated) = filterUnnotifiedArrivals(existing, items)
        if (updated !== existing) {
            prefs.edit().putStringSet(KEY_NOTIFIED_IDS, HashSet(updated)).apply()
        }
    }

    /**
     * Deduplicates core-reported arrivals (`filebox-list({"arrivals_only":true})`) and posts a
     * merged Android notification for newly arrived remote items.
     */
    @Synchronized
    fun notifyArrivals(context: Context, arrivals: List<FileBoxItem>): List<FileBoxItem> {
        if (arrivals.isEmpty()) return emptyList()
        val app = context.applicationContext
        val prefs = app.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val alreadyNotified = prefs.getStringSet(KEY_NOTIFIED_IDS, emptySet()).orEmpty()
        val (fresh, updatedIds) = filterUnnotifiedArrivals(alreadyNotified, arrivals)
        if (fresh.isEmpty()) return emptyList()

        prefs.edit().putStringSet(KEY_NOTIFIED_IDS, HashSet(updatedIds)).apply()

        if (hasNotificationPermission(app)) {
            val nm = ensureChannel(app) ?: return fresh
            val title: String
            val body: String
            if (fresh.size == 1) {
                val item = fresh.first()
                val sender = item.senderDeviceName.ifBlank { "其他设备" }
                title = "文件盒收到新文件"
                body = "${item.fileName}（${formatFileSize(item.sizeBytes)} · 来自 $sender）"
            } else {
                val first = fresh.first()
                title = "文件盒收到 ${fresh.size} 个新文件"
                body = "${first.fileName} 等 ${fresh.size} 个文件，点击按需下载"
            }
            val notification =
                Notification.Builder(app, CHANNEL_ID)
                    .setSmallIcon(R.drawable.vitral)
                    .setContentTitle(title)
                    .setContentText(body)
                    .setAutoCancel(true)
                    .setContentIntent(fileBoxPendingIntent(app, NOTIF_ID_NEW_FILES))
                    .build()
            runCatching { nm.notify(NOTIF_ID_NEW_FILES, notification) }
        }
        return fresh
    }

    fun notifyBackgroundTransfer(context: Context, title: String, message: String) {
        val app = context.applicationContext
        if (!hasNotificationPermission(app)) return
        val nm = ensureChannel(app) ?: return
        val notification =
            Notification.Builder(app, CHANNEL_ID)
                .setSmallIcon(R.drawable.vitral)
                .setContentTitle(title)
                .setContentText(message)
                .setAutoCancel(true)
                .setContentIntent(fileBoxPendingIntent(app, NOTIF_ID_TRANSFER))
                .build()
        runCatching { nm.notify(NOTIF_ID_TRANSFER, notification) }
    }
}
