package dev.vitral.ime

import dev.vitral.ime.filebox.FileBoxItem
import dev.vitral.ime.filebox.formatFileSize
import org.json.JSONArray
import org.json.JSONObject

/** Pure model for an item emitted in `InputAction.utility_items`. */
internal data class UtilityItemModel(
    val id: String,
    val kind: String,
    val label: String,
    val text: String,
    val dismissible: Boolean,
    val action: String?,
)

/** Quick Paste capsule rendered exclusively in the top Utility Bar. */
internal data class QuickPasteCapsule(
    val id: String,
    val text: String,
    val dismissible: Boolean = true,
)

/** Pure typing candidate rendered exclusively in the bottom Typing Candidate Bar. */
internal data class TypingCandidateModel(
    val index: Int,
    val text: String,
    val comment: String,
    val kind: String,
    val isUserPhrase: Boolean,
    val candidateId: Long,
    val snapshotRevision: Long,
    val raw: JSONObject,
) {
    val isIdiomSuggestion: Boolean
        get() = kind == CANDIDATE_KIND_IDIOM_SUGGESTION
}

internal data class CandidateDisplaySpec(
    val mainText: String,
    val badgeText: String?,
    val contentDescription: String,
)

internal enum class IdleBackspaceAction {
    UNDO_LAST_COMMIT,
    DELETE_EDITOR_TEXT,
}

internal const val CANDIDATE_KIND_TYPING = "typing"
internal const val CANDIDATE_KIND_IDIOM_SUGGESTION = "idiom_suggestion"
internal const val CANDIDATE_KIND_ENGLISH = "english"
internal const val CANDIDATE_KIND_RADICAL_LOOKUP = "radical_lookup"
internal const val CANDIDATE_KIND_CLIPBOARD_SHORTCUT = "clipboard_shortcut"
internal const val CANDIDATE_KIND_FUNCTION_ACTION = "function_action"

internal const val UTILITY_KIND_QUICK_PASTE = "quick_paste"

private val ALLOWED_TYPING_CANDIDATE_KINDS =
    setOf(
        "",
        CANDIDATE_KIND_TYPING,
        CANDIDATE_KIND_IDIOM_SUGGESTION,
        CANDIDATE_KIND_ENGLISH,
        CANDIDATE_KIND_RADICAL_LOOKUP,
        CANDIDATE_KIND_CLIPBOARD_SHORTCUT,
    )

internal fun parseUtilityItems(raw: JSONArray?): List<UtilityItemModel> {
    if (raw == null || raw.length() == 0) return emptyList()
    val out = ArrayList<UtilityItemModel>(raw.length())
    for (i in 0 until raw.length()) {
        val obj = raw.optJSONObject(i) ?: continue
        val kind = obj.optString("kind").trim()
        if (kind.isEmpty()) continue
        out.add(
            UtilityItemModel(
                id = obj.optString("id"),
                kind = kind,
                label = obj.optString("label"),
                text = obj.optString("text"),
                dismissible = obj.optBoolean("dismissible", true),
                action = obj.optString("action").takeIf { it.isNotEmpty() && !obj.isNull("action") },
            )
        )
    }
    return out
}

/**
 * Strictly filters raw `InputAction.candidates` into pure typing candidates.
 *
 * Invariant: `quick_paste_id` items and `function_action` items can NEVER enter the bottom
 * Typing Candidate Bar or candidate grid.
 */
internal fun filterTypingCandidates(raw: JSONArray?): List<TypingCandidateModel> {
    if (raw == null || raw.length() == 0) return emptyList()
    val out = ArrayList<TypingCandidateModel>(raw.length())
    for (i in 0 until raw.length()) {
        val item = raw.optJSONObject(i) ?: continue
        if (item.has("quick_paste_id") && !item.isNull("quick_paste_id")) continue
        if (item.has("function_action") && !item.isNull("function_action")) continue
        val kind = item.optString("kind").trim()
        if (kind == CANDIDATE_KIND_FUNCTION_ACTION) continue
        if (kind !in ALLOWED_TYPING_CANDIDATE_KINDS) continue
        val text = item.optString("text")
        if (text.isEmpty()) continue
        out.add(
            TypingCandidateModel(
                index = item.optInt("index", i),
                text = text,
                comment = item.optString("comment"),
                kind = if (kind.isEmpty()) CANDIDATE_KIND_TYPING else kind,
                isUserPhrase = item.optBoolean("is_user_phrase", false),
                candidateId = item.optLong("candidate_id", 0L),
                snapshotRevision = item.optLong("snapshot_revision", 0L),
                raw = item,
            )
        )
    }
    return out
}

/** Formats visual badge metadata for a pure typing candidate. */
internal fun formatCandidateDisplay(
    candidate: TypingCandidateModel,
    showUserPhraseDot: Boolean = false,
): CandidateDisplaySpec {
    val base = if (showUserPhraseDot && candidate.isUserPhrase) "${candidate.text} ·" else candidate.text
    return if (candidate.isIdiomSuggestion) {
        CandidateDisplaySpec(
            mainText = base,
            badgeText = "建议",
            contentDescription = "${candidate.text}（容错建议）",
        )
    } else {
        CandidateDisplaySpec(
            mainText = base,
            badgeText = null,
            contentDescription =
                if (showUserPhraseDot && candidate.isUserPhrase) "${candidate.text}（自学习词）"
                else candidate.text,
        )
    }
}

/** Resolves a Quick Paste capsule from `InputAction.utility_items` (`kind == "quick_paste"`). */
internal fun quickPasteFromUtilityItems(
    utilityItems: List<UtilityItemModel>,
    sensitive: Boolean,
    clipboardPaused: Boolean,
): QuickPasteCapsule? {
    if (sensitive || clipboardPaused) return null
    val item = utilityItems.firstOrNull { it.kind == UTILITY_KIND_QUICK_PASTE && it.text.isNotEmpty() }
        ?: return null
    return QuickPasteCapsule(
        id = item.id,
        text = item.text,
        dismissible = item.dismissible,
    )
}

/** Resolves a Quick Paste capsule from `quick-paste-state` / `on-ime-open` / `clipboard-poll-fast`. */
internal fun quickPasteFromState(
    state: JSONObject?,
    sensitive: Boolean,
    clipboardPaused: Boolean,
): QuickPasteCapsule? {
    if (state == null || sensitive || clipboardPaused) return null
    if (!state.optBoolean("candidate_visible", false)) return null
    val entry = state.optJSONObject("quick_paste") ?: return null
    if (entry.optString("kind") == "image") return null
    val id = entry.optString("id")
    val content = entry.optString("content")
    if (id.isEmpty() || content.isEmpty()) return null
    return QuickPasteCapsule(id = id, text = content, dismissible = true)
}

/**
 * Decides what an idle Backspace keypress does under the Stage 4B contract.
 *
 * Invariant: Backspace NEVER dismisses or inspects quick paste. Quick paste is dismissed
 * exclusively via its dedicated `×` close button (`dismiss-quick-paste`) or consumed via clicking
 * the capsule (`consume-quick-paste`).
 */
internal fun resolveIdleBackspaceAction(
    undoCommitEnabled: Boolean,
    hasUndoCommitAnchor: Boolean,
    isRepeatDelete: Boolean,
): IdleBackspaceAction =
    if (undoCommitEnabled && hasUndoCommitAnchor && !isRepeatDelete) {
        IdleBackspaceAction.UNDO_LAST_COMMIT
    } else {
        IdleBackspaceAction.DELETE_EDITOR_TEXT
    }

/**
 * Holds independent state for the Top Utility Bar and Bottom Typing Candidate Bar.
 *
 * Core invariant: mutating utility state (quick paste appearing/dismissing, FileBox notifications
 * arriving) NEVER mutates or shifts `typingCandidates`.
 */
internal class DualBarState {
    var quickPaste: QuickPasteCapsule? = null
        private set
    var utilityItems: List<UtilityItemModel> = emptyList()
        private set
    var typingCandidates: List<TypingCandidateModel> = emptyList()
        private set
    var newFileBoxItems: List<FileBoxItem> = emptyList()
        private set
    private var dismissedFileBoxSignature: String = ""

    fun updateFromInputAction(
        action: JSONObject,
        sensitive: Boolean,
        clipboardPaused: Boolean,
    ) {
        typingCandidates = filterTypingCandidates(action.optJSONArray("candidates"))
        utilityItems = parseUtilityItems(action.optJSONArray("utility_items"))
        val fromAction = quickPasteFromUtilityItems(utilityItems, sensitive, clipboardPaused)
        if (fromAction != null) {
            quickPaste = fromAction
        } else if (action.optJSONObject("preedit")?.optString("text").orEmpty().isNotEmpty()) {
            quickPaste = null
        }
    }

    /**
     * Updates ONLY the Utility Bar's quick paste capsule from `quick-paste-state` / `clipboard-poll-fast`.
     * Never modifies `typingCandidates`.
     */
    fun updateQuickPasteState(
        state: JSONObject?,
        sensitive: Boolean,
        clipboardPaused: Boolean,
    ): Boolean {
        val next = quickPasteFromState(state, sensitive, clipboardPaused)
        val changed = next != quickPaste
        quickPaste = next
        return changed
    }

    /** Clears Quick Paste when explicitly dismissed via `×` or consumed via tap. */
    fun clearQuickPaste() {
        quickPaste = null
        utilityItems = utilityItems.filterNot { it.kind == UTILITY_KIND_QUICK_PASTE }
    }

    /** Clears only typing candidates (e.g., on mode switch or editor reset). */
    fun clearTypingCandidates() {
        typingCandidates = emptyList()
    }

    /** Updates newly arrived FileBox items notice without touching typing candidates. */
    fun updateFileBoxNotice(items: List<FileBoxItem>): Boolean {
        val changed = items != newFileBoxItems
        newFileBoxItems = items
        val sig = fileBoxSignature(items)
        if (items.isEmpty()) {
            dismissedFileBoxSignature = ""
        } else if (sig != dismissedFileBoxSignature && changed) {
            dismissedFileBoxSignature = ""
        }
        return changed
    }

    fun hasVisibleFileBoxNotice(): Boolean =
        newFileBoxItems.isNotEmpty() && fileBoxSignature(newFileBoxItems) != dismissedFileBoxSignature

    fun dismissFileBoxNotice() {
        dismissedFileBoxSignature = fileBoxSignature(newFileBoxItems)
    }

    private fun fileBoxSignature(items: List<FileBoxItem>): String =
        items.joinToString("|") { it.id }
}

internal fun formatBytes(bytes: Long): String = formatFileSize(bytes)
