package dev.vitral.ime

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.widget.Toast
import dev.vitral.ime.filebox.FileBoxTransferManager

/**
 * Transparent Share-sheet target (`传到 Vitral 文件盒`) supporting `ACTION_SEND` and
 * `ACTION_SEND_MULTIPLE` for any MIME type. Hands off URI uploads to the application-scoped
 * [FileBoxTransferManager] so uploads complete reliably after this activity finishes.
 */
class FileBoxShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val uris = extractSharedUris(intent)
        if (uris.isEmpty()) {
            val hasText =
                !intent?.getCharSequenceExtra(Intent.EXTRA_TEXT).isNullOrBlank() ||
                    (intent?.clipData?.itemCount ?: 0) > 0
            val msg =
                if (hasText) "纯文本请分享到「复制到 Vitral 剪贴板」"
                else "未收到可上传的文件"
            Toast.makeText(applicationContext, msg, Toast.LENGTH_SHORT).show()
            finish()
            return
        }
        FileBoxTransferManager.uploadUris(
            context = applicationContext,
            uris = uris,
            fromShareSheet = true,
            onAllStarted = { if (!isFinishing && !isDestroyed) finish() },
        )
    }

    private fun extractSharedUris(intent: Intent?): List<Uri> {
        if (intent == null) return emptyList()
        val result = LinkedHashSet<Uri>()
        when (intent.action) {
            Intent.ACTION_SEND -> {
                @Suppress("DEPRECATION")
                intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)?.let(result::add)
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                @Suppress("DEPRECATION")
                intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.forEach { uri ->
                    if (uri != null) result.add(uri)
                }
            }
            else -> return emptyList()
        }
        val clip = intent.clipData
        if (clip != null) {
            for (i in 0 until clip.itemCount) {
                clip.getItemAt(i)?.uri?.let(result::add)
            }
        }
        return result.toList()
    }
}
