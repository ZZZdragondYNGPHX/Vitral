package dev.vitral.ime

import org.json.JSONObject

internal const val MAX_SHORTCUT_CODE_LENGTH = 16
internal const val ACTION_CLIPBOARD_SEARCH = "dev.vitral.ime.CLIPBOARD_SEARCH"

internal fun clipboardImageExtension(header: ByteArray): String? {
    fun startsWith(vararg bytes: Int): Boolean =
        header.size >= bytes.size && bytes.indices.all { (header[it].toInt() and 0xff) == bytes[it] }
    when {
        startsWith(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a) -> return "png"
        startsWith(0xff, 0xd8, 0xff) -> return "jpg"
        header.size >= 12 && startsWith(0x52, 0x49, 0x46, 0x46) &&
            header.copyOfRange(8, 12).contentEquals(byteArrayOf(0x57, 0x45, 0x42, 0x50)) -> return "webp"
        startsWith(0x47, 0x49, 0x46, 0x38, 0x37, 0x61) ||
            startsWith(0x47, 0x49, 0x46, 0x38, 0x39, 0x61) -> return "gif"
        header.size >= 12 && startsWith(0x42, 0x4d) -> return "bmp"
    }
    return null
}

internal data class ClipboardItemSnapshot(
    val id: String,
    val content: String,
    val pinned: Boolean,
    val shortcutCode: String?,
    val kind: String = "text",
    val sha256: String? = null,
    val width: Int = 0,
    val height: Int = 0,
    val byteLen: Long = 0L,
    val blobPath: String? = null,
    val thumbPath: String? = null,
    val sourceName: String? = null,
    val ocrText: String? = null,
    val group: String? = null,
    val sourceDevice: String? = null,
)

internal fun parseClipboardRing(state: JSONObject): List<ClipboardItemSnapshot> {
    val ring = state.optJSONArray("ring") ?: return emptyList()
    val items = ArrayList<ClipboardItemSnapshot>(ring.length())
    for (i in 0 until ring.length()) {
        val item = ring.optJSONObject(i) ?: continue
        val fields = item.keys().asSequence().associateWith { item.opt(it) }.toMutableMap()
        val media = item.optJSONObject("media")
        fields["media"] = media?.keys()?.asSequence()?.associateWith { media.opt(it) }
        parseClipboardItem(fields)?.let(items::add)
    }
    return items
}

/** JSON fields projected to plain values so media parsing also runs in local JVM tests. */
internal fun parseClipboardItem(fields: Map<String, Any?>): ClipboardItemSnapshot? {
    fun Map<*, *>.string(key: String) = (get(key) as? String)?.takeUnless { it.isEmpty() || it == "null" }
    val id = fields.string("id") ?: return null
    val media = fields["media"] as? Map<*, *> ?: emptyMap<String, Any?>()
    return ClipboardItemSnapshot(
        id = id,
        content = (fields["content"] as? String).orEmpty(),
        pinned = fields["pinned"] == true,
        shortcutCode = fields.string("shortcut_code"),
        kind = fields.string("kind") ?: "text",
        sha256 = media.string("sha256"),
        width = (media["width"] as? Number)?.toInt() ?: 0,
        height = (media["height"] as? Number)?.toInt() ?: 0,
        byteLen = (media["byte_len"] as? Number)?.toLong() ?: 0L,
        blobPath = media.string("blob_path"),
        thumbPath = media.string("thumb_path"),
        sourceName = media.string("source_name"),
        ocrText = media.string("ocr_text"),
        group = fields.string("group"),
        sourceDevice = fields.string("source_device"),
    )
}

internal fun editorAcceptsPng(contentMimeTypes: Array<String>?): Boolean =
    contentMimeTypes?.any { it.equals("image/png", true) || it.equals("image/*", true) || it == "*/*" } == true

internal fun normalizeShortcutCode(raw: String): String =
    buildString {
        for (ch in raw.lowercase()) {
            if (ch in 'a'..'z' && length < MAX_SHORTCUT_CODE_LENGTH) {
                append(ch)
            }
        }
    }

internal fun canEditClipboardShortcut(item: ClipboardItemSnapshot): Boolean = item.pinned && item.kind != "image"

internal fun applyOptimisticPin(
    items: List<ClipboardItemSnapshot>,
    itemId: String,
    pinned: Boolean,
    shortcutCode: String? = null,
    updateShortcut: Boolean = false,
): List<ClipboardItemSnapshot> {
    val normalized =
        if (pinned && updateShortcut) {
            shortcutCode?.let(::normalizeShortcutCode)?.takeIf { it.isNotEmpty() }
        } else {
            null
        }
    val updated =
        items.map { item ->
            if (item.id != itemId) {
                item
            } else {
                item.copy(
                    pinned = pinned,
                    shortcutCode =
                        when {
                            !pinned -> null
                            updateShortcut -> normalized
                            else -> item.shortcutCode
                        },
                )
            }
        }
    return updated.filter { it.pinned } + updated.filter { !it.pinned }
}

internal fun applyOptimisticClearUnpinned(
    items: List<ClipboardItemSnapshot>,
): List<ClipboardItemSnapshot> = items.filter { it.pinned }

internal fun applyShortcutEditorKey(current: String, key: String): String =
    when (key) {
        "⌫-hold-begin" -> current
        "⌫" -> if (current.isEmpty()) "" else current.dropLast(1)
        "清空",
        "delete-word",
        "⌫-batch",
        "delete-before-cursor",
        "delete-after-cursor",
        "clear-all" -> ""
        else -> {
            val ch = key.singleOrNull()?.lowercaseChar()
            if (ch != null && ch in 'a'..'z' && current.length < MAX_SHORTCUT_CODE_LENGTH) {
                current + ch
            } else {
                current
            }
        }
    }

internal fun clipboardPreviewText(content: String, maxChars: Int = 220): String {
    val flattened = content.take(maxChars + 32).replace(Regex("[\\r\\n\\t]+"), " ").trim()
    return if (content.length > maxChars || flattened.length > maxChars) {
        flattened.take(maxChars).trimEnd() + "…"
    } else {
        flattened
    }
}

internal fun filterClipboardItems(
    items: List<ClipboardItemSnapshot>,
    query: String,
    preset: String = "all",
): List<ClipboardItemSnapshot> {
    val q = query.trim().lowercase()
    return items.filter { item ->
        val matchesPreset =
            when (preset) {
                "pinned" -> item.pinned
                "images" -> item.kind == "image"
                "links" ->
                    item.content.contains("http://", ignoreCase = true) ||
                        item.content.contains("https://", ignoreCase = true) ||
                        item.content.contains("www.", ignoreCase = true)
                "numbers" -> Regex("\\d{4,}").containsMatchIn(item.content)
                else -> true
            }
        val matchesQuery =
            q.isEmpty() ||
                item.content.lowercase().contains(q) ||
                listOf(item.shortcutCode, item.sourceName, item.ocrText, item.group)
                    .any { it?.contains(q, ignoreCase = true) == true }
        matchesPreset && matchesQuery
    }
}

private val SEGMENT_REGEX =
    Regex(
        "https?://[^\\s]+|[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\\.[A-Za-z]{2,}|[A-Za-z0-9_./:-]+|[\\u4E00-\\u9FFF]+|[^\\s\\u4E00-\\u9FFFA-Za-z0-9]+",
    )

/** Big-Bang clipboard segmenter: keeps URLs/emails/codes/numbers intact and splits long CJK runs cleanly. */
internal fun tokenizeClipboardSegments(text: String, maxSegments: Int = 48): List<String> {
    val bounded = text.take(1500)
    val result = ArrayList<String>()
    for (match in SEGMENT_REGEX.findAll(bounded)) {
        if (result.size >= maxSegments) break
        val token = match.value.trim()
        if (token.isEmpty()) continue
        val allCjk = token.all { it in '\u4E00'..'\u9FFF' }
        if (allCjk && token.length > 4) {
            var idx = 0
            while (idx < token.length && result.size < maxSegments) {
                val rem = token.length - idx
                val step =
                    when {
                        rem <= 4 -> rem
                        rem == 5 -> 2
                        else -> 3
                    }
                result.add(token.substring(idx, idx + step))
                idx += step
            }
        } else {
            result.add(token)
        }
    }
    return result
}
