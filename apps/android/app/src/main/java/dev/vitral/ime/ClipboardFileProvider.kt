package dev.vitral.ime

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.File
import java.io.FileNotFoundException

internal fun clipboardImageShaFromPath(path: String?): String? =
    path?.let { Regex("/image/([0-9a-f]{64})\\.png").matchEntire(it)?.groupValues?.get(1) }

/** Only the immutable PNG blob namespace is shareable; URI grants are issued by Android. */
class ClipboardFileProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    private fun shaForUri(uri: Uri): String? {
        val ctx = context ?: return null
        if (uri.scheme != "content" || uri.authority != "${ctx.packageName}.clipboard" ||
            uri.query != null || uri.fragment != null) return null
        return clipboardImageShaFromPath(uri.encodedPath)
    }

    private fun resolve(uri: Uri): File {
        val sha = shaForUri(uri) ?: throw FileNotFoundException("Invalid clipboard image URI")
        return imageFile(requireNotNull(context), sha)
            ?: throw FileNotFoundException("Clipboard image is unavailable")
    }

    override fun getType(uri: Uri): String? = if (shaForUri(uri) != null) "image/png" else null

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        if (mode != "r") throw FileNotFoundException("Clipboard images are read-only")
        return ParcelFileDescriptor.open(resolve(uri), ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(
        uri: Uri, projection: Array<out String>?, selection: String?,
        selectionArgs: Array<out String>?, sortOrder: String?,
    ): Cursor {
        val file = resolve(uri)
        val sha = requireNotNull(shaForUri(uri))
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return MatrixCursor(columns).apply {
            addRow(columns.map<String, Any?> {
                when (it) {
                    OpenableColumns.DISPLAY_NAME -> "${sha.take(12)}.png"
                    OpenableColumns.SIZE -> file.length()
                    else -> null
                }
            }.toTypedArray())
        }
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri =
        throw UnsupportedOperationException("Read-only provider")
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int =
        throw UnsupportedOperationException("Read-only provider")
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int =
        throw UnsupportedOperationException("Read-only provider")

    companion object {
        fun imageUri(context: Context, sha256: String): Uri {
            require(clipboardImageShaFromPath("/image/$sha256.png") != null) { "Invalid SHA-256" }
            return Uri.Builder().scheme("content").authority("${context.packageName}.clipboard")
                .path("/image/$sha256.png").build()
        }

        internal fun imageFile(context: Context, sha256: String): File? {
            if (clipboardImageShaFromPath("/image/$sha256.png") == null) return null
            val base = File(context.noBackupFilesDir.canonicalFile, "clipboard-blobs")
            val root = base.canonicalFile
            // Reject redirects of the blob root itself as well as escapes in its descendants.
            if (root != base) return null
            val file = File(root, "${sha256.take(2)}/$sha256.png").canonicalFile
            return file.takeIf { it.toPath().startsWith(root.toPath()) && it.isFile }
        }
    }
}
