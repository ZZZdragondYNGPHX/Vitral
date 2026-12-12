package dev.vitral.ime

import dev.vitral.ime.core.json
import org.json.JSONObject

internal data class EditorAnchor(val editor: Int, val start: Int, val end: Int) {
    val collapsed get() = start >= 0 && start == end
    val selected get() = start >= 0 && end >= 0 && start != end
}

internal fun supportsContext(active: Boolean, password: Boolean, noLearning: Boolean, raw: Boolean) =
    active && !password && !noLearning && !raw

internal fun textEffect(type: String) =
    type in setOf("commit_text", "insert_entity", "insert_template", "eval_result")

// Match predict::extract_word_prefix. Feedback is sent only after the editor accepts the prefix.
internal fun predictionWord(text: String): String {
    val body = text.trimStart()
    if (body.isEmpty()) return ""
    fun han(c: Int) = c in 0x3400..0x9fff || c in 0x20000..0x2fa1f || c in 0x30000..0x323af
    val first = body.codePointAt(0)
    var end = 0
    if (han(first)) {
        var count = 0
        while (end < body.length && count < 7 && han(body.codePointAt(end))) {
            end += Character.charCount(body.codePointAt(end))
            count++
        }
        if (count > 6 || end == body.length) end = body.offsetByCodePoints(0, count.coerceAtMost(2))
    } else if (Character.isLetterOrDigit(first) || first == '_'.code) {
        while (end < body.length) {
            val ch = body.codePointAt(end)
            if (han(ch) || !(Character.isLetterOrDigit(ch) || ch.toChar() in "_-’'")) break
            end += Character.charCount(ch)
        }
    } else end = Character.charCount(first)
    return text.take(text.length - body.length + end)
}

internal fun validTailPatch(original: String, start: Int, end: Int, span: String, replacement: String, result: String) =
    original.isNotEmpty() && start >= 0 && end > start && end <= original.length &&
        original.substring(start, end) == span && original.replaceRange(start, end, replacement) == result

// Editors may reject a replacement with the selection intact, or after removing it.
// Never reinsert the original at an unverified position or duplicate an intact selection.
internal inline fun commitSelection(
    original: String,
    replacement: String,
    commit: (String) -> Boolean,
    stillSelected: () -> Boolean,
    restoreCursor: () -> Unit,
    removed: () -> Boolean,
    saveUndo: () -> Unit,
): Boolean {
    if (commit(replacement)) return true
    if (stillSelected()) restoreCursor()
    else if (removed() && !commit(original)) saveUndo()
    return false
}

internal data class SelectionSnapshot(
    val start: Int, val end: Int, val text: String, val before: String, val after: String,
) {
    fun removedAt(live: SelectionSnapshot?) = live == copy(end = start, text = "")
}

internal fun selectionSnapshot(
    offset: Int, first: Int, last: Int, window: String, selected: String?,
): SelectionSnapshot? {
    val start = minOf(first, last)
    val end = maxOf(first, last)
    if (offset < 0 || start < 0 || end > window.length || offset > Int.MAX_VALUE - end) return null
    if (start < minOf(offset + start, 32) || window.substring(start, end) != selected.orEmpty()) return null
    return SelectionSnapshot(offset + start, offset + end, selected.orEmpty(),
        window.substring((start - 32).coerceAtLeast(0), start), window.substring(end, end + minOf(32, window.length - end)))
}

internal fun checkedCandidate(item: JSONObject) = json(
    "idx" to item.getInt("index"),
    "candidate_id" to item.getLong("candidate_id"),
    "snapshot_revision" to item.getLong("snapshot_revision"),
)

internal fun commitReceipt(action: JSONObject, editor: Int, applied: Boolean): JSONObject? {
    if (action.isNull("commit_id")) return null
    return json("commit_id" to action.getLong("commit_id"),
        "composition_revision" to action.getLong("composition_revision"),
        "editor_id" to "android_ime:$editor", "editor_epoch" to editor,
        "is_partial" to action.getBoolean("is_partial"),
        "status" to if (applied) "Applied" else "Rejected")
}

// The palette returns the executed effect directly. Key and candidate actions
// return a single unlabeled effect after the command preedit has closed.
internal fun executedTransform(action: JSONObject): JSONObject? {
    val effect = action.optJSONObject("effect") ?: run {
        if (!action.optJSONObject("preedit")?.optString("text").isNullOrEmpty()) return null
        val items = action.optJSONArray("candidates") ?: return null
        if (items.length() != 1) return null
        val item = items.optJSONObject(0) ?: return null
        if (item.optString("text").isNotEmpty()) return null
        item.optJSONObject("effect")
    }
    return effect?.takeIf { it.optString("type") == "ai_transform" }
}

internal fun inlineArguments(mode: String, original: String, instruction: String?, appId: String): JSONObject {
    val target = if (mode == "translate" && original.any { it in '㐀'..'鿿' }) "en" else "zh"
    return json("mode" to mode, "text" to original, "target_lang" to target,
        "app_id" to appId, "custom_instruction" to instruction)
}
