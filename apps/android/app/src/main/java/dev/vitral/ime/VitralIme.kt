package dev.vitral.ime

import android.Manifest
import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.ClipboardManager
import android.content.ClipData
import android.content.ClipDescription
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.Icon
import android.inputmethodservice.InputMethodService
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.text.InputType
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.style.ForegroundColorSpan
import android.text.style.StyleSpan
import android.util.Size
import android.util.LruCache
import android.view.*
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InlineSuggestionsRequest
import android.view.inputmethod.InlineSuggestionsResponse
import android.view.inputmethod.InputMethodManager
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputContentInfo
import android.widget.*
import android.widget.inline.InlinePresentationSpec
import androidx.autofill.inline.UiVersions
import androidx.autofill.inline.common.ImageViewStyle
import androidx.autofill.inline.common.TextViewStyle
import androidx.autofill.inline.common.ViewStyle
import androidx.autofill.inline.v1.InlineSuggestionUi
import dev.vitral.ime.core.*
import dev.vitral.ime.theme.VitralTokens as T
import dev.vitral.ime.ui.EXTRA_MODEL_CAP
import dev.vitral.ime.ui.EXTRA_MODEL_GROUP
import dev.vitral.ime.ui.EXTRA_ROUTE
import dev.vitral.ime.ui.ROUTE_FILEBOX
import dev.vitral.ime.ui.ROUTE_SETTINGS
import dev.vitral.ime.ui.ROUTE_SETTINGS_CONTINUUM
import dev.vitral.ime.ui.ROUTE_SETTINGS_MODELS
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors

class VitralIme : InputMethodService(), ClipboardManager.OnPrimaryClipChangedListener {
    private lateinit var frame: FrameLayout
    private lateinit var sheet: LinearLayout
    private lateinit var utilityScroll: HorizontalScrollView
    private lateinit var utilityBar: LinearLayout
    private lateinit var dualBarDivider: View
    private lateinit var typingScroll: HorizontalScrollView
    private lateinit var typingBar: LinearLayout
    private lateinit var body: KeyboardTouchHost
    private val dualBar = DualBarState()
    private var syncLoop: SyncLoopController? = null
    private val clipboard by lazy { getSystemService(ClipboardManager::class.java) }
    private val imm by lazy { getSystemService(InputMethodManager::class.java) }
    private val vibrator by lazy { getSystemService(Vibrator::class.java) }
    private val mediumTypeface by lazy { Typeface.create("sans-serif-medium", Typeface.NORMAL) }
    private val boldTypeface by lazy { Typeface.create("sans-serif-medium", Typeface.BOLD) }
    private var hardwareShift = false
    private var shortcutKeys = setOf("Shift")
    private val handledHardwareKeys = mutableSetOf<Int>()
    private var inputGeneration = 0
    private var pendingKeyOps = 0
    private val backspaceFlight = BackspaceFlightGate()
    private var hwComposing = false
    private val pressedPointers = mutableSetOf<Int>()
    private var renderPending = false
    private var loadedUiSettings = ""
    private val preferencesListener =
        android.content.SharedPreferences.OnSharedPreferenceChangeListener { _, key ->
            if (key == "settings") {
                syncLoop?.rescheduleFastPoll(immediate = false)
            }
            if (key == "settings" && active && Core.settings(this).toString() != loadedUiSettings) {
                val rulesChanged = JSONObject(loadedUiSettings.ifEmpty { "{}" }).optJSONArray("privacy_apps")?.toString() !=
                    Core.settings(this).optJSONArray("privacy_apps")?.toString()
                if (rulesChanged) {
                    startEditor(currentInputEditorInfo)
                    return@OnSharedPreferenceChangeListener
                }
                loadUiPreferences()
                layoutPanel()
                render()
                refreshCandidates()
            }
        }
    private var editor = 0
    private var canvasGeneration = 0
    private var active = false
    private var floating = false
    private var flypy = true
    private var syllableSplit = false
    private var aeviouExperimental = false
    private var aeviouLeftHanded = false
    private var detectedAeviouEnv = AeviouEnv.MIXED
    private var manualLangOverride = false
    private var numbers = false
    private var mode = "keys" // keys | tools | lookup | continuous | clipboard | clipboard_shortcut | candidates | emoji | symbols
    private var clipboardItems: List<ClipboardItemSnapshot>? = null
    private var clipboardFilterPreset = "all"
    private var clipboardSearchQuery = ""
    private var query = ""
    private var queryRevision = 0
    private var queryField: TextView? = null
    private var querySymbols = false
    private var queryChinese = false
    private var queryCode = ""
    private var queryChoices = emptyList<String>()
    private val querying get() = mode == "search" || mode == "retro"
    private var offline = false
    private var remote: ContinuumOffer? = null
    private var remoteStatus = ""
    private var remoteRevision = 0L
    private var remoteListening = false
    private val expireRemote = Runnable {
        if (remote != null) {
            message("电脑会话已到期")
            switch("keys")
        }
    }
    private var clipboardPaused = false
    private var clipboardPausePending = false
    private val clipboardImageLoader = Executors.newSingleThreadExecutor()
    private val clipboardBitmaps = object : LruCache<String, Bitmap>(8 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.allocationByteCount
    }
    private var clipboardMutationSeq = 0
    private var clipboardScrollY = 0
    private var clipboardScrollView: ScrollView? = null
    private var editingShortcutItemId = ""
    private var editingShortcutContent = ""
    private var editingShortcutCode = ""
    private var shortcutCodeDisplay: TextView? = null
    private var shortcutClearBtn: TextView? = null
    private var inlineRequest = 0
    private var inlineId: Long? = null
    private var inlineStatus: String? = null
    private var inlineApply: (() -> Unit)? = null
    private var clueChips = emptyList<String>()
    private var quickEntities = emptyList<String>()
    private var english = false
    private var noPersonalizedLearning = false
    private var fieldKind = "text" // text | number | email | uri | password
    private var autoCapEnabled = false
    private var autoCapMode = 0 // 0=none, 1=sentences, 2=words, 3=all
    private var manualLowercaseOverride = false
    private var shiftState = 0 // 0=lower, 1=single, 2=capsLock
    private var lastShiftTapMs = 0L
    private var lastSpaceTapMs = 0L
    private var lastCommittedText = ""
    private var currentSelStart = -1
    private var currentSelEnd = -1
    private var lastComposingStart = -1
    private var lastUndoCommitEnd = -1
    private var awaitingUndoCommitCursor = false
    private var lastUndoCommitText = ""
    private var lastUndoCommitSnapshot = ""
    private var lastUndoCommitAtMs = 0L
    private var undoCommitExpiryTask: Runnable? = null
    private var backspaceUndoCommitEnabled = false
    private var lastDeletedBefore = ""
    private var lastDeletedAfter = ""
    private var holdDeletedBefore = ""
    private var holdDeletedAfter = ""
    private var batchDeleteStep = 0
    private val deletedUndoAnchor = DeletedUndoAnchor()

    private val hasDeletedUndo: Boolean
        get() = lastDeletedBefore.isNotEmpty() || lastDeletedAfter.isNotEmpty()

    private fun clearDeletedUndoState(clearHold: Boolean = true) {
        lastDeletedBefore = ""
        lastDeletedAfter = ""
        if (clearHold) {
            holdDeletedBefore = ""
            holdDeletedAfter = ""
            batchDeleteStep = 0
        }
        deletedUndoAnchor.reset()
    }
    private var spaceKey: Key? = null
    private var voiceActive = false
    private var voicePartialText = ""
    private var lastVoiceCommitted = ""
    private var lastVoiceRawTranscript = ""
    private var lastVoiceCleaned = false
    private var lastVoiceCommitAtMs = 0L
    private var voiceCommitEnd = -1
    private var voiceCommitAwaitingCursor = false
    private var voiceCommitSnapshot = ""
    private var voiceCommitSeq = 0
    private var lastPowerSaveSent: Boolean? = null
    private val powerSaveReceiver =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                syncPowerSaveState()
            }
        }
    private var emojiCategory = 0
    private var symbolCategory = 0
    private var composing = false
    private var preeditText = ""
    private var preeditCursorUtf8 = 0
    private var passwordEditor = false
    private var contextAllowed = false
    private val sensitive get() = !contextAllowed || !supportsContext(active, passwordEditor, noPersonalizedLearning, rawKeyEditor)
    private val anchor get() = EditorAnchor(editor, currentSelStart, currentSelEnd)
    private val coreFieldKind get() = when {
        passwordEditor -> "password"
        currentInputEditorInfo?.inputType?.and(InputType.TYPE_MASK_CLASS) == InputType.TYPE_CLASS_PHONE -> "phone"
        currentInputEditorInfo?.inputType?.and(InputType.TYPE_MASK_VARIATION) == InputType.TYPE_TEXT_VARIATION_POSTAL_ADDRESS -> "address"
        fieldKind == "uri" -> "url"
        fieldKind == "text" -> "general"
        else -> fieldKind
    }

    private fun editorArgs() = json("editor_id" to "android_ime:$editor", "editor_epoch" to editor)

    private fun syncEditor(before: String = "", after: String = "") {
        Core.call(this, "editor-context", editorArgs()
            .put("app_id", activePackageName.ifBlank { "android" })
            .put("field_kind", coreFieldKind)
            .put("is_password", passwordEditor)
            .put("no_personalized_learning", noPersonalizedLearning)
            .put("context_before", if (sensitive) "" else before)
            .put("context_after", if (sensitive) "" else after))
    }

    private val syncSurrounding = Runnable {
        if (!sensitive && !composing && anchor.collapsed) {
            val ic = currentInputConnection ?: return@Runnable
            syncEditor(ic.getTextBeforeCursor(200, 0)?.toString().orEmpty(),
                ic.getTextAfterCursor(80, 0)?.toString().orEmpty())
        }
    }

    private fun selectedText(): String? {
        if (sensitive || !anchor.selected) return null
        return currentInputConnection?.getSelectedText(0)?.toString()
    }

    private fun liveCursor(ic: InputConnection, expected: EditorAnchor): Boolean {
        if (sensitive || !expected.collapsed || expected != anchor || ic !== currentInputConnection) return false
        if (Build.VERSION.SDK_INT >= 31) {
            val live = ic.getSurroundingText(1, 1, 0)
            if (live != null && live.offset >= 0)
                return live.selectionStart == live.selectionEnd && live.offset + live.selectionStart == expected.start
        }
        return extractCollapsedCursor(ic) == expected.start
    }

    private var rawKeyEditor = false
    private var activePackageName = ""
    private var enterLabel = "↵"
    private var themePref = "system" // system | dark | light
    private var quoteStyle = "curly" // curly | corner
    private var hapticStrength = "medium" // off | light | medium | strong
    private var sublabelMode = SublabelMode.DUAL
    private var heightPreset = "standard" // compact | standard | comfort
    private var predictionEnabled = true
    private var predictionDelay = 380L
    private var predictionEpoch = 0
    private var predictionId = 0L
    private var predictionActive = false
    private var predictionText = ""
    private var predictionCandidates: List<String> = emptyList()
    private var predictionContext = ""
    private var predictionContextAfter = ""
    private var predictionTask: Runnable? = null
    private var utilityBarSignature: String? = null
    private var typingIdleSignature: String? = null
    private var surroundingBeforeValid = false
    private var surroundingAfterValid = false
    private var cachedBefore = ""
    private var cachedAfter = ""
    private var aeviouHintEpoch = 0
    private var lastKeyboardCaseComposing: Boolean? = null
    private var lastKeyboardCaseEnglish: Boolean? = null
    private var lastKeyboardCaseShift = -1
    private var renderedTreeSignature: String? = null

    private class CandidateSlot(
        val view: TextView,
        var index: Int = 0,
        var identity: JSONObject? = null,
        var pressedIdentity: JSONObject? = null,
        var canMenu: Boolean = false,
        var highlighted: Boolean = false,
        var idiomSuggestion: Boolean = false,
        var highlightBg: GradientDrawable? = null,
        var suggestionBg: GradientDrawable? = null,
    )

    private var composingStripActive = false
    private var composingStripDark: Boolean? = null
    private var composingStripFont = 0f
    private var stripPreeditView: TextView? = null
    private var stripClueContainer: LinearLayout? = null
    private var stripRenderedClues = emptyList<String>()
    private var stripDelimiterView: TextView? = null
    private var stripSplitView: TextView? = null
    private var stripSplitActive: Boolean? = null
    private var stripCandidatesContainer: LinearLayout? = null
    private val stripCandidateSlots = ArrayList<CandidateSlot>(12)
    private var stripPrevView: TextView? = null
    private var stripNextView: TextView? = null
    private var stripExpandView: TextView? = null
    private var pasteId = ""
    private var hasPreviousPage = false
    private var hasNextPage = false
    private var inlineSuggestionEpoch = 0
    private val inlineSuggestionViews = ArrayList<View>()
    private val inlinePinnedViews = ArrayList<View>()
    private var inlineSuggestionsActive = false
    private var lastInkResult: JSONObject? = null
    private var hwModelReady: Boolean? = null
    private var hwErrorMessage = ""
    private var imeBottomInsetPx = 0
    private var imeLeftInsetPx = 0
    private var imeRightInsetPx = 0
    private var editSelectMode = false
    private var aeviouView: AeviouKeyboard? = null
    private var font = 16f
    private var floatWidth = 0
    private var floatHeight = 0
    private var offsetX = 0
    private var offsetY = 0
    private var systemCopyId = ""
    private var lastAppliedImageSha = ""
    private var inFlightClipImageUri = ""
    private var failedClipImageKey = ""
    private var clipboardRevision = 0
    private var lastPushedClipText = ""
    private var inFlightClipStamp = -1L
    private var inFlightClipText = ""
    private var pasteVisible = false
    private val copyMarker = CLIPBOARD_COPY_MARKER
    private val microphone = Microphone()
    private val main = android.os.Handler(android.os.Looper.getMainLooper())

    private val isLandscape: Boolean
        get() =
            resources.configuration.orientation ==
                android.content.res.Configuration.ORIENTATION_LANDSCAPE ||
                resources.displayMetrics.widthPixels > resources.displayMetrics.heightPixels

    private val isDarkTheme: Boolean
        get() =
            when (themePref) {
                "dark" -> true
                "light" -> false
                else -> darkKeyboard
            }

    private var alive = false
    private var thermalListener: Any? = null

    override fun onEvaluateFullscreenMode() = false

    override fun onCreate() {
        super.onCreate()
        alive = true
        syncPowerSaveState()
        val powerFilter =
            IntentFilter().apply {
                addAction(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED)
                addAction(Intent.ACTION_BATTERY_LOW)
                addAction(Intent.ACTION_BATTERY_OKAY)
            }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(powerSaveReceiver, powerFilter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("UnspecifiedRegisterReceiverFlag")
            registerReceiver(powerSaveReceiver, powerFilter)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val pm = getSystemService(PowerManager::class.java)
            if (pm != null) {
                val listener =
                    PowerManager.OnThermalStatusChangedListener {
                        main.post { if (alive) syncPowerSaveState() }
                    }
                runCatching {
                    pm.addThermalStatusListener(listener)
                    thermalListener = listener
                }
            }
        }
        syncLoop =
            SyncLoopController(
                context = this,
                main = main,
                isActive = { active },
                isPowerSave = { lastPowerSaveSent == true },
                getClipboardRevision = { clipboardRevision },
                onCheckLocalClipboard = { onPrimaryClipChanged() },
                onClipboardState = { state -> if (alive) applyClipboardState(state) },
                onReconcileClipboard = { reconcileClipboard() },
                onNewFileBoxItems = { newFiles ->
                    if (alive && dualBar.updateFileBoxNotice(newFiles)) {
                        refreshUtilityBar()
                    }
                },
            ).also { it.start() }
        clipboard.addPrimaryClipChangedListener(this)
        getSharedPreferences("vitral", 0).registerOnSharedPreferenceChangeListener(preferencesListener)
    }

    private fun clearVoiceCommitAnchor() {
        lastVoiceCommitted = ""
        lastVoiceRawTranscript = ""
        lastVoiceCleaned = false
        lastVoiceCommitAtMs = 0L
        voiceCommitEnd = -1
        voiceCommitAwaitingCursor = false
        voiceCommitSnapshot = ""
        voiceCommitSeq += 1
    }

    private fun syncPowerSaveState() {
        val pm = getSystemService(PowerManager::class.java)
        val bm = getSystemService(BatteryManager::class.java)
        val pct = bm?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) ?: -1
        val thermalThrottled =
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
                (pm?.currentThermalStatus ?: PowerManager.THERMAL_STATUS_NONE) >=
                    PowerManager.THERMAL_STATUS_MODERATE
        val powerSave = (pm?.isPowerSaveMode == true) || (pct in 1..19) || thermalThrottled
        if (lastPowerSaveSent == powerSave) return
        lastPowerSaveSent = powerSave
        Core.call(this, "set-power-save", json("enabled" to powerSave), background = true) {}
        syncLoop?.rescheduleFastPoll(immediate = false)
    }

    override fun onDestroy() {
        alive = false
        runCatching { unregisterReceiver(powerSaveReceiver) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val listener = thermalListener as? PowerManager.OnThermalStatusChangedListener
            thermalListener = null
            if (listener != null) {
                runCatching {
                    getSystemService(PowerManager::class.java)?.removeThermalStatusListener(listener)
                }
            }
        }
        clearInlineSuggestions(refreshBar = false)
        syncLoop?.stop()
        syncLoop = null
        invalidateEditor()
        clipboard.removePrimaryClipChangedListener(this)
        getSharedPreferences("vitral", 0).unregisterOnSharedPreferenceChangeListener(preferencesListener)
        clipboardImageLoader.shutdownNow()
        clipboardBitmaps.evictAll()
        super.onDestroy()
    }

    private fun clearInlineSuggestions(refreshBar: Boolean = false) {
        inlineSuggestionEpoch += 1
        inlineSuggestionViews.forEach { (it.parent as? ViewGroup)?.removeView(it) }
        inlinePinnedViews.forEach { (it.parent as? ViewGroup)?.removeView(it) }
        inlineSuggestionViews.clear()
        inlinePinnedViews.clear()
        val hadAny = inlineSuggestionsActive
        inlineSuggestionsActive = false
        utilityBarSignature = null
        if (refreshBar && hadAny && alive && active && ::utilityBar.isInitialized && mode == "keys" && !composing) {
            refreshUtilityBar()
        }
    }

    @SuppressLint("RestrictedApi")
    override fun onCreateInlineSuggestionsRequest(uiExtras: Bundle): InlineSuggestionsRequest? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return null
        val dark = isDarkTheme
        val chipBg =
            Icon.createWithResource(
                this,
                if (dark) R.drawable.inline_autofill_chip_dark else R.drawable.inline_autofill_chip_light,
            )
        val titleColor = (if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb).toInt()
        val subtitleColor = (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
        val style =
            InlineSuggestionUi.newStyleBuilder()
                .setSingleIconChipStyle(
                    ViewStyle.Builder()
                        .setBackground(chipBg)
                        .setPadding(dp(8), 0, dp(8), 0)
                        .setLayoutMargin(dp(2), dp(2), dp(2), dp(2))
                        .build()
                )
                .setChipStyle(
                    ViewStyle.Builder()
                        .setBackground(chipBg)
                        .setPadding(dp(10), 0, dp(10), 0)
                        .setLayoutMargin(dp(3), dp(2), dp(3), dp(2))
                        .build()
                )
                .setStartIconStyle(
                    ImageViewStyle.Builder()
                        .setMaxWidth(dp(20))
                        .setMaxHeight(dp(20))
                        .setLayoutMargin(0, 0, dp(6), 0)
                        .build()
                )
                .setTitleStyle(
                    TextViewStyle.Builder()
                        .setTextColor(titleColor)
                        .setTextSize(13f)
                        .setTypeface("sans-serif-medium", Typeface.NORMAL)
                        .build()
                )
                .setSubtitleStyle(
                    TextViewStyle.Builder()
                        .setTextColor(subtitleColor)
                        .setTextSize(11.5f)
                        .setLayoutMargin(dp(4), 0, 0, 0)
                        .build()
                )
                .setEndIconStyle(
                    ImageViewStyle.Builder()
                        .setMaxWidth(dp(18))
                        .setMaxHeight(dp(18))
                        .setLayoutMargin(dp(6), 0, 0, 0)
                        .build()
                )
                .build()
        val stylesBundle = UiVersions.newStylesBuilder().addStyle(style).build()
        val maxChipWidth = (resources.displayMetrics.widthPixels * 3 / 4).coerceAtLeast(dp(180))
        val spec =
            InlinePresentationSpec.Builder(Size(dp(36), dp(28)), Size(maxChipWidth, dp(36)))
                .setStyle(stylesBundle)
                .build()
        return InlineSuggestionsRequest.Builder(listOf(spec))
            .setMaxSuggestionCount(6)
            .build()
    }

    override fun onInlineSuggestionsResponse(response: InlineSuggestionsResponse): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return false
        val suggestions = response.inlineSuggestions.take(6)
        val epoch = ++inlineSuggestionEpoch
        inlineSuggestionViews.forEach { (it.parent as? ViewGroup)?.removeView(it) }
        inlinePinnedViews.forEach { (it.parent as? ViewGroup)?.removeView(it) }
        inlineSuggestionViews.clear()
        inlinePinnedViews.clear()
        inlineSuggestionsActive = false
        utilityBarSignature = null
        if (suggestions.isEmpty()) {
            if (alive && active && ::utilityBar.isInitialized && mode == "keys" && !composing) {
                refreshUtilityBar()
            }
            return true
        }
        val inflated = arrayOfNulls<View>(suggestions.size)
        val pinned = BooleanArray(suggestions.size)
        val size = Size(ViewGroup.LayoutParams.WRAP_CONTENT, dp(34))
        suggestions.forEachIndexed { idx, suggestion ->
            pinned[idx] = suggestion.info.isPinned
            try {
                suggestion.inflate(this, size, mainExecutor) { contentView ->
                    if (!alive || epoch != inlineSuggestionEpoch) return@inflate
                    if (contentView != null) {
                        contentView.setZOrderedOnTop(true)
                        inflated[idx] = contentView
                        inlineSuggestionViews.clear()
                        inlinePinnedViews.clear()
                        for (i in inflated.indices) {
                            val v = inflated[i] ?: continue
                            if (pinned[i]) inlinePinnedViews.add(v) else inlineSuggestionViews.add(v)
                        }
                        inlineSuggestionsActive =
                            inlineSuggestionViews.isNotEmpty() || inlinePinnedViews.isNotEmpty()
                        utilityBarSignature = null
                        if (active && ::utilityBar.isInitialized && mode == "keys" && !composing) {
                            refreshUtilityBar()
                        }
                    }
                }
            } catch (_: Throwable) {
                // Ignore malformed remote inline suggestion from third-party provider
            }
        }
        return true
    }

    override fun onCreateInputView(): View {
        pressedPointers.clear()
        renderedTreeSignature = null
        frame = object : FrameLayout(this) {
            override fun onDetachedFromWindow() {
                pressedPointers.clear()
                renderPending = false
                super.onDetachedFromWindow()
            }

            override fun dispatchTouchEvent(event: MotionEvent): Boolean {
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN ->
                        pressedPointers.add(event.getPointerId(event.actionIndex))
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP ->
                        pressedPointers.remove(event.getPointerId(event.actionIndex))
                    MotionEvent.ACTION_CANCEL -> pressedPointers.clear()
                }
                val handled = super.dispatchTouchEvent(event)
                if (pressedPointers.isEmpty() && renderPending) {
                    renderPending = false
                    render()
                }
                return handled
            }
        }
        sheet = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        frame.addView(sheet)
        frame.setOnApplyWindowInsetsListener { _, insets ->
            val bottom: Int
            val left: Int
            val right: Int
            if (Build.VERSION.SDK_INT >= 30) {
                val nav = insets.getInsets(WindowInsets.Type.navigationBars())
                val tap = insets.getInsets(WindowInsets.Type.tappableElement())
                val gesture = insets.getInsets(WindowInsets.Type.mandatorySystemGestures())
                val cutout = insets.getInsets(WindowInsets.Type.displayCutout())
                bottom = maxOf(nav.bottom, tap.bottom, gesture.bottom)
                left = maxOf(nav.left, cutout.left)
                right = maxOf(nav.right, cutout.right)
            } else {
                @Suppress("DEPRECATION")
                bottom = insets.systemWindowInsetBottom
                val cutout = insets.displayCutout
                @Suppress("DEPRECATION")
                left = maxOf(insets.systemWindowInsetLeft, cutout?.safeInsetLeft ?: 0)
                @Suppress("DEPRECATION")
                right = maxOf(insets.systemWindowInsetRight, cutout?.safeInsetRight ?: 0)
            }
            if (bottom != imeBottomInsetPx || left != imeLeftInsetPx || right != imeRightInsetPx) {
                imeBottomInsetPx = bottom
                imeLeftInsetPx = left
                imeRightInsetPx = right
                layoutPanel()
            }
            insets
        }
        layoutPanel()
        render()
        return frame
    }

    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        imeBottomInsetPx = 0
        imeLeftInsetPx = 0
        imeRightInsetPx = 0
        renderedTreeSignature = null
        if (::frame.isInitialized) {
            layoutPanel()
            render()
        }
    }

    override fun onStartInput(info: EditorInfo?, restarting: Boolean) {
        super.onStartInput(info, restarting)
        if (
            shouldPreserveRawRestart(
                restarting = restarting,
                active = active,
                rawKeyEditor = rawKeyEditor,
                activePackageName = activePackageName,
                currentNoPersonalizedLearning = noPersonalizedLearning,
                nextInputType = info?.inputType,
                nextPackageName = info?.packageName,
                nextNoPersonalizedLearning =
                    ((info?.imeOptions ?: 0) and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING) != 0,
            )
        ) {
            return
        }
        if (!restarting) clearInlineSuggestions(refreshBar = false)
        startEditor(info)
    }

    override fun onStartInputView(info: EditorInfo?, restarting: Boolean) {
        super.onStartInputView(info, restarting)
        if (!active) startEditor(info)
        layoutPanel()
        render()
    }

    override fun onWindowShown() {
        super.onWindowShown()
        // On Android 10+, primaryClip becomes readable once the IME window gains focus.
        onPrimaryClipChanged()
    }

    private fun resolveEnterLabel(info: EditorInfo?): String {
        val imeOptions = info?.imeOptions ?: 0
        if (imeOptions and EditorInfo.IME_FLAG_NO_ENTER_ACTION != 0) return "↵"
        return when (imeOptions and EditorInfo.IME_MASK_ACTION) {
            EditorInfo.IME_ACTION_SEARCH -> "搜索"
            EditorInfo.IME_ACTION_SEND -> "发送"
            EditorInfo.IME_ACTION_GO -> "前往"
            EditorInfo.IME_ACTION_NEXT -> "下一项"
            EditorInfo.IME_ACTION_DONE -> "完成"
            else -> "↵"
        }
    }

    private fun loadUiPreferences() {
        val cfg = Core.settings(this)
        loadedUiSettings = cfg.toString()
        offline = cfg.optBoolean("pure_offline")
        if (offline) {
            ContinuumOffer.pending?.stop()
            if (mode == "continuum") {
                stopRemote()
                mode = "keys"
            }
        }
        predictionEnabled = cfg.optBoolean("prediction_enabled", true)
        predictionDelay = cfg.optLong("prediction_delay_ms", 380).coerceIn(150, 2000)
        shortcutKeys =
            cfg.optJSONArray("shortcuts")?.let { rows ->
                (0 until rows.length())
                    .map { rows.getJSONObject(it).optString("key") }
                    .filter { it.isNotEmpty() }
                    .toSet()
            } ?: setOf("Shift")
        val nextFlypy = cfg.optString("schema", "double_pinyin_flypy") == "double_pinyin_flypy"
        if (nextFlypy != flypy) syllableSplit = false
        flypy = nextFlypy
        aeviouExperimental = cfg.optBoolean("mobile_experimental_aeviou", false)
        aeviouLeftHanded = cfg.optString("mobile_aeviou_hand", "right") == "left"
        font = cfg.optInt("candidate_font_px", 16).coerceIn(13, 22).toFloat()
        themePref = cfg.optString("theme", "system")
        quoteStyle = cfg.optString("quote_style", "curly")
        hapticStrength = cfg.optString("mobile_haptic_strength", "medium")
        autoCapEnabled = cfg.optBoolean("mobile_auto_cap", false)
        backspaceUndoCommitEnabled = cfg.optBoolean("mobile_backspace_undo_commit", false)
        sublabelMode =
            when (cfg.optString("mobile_sublabel_mode", "dual")) {
                "symbols" -> SublabelMode.SYMBOLS
                "clean" -> SublabelMode.CLEAN
                else -> SublabelMode.DUAL
            }
        heightPreset = cfg.optString("mobile_keyboard_height", "standard")
    }

    private fun startEditor(info: EditorInfo?) {
        invalidateEditor()
        backspaceFlight.reset()
        active = true
        mode = "keys"
        numbers = false
        shiftState = 0
        syllableSplit = false
        dualBar.clearTypingCandidates()
        dualBar.clearQuickPaste()
        hasPreviousPage = false
        hasNextPage = false
        pasteId = ""
        pasteVisible = false
        quickEntities = emptyList()
        composing = false
        hwComposing = false
        preeditText = ""
        preeditCursorUtf8 = 0
        clueChips = emptyList()
        enterLabel = resolveEnterLabel(info)
        val inputType = info?.inputType ?: InputType.TYPE_NULL
        rawKeyEditor = !shouldUseHostComposing(inputType)
        activePackageName = info?.packageName ?: ""
        info?.packageName?.takeIf { it.isNotBlank() }?.let { appId ->
            lastActiveAppId = appId
            getSharedPreferences("vitral", 0).edit().putString("last_active_app_id", appId).apply()
        }
        val inputClass = inputType and InputType.TYPE_MASK_CLASS
        val variation = inputType and InputType.TYPE_MASK_VARIATION
        passwordEditor =
            when (inputClass) {
                InputType.TYPE_CLASS_TEXT ->
                    variation in
                        setOf(
                            InputType.TYPE_TEXT_VARIATION_PASSWORD,
                            InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD,
                            InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD,
                        )
                InputType.TYPE_CLASS_NUMBER -> variation == InputType.TYPE_NUMBER_VARIATION_PASSWORD
                else -> false
            }
        fieldKind =
            when {
                passwordEditor -> "password"
                inputClass in
                    setOf(
                        InputType.TYPE_CLASS_NUMBER,
                        InputType.TYPE_CLASS_PHONE,
                        InputType.TYPE_CLASS_DATETIME,
                    ) -> "number"
                inputClass == InputType.TYPE_CLASS_TEXT &&
                    variation in
                        setOf(
                            InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS,
                            InputType.TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS,
                        ) -> "email"
                inputClass == InputType.TYPE_CLASS_TEXT &&
                    variation == InputType.TYPE_TEXT_VARIATION_URI -> "uri"
                else -> "text"
            }
        noPersonalizedLearning =
            passwordEditor ||
                ((info?.imeOptions ?: 0) and EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING) != 0
        numbers = fieldKind == "number"
        autoCapMode = resolveAutoCapMode(fieldKind, inputType)
        manualLowercaseOverride = false
        lastCommittedText = ""
        pendingKeyOps = 0
        currentSelStart = info?.initialSelStart ?: -1
        currentSelEnd = info?.initialSelEnd ?: -1
        lastComposingStart = -1
        clearUndoCommitAnchor()
        clearDeletedUndoState()
        voiceActive = false
        voicePartialText = ""
        clearVoiceCommitAnchor()
        syncPowerSaveState()
        lastSpaceTapMs = 0L
        manualLangOverride = false
        loadUiPreferences()
        Core.run(this, operation = { unpack(VitralNative.processKey(it, 27, 0, 0)) })
        call(
            "on-app-focus",
            json(
                "app_id" to (info?.packageName ?: "android"),
                "no_personalized_learning" to noPersonalizedLearning,
            ),
        ) {
            english = it.optString("lang_mode") == "en"
            manualLangOverride = manualLangOverride || it.optBoolean("remembered", false)
            if (!flypy && aeviouExperimental) {
                detectedAeviouEnv = detectAeviouEnvFromContext()
                syncAutoAeviouEnv(triggerLangSync = true, forceRender = false)
            }
            updateAutoCap(redraw = false)
            render()
        }
        syncEditor()
        // Core also applies its built-in private app list and custom privacy rules.
        val session = editor
        if (supportsContext(active, passwordEditor, noPersonalizedLearning, rawKeyEditor)) {
            Core.call(this, "living-state", editorArgs()) { result ->
                if (editor != session || !active || result.isFailure) return@call
                contextAllowed = true
                syncSurrounding.run()
                updateAutoCap(redraw = true)
                if (mode == "tools" || mode == "clipboard") render() else candidates()
                if (!composing) schedulePrediction("catch_up", 0)
                call("quick-paste-state") { updatePaste(it) }
            }
        }
        call("on-ime-open") { updatePaste(it) }
        reconcileClipboard()
        syncLoop?.rescheduleFastPoll(immediate = true)
        syncLoop?.refreshFileBoxSummary()
        layoutPanel()
        render()
    }

    override fun onUpdateSelection(
        oldSelStart: Int,
        oldSelEnd: Int,
        newSelStart: Int,
        newSelEnd: Int,
        candidatesStart: Int,
        candidatesEnd: Int,
    ) {
        super.onUpdateSelection(
            oldSelStart,
            oldSelEnd,
            newSelStart,
            newSelEnd,
            candidatesStart,
            candidatesEnd,
        )
        if (!active) return
        currentSelStart = newSelStart
        currentSelEnd = newSelEnd
        lastComposingStart = candidatesStart
        val hadUndo = lastUndoCommitText.isNotEmpty()
        if (lastUndoCommitEnd >= 0) {
            if (candidatesStart != -1 || newSelStart != newSelEnd) {
                clearUndoCommitAnchor()
            } else if (awaitingUndoCommitCursor) {
                if (newSelStart == lastUndoCommitEnd) {
                    awaitingUndoCommitCursor = false
                } else {
                    clearUndoCommitAnchor()
                }
            } else if (newSelStart != lastUndoCommitEnd) {
                clearUndoCommitAnchor()
            }
        }
        if (hadUndo && lastUndoCommitText.isEmpty()) {
            candidates()
        }
        if (lastVoiceCommitted.isNotEmpty() || voiceCommitEnd >= 0) {
            if (candidatesStart != -1 || newSelStart != newSelEnd) {
                clearVoiceCommitAnchor()
                candidates()
            } else if (voiceCommitAwaitingCursor) {
                if (newSelStart == voiceCommitEnd) {
                    voiceCommitAwaitingCursor = false
                } else {
                    clearVoiceCommitAnchor()
                    candidates()
                }
            } else if (newSelStart != voiceCommitEnd) {
                clearVoiceCommitAnchor()
                candidates()
            }
        }
        if (hasDeletedUndo) {
            val anchorValid =
                deletedUndoAnchor.onSelectionUpdated(
                    candidatesStart = candidatesStart,
                    newSelStart = newSelStart,
                    newSelEnd = newSelEnd,
                )
            if (!anchorValid) {
                clearDeletedUndoState(clearHold = false)
                candidates()
            }
        }
        val moved = oldSelStart != newSelStart || oldSelEnd != newSelEnd
        if (moved) {
            invalidateSurroundingCache()
            cancelInline()
            if (!anchor.collapsed || predictionActive) cancelPrediction()
            if (voiceActive) cancelVoice()
            main.removeCallbacks(syncSurrounding)
            if (!sensitive && !composing) main.postDelayed(syncSurrounding, 100)
            if (!composing && (oldSelStart != oldSelEnd || newSelStart != newSelEnd)) candidates()
        }
        if (moved && !composing) {
            if (predictionText.isNotEmpty()) cancelPrediction()
            updateAutoCap(redraw = true)
            if (!syncAutoAeviouEnv(triggerLangSync = true)) {
                refreshAeviouContextHints()
            }
        }
    }

    private fun clearUndoCommitAnchor() {
        undoCommitExpiryTask?.let { main.removeCallbacks(it) }
        undoCommitExpiryTask = null
        lastUndoCommitEnd = -1
        awaitingUndoCommitCursor = false
        lastUndoCommitText = ""
        lastUndoCommitSnapshot = ""
        lastUndoCommitAtMs = 0L
    }

    private fun scheduleUndoCommitExpiry() {
        undoCommitExpiryTask?.let { main.removeCallbacks(it) }
        val gen = editor
        val committedAt = lastUndoCommitAtMs
        val task = Runnable {
            if (alive && active && editor == gen && lastUndoCommitAtMs == committedAt && lastUndoCommitText.isNotEmpty()) {
                clearUndoCommitAnchor()
                candidates()
            }
        }
        undoCommitExpiryTask = task
        main.postDelayed(task, 4500L)
    }

    private fun invalidateSurroundingCache() {
        surroundingBeforeValid = false
        surroundingAfterValid = false
        cachedBefore = ""
        cachedAfter = ""
    }

    private fun readBeforeCursor(
        ic: android.view.inputmethod.InputConnection?,
        maxLen: Int,
    ): String {
        if (sensitive || ic == null || maxLen <= 0) return ""
        if (!surroundingBeforeValid) {
            if (Build.VERSION.SDK_INT >= 31) {
                val st = ic.getSurroundingText(48, 16, 0)
                if (st != null) {
                    val text = st.text
                    val selStart = st.selectionStart.coerceIn(0, text.length)
                    val selEnd = st.selectionEnd.coerceIn(selStart, text.length)
                    cachedBefore = text.subSequence(0, selStart).toString()
                    cachedAfter = text.subSequence(selEnd, text.length).toString()
                    surroundingBeforeValid = true
                    surroundingAfterValid = true
                } else {
                    cachedBefore = ic.getTextBeforeCursor(48, 0)?.toString().orEmpty()
                    surroundingBeforeValid = true
                    surroundingAfterValid = false
                }
            } else {
                cachedBefore = ic.getTextBeforeCursor(48, 0)?.toString().orEmpty()
                surroundingBeforeValid = true
                surroundingAfterValid = false
            }
        }
        return if (cachedBefore.length <= maxLen) cachedBefore
        else cachedBefore.substring(cachedBefore.length - maxLen)
    }

    private fun readAfterCursor(ic: android.view.inputmethod.InputConnection?): String {
        if (sensitive || ic == null) return ""
        if (!surroundingBeforeValid) readBeforeCursor(ic, 48)
        if (!surroundingAfterValid) {
            cachedAfter = ic.getTextAfterCursor(16, 0)?.toString().orEmpty()
            surroundingAfterValid = true
        }
        return cachedAfter
    }

    private fun updateAutoCap(redraw: Boolean) {
        if (!english || fieldKind != "text" || sensitive || shiftState == 2 || !autoCapEnabled || autoCapMode == 0)
            return
        val ic = currentInputConnection
        val before: String? =
            if (ic == null) {
                null
            } else if (Build.VERSION.SDK_INT >= 31) {
                ic.getSurroundingText(4, 0, 0)?.let { st ->
                    val selStart = st.selectionStart.coerceIn(0, st.text.length)
                    st.text.subSequence(0, selStart).toString()
                } ?: ic.getTextBeforeCursor(4, 0)?.toString()
            } else {
                ic.getTextBeforeCursor(4, 0)?.toString()
            }
        val shouldCap = shouldAutoCapitalize(autoCapEnabled, autoCapMode, before, manualLowercaseOverride)
        val next = if (shouldCap) 1 else 0
        if (next != shiftState) {
            shiftState = next
            if (redraw && mode == "keys" && !numbers) refreshKeyboardCase()
        }
    }

    override fun onFinishInputView(finishingInput: Boolean) {
        if (::body.isInitialized) body.cancelAllTouches()
        aeviouView?.cancelActiveTouches()
        invalidateEditor()
        Core.call(this, "on-ime-close")
        Core.call(this, "llm-unload", auxiliary = true)
        super.onFinishInputView(finishingInput)
    }

    override fun onFinishInput() {
        clearInlineSuggestions(refreshBar = false)
        invalidateEditor()
        Core.call(this, "on-ime-close")
        super.onFinishInput()
    }

    override fun onTrimMemory(level: Int) {
        cancelPrediction()
        Core.call(this, "llm-unload", auxiliary = true)
        super.onTrimMemory(level)
    }

    private fun clearShortcutEditorState() {
        editingShortcutItemId = ""
        editingShortcutContent = ""
        editingShortcutCode = ""
        shortcutCodeDisplay = null
        shortcutClearBtn = null
    }

    private fun invalidateEditor() {
        stopRemote()
        invalidateSurroundingCache()
        backspaceFlight.reset()
        hwComposing = false
        cancelPrediction()
        clearShortcutEditorState()
        clipboardScrollView = null
        hardwareShift = false
        handledHardwareKeys.clear()
        cancelInline()
        if (active) Core.call(this, "editor-context", json("editor_id" to "android_idle",
            "app_id" to packageName, "no_personalized_learning" to false, "is_password" to false))
        contextAllowed = false
        main.removeCallbacks(syncSurrounding)
        clipboardSearchQuery = ""
        query = ""
        queryCode = ""
        queryChoices = emptyList()
        queryField = null
        active = false
        syncLoop?.rescheduleFastPoll(immediate = false)
        rawKeyEditor = false
        activePackageName = ""
        noPersonalizedLearning = false
        editor++
        inputGeneration++
        canvasGeneration++
        voiceActive = false
        voicePartialText = ""
        clearVoiceCommitAnchor()
        clearUndoCommitAnchor()
        microphone.cancel()
    }

    private fun cancelPrediction() {
        predictionEpoch++
        predictionTask?.let { main.removeCallbacks(it) }
        predictionTask = null
        val visible = predictionText.isNotEmpty() || predictionCandidates.isNotEmpty()
        val hadRemote = predictionActive || predictionId != 0L || visible
        predictionText = ""
        predictionCandidates = emptyList()
        predictionContext = ""
        predictionContextAfter = ""
        predictionId = 0
        predictionActive = false
        if (hadRemote) Core.call(this, "predict-cancel", auxiliary = true)
        if (visible) {
            candidates()
            refreshAeviouContextHints()
        }
    }

    private fun schedulePrediction(trigger: String, delay: Long = predictionDelay) {
        cancelPrediction()
        if (
            !active ||
                composing ||
                passwordEditor ||
                rawKeyEditor ||
                noPersonalizedLearning ||
                sensitive || !anchor.collapsed ||
                !predictionEnabled ||
                mode != "keys"
        ) {
            return
        }
        val epoch = predictionEpoch
        val session = editor
        val task = Runnable {
            if (
                !active ||
                    session != editor ||
                    epoch != predictionEpoch ||
                    composing ||
                    passwordEditor ||
                    rawKeyEditor ||
                    sensitive || !anchor.collapsed || mode != "keys"
            ) {
                return@Runnable
            }
            // Never request surrounding text from a password editor.
            val ic = currentInputConnection ?: return@Runnable
            if (!liveCursor(ic, anchor)) return@Runnable
            val before = ic.getTextBeforeCursor(200, 0)?.toString() ?: return@Runnable
            val after = ic.getTextAfterCursor(80, 0)?.toString() ?: return@Runnable
            predictionContext = before
            predictionContextAfter = after
            predictionActive = true
            call(
                "predict-request",
                json(
                    "app_id" to (currentInputEditorInfo?.packageName ?: "android"),
                    "context_before" to before,
                    "context_after" to after,
                    "trigger" to trigger,
                    "is_composing" to false,
                    "is_password" to false,
                    "no_personalized_learning" to noPersonalizedLearning,
                ),
                auxiliary = true,
            ) {
                receivePrediction(it, epoch, session, 0)
            }
        }
        predictionTask = task
        main.postDelayed(task, delay)
    }

    private fun parsePredictionCandidates(r: JSONObject): List<String> {
        val list = ArrayList<String>(4)
        val arr = r.optJSONArray("candidates")
        if (arr != null) {
            for (i in 0 until arr.length()) {
                val c = arr.optString(i)
                if (c.isNotEmpty() && c !in list) list.add(c)
            }
        }
        val primary = r.optString("text")
        if (primary.isNotEmpty() && primary !in list) list.add(0, primary)
        return list.take(4)
    }

    private fun receivePrediction(r: JSONObject, epoch: Int, session: Int, polls: Int) {
        if (!active || session != editor || epoch != predictionEpoch || composing || sensitive || !anchor.collapsed || mode != "keys")
            return
        predictionId = r.optLong("id")
        val upgrading = r.optBoolean("upgrading", false)
        when (r.optString("status")) {
            "pending" -> {
                if (polls >= 6) {
                    cancelPrediction()
                    return
                }
                val task = Runnable {
                    if (session == editor && epoch == predictionEpoch && !composing && !sensitive && anchor.collapsed)
                        call("predict-poll", json("id" to predictionId), auxiliary = true) {
                            receivePrediction(it, epoch, session, polls + 1)
                        }
                }
                predictionTask = task
                main.postDelayed(task, 100)
            }
            "ready" -> {
                val ic = currentInputConnection
                if (
                    ic?.getTextBeforeCursor(200, 0)?.toString().orEmpty() != predictionContext ||
                        ic?.getTextAfterCursor(80, 0)?.toString().orEmpty() != predictionContextAfter
                ) {
                    cancelPrediction()
                    return
                }
                val nextCandidates = parsePredictionCandidates(r)
                val nextText = nextCandidates.firstOrNull().orEmpty()
                val changed = nextCandidates != predictionCandidates || nextText != predictionText
                predictionCandidates = nextCandidates
                predictionText = nextText
                predictionActive = predictionText.isNotEmpty()
                if (changed) {
                    refreshUtilityBar()
                    refreshAeviouContextHints()
                }
                if (upgrading && polls < 5) {
                    val task = Runnable {
                        if (session == editor && epoch == predictionEpoch && !composing && !sensitive && anchor.collapsed)
                            call("predict-poll", json("id" to predictionId), auxiliary = true) {
                                receivePrediction(it, epoch, session, polls + 1)
                            }
                    }
                    predictionTask = task
                    main.postDelayed(task, 100)
                }
            }
            else -> {
                cancelPrediction()
            }
        }
    }

    private fun acceptPrediction(choice: String = predictionText, word: Boolean = false) {
        val expected = anchor
        if (sensitive || !expected.collapsed || composing || choice.isEmpty()) return
        val ic = currentInputConnection ?: return
        if (
            ic.getTextBeforeCursor(200, 0)?.toString().orEmpty() != predictionContext ||
                ic.getTextAfterCursor(80, 0)?.toString().orEmpty() != predictionContextAfter
        ) {
            cancelPrediction()
            return
        }
        val text = choice
        val id = predictionId
        val epoch = predictionEpoch
        call("predict-poll", json("id" to id), auxiliary = true) { current ->
            if (epoch != predictionEpoch || predictionId != id || sensitive || composing || expected != anchor) return@call
            val liveCandidates = parsePredictionCandidates(current)
            val prevCandidate = current.optString("previous_candidate")
            val liveIc = currentInputConnection
            if (
                current.optString("status") != "ready" ||
                    (text !in liveCandidates && (prevCandidate.isEmpty() || text != prevCandidate)) ||
                    liveIc !== ic || !liveCursor(ic, expected) ||
                    ic.getTextBeforeCursor(200, 0)?.toString() != predictionContext ||
                    ic.getTextAfterCursor(80, 0)?.toString() != predictionContextAfter
            ) {
                cancelPrediction()
                return@call
            }
            val insert = if (word) predictionWord(text) else text
            if (insert.isEmpty() || !ic.commitText(insert, 1)) return@call
            invalidateSurroundingCache()
            Core.call(this, if (word) "predict-accept-word" else "predict-accept", json("id" to id, "text" to text), auxiliary = true)
            cancelPrediction()
        }
    }

    private fun hardwareShortcut(code: Int, event: KeyEvent): String? {
        if (event.isMetaPressed) return null
        if (code == KeyEvent.KEYCODE_SHIFT_LEFT || code == KeyEvent.KEYCODE_SHIFT_RIGHT)
            return if (!event.isCtrlPressed && !event.isAltPressed) "Shift" else null
        val function = code in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12
        if (!function && !event.isCtrlPressed && !event.isAltPressed) return null
        val base =
            when (code) {
                in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 ->
                    "F" + (code - KeyEvent.KEYCODE_F1 + 1)
                in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z ->
                    ('A'.code + code - KeyEvent.KEYCODE_A).toChar().toString()
                in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> (code - KeyEvent.KEYCODE_0).toString()
                KeyEvent.KEYCODE_SPACE -> "Space"
                KeyEvent.KEYCODE_ENTER -> "Enter"
                else -> return null
            }
        return listOfNotNull(
                if (event.isCtrlPressed) "Ctrl" else null,
                if (event.isAltPressed) "Alt" else null,
                if (event.isShiftPressed) "Shift" else null,
                base,
            )
            .joinToString("+")
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (currentInputConnection == null) return super.onKeyDown(keyCode, event)
        if (!active) startEditor(currentInputEditorInfo)
        if (
            !composing &&
                predictionText.isNotEmpty() &&
                keyCode == KeyEvent.KEYCODE_TAB &&
                !event.isShiftPressed &&
                !event.isCtrlPressed &&
                !event.isAltPressed &&
                !event.isMetaPressed
        ) {
            acceptPrediction()
            handledHardwareKeys.add(keyCode)
            return true
        }
        if (inlineStatus != null) {
            cancelInline()
            if (keyCode == KeyEvent.KEYCODE_ESCAPE) return true
        }
        if (voiceActive && keyCode == KeyEvent.KEYCODE_ESCAPE) {
            cancelVoice()
            handledHardwareKeys.add(keyCode)
            return true
        }
        if (keyCode == KeyEvent.KEYCODE_ESCAPE && predictionText.isNotEmpty()) {
            Core.call(
                this,
                "predict-dismiss",
                json("id" to predictionId, "text" to predictionText),
                auxiliary = true,
            )
            cancelPrediction()
            handledHardwareKeys.add(keyCode)
            return true
        }
        cancelPrediction()
        if (mode == "continuum" && keyCode in listOf(KeyEvent.KEYCODE_ESCAPE, KeyEvent.KEYCODE_BACK)) {
            switch("keys")
            handledHardwareKeys.add(keyCode)
            return true
        }
        if (querying) {
            val key = when (keyCode) {
                KeyEvent.KEYCODE_DEL -> "⌫"
                KeyEvent.KEYCODE_ESCAPE, KeyEvent.KEYCODE_BACK -> "返回"
                KeyEvent.KEYCODE_ENTER -> "完成"
                else -> if (event.unicodeChar in 32..0x10ffff) String(Character.toChars(event.unicodeChar)) else ""
            }
            if (key.isNotEmpty()) queryKey(key)
            handledHardwareKeys.add(keyCode)
            return true
        }
        val shortcut = hardwareShortcut(keyCode, event)
        if (keyCode == KeyEvent.KEYCODE_SHIFT_LEFT || keyCode == KeyEvent.KEYCODE_SHIFT_RIGHT) {
            hardwareShift = shortcut == "Shift" && shortcutKeys.contains("Shift")
            return super.onKeyDown(keyCode, event)
        }
        hardwareShift = false
        if (shortcut != null && shortcutKeys.contains(shortcut)) {
            if (event.repeatCount == 0)
                call("shortcut-key", json("key" to shortcut)) { applyAction(it) }
            handledHardwareKeys.add(keyCode)
            return true
        }
        if (mode == "clipboard_shortcut" && !event.isCtrlPressed && !event.isAltPressed && !event.isMetaPressed) {
            when (keyCode) {
                in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> {
                    onShortcutEditorKey(('a'.code + keyCode - KeyEvent.KEYCODE_A).toChar().toString())
                    handledHardwareKeys.add(keyCode)
                    return true
                }
                KeyEvent.KEYCODE_DEL -> {
                    onShortcutEditorKey("⌫")
                    handledHardwareKeys.add(keyCode)
                    return true
                }
                KeyEvent.KEYCODE_ENTER,
                KeyEvent.KEYCODE_NUMPAD_ENTER -> {
                    saveEditingShortcutCode()
                    handledHardwareKeys.add(keyCode)
                    return true
                }
                KeyEvent.KEYCODE_ESCAPE -> {
                    returnToClipboardFromShortcutEditor()
                    handledHardwareKeys.add(keyCode)
                    return true
                }
            }
        }
        if (!event.isCtrlPressed && !event.isAltPressed && !event.isMetaPressed && mode == "keys") {
            if (composing) {
                val navKey =
                    when (keyCode) {
                        KeyEvent.KEYCODE_DPAD_LEFT -> 0xff51
                        KeyEvent.KEYCODE_DPAD_RIGHT -> 0xff53
                        KeyEvent.KEYCODE_MOVE_HOME -> 0xff50
                        KeyEvent.KEYCODE_MOVE_END -> 0xff57
                        KeyEvent.KEYCODE_FORWARD_DEL -> 0xffff
                        else -> null
                    }
                if (navKey != null) {
                    processKeyDirect(navKey) { applyAction(it) }
                    handledHardwareKeys.add(keyCode)
                    return true
                }
            }
            val text =
                when {
                    keyCode == KeyEvent.KEYCODE_DEL && (!english || composing || pasteVisible) -> "⌫"
                    keyCode == KeyEvent.KEYCODE_ENTER && (!english || composing) -> "↵"
                    keyCode == KeyEvent.KEYCODE_SPACE && (!english || composing) -> "空格"
                    keyCode in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z && !english ->
                        event.unicodeChar.toChar().toString()
                    keyCode in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 && composing ->
                        event.unicodeChar.toChar().toString()
                    composing &&
                        !english &&
                        !event.isShiftPressed &&
                        event.unicodeChar.let { it == '`'.code || it == '['.code || it == ']'.code } ->
                        event.unicodeChar.toChar().toString()
                    else -> null
                }
            if (text != null) {
                key(text)
                handledHardwareKeys.add(keyCode)
                return true
            }
            if (english && event.unicodeChar >= 32)
                call("hide-quick-paste-for-input") {
                    updatePaste(it)
                }
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_SHIFT_LEFT || keyCode == KeyEvent.KEYCODE_SHIFT_RIGHT) {
            val toggle = hardwareShift && hardwareShortcut(keyCode, event) == "Shift"
            hardwareShift = false
            if (toggle) {
                call("shortcut-key", json("key" to "Shift")) { applyAction(it) }
                return true
            }
        }
        if (handledHardwareKeys.remove(keyCode)) return true
        return super.onKeyUp(keyCode, event)
    }

    private fun call(
        cmd: String,
        args: JSONObject = JSONObject(),
        auxiliary: Boolean = false,
        onComplete: () -> Unit = {},
        onSameEditorPanelSwitched: ((JSONObject) -> Unit)? = null,
        onFailure: (Throwable) -> Unit = { message(it.message.orEmpty()) },
        done: (JSONObject) -> Unit = {},
    ) {
        val id = editor
        val generation = inputGeneration
        Core.call(this, cmd, args, auxiliary = auxiliary) {
            onComplete()
            if (active && editor == id) {
                if (generation == inputGeneration) {
                    it.onSuccess { v -> if (v is JSONObject) done(v) }
                        .onFailure(onFailure)
                } else {
                    it.onSuccess { v ->
                        val r = v as? JSONObject ?: return@onSuccess
                        val committed =
                            if (r.has("commit_text") && !r.isNull("commit_text"))
                                r.optString("commit_text")
                            else ""
                        if (committed.isNotEmpty()) {
                            val clipboardCommit = r.optBoolean("clipboard_commit", false)
                            val ic = currentInputConnection
                            if (!commitAction(ic, r, committed) || ic == null) return@onSuccess
                            applyCursorDelta(ic, committed, r.optInt("cursor_delta"))
                            if (clipboardCommit) cancelPrediction()
                            invalidateSurroundingCache()
                            if (clipboardCommit) lastCommittedText = ""
                            else if (!passwordEditor) lastCommittedText = committed
                            if (aeviouView != null) refreshAeviouContextHints()
                        }
                        onSameEditorPanelSwitched?.invoke(r)
                    }
                }
            }
        }
    }

    private fun runNativeAction(
        onComplete: () -> Unit = {},
        onSameEditorPanelSwitched: ((JSONObject) -> Unit)? = null,
        operation: (Long) -> JSONObject,
        done: (JSONObject) -> Unit = {},
    ) {
        val id = editor
        val generation = inputGeneration
        Core.run(this, operation = operation) {
            onComplete()
            if (active && editor == id) {
                if (generation == inputGeneration) {
                    it.onSuccess { v -> if (v is JSONObject) done(v) }
                        .onFailure { e -> message(e.message.orEmpty()) }
                } else {
                    it.onSuccess { v ->
                        val r = v as? JSONObject ?: return@onSuccess
                        val committed =
                            if (r.has("commit_text") && !r.isNull("commit_text"))
                                r.optString("commit_text")
                            else ""
                        if (committed.isNotEmpty()) {
                            val clipboardCommit = r.optBoolean("clipboard_commit", false)
                            val ic = currentInputConnection
                            if (!commitAction(ic, r, committed) || ic == null) return@onSuccess
                            applyCursorDelta(ic, committed, r.optInt("cursor_delta"))
                            if (clipboardCommit) cancelPrediction()
                            invalidateSurroundingCache()
                            if (clipboardCommit) lastCommittedText = ""
                            else if (!passwordEditor) lastCommittedText = committed
                            if (aeviouView != null) refreshAeviouContextHints()
                        }
                        onSameEditorPanelSwitched?.invoke(r)
                    }
                }
            }
        }
    }

    private fun nativeKeycode(key: String): Int =
        when (key) {
            "space", "Space" -> 32
            "Return", "Enter" -> 13
            "Escape" -> 27
            "BackSpace", "Backspace" -> 8
            "Page_Up", "PageUp" -> 0xff55
            "Page_Down", "PageDown" -> 0xff56
            "" -> 0
            else ->
                if (key.codePointCount(0, key.length) == 1) key.codePointAt(0)
                else -1
        }

    private fun processKeyDirect(
        keycode: Int,
        modifiers: Int = 0,
        swipeDir: Int = 0,
        touchHint: SpatialTouchHint? = null,
        literal: Boolean = false,
        onComplete: () -> Unit = {},
        onSameEditorPanelSwitched: ((JSONObject) -> Unit)? = null,
        done: (JSONObject) -> Unit = {},
    ) =
        runNativeAction(
            onComplete = onComplete,
            onSameEditorPanelSwitched = onSameEditorPanelSwitched,
            operation = { h ->
                val raw =
                    if (touchHint != null && !touchHint.isEmpty) {
                        VitralNative.processTouchKey(
                            h,
                            keycode,
                            modifiers,
                            swipeDir,
                            touchHint.alt1Char,
                            touchHint.alt1Penalty,
                            touchHint.alt2Char,
                            touchHint.alt2Penalty,
                        )
                    } else if (literal) {
                        VitralNative.processTextChar(h, keycode, modifiers, swipeDir)
                    } else {
                        VitralNative.processKey(h, keycode, modifiers, swipeDir)
                    }
                unpack(raw) as JSONObject
            },
            done = done,
        )

    private fun selectCandidateDirect(identity: JSONObject, done: (JSONObject) -> Unit) {
        call("select-candidate-checked", identity, onFailure = {
            if (mode == "keys" || mode == "candidates") {
                call("candidate-state") { latest ->
                    applyAction(latest)
                    if (mode == "candidates") showCandidateGrid()
                }
            }
        }, done = done)
    }

    private fun pinCandidateDirect(
        index: Int,
        done: (JSONObject) -> Unit = {},
    ) =
        runNativeAction(
            operation = { h -> unpack(VitralNative.pinCandidate(h, index)) as JSONObject },
            done = done,
        )

    private fun eraseCandidateDirect(
        index: Int,
        done: (JSONObject) -> Unit = {},
    ) =
        runNativeAction(
            operation = { h -> unpack(VitralNative.eraseCandidate(h, index)) as JSONObject },
            done = done,
        )

    private fun message(text: String) {
        if (text.isNotBlank()) Toast.makeText(this, text, Toast.LENGTH_SHORT).show()
    }

    private fun updatePaste(state: JSONObject) {
        val changed = dualBar.updateQuickPasteState(state, sensitive, clipboardPaused)
        val capsule = dualBar.quickPaste
        val value = capsule?.id.orEmpty()
        val visible = capsule != null
        if (changed || value != pasteId || visible != pasteVisible) {
            quickEntities = emptyList()
            if (visible && value.isNotEmpty() && !clipboardPaused) {
                call("clipboard-entities", editorArgs().put("text", capsule?.text).put("id", value).put("field_kind", coreFieldKind)) {
                    if (!sensitive && pasteVisible && pasteId == value) {
                        quickEntities = entityValues(it).take(4)
                        refreshUtilityBar()
                    }
                }
            }
            pasteId = value
            pasteVisible = visible
            // Core invariant: Quick Paste updates refresh ONLY the Top Utility Bar,
            // never touching or shifting the Bottom Typing Candidate Bar.
            refreshUtilityBar()
        }
    }

    private fun consumeQuickPasteFromBar() {
        if (sensitive || clipboardPaused) return
        val expectedId = dualBar.quickPaste?.id.orEmpty()
        if (expectedId.isEmpty()) return
        call("consume-quick-paste", json("expected_id" to expectedId)) { result ->
            val consumedText = result.optJSONObject("consumed")?.optString("content").orEmpty()
            val nextState = result.optJSONObject("state")
            if (nextState != null) {
                dualBar.updateQuickPasteState(nextState, sensitive, clipboardPaused)
            } else {
                dualBar.clearQuickPaste()
            }
            pasteId = dualBar.quickPaste?.id.orEmpty()
            pasteVisible = dualBar.quickPaste != null
            quickEntities = emptyList()
            refreshUtilityBar()
            if (consumedText.isNotEmpty() && !sensitive) {
                if (currentInputConnection?.commitText(consumedText, 1) == true) {
                    lastCommittedText = ""
                    cancelPrediction()
                    invalidateSurroundingCache()
                    if (mode != "keys") switch("keys")
                } else {
                    message("编辑器拒绝粘贴")
                }
            }
        }
    }

    private fun dismissQuickPasteFromBar() {
        val expectedId = dualBar.quickPaste?.id.orEmpty()
        if (expectedId.isEmpty()) return
        dualBar.clearQuickPaste()
        pasteId = ""
        pasteVisible = false
        quickEntities = emptyList()
        refreshUtilityBar()
        Core.callClipboardFast(this, "dismiss-quick-paste", json("expected_id" to expectedId)) { result ->
            if (!alive) return@callClipboardFast
            result.onSuccess { value ->
                (value as? JSONObject)?.let { updatePaste(it) }
            }
        }
    }

    private fun refreshCandidates() {
        if (mode != "keys") return
        val generation = canvasGeneration
        call("candidate-state") {
            if (mode == "keys" && generation == canvasGeneration) applyAction(it)
        }
    }

    private fun applyClipboardState(state: JSONObject) {
        clipboardPaused = Core.settings(this).optBoolean("clipboard_paused", false)
        val entry = state.optJSONObject("current_copy")
        if (entry != null && !clipboardPaused) {
            val id = entry.getString("id")
            if (id != systemCopyId) {
                val current = clipboard.primaryClip
                val description = current?.description
                val ownId = description?.extras?.getString(copyMarker)
                val text = current?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString()
                val newerLocal =
                    ownId == null &&
                        (description?.timestamp ?: 0) > entry.optLong("timestamp_ms")
                if (!newerLocal) {
                    if (entry.optString("kind") == "image") {
                        val media = entry.optJSONObject("media")
                        val sha = media?.optString("sha256").orEmpty()
                        if (readyClipboardImage(sha, media?.optString("blob_path")) != null) {
                            if (lastAppliedImageSha != sha || ownId != id) copyClipboardImage(sha, id)
                            systemCopyId = id
                            lastAppliedImageSha = sha
                        }
                    } else {
                        if (text != entry.getString("content") || ownId != id) {
                            val clip = ClipData.newPlainText("Vitral", entry.getString("content"))
                            clip.description.extras = android.os.PersistableBundle().apply { putString(copyMarker, id) }
                            clipboard.setPrimaryClip(clip)
                        }
                        systemCopyId = id
                        lastAppliedImageSha = ""
                    }
                }
            }
        }
        if (active) updatePaste(state)
    }

    private fun reconcileClipboard() {
        if (!alive) return
        onPrimaryClipChanged()
        val revision = clipboardRevision
        Core.callClipboardFast(this, "quick-paste-state") { result ->
            if (!alive || revision != clipboardRevision) return@callClipboardFast
            result.onSuccess { value ->
                (value as? JSONObject)?.let { applyClipboardState(it) }
            }
        }
    }

    override fun onPrimaryClipChanged() {
        clipboardPaused = Core.settings(this).optBoolean("clipboard_paused", false)
        if (clipboardPaused) return
        val clip = clipboard.primaryClip ?: run { failedClipImageKey = ""; return }
        val description = clip.description
        val marker = description.extras?.getString(copyMarker)
        if (marker != null) {
            failedClipImageKey = ""
            systemCopyId = marker
            return
        }
        val rawStamp = description.timestamp
        val imageUri = clipboardImageUri(this, clip)
        val imageKey = imageUri?.let { "${rawStamp.coerceAtLeast(0L)}:$it" }
        if (imageKey != failedClipImageKey) failedClipImageKey = ""
        if (imageKey != null && imageKey == failedClipImageKey) return
        val prefs = getSharedPreferences("vitral", 0)
        if (rawStamp > 0L && (prefs.getLong("clipboard_stamp", -1L) == rawStamp || inFlightClipStamp == rawStamp)) return
        if (imageUri != null) {
            val uriKey = imageUri.toString()
            if (inFlightClipImageUri == uriKey || (rawStamp <= 0L && prefs.getString("clipboard_last_image_uri", null) == uriKey)) return
            inFlightClipImageUri = uriKey
            if (rawStamp > 0L) inFlightClipStamp = rawStamp
            val revision = ++clipboardRevision
            pushClipboardImageUri(this, imageUri, rawStamp.takeIf { it > 0L } ?: System.currentTimeMillis(), rawStamp,
                sensitive = description.extras?.getBoolean("android.content.extra.IS_SENSITIVE", false) == true,
                activePackageName = currentInputEditorInfo?.packageName) { result ->
                if (inFlightClipImageUri == uriKey) inFlightClipImageUri = ""
                if (inFlightClipStamp == rawStamp) inFlightClipStamp = -1L
                result.onSuccess { if (it !is ClipboardImageSkip && alive && revision == clipboardRevision) reconcileClipboard() }
                    .onFailure {
                        if (revision == clipboardRevision) {
                            failedClipImageKey = imageKey.orEmpty()
                            if (alive) message("图片同步失败：${it.message.orEmpty()}")
                        }
                    }
            }
            return
        }
        if (clip.itemCount > 0 && clip.getItemAt(0).uri?.authority == "$packageName.clipboard") return
        val text = clip.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString() ?: return
        if (text.isEmpty()) return
        if (rawStamp <= 0L && (text == lastPushedClipText || text == inFlightClipText || prefs.getString("clipboard_last_text", null) == text)) return
        val stamp = if (rawStamp > 0L) rawStamp else System.currentTimeMillis()
        if (rawStamp > 0L) inFlightClipStamp = rawStamp else inFlightClipText = text
        ++clipboardRevision
        val revision = clipboardRevision
        Core.callClipboardFast(
            this,
            "clipboard-push",
            json("payload" to json("content" to text, "timestamp_ms" to stamp),
                "sensitive" to (description.extras?.getBoolean("android.content.extra.IS_SENSITIVE", false) == true)),
        ) { result ->
            if (rawStamp > 0L && inFlightClipStamp == rawStamp) inFlightClipStamp = -1L
            if (rawStamp <= 0L && inFlightClipText == text) inFlightClipText = ""
            val skipped = (result.getOrNull() as? JSONObject)?.optBoolean("skipped", false) == true
            result.onSuccess {
                if (skipped) return@onSuccess
                lastPushedClipText = text
                if (rawStamp > 0L) prefs.edit().putLong("clipboard_stamp", rawStamp).apply()
                else prefs.edit().putString("clipboard_last_text", text).apply()
                if (alive && revision == clipboardRevision) reconcileClipboard()
            }
        }
    }

    private fun glassSheetDrawable(radiusDp: Int, topCornersOnly: Boolean): GradientDrawable {
        val dark = isDarkTheme
        val colors =
            if (dark) intArrayOf(0xEB192132.toInt(), 0xEE111723.toInt())
            else intArrayOf(0xF5F8FBFF.toInt(), 0xF2E9F0F8.toInt())
        return GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM, colors).apply {
            val r = dpF(radiusDp.toFloat())
            if (topCornersOnly) {
                cornerRadii = floatArrayOf(r, r, r, r, 0f, 0f, 0f, 0f)
            } else {
                cornerRadius = r
            }
            setStroke(
                dp(1),
                if (dark) 0x26FFFFFF else 0xD8FFFFFF.toInt(),
            )
        }
    }

    private fun pillDrawable(fillArgb: Long, radiusDp: Int, strokeArgb: Long? = null) =
        GradientDrawable().apply {
            setColor(fillArgb.toInt())
            cornerRadius = dpF(radiusDp.toFloat())
            if (strokeArgb != null) setStroke(dp(1), strokeArgb.toInt())
        }

    private fun switchSystemIme() {
        imm.showInputMethodPicker()
    }

    private fun layoutPanel() {
        if (!::frame.isInitialized) return
        val dm = resources.displayMetrics
        val win = window.window ?: return
        win.setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
        val insets = win.decorView.rootWindowInsets
        val landscape = isLandscape
        val rootNav: Int
        val leftInset: Int
        val rightInset: Int
        if (Build.VERSION.SDK_INT >= 30) {
            val liveNav = insets?.getInsets(WindowInsets.Type.navigationBars())
            val liveTap = insets?.getInsets(WindowInsets.Type.tappableElement())
            val liveGesture = insets?.getInsets(WindowInsets.Type.mandatorySystemGestures())
            val liveCutout = insets?.getInsets(WindowInsets.Type.displayCutout())
            val maxInsets =
                getSystemService(WindowManager::class.java).maximumWindowMetrics.windowInsets
            val maxNav = maxInsets.getInsetsIgnoringVisibility(WindowInsets.Type.navigationBars())
            val maxCutout = maxInsets.getInsetsIgnoringVisibility(WindowInsets.Type.displayCutout())
            rootNav =
                maxOf(
                    imeBottomInsetPx,
                    liveNav?.bottom ?: 0,
                    liveTap?.bottom ?: 0,
                    liveGesture?.bottom ?: 0,
                    maxNav.bottom,
                )
            leftInset = maxOf(imeLeftInsetPx, liveNav?.left ?: 0, liveCutout?.left ?: 0, maxNav.left, maxCutout.left)
            rightInset =
                maxOf(imeRightInsetPx, liveNav?.right ?: 0, liveCutout?.right ?: 0, maxNav.right, maxCutout.right)
        } else {
            val cutout = insets?.displayCutout
            @Suppress("DEPRECATION")
            rootNav = maxOf(imeBottomInsetPx, insets?.stableInsetBottom ?: 0)
            @Suppress("DEPRECATION")
            leftInset = maxOf(imeLeftInsetPx, insets?.stableInsetLeft ?: 0, cutout?.safeInsetLeft ?: 0)
            @Suppress("DEPRECATION")
            rightInset = maxOf(imeRightInsetPx, insets?.stableInsetRight ?: 0, cutout?.safeInsetRight ?: 0)
        }
        // On Android 10–15 portrait gesture navigation, navigationBars().bottom may report only
        // ~20–24dp while SystemUI draws the ~48dp IME footer bar (globe + collapse chevron).
        // In landscape Android only draws the thin gesture pill, so keep the exact bottom inset.
        val nav =
            when {
                landscape -> rootNav
                rootNav > 0 -> rootNav.coerceAtLeast(dp(48))
                else -> 0
            }
        val usableHeight = (dm.heightPixels - nav).coerceAtLeast(1)
        val isFiveRow =
            mode == "keys" && !numbers && !flypy && T.Ergonomics.quanpinRows == 5
        val dock =
            dockedKeyboardHeight(
                screenHeightPx = dm.heightPixels,
                usableHeightPx = usableHeight,
                density = dm.density,
                isLandscape = landscape,
                isFiveRow = isFiveRow,
                heightPreset = heightPreset,
                dockedScreenRatio = T.Ergonomics.mobileDockedScreenRatio,
            )
        val bounds =
            panelBounds(
                dm.widthPixels,
                usableHeight,
                if (floating) floatWidth.takeIf { it > 0 } ?: (dm.widthPixels * 4 / 5)
                else dm.widthPixels,
                if (floating && floatHeight > 0) floatHeight else dock,
                if (floating) dp(T.Ergonomics.floatingMinWidthDp) else 0,
                if (floating) dp(T.Ergonomics.floatingMinHeightDp) else 0,
                if (floating) offsetX else 0,
                if (floating) offsetY else 0,
            )
        offsetX = bounds.left
        offsetY = bounds.bottom
        if (floating) {
            sheet.layoutParams = FrameLayout.LayoutParams(bounds.width, bounds.height)
            frame.minimumHeight = bounds.height
            win.attributes =
                win.attributes.apply {
                    gravity = Gravity.BOTTOM or Gravity.LEFT
                    x = bounds.left
                    y = bounds.bottom + nav
                    width = bounds.width
                    height = bounds.height
                    preferredRefreshRate = 120f
                }
            sheet.elevation = dpF(16f)
            sheet.background = glassSheetDrawable(T.Radius.mobileKeyboardSheetPx, topCornersOnly = false)
            sheet.setPadding(dp(7), dp(4), dp(7), dp(7))
        } else {
            val totalHeight = bounds.height + nav
            sheet.layoutParams =
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    totalHeight,
                )
            frame.minimumHeight = totalHeight
            win.attributes =
                win.attributes.apply {
                    gravity = Gravity.BOTTOM or Gravity.LEFT
                    x = 0
                    y = 0
                    width = WindowManager.LayoutParams.MATCH_PARENT
                    height = WindowManager.LayoutParams.WRAP_CONTENT
                    preferredRefreshRate = 120f
                }
            sheet.elevation = 0f
            sheet.background = glassSheetDrawable(T.Radius.mobileKeyboardSheetPx, topCornersOnly = true)
            val (padLeft, padRight) =
                dockedHorizontalPadding(
                    screenWidthPx = dm.widthPixels,
                    leftInsetPx = leftInset,
                    rightInsetPx = rightInset,
                    density = dm.density,
                    isLandscape = landscape,
                )
            val padTop = dp(if (landscape) 3 else 5)
            val padBottom = dp(if (landscape) 3 else 6) + nav
            sheet.setPadding(padLeft, padTop, padRight, padBottom)
        }
        if (
            Build.VERSION.SDK_INT >= 31 &&
                getSystemService(WindowManager::class.java).isCrossWindowBlurEnabled
        ) {
            win.setBackgroundBlurRadius(
                dp(if (floating) T.Blur.backdropFloatingWindowPx else T.Blur.backdropStandardPx)
            )
        }
    }

    override fun onComputeInsets(out: Insets) {
        super.onComputeInsets(out)
        if (floating && ::sheet.isInitialized) {
            val loc = IntArray(2)
            sheet.getLocationInWindow(loc)
            out.touchableInsets = Insets.TOUCHABLE_INSETS_REGION
            out.touchableRegion.set(loc[0], loc[1], loc[0] + sheet.width, loc[1] + sheet.height)
            out.contentTopInsets = window.window?.decorView?.height ?: frame.height
            out.visibleTopInsets = out.contentTopInsets
        }
    }

    private fun label(
        text: String,
        highlight: Boolean = false,
        solidAccent: Boolean = false,
        subtle: Boolean = false,
        mono: Boolean = false,
        click: () -> Unit,
    ): TextView {
        val dark = isDarkTheme
        return TextView(this).apply {
            this.text = text
            textSize =
                when {
                    mono -> 12f
                    subtle -> (font - 2.5f).coerceAtLeast(11.5f)
                    else -> font
                }
            typeface =
                when {
                    mono -> Typeface.MONOSPACE
                    solidAccent || highlight -> boldTypeface
                    else -> mediumTypeface
                }
            setTextColor(
                when {
                    solidAccent -> 0xFFFFFFFFL
                    highlight && dark -> T.Dark.accentTextArgb
                    highlight -> T.Light.accentTextArgb
                    subtle && dark -> T.Dark.textSecondaryArgb
                    subtle -> T.Light.textSecondaryArgb
                    dark -> T.Dark.textPrimaryArgb
                    else -> T.Light.textPrimaryArgb
                }.toInt()
            )
            gravity = Gravity.CENTER
            setPadding(dp(if (mono) 8 else 12), dp(3), dp(if (mono) 8 else 12), dp(3))
            background =
                when {
                    solidAccent ->
                        pillDrawable(
                            if (dark) T.Dark.accentPrimaryArgb else T.Light.accentPrimaryArgb,
                            T.Radius.candidateActivePillPx,
                        )
                    highlight ->
                        pillDrawable(
                            if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb,
                            T.Radius.candidateActivePillPx,
                            if (dark) 0x450EA5E9L else 0x350284C7L,
                        )
                    mono ->
                        pillDrawable(
                            if (dark) 0x16FFFFFFL else 0x0E0F172AL,
                            8,
                            if (dark) 0x1EFFFFFFL else 0x140F172AL,
                        )
                    else -> null
                }
            isFocusable = true
            setOnClickListener { click() }
        }
    }

    private fun icon(
        parent: LinearLayout,
        id: Int,
        desc: String,
        activeState: Boolean = false,
        accentTint: Boolean = false,
        weight: Float = 0f,
        longClick: (() -> Unit)? = null,
        click: () -> Unit,
    ): ImageButton {
        val dark = isDarkTheme
        val button = ImageButton(this)
        button.setImageResource(id)
        button.scaleType = ImageView.ScaleType.CENTER_INSIDE
        button.setColorFilter(
            when {
                (activeState || accentTint) && dark -> T.Dark.accentTextArgb
                activeState || accentTint -> T.Light.accentTextArgb
                dark -> T.Dark.textPrimaryArgb
                else -> T.Light.textPrimaryArgb
            }.toInt()
        )
        button.alpha = if (activeState || accentTint) 1f else 0.78f
        button.contentDescription = desc
        button.background =
            if (activeState)
                pillDrawable(
                    if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb,
                    10,
                    if (dark) 0x3D0EA5E9L else 0x300284C7L,
                )
            else null
        button.setOnClickListener { click() }
        if (longClick != null) {
            button.setOnLongClickListener {
                longClick()
                true
            }
        }
        val compactChrome = isLandscape && !floating
        button.setPadding(dp(9), dp(if (compactChrome) 4 else 6), dp(9), dp(if (compactChrome) 4 else 6))
        val iconHeight = dp(if (compactChrome) 26 else 32)
        val lp =
            if (weight > 0f) {
                LinearLayout.LayoutParams(0, iconHeight, weight).apply {
                    setMargins(dp(2), dp(1), dp(2), dp(1))
                }
            } else {
                LinearLayout.LayoutParams(dp(40), iconHeight).apply {
                    setMargins(dp(2), dp(1), dp(2), dp(1))
                }
            }
        parent.addView(button, lp)
        return button
    }

    private fun langBadge(parent: LinearLayout, weight: Float = 0f, click: () -> Unit) {
        val dark = isDarkTheme
        val badge =
            TextView(this).apply {
                text = if (english) "En" else "中"
                textSize = 12.5f
                typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                gravity = Gravity.CENTER
                contentDescription = if (english) "英文，切换为中文" else "中文，切换为英文"
                setTextColor(
                    when {
                        !english && dark -> T.Dark.accentTextArgb
                        !english -> T.Light.accentTextArgb
                        dark -> T.Dark.textPrimaryArgb
                        else -> T.Light.textPrimaryArgb
                    }.toInt()
                )
                background =
                    pillDrawable(
                        when {
                            !english && dark -> T.Dark.accentSoftArgb
                            !english -> T.Light.accentSoftArgb
                            dark -> 0x12FFFFFFL
                            else -> 0x0E0F172AL
                        },
                        10,
                        if (!english) (if (dark) 0x3D0EA5E9L else 0x300284C7L) else null,
                    )
                setOnClickListener { click() }
                setOnLongClickListener {
                    switchSystemIme()
                    true
                }
            }
        val compactChrome = isLandscape && !floating
        val badgeHeight = dp(if (compactChrome) 24 else 28)
        val lp =
            if (weight > 0f) {
                LinearLayout.LayoutParams(0, badgeHeight, weight).apply {
                    setMargins(dp(3), dp(if (compactChrome) 1 else 2), dp(3), dp(if (compactChrome) 1 else 2))
                }
            } else {
                LinearLayout.LayoutParams(dp(38), badgeHeight).apply {
                    setMargins(dp(3), dp(if (compactChrome) 1 else 2), dp(3), dp(if (compactChrome) 1 else 2))
                }
            }
        parent.addView(badge, lp)
    }

    private fun drag(view: View, resize: Boolean) {
        var x = 0f
        var y = 0f
        var w = 0
        var h = 0
        var left = 0
        var bottom = 0
        view.setOnTouchListener { _, e ->
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    x = e.rawX
                    y = e.rawY
                    w = sheet.width
                    h = sheet.height
                    left = offsetX
                    bottom = offsetY
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = (e.rawX - x).toInt()
                    val dy = (e.rawY - y).toInt()
                    if (resize) {
                        floatWidth = (w + dx).coerceAtLeast(1)
                        floatHeight = (h - dy).coerceAtLeast(1)
                    } else {
                        offsetX = left + dx
                        offsetY = bottom - dy
                    }
                    layoutPanel()
                }
                MotionEvent.ACTION_UP -> view.performClick()
            }
            true
        }
    }

    private fun keysTreeSignature(dark: Boolean): String {
        val aeviouEnvTag = if (!flypy && aeviouExperimental) effectiveAeviouEnv().name else ""
        return "keys|$floating|$isLandscape|$dark|$flypy|$english|$numbers|$aeviouExperimental|$aeviouLeftHanded|$aeviouEnvTag|$fieldKind|$enterLabel|$sublabelMode|$font"
    }

    private fun render() {
        if (!::sheet.isInitialized) return
        if (pressedPointers.isNotEmpty()) {
            renderPending = true
            return
        }
        renderPending = false
        val dark = isDarkTheme
        val nextKeysSig = if (mode == "keys") keysTreeSignature(dark) else null
        if (nextKeysSig != null && renderedTreeSignature == nextKeysSig && sheet.childCount > 0) {
            refreshKeyboardCase()
            refreshUtilityBar()
            refreshTypingBar()
            if (aeviouView != null) refreshAeviouContextHints()
            return
        }
        renderedTreeSignature = nextKeysSig
        utilityBarSignature = null
        typingIdleSignature = null
        composingStripActive = false
        composingStripDark = null
        stripCandidateSlots.clear()
        lastKeyboardCaseComposing = null
        lastKeyboardCaseEnglish = null
        lastKeyboardCaseShift = -1
        aeviouView = null
        spaceKey = null
        sheet.removeAllViews()

        // Floating mode top drag pill
        if (floating) {
            val dragBar =
                LinearLayout(this).apply {
                    gravity = Gravity.CENTER
                    setPadding(dp(8), dp(2), dp(8), dp(4))
                }
            val pill =
                View(this).apply {
                    background = pillDrawable(if (dark) 0x45FFFFFFL else 0x300F172AL, 99)
                }
            dragBar.addView(pill, LinearLayout.LayoutParams(dp(40), dp(4)))
            drag(dragBar, false)
            sheet.addView(dragBar, LinearLayout.LayoutParams(-1, dp(14)))
        }

        val compactChrome = isLandscape && !floating

        // Row 1: Independent Top Utility Bar (Quick Paste, tools, voice/AI/undo/predictions/inbox)
        utilityScroll =
            HorizontalScrollView(this).apply {
                isHorizontalScrollBarEnabled = false
                isFillViewport = true
            }
        utilityBar =
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(4), dp(if (compactChrome) 1 else 2), dp(4), dp(if (compactChrome) 1 else 2))
            }
        utilityScroll.addView(
            utilityBar,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )
        sheet.addView(utilityScroll, LinearLayout.LayoutParams(-1, dp(if (compactChrome) 32 else 38)))

        val showTypingRow =
            mode == "keys" ||
                mode == "candidates" ||
                mode == "lookup" ||
                mode == "continuous" ||
                mode == "search" ||
                mode == "retro"

        // Hairline glass divider separating Utility Bar from Typing Candidate Bar
        dualBarDivider =
            View(this).apply {
                setBackgroundColor(if (dark) 0x16FFFFFF else 0x120F172A)
                visibility = if (showTypingRow) View.VISIBLE else View.GONE
            }
        sheet.addView(dualBarDivider, -1, dp(1))

        // Row 2: Independent Bottom Typing Candidate Bar (strictly pure typing candidates only)
        typingScroll =
            HorizontalScrollView(this).apply {
                isHorizontalScrollBarEnabled = false
                visibility = if (showTypingRow) View.VISIBLE else View.GONE
            }
        typingBar =
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(4), dp(if (compactChrome) 2 else 3), dp(4), dp(if (compactChrome) 2 else 3))
            }
        typingScroll.addView(typingBar)
        sheet.addView(typingScroll, LinearLayout.LayoutParams(-1, dp(if (compactChrome) 34 else 40)))
        refreshUtilityBar()
        refreshTypingBar()

        // Row 3: Active Input Surface
        val bodyWrapper = FrameLayout(this)
        body =
            KeyboardTouchHost(this).apply {
                touchErgonomicsEnabled = mode == "keys" && !numbers && !(!flypy && aeviouExperimental)
                preeditProvider = { preeditText }
                flypyProvider = { flypy }
                englishProvider = { english }
            }
        bodyWrapper.addView(body, FrameLayout.LayoutParams(-1, -1))
        if (floating) {
            val grip =
                ImageView(this).apply {
                    setImageResource(R.drawable.resize)
                    setColorFilter(
                        (if (dark) T.Dark.accentTextArgb else T.Light.accentPrimaryArgb).toInt()
                    )
                    alpha = 0.72f
                    setPadding(dp(5), dp(5), dp(3), dp(3))
                    contentDescription = "拖动缩放小窗"
                }
            drag(grip, true)
            bodyWrapper.addView(
                grip,
                FrameLayout.LayoutParams(dp(24), dp(24), Gravity.BOTTOM or Gravity.END),
            )
        }
        sheet.addView(bodyWrapper, LinearLayout.LayoutParams(-1, 0, 1f))

        when (mode) {
            "continuum" -> showContinuum()
            "search", "retro" -> showQueryKeyboard()
            "tools" -> showToolsSheet()
            "candidates" -> showCandidateGrid()
            "emoji" -> showEmojiPanel()
            "symbols" -> showSymbolPanel()
            "edit" -> showTextEditPanel()
            "lookup",
            "continuous" -> {
                if (hwModelReady == false) {
                    showHwMissingPrompt()
                } else {
                    val gen = canvasGeneration
                    body.addView(
                        InkView(this, mode == "continuous", darkOverride = dark) { xs, ys, times ->
                            Core.run(
                                this,
                                operation = {
                                    unpack(VitralNative.hwPushStroke(it, xs, ys, times, true))
                                },
                            ) { r ->
                                if (gen == canvasGeneration && active)
                                    r.onSuccess {
                                            hwErrorMessage = ""
                                            showInk(it as JSONObject)
                                        }
                                        .onFailure { err ->
                                            val msg = err.message.orEmpty()
                                            hwErrorMessage = msg
                                            if (
                                                "手写" in msg ||
                                                    "模型" in msg ||
                                                    "ONNX" in msg ||
                                                    "hw_model" in msg
                                            ) {
                                                hwModelReady = false
                                                render()
                                            } else {
                                                candidates()
                                                message(msg)
                                            }
                                        }
                            }
                        },
                        -1,
                        -1,
                    )
                }
            }
            "clipboard" -> {
                clipboardPaused = Core.settings(this).optBoolean("clipboard_paused", false)
                val cached = clipboardItems
                if (cached != null) showRing(cached)
                val fetchSeq = clipboardMutationSeq
                call("clipboard-state") {
                    if (mode == "clipboard" && fetchSeq == clipboardMutationSeq) {
                        val parsed = parseClipboardRing(it)
                        val changed = parsed != clipboardItems
                        clipboardItems = parsed
                        if (changed || cached == null) showRing(parsed)
                    }
                }
            }
            "clipboard_shortcut" -> showShortcutCodeEditor()
            else -> keyboard()
        }
    }

    private fun openSettingsRoute(
        route: String = ROUTE_SETTINGS,
        modelGroup: String? = null,
        modelCap: String? = null,
    ) {
        startActivity(
            Intent(this, SettingsActivity::class.java)
                .putExtra(EXTRA_ROUTE, route)
                .apply {
                    if (modelGroup != null) putExtra(EXTRA_MODEL_GROUP, modelGroup)
                    if (modelCap != null) putExtra(EXTRA_MODEL_CAP, modelCap)
                }
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        )
    }

    private fun showHwMissingPrompt() {
        val dark = isDarkTheme
        body.removeAllViews()
        val wrapper =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER
                setPadding(dp(20), dp(14), dp(20), dp(14))
            }
        val card =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER_HORIZONTAL
                setPadding(dp(18), dp(16), dp(18), dp(16))
                background =
                    pillDrawable(
                        if (dark) 0x16FFFFFFL else 0xEAFFFFFFL,
                        16,
                        if (dark) 0x350EA5E9L else 0x2E0284C7L,
                    )
            }
        card.addView(
            TextView(this).apply {
                text = "尚未下载离线手写模型"
                textSize = 15f
                typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                setTextColor((if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb).toInt())
                gravity = Gravity.CENTER
            }
        )
        card.addView(
            TextView(this).apply {
                text =
                    hwErrorMessage.takeIf { it.isNotBlank() && it.length <= 60 }
                        ?: "下载「离线手写识别模型」(约 16 MB) 并启用后，即可直接手写认字与连写联句。"
                textSize = 12.5f
                setTextColor(
                    (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
                )
                gravity = Gravity.CENTER
                setPadding(0, dp(6), 0, dp(12))
            }
        )
        val btnRow =
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER
            }
        btnRow.addView(
            label("前往模型中心下载", solidAccent = true) { openSettingsRoute(ROUTE_SETTINGS_MODELS, "multimodal", "handwriting") }.apply {
                setPadding(dp(16), dp(8), dp(16), dp(8))
            }
        )
        btnRow.addView(
            label("返回键盘", subtle = true) { switch("keys") }.apply {
                setPadding(dp(12), dp(8), dp(12), dp(8))
            },
            LinearLayout.LayoutParams(-2, -2).apply { setMargins(dp(10), 0, 0, 0) },
        )
        card.addView(btnRow)
        wrapper.addView(card, LinearLayout.LayoutParams(-1, -2))
        body.addView(wrapper, LinearLayout.LayoutParams(-1, -1))
    }

    /** Sleek Liquid Glass in-keyboard Quick Tools Sheet (replaces cramped secondary icon strip). */
    private fun showToolsSheet() {
        val dark = isDarkTheme
        body.removeAllViews()
        val container =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(6), dp(8), dp(6), dp(6))
            }
        body.addView(container, LinearLayout.LayoutParams(-1, -1))

        data class ToolTile(val iconId: Int, val title: String, val active: Boolean = false, val onTap: () -> Unit)
        val tiles =
            listOfNotNull(
                ToolTile(R.drawable.pen, "单字查音", mode == "lookup") { switch("lookup") },
                ToolTile(R.drawable.write, "连续手写", mode == "continuous") { switch("continuous") },
                ToolTile(R.drawable.clipboard, "剪贴板") { switch("clipboard") },
                ToolTile(R.drawable.resize, "文本编辑", mode == "edit") {
                    editSelectMode = false
                    switch("edit")
                },
                if (!sensitive) ToolTile(R.drawable.translate, "翻译选区") {
                    mode = "keys"
                    render()
                    inlineAi("translate")
                } else null,
                if (!sensitive) ToolTile(R.drawable.polish, "润色选区") {
                    mode = "keys"
                    render()
                    inlineAi("polish")
                } else null,
                if (!sensitive) ToolTile(R.drawable.pen, "句尾回改") { openQuery(true) } else null,
                if (!sensitive) ToolTile(R.drawable.tools, "/ 命令 · 计算") { openQuery(false, "/") } else null,
                if (!sensitive && !offline) ToolTile(R.drawable.window, "协同输到电脑") { switch("continuum") } else null,
                ToolTile(R.drawable.tools, "表情符号", mode == "emoji") { switch("emoji") },
                ToolTile(R.drawable.settings, "全部设置") { openSettingsRoute(ROUTE_SETTINGS) },
            )

        for (group in tiles.chunked(4)) {
            val row = LinearLayout(this)
            container.addView(row, LinearLayout.LayoutParams(-1, 0, 1f))
            for (tile in group) {
                val card =
                    LinearLayout(this).apply {
                        orientation = LinearLayout.VERTICAL
                        gravity = Gravity.CENTER
                        setPadding(dp(6), dp(8), dp(6), dp(8))
                        background =
                            pillDrawable(
                                when {
                                    tile.active && dark -> T.Dark.accentSoftArgb
                                    tile.active -> T.Light.accentSoftArgb
                                    dark -> 0x14FFFFFFL
                                    else -> 0xE6FFFFFFL
                                },
                                14,
                                if (tile.active) (if (dark) 0x450EA5E9L else 0x350284C7L)
                                else (if (dark) 0x1AFFFFFFL else 0x140F172AL),
                            )
                        setOnClickListener { tile.onTap() }
                    }
                val iv =
                    ImageView(this).apply {
                        setImageResource(tile.iconId)
                        setColorFilter(
                            (if (tile.active) {
                                    if (dark) T.Dark.accentTextArgb else T.Light.accentPrimaryArgb
                                } else {
                                    if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb
                                })
                                .toInt()
                        )
                    }
                card.addView(iv, LinearLayout.LayoutParams(dp(22), dp(22)))
                card.addView(
                    TextView(this).apply {
                        text = tile.title
                        textSize = 11.5f
                        typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
                        setPadding(0, dp(6), 0, 0)
                        setTextColor(
                            (if (tile.active) {
                                    if (dark) T.Dark.accentTextArgb else T.Light.accentTextArgb
                                } else {
                                    if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb
                                })
                                .toInt()
                        )
                    }
                )
                row.addView(
                    card,
                    LinearLayout.LayoutParams(0, -1, 1f).apply {
                        setMargins(dp(4), dp(4), dp(4), dp(4))
                    },
                )
            }
        }
    }

    private fun cancelInline() {
        if (inlineStatus == null) return
        inlineRequest++
        val args = json("owner_id" to "android_ime")
        inlineId?.let { args.put("id", it) }
        Core.call(this, "ai-inline-cancel", args)
        inlineId = null
        inlineStatus = null
        inlineApply = null
        refreshUtilityBar()
    }

    private fun liveSelection(ic: InputConnection): SelectionSnapshot? {
        if (sensitive || composing || currentInputConnection !== ic) return null
        val selected = ic.getSelectedText(0)?.toString()
        if (Build.VERSION.SDK_INT >= 31) {
            val live = ic.getSurroundingText(32, 32, 0)
            if (live != null && live.offset >= 0) return selectionSnapshot(
                live.offset, live.selectionStart, live.selectionEnd, live.text.toString(), selected)
        }
        val live = ic.getExtractedText(android.view.inputmethod.ExtractedTextRequest(), 0) ?: return null
        if (live.partialStartOffset >= 0) return null
        val snapshot = selectionSnapshot(live.startOffset, live.selectionStart, live.selectionEnd,
            live.text?.toString() ?: return null, selected) ?: return null
        return snapshot.takeIf { ic.getTextAfterCursor(32, 0)?.toString() == it.after }
    }

    private fun inlineAi(mode: String, instruction: String? = null) {
        if (sensitive || composing) return
        val expected = anchor
        val ic = currentInputConnection ?: return
        val snapshot = liveSelection(ic)
        if (snapshot == null || snapshot.text.isBlank() || snapshot.start != minOf(expected.start, expected.end) ||
            snapshot.end != maxOf(expected.start, expected.end)) {
            message("无法核实选区，请重新选中原文")
            return
        }
        startInline(mode, snapshot.text, instruction) { replacement ->
            if (anchor != expected || ic !== currentInputConnection || sensitive || !ic.beginBatchEdit()) {
                message("无法核实选区，已取消替换")
                return@startInline
            }
            try {
                if (liveSelection(ic) != snapshot) {
                    message("选区已变化，已取消替换")
                    return@startInline
                }
                var undo = false
                val applied = commitSelection(snapshot.text, replacement,
                    commit = { ic.commitText(it, 1) },
                    stillSelected = { liveSelection(ic) == snapshot },
                    restoreCursor = { /* Preserve the original selection. */ },
                    removed = { snapshot.removedAt(liveSelection(ic)) },
                    saveUndo = {
                        recordDeletedUndo(ic, snapshot.text, "", snapshot.text.length, snapshot.start)
                        undo = true
                    })
                if (!applied) message(if (undo) "恢复失败，可点「撤销删除」找回原文" else "编辑器拒绝替换")
            } finally {
                ic.endBatchEdit()
                invalidateSurroundingCache()
            }
        }
    }

    private fun startInline(mode: String, original: String, instruction: String? = null, apply: (String) -> Unit) {
        if (sensitive) return
        cancelInline()
        cancelPrediction()
        val request = ++inlineRequest
        val expected = anchor
        inlineStatus = "AI 处理中…"
        candidates()
        fun requestUpdate(command: String, args: JSONObject) {
            if (request != inlineRequest || expected != anchor || sensitive) return
            Core.call(this, command, args.put("owner_id", "android_ime")
                .put("editor_id", "android_ime:$editor").put("editor_epoch", editor)) { result ->
                if (request != inlineRequest || expected != anchor || sensitive) return@call
                val update = result.getOrNull() as? JSONObject
                if (update == null) {
                    cancelInline()
                    message(result.exceptionOrNull()?.message ?: "AI 请求失败")
                    return@call
                }
                val id = update.getLong("id")
                inlineId = id
                val output = update.optString("output_text")
                when (update.optString("status")) {
                    "running" -> {
                        if (output.isNotBlank()) inlineStatus = clipboardPreviewText(output, 80)
                        main.postDelayed({ requestUpdate("ai-inline-poll", json("id" to id)) }, 100)
                    }
                    "done" -> {
                        if (update.optBoolean("truncated")) {
                            inlineStatus = "结果被截断，已保留原文"
                            message("AI 输出不完整，无法替换")
                        } else if (output.isBlank()) inlineStatus = "没有可替换的内容"
                        else {
                            inlineStatus = "点击替换 · $output"
                            inlineApply = { apply(output) }
                        }
                    }
                    else -> {
                        cancelInline()
                        if (update.optString("status") == "error") message(update.optString("error"))
                    }
                }
                candidates()
            }
        }
        requestUpdate("ai-inline-start", inlineArguments(mode, original, instruction, activePackageName))
    }

    // Select instead of deleting first. A rejected commit normally leaves the original selected.
    private fun replaceTail(expected: EditorAnchor, original: String, snapshot: String, replacement: String): Boolean {
        val ic = currentInputConnection ?: return false
        val start = expected.start - original.length
        if (start < 0 || original.isEmpty() || !snapshot.endsWith(original) ||
            !liveCursor(ic, expected) || ic.getTextBeforeCursor(snapshot.length, 0)?.toString() != snapshot
        ) return false
        if (!ic.beginBatchEdit()) return false
        try {
            if (!ic.setSelection(start, expected.start)) return false
            if (sensitive || ic.getSelectedText(0)?.toString() != original) {
                ic.setSelection(expected.start, expected.start)
                return false
            }
            val prefix = snapshot.dropLast(original.length)
            return commitSelection(original, replacement,
                commit = { ic.commitText(it, 1) },
                stillSelected = { !sensitive && ic.getSelectedText(0)?.toString() == original },
                restoreCursor = { ic.setSelection(expected.start, expected.start) },
                removed = {
                    !sensitive && extractCollapsedCursor(ic) == start &&
                        (prefix.isEmpty() || ic.getTextBeforeCursor(prefix.length, 0)?.toString() == prefix)
                },
                saveUndo = {
                    recordDeletedUndo(ic, before = original, after = "", deletedBeforeLen = original.length, fallbackCursor = start)
                    message("恢复失败，可点「撤销删除」找回原文")
                },
            )
        } finally {
            ic.endBatchEdit()
            invalidateSurroundingCache()
        }
    }

    private fun switch(next: String) {
        if (next == "continuum" && (offline || sensitive)) return
        if (mode == "continuum") stopRemote()
        val resetComposition = composing || hwComposing || pendingKeyOps > 0 || queryCode.isNotEmpty()
        queryCode = ""
        queryChoices = emptyList()
        if (::body.isInitialized) body.cancelAllTouches()
        aeviouView?.cancelActiveTouches()
        inputGeneration++
        pendingKeyOps = 0
        clearUndoCommitAnchor()
        backspaceFlight.reset()
        cancelPrediction()
        cancelInline()
        canvasGeneration++
        if (voiceActive) cancelVoice()
        queryRevision++
        queryField = null
        if (next != "clipboard_shortcut") clearShortcutEditorState()
        if (next != "clipboard") {
            clipboardScrollView = null
            if (next != "clipboard_shortcut") clipboardScrollY = 0
        }
        mode = next
        dualBar.clearTypingCandidates()
        lastInkResult = null
        hasPreviousPage = false
        hasNextPage = false
        if (!rawKeyEditor && (composing || hwComposing)) currentInputConnection?.setComposingText("", 1)
        composing = false
        hwComposing = false
        preeditText = ""
        preeditCursorUtf8 = 0
        clueChips = emptyList()
        if (resetComposition) Core.run(this, operation = { unpack(VitralNative.processKey(it, 27, 0, 0)) })
        if (next == "lookup" || next == "continuous") {
            hwErrorMessage = ""
            hwModelReady = null
            call(
                "hw-begin",
                json("mode" to if (next == "lookup") "PhoneticLookup" else "ContinuousLattice"),
            )
            val gen = canvasGeneration
            Core.call(this, "models-state", background = true) { r ->
                if (!active || gen != canvasGeneration || (mode != "lookup" && mode != "continuous"))
                    return@call
                r.onSuccess { value ->
                    val arr = (value as? JSONObject)?.optJSONArray("models")
                    var ready = false
                    if (arr != null) {
                        for (i in 0 until arr.length()) {
                            val m = arr.optJSONObject(i) ?: continue
                            val cap = m.optString("capability")
                            if (cap == "handwriting" && m.optBoolean("active")) {
                                ready = true
                                break
                            }
                        }
                    }
                    hwModelReady = ready
                    if (!ready) render()
                }
            }
        }
        layoutPanel()
        render()
        if (next == "keys") refreshCandidates()
    }

    private fun addUtilityItem(v: View, marginHorizontalDp: Int = 2) {
        val lp =
            LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.MATCH_PARENT,
                )
                .apply { setMargins(dp(marginHorizontalDp), 0, dp(marginHorizontalDp), 0) }
        utilityBar.addView(v, lp)
    }

    private fun addTypingItem(v: View, marginHorizontalDp: Int = 2) {
        val lp =
            LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.MATCH_PARENT,
                )
                .apply { setMargins(dp(marginHorizontalDp), 0, dp(marginHorizontalDp), 0) }
        typingBar.addView(v, lp)
    }

    private fun applySlotHighlight(
        slot: CandidateSlot,
        highlight: Boolean,
        idiomSuggestion: Boolean,
        dark: Boolean,
    ) {
        slot.highlighted = highlight
        slot.idiomSuggestion = idiomSuggestion
        val v = slot.view
        v.typeface = if (highlight) boldTypeface else mediumTypeface
        v.setTextColor(
            (when {
                    highlight && dark -> T.Dark.accentTextArgb
                    highlight -> T.Light.accentTextArgb
                    dark -> T.Dark.textPrimaryArgb
                    else -> T.Light.textPrimaryArgb
                })
                .toInt()
        )
        v.background =
            when {
                highlight ->
                    slot.highlightBg
                        ?: pillDrawable(
                                if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb,
                                T.Radius.candidateActivePillPx,
                                if (dark) 0x450EA5E9L else 0x350284C7L,
                            )
                            .also { slot.highlightBg = it }
                idiomSuggestion ->
                    slot.suggestionBg
                        ?: pillDrawable(
                                if (dark) 0x14FFFFFFL else 0x0A0F172AL,
                                T.Radius.candidateActivePillPx,
                                if (dark) 0x24FFFFFFL else 0x180F172AL,
                            )
                            .also { slot.suggestionBg = it }
                else -> null
            }
    }

    private fun clueChipView(clue: String, dark: Boolean, onClick: () -> Unit): TextView =
        TextView(this).apply {
            text = clue
            textSize = (font - 2.5f).coerceAtLeast(11.5f)
            typeface = mediumTypeface
            setTextColor(
                (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
            )
            gravity = Gravity.CENTER
            setSingleLine(true)
            setPadding(dp(8), dp(3), dp(8), dp(3))
            background =
                pillDrawable(
                    if (dark) 0x18FFFFFFL else 0x0D0F172AL,
                    T.Radius.candidateActivePillPx,
                    if (dark) 0x26FFFFFFL else 0x1A0F172AL,
                )
            contentDescription = "按「$clue」筛选"
            isFocusable = true
            setOnClickListener { onClick() }
        }

    private fun updateComposingStrip() {
        val dark = isDarkTheme
        if (!composingStripActive || composingStripDark != dark || composingStripFont != font) {
            typingBar.removeAllViews()
            stripCandidateSlots.clear()
            stripRenderedClues = emptyList()
            composingStripActive = true
            composingStripDark = dark
            composingStripFont = font
            stripSplitActive = null

            val preeditView = label("", mono = true) {}
            bindEditablePreeditTap(preeditView)
            stripPreeditView = preeditView
            addTypingItem(preeditView, marginHorizontalDp = 3)

            val clueContainer =
                LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    visibility = View.GONE
                }
            stripClueContainer = clueContainer
            typingBar.addView(
                clueContainer,
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.MATCH_PARENT,
                ),
            )

            val container =
                LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                }
            stripCandidatesContainer = container
            typingBar.addView(
                container,
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                    LinearLayout.LayoutParams.MATCH_PARENT,
                ),
            )

            val prevView = label("‹", subtle = true) { processKeyDirect(0xff55) { applyAction(it) } }
            stripPrevView = prevView
            addTypingItem(prevView)

            val nextView = label("›", subtle = true) { processKeyDirect(0xff56) { applyAction(it) } }
            stripNextView = nextView
            addTypingItem(nextView)

            val expandView =
                label("⌄", highlight = true) {
                    mode = "candidates"
                    render()
                }.apply { contentDescription = "展开候选词" }
            stripExpandView = expandView
            addTypingItem(expandView)

            val delimiterView =
                label("分词'", subtle = true) {
                    if (canInsertDelimiterAtCursor()) {
                        processKeyDirect('\''.code) { applyAction(it) }
                    }
                }.apply {
                    setPadding(dp(8), dp(2), dp(8), dp(2))
                    contentDescription = "插入拼音分词符"
                }
            stripDelimiterView = delimiterView
            addTypingItem(delimiterView, marginHorizontalDp = 2)

            val splitView =
                label("拆音", subtle = true) {
                    syllableSplit = !syllableSplit
                    call("set-syllable-split", json("enabled" to syllableSplit)) {
                        applyAction(it)
                    }
                }.apply { setPadding(dp(8), dp(2), dp(8), dp(2)) }
            stripSplitView = splitView
            addTypingItem(splitView, marginHorizontalDp = 2)
        }

        typingScroll.scrollTo(0, 0)

        val preeditView = stripPreeditView
        if (preeditView != null) {
            if (preeditText.isNotEmpty()) {
                preeditView.text = styledPreeditText()
                preeditView.background = preeditPillBackground(dark)
                preeditView.visibility = View.VISIBLE
            } else {
                preeditView.visibility = View.GONE
            }
        }

        val clueContainer = stripClueContainer
        if (clueContainer != null) {
            val showClues =
                preeditText.endsWith(';') && clueChips.isNotEmpty() && !sensitive && composing
            if (showClues) {
                if (stripRenderedClues != clueChips) {
                    clueContainer.removeAllViews()
                    for (clue in clueChips) {
                        val chip =
                            clueChipView(clue, dark) {
                                if (!sensitive && composing && clue in clueChips) {
                                    call("apply-clue-chip", json("clue" to clue)) { applyAction(it) }
                                }
                            }
                        clueContainer.addView(
                            chip,
                            LinearLayout.LayoutParams(
                                    LinearLayout.LayoutParams.WRAP_CONTENT,
                                    LinearLayout.LayoutParams.WRAP_CONTENT,
                                )
                                .apply { setMargins(dp(2), 0, dp(2), 0) },
                        )
                    }
                    stripRenderedClues = clueChips
                }
                clueContainer.visibility = View.VISIBLE
            } else {
                if (stripRenderedClues.isNotEmpty() || clueContainer.childCount > 0) {
                    clueContainer.removeAllViews()
                    stripRenderedClues = emptyList()
                }
                clueContainer.visibility = View.GONE
            }
        }

        val delimiterView = stripDelimiterView
        if (delimiterView != null) {
            delimiterView.visibility =
                if (preeditText.isNotEmpty() && !english) View.VISIBLE else View.GONE
        }

        val splitView = stripSplitView
        if (splitView != null) {
            val showSplit = preeditText.isNotEmpty() && !flypy && !english
            if (showSplit) {
                if (stripSplitActive != syllableSplit) {
                    stripSplitActive = syllableSplit
                    splitView.typeface = if (syllableSplit) boldTypeface else mediumTypeface
                    splitView.textSize =
                        if (syllableSplit) font else (font - 2.5f).coerceAtLeast(11.5f)
                    splitView.setTextColor(
                        (when {
                                syllableSplit -> 0xFFFFFFFFL
                                dark -> T.Dark.textSecondaryArgb
                                else -> T.Light.textSecondaryArgb
                            })
                            .toInt()
                    )
                    splitView.background =
                        if (syllableSplit)
                            pillDrawable(
                                if (dark) T.Dark.accentPrimaryArgb else T.Light.accentPrimaryArgb,
                                T.Radius.candidateActivePillPx,
                            )
                        else null
                    splitView.contentDescription =
                        if (syllableSplit) "恢复整音节连词" else "拆分当前音节"
                }
                splitView.visibility = View.VISIBLE
            } else {
                splitView.visibility = View.GONE
            }
        }

        val container = stripCandidatesContainer ?: return
        val sheetW = sheet.width.takeIf { it > 0 } ?: resources.displayMetrics.widthPixels
        val normalMaxW = (sheetW / 3).coerceAtLeast(dp(56))
        val candidatesList = dualBar.typingCandidates
        val count = candidatesList.size

        while (stripCandidateSlots.size < count) {
            val view =
                label("") {}.apply {
                    setSingleLine(true)
                    ellipsize = android.text.TextUtils.TruncateAt.END
                    maxWidth = normalMaxW
                }
            val slot = CandidateSlot(view)
            view.setOnTouchListener { _, event ->
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> slot.pressedIdentity = slot.identity
                    MotionEvent.ACTION_CANCEL -> slot.pressedIdentity = null
                }
                false
            }
            view.setOnClickListener {
                val identity = slot.pressedIdentity ?: slot.identity ?: return@setOnClickListener
                slot.pressedIdentity = null
                selectCandidateDirect(identity) { applyAction(it) }
            }
            view.setOnLongClickListener { anchor ->
                slot.pressedIdentity = null
                if (!slot.canMenu) return@setOnLongClickListener false
                val targetIndex = slot.index
                PopupMenu(this, anchor).apply {
                    menu.add("置顶此词").setOnMenuItemClickListener {
                        pinCandidateDirect(targetIndex) {
                            applyAction(it)
                            if (mode == "candidates") showCandidateGrid()
                        }
                        true
                    }
                    menu.add("移除此词").setOnMenuItemClickListener {
                        eraseCandidateDirect(targetIndex) {
                            applyAction(it)
                            if (mode == "candidates") showCandidateGrid()
                        }
                        true
                    }
                }.show()
                true
            }
            stripCandidateSlots.add(slot)
            val lp =
                LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.WRAP_CONTENT,
                        LinearLayout.LayoutParams.MATCH_PARENT,
                    )
                    .apply { setMargins(dp(2), 0, dp(2), 0) }
            container.addView(view, lp)
        }

        for (i in 0 until count) {
            val candidate = candidatesList[i]
            val spec = formatCandidateDisplay(candidate)
            val highlight = i == 0
            val slot = stripCandidateSlots[i]
            slot.identity = checkedCandidate(candidate.raw)
            slot.index = candidate.index
            slot.canMenu = true
            val v = slot.view
            val styled = buildCandidateSpannable(spec, dark, highlight)
            if (v.text.toString() != styled.toString() || slot.idiomSuggestion != candidate.isIdiomSuggestion || slot.highlighted != highlight) {
                v.text = styled
            }
            val targetMaxW = if (candidate.isIdiomSuggestion) (sheetW / 2).coerceAtLeast(normalMaxW) else normalMaxW
            if (v.maxWidth != targetMaxW) v.maxWidth = targetMaxW
            if (slot.highlighted != highlight || slot.idiomSuggestion != candidate.isIdiomSuggestion) {
                applySlotHighlight(slot, highlight, candidate.isIdiomSuggestion, dark)
            }
            v.contentDescription = spec.contentDescription
            if (v.visibility != View.VISIBLE) v.visibility = View.VISIBLE
        }
        for (i in count until stripCandidateSlots.size) {
            val v = stripCandidateSlots[i].view
            if (v.visibility != View.GONE) v.visibility = View.GONE
        }

        stripPrevView?.visibility = if (hasPreviousPage) View.VISIBLE else View.GONE
        stripNextView?.visibility = if (hasNextPage) View.VISIBLE else View.GONE
        stripExpandView?.visibility =
            if (count >= 4 || hasNextPage || hasPreviousPage || clueChips.isNotEmpty())
                View.VISIBLE
            else View.GONE
    }

    private fun addPersistentUtilityTools(spread: Boolean) {
        val w = if (spread) 1f else 0f
        val smallW = if (spread) 0.9f else 0f
        icon(
            utilityBar,
            R.drawable.tools,
            "工具面板",
            activeState = mode == "tools",
            accentTint = true,
            weight = w,
        ) {
            switch(if (mode == "tools") "keys" else "tools")
        }
        langBadge(utilityBar, weight = smallW) {
            if (querying) {
                resetQueryCode()
                processKeyDirect(0, MOD_LANG_TOGGLE) {
                    english = it.optString("lang_mode") == "en"
                    queryChinese = !english && mode == "search"
                    render()
                }
                return@langBadge
            }
            manualLangOverride = true
            processKeyDirect(0, MOD_LANG_TOGGLE) {
                applyAction(it)
            }
        }
        icon(
            utilityBar,
            R.drawable.write,
            "手写",
            activeState = mode == "continuous",
            weight = w,
        ) {
            switch(if (mode == "continuous") "keys" else "continuous")
        }
        icon(
            utilityBar,
            R.drawable.mic,
            "语音输入",
            activeState = voiceActive,
            accentTint = voiceActive,
            weight = w,
        ) {
            if (mode != "keys") switch("keys")
            voice(!voiceActive)
        }
        icon(
            utilityBar,
            R.drawable.pen,
            "单字查音",
            activeState = mode == "lookup",
            weight = w,
        ) {
            switch(if (mode == "lookup") "keys" else "lookup")
        }
        icon(
            utilityBar,
            R.drawable.clipboard,
            "剪贴板",
            activeState = mode == "clipboard" || mode == "clipboard_shortcut",
            weight = w,
        ) {
            when (mode) {
                "clipboard_shortcut" -> returnToClipboardFromShortcutEditor()
                "clipboard" -> switch("keys")
                else -> switch("clipboard")
            }
        }
        if (!flypy && mode == "keys") {
            icon(
                utilityBar,
                R.drawable.honeycomb,
                "实验性 AEVIOU 蜂窝键盘",
                activeState = aeviouExperimental,
                accentTint = aeviouExperimental,
                weight = w,
            ) {
                aeviouExperimental = !aeviouExperimental
                val nextExperimental = aeviouExperimental
                Core.updateSettings(this, patch = { it.put("mobile_experimental_aeviou", nextExperimental) })
                layoutPanel()
                render()
            }
        }
        icon(utilityBar, R.drawable.settings, "设置", weight = w) {
            openSettingsRoute(ROUTE_SETTINGS)
        }
        icon(utilityBar, R.drawable.window, "悬浮或停靠", activeState = floating, weight = w) {
            floating = !floating
            layoutPanel()
            render()
        }
        icon(utilityBar, R.drawable.collapse, "收起键盘", weight = smallW) {
            requestHideSelf(0)
        }
    }

    /**
     * Refreshes ONLY the Top Utility Bar (`utilityScroll` / `utilityBar`).
     * Core invariant: NEVER touches, clears, shifts, or re-scrolls `typingBar` or `dualBar.typingCandidates`.
     */
    private fun refreshUtilityBar() {
        if (!::utilityBar.isInitialized) return
        val dark = isDarkTheme
        val sheetW = sheet.width.takeIf { it > 0 } ?: resources.displayMetrics.widthPixels
        val quickPasteCapsule =
            if (!sensitive && !clipboardPaused && mode == "keys") dualBar.quickPaste else null
        val fileBoxNoticeVisible = dualBar.hasVisibleFileBoxNotice() && !sensitive
        val voicePostActive =
            mode == "keys" &&
                !composing &&
                !sensitive &&
                lastVoiceCommitted.isNotEmpty() &&
                SystemClock.uptimeMillis() - lastVoiceCommitAtMs <= 15_000L
        val status = if (mode == "keys" && !sensitive) inlineStatus else null
        val showUndoCommit = mode == "keys" && !sensitive && !composing && lastUndoCommitText.isNotEmpty()
        val showUndoDelete = mode == "keys" && !sensitive && !composing && hasDeletedUndo
        val showSelectionAi = mode == "keys" && !sensitive && !composing && anchor.selected
        val showPredictions =
            mode == "keys" && !composing && !sensitive && anchor.collapsed && predictionCandidates.isNotEmpty()
        val showInlineAutofill = mode == "keys" && !composing && inlineSuggestionsActive

        val hasDynamicUtility =
            mode != "keys" ||
                status != null ||
                voiceActive ||
                voicePostActive ||
                quickPasteCapsule != null ||
                fileBoxNoticeVisible ||
                showUndoCommit ||
                showUndoDelete ||
                showSelectionAi ||
                showPredictions ||
                showInlineAutofill

        val sig =
            buildString {
                append(mode).append('|').append(dark).append('|').append(english).append('|')
                append(floating).append('|').append(flypy).append('|').append(aeviouExperimental).append('|')
                append(voiceActive).append('|').append(voicePartialText).append('|')
                append(voicePostActive).append('|').append(lastVoiceCommitted).append('|')
                append(status).append('|').append(quickPasteCapsule?.id).append('|')
                append(quickPasteCapsule?.text).append('|').append(quickEntities).append('|')
                append(fileBoxNoticeVisible).append('|').append(dualBar.newFileBoxItems.size).append('|')
                append(dualBar.newFileBoxItems.firstOrNull()?.id.orEmpty()).append('|')
                append(showUndoCommit).append('|').append(showUndoDelete).append('|')
                append(showSelectionAi).append('|').append(predictionCandidates).append('|')
                append(showInlineAutofill).append('|').append(inlineSuggestionViews.size).append('|')
                append(inlinePinnedViews.size).append('|').append(heightPreset).append('|')
                append(editSelectMode).append('|').append(emojiCategory).append('|')
                append(symbolCategory).append('|').append(hwModelReady).append('|')
                append(remote != null).append('|').append(remoteListening).append('|').append(remoteStatus)
            }
        if (utilityBarSignature == sig && utilityBar.childCount > 0) return
        utilityBarSignature = sig

        utilityBar.removeAllViews()
        utilityScroll.scrollTo(0, 0)

        when (mode) {
            "continuum" -> {
                addUtilityItem(label(if (remote == null) "返回键盘" else "停止协同", solidAccent = true) { switch("keys") })
                if (remoteListening) addUtilityItem(label("完成录音", highlight = true) { microphone.stop() })
                addUtilityItem(label(remoteStatus.ifBlank { "协同输到电脑" }, subtle = true) {})
            }
            "tools" -> {
                addUtilityItem(label("← 返回键盘", highlight = true) { switch("keys") })
                addUtilityItem(
                    label(
                        when (heightPreset) {
                            "compact" -> "高度：紧凑"
                            "comfort" -> "高度：舒适"
                            else -> "高度：标准"
                        },
                        subtle = true,
                    ) {
                        heightPreset =
                            when (heightPreset) {
                                "compact" -> "standard"
                                "standard" -> "comfort"
                                else -> "compact"
                            }
                        val nextHeight = heightPreset
                        Core.updateSettings(this, patch = { it.put("mobile_keyboard_height", nextHeight) })
                        layoutPanel()
                        refreshUtilityBar()
                    }
                )
            }
            "lookup", "continuous" -> {
                addUtilityItem(label("← 键盘", subtle = true) { switch("keys") })
                if (hwModelReady == false) {
                    addUtilityItem(label("下载离线手写模型", solidAccent = true) { openSettingsRoute(ROUTE_SETTINGS_MODELS, "multimodal", "handwriting") })
                } else {
                    addUtilityItem(label("清空", subtle = true) { switch(mode) })
                    if (mode == "continuous") {
                        addUtilityItem(
                            label("确认上屏", solidAccent = true) {
                                val gen = canvasGeneration
                                call(
                                    "hw-end",
                                    JSONObject().put("defer_learning", true),
                                    onSameEditorPanelSwitched = { r ->
                                        val text = r.optString("composing_text")
                                        val cid = r.optLong("commit_id", 0L)
                                        if (text.isNotEmpty()) {
                                            val ok = currentInputConnection?.commitText(text, 1) == true
                                            invalidateSurroundingCache()
                                            if (ok && !passwordEditor) lastCommittedText = text
                                            if (cid > 0L) {
                                                Core.call(
                                                    this,
                                                    "commit-receipt",
                                                    JSONObject()
                                                        .put("commit_id", cid)
                                                        .put("editor_id", editor.toString())
                                                        .put("editor_epoch", editor)
                                                        .put("text", text)
                                                        .put("committed", ok)
                                                        .put("status", if (ok) "Applied" else "Rejected"),
                                                )
                                            }
                                        }
                                    },
                                ) { r ->
                                    val text = r.optString("composing_text")
                                    val cid = r.optLong("commit_id", 0L)
                                    if (text.isNotEmpty()) {
                                        val ok = currentInputConnection?.commitText(text, 1) == true
                                        invalidateSurroundingCache()
                                        if (ok && !passwordEditor) lastCommittedText = text
                                        if (cid > 0L) {
                                            Core.call(
                                                this,
                                                "commit-receipt",
                                                JSONObject()
                                                    .put("commit_id", cid)
                                                    .put("editor_id", editor.toString())
                                                    .put("editor_epoch", editor)
                                                    .put("text", text)
                                                    .put("committed", ok)
                                                    .put("status", if (ok) "Applied" else "Rejected"),
                                            )
                                        }
                                    }
                                    hwComposing = false
                                    if (gen == canvasGeneration) switch(mode)
                                }
                            }
                        )
                    }
                }
            }
            "clipboard_shortcut" -> {
                addUtilityItem(label("← 返回", highlight = true) { returnToClipboardFromShortcutEditor() })
                val preview = editingShortcutContent.replace(Regex("\\s+"), " ").trim()
                if (preview.isNotEmpty()) {
                    addUtilityItem(
                        label("收藏：$preview", subtle = true) {}.apply {
                            setSingleLine(true)
                            maxWidth = (sheetW * 2 / 3).coerceAtLeast(dp(120))
                            ellipsize = android.text.TextUtils.TruncateAt.END
                            isClickable = false
                            isFocusable = false
                        }
                    )
                }
            }
            "clipboard", "emoji", "symbols", "edit" -> {
                addUtilityItem(label("← 返回键盘", highlight = true) { switch("keys") })
                if (mode == "edit") {
                    addUtilityItem(
                        label(if (editSelectMode) "选择中" else "开启选择", solidAccent = editSelectMode, subtle = !editSelectMode) {
                            editSelectMode = !editSelectMode
                            refreshUtilityBar()
                            showTextEditPanel()
                        }
                    )
                }
                if (mode == "emoji") {
                    val cats = listOf("常用", "表情", "手势", "符号")
                    cats.forEachIndexed { idx, title ->
                        addUtilityItem(
                            label(title, highlight = emojiCategory == idx, subtle = emojiCategory != idx) {
                                emojiCategory = idx
                                render()
                            }
                        )
                    }
                }
                if (mode == "symbols") {
                    val cats = listOf("最近", "中文", "英文", "数学", "序号", "特殊")
                    cats.forEachIndexed { idx, title ->
                        addUtilityItem(
                            label(title, highlight = symbolCategory == idx, subtle = symbolCategory != idx) {
                                symbolCategory = idx
                                render()
                            }
                        )
                    }
                    addUtilityItem(label("☺", subtle = true) { switch("emoji") })
                }
            }
            "candidates" -> {
                addUtilityItem(
                    label("⌃ 收起候选", highlight = true) {
                        mode = "keys"
                        render()
                    }
                )
            }
            "keys" -> {
                if (status != null) {
                    val request = inlineRequest
                    val apply = inlineApply
                    addUtilityItem(label("取消", subtle = true) { if (request == inlineRequest) cancelInline() })
                    addUtilityItem(label(status, highlight = true) {
                        if (apply != null && request == inlineRequest && !sensitive) {
                            cancelInline()
                            apply()
                            refreshUtilityBar()
                        }
                    })
                }
                if (voiceActive) {
                    addUtilityItem(label("完成", highlight = true) { voice(false) })
                    addUtilityItem(label("取消", subtle = true) { cancelVoice() })
                    addUtilityItem(label(voicePartialText.ifBlank { "正在聆听…" }, subtle = true) {})
                }
                if (voicePostActive) {
                    val voiced = lastVoiceCommitted
                    val expected = EditorAnchor(editor, voiceCommitEnd, voiceCommitEnd)
                    val snapshot = voiceCommitSnapshot
                    val seq = voiceCommitSeq
                    val raw = lastVoiceRawTranscript
                    fun replaceVoice(text: String) {
                        if (seq != voiceCommitSeq || voiceCommitAwaitingCursor || sensitive) {
                            message("语音原文已变化，未替换")
                            return
                        }
                        val ok = replaceTail(expected, voiced, snapshot, text)
                        clearVoiceCommitAnchor()
                        if (!ok) message("原文已变化或编辑器拒绝替换")
                        else if (text.isNotEmpty()) rememberVoice(expected.start - voiced.length, text, raw)
                        refreshUtilityBar()
                    }
                    addUtilityItem(label("撤回语音", subtle = true) { replaceVoice("") })
                    if (lastVoiceCleaned && raw.isNotEmpty() && raw != voiced)
                        addUtilityItem(label("还原口语", subtle = true) { replaceVoice(raw) })
                    addUtilityItem(label("润色", highlight = true) {
                        if (seq == voiceCommitSeq && !sensitive) startInline("polish", voiced, apply = ::replaceVoice)
                    })
                    addUtilityItem(label("语音改字", subtle = true) {
                        if (seq != voiceCommitSeq || sensitive) return@label
                        voice(true) { command ->
                            call("voice-edit-command", json("command" to command, "current_draft" to voiced)) { result ->
                                val edit = result.optJSONObject("edit")
                                if (edit == null || edit.optString("expected_source") != voiced) message("未识别改字指令")
                                else if (seq == voiceCommitSeq) {
                                    inlineStatus = "确认改字 · " + edit.getString("result_text").ifEmpty { "撤回" }
                                    inlineApply = { replaceVoice(edit.getString("result_text")) }
                                    refreshUtilityBar()
                                }
                            }
                        }
                    })
                    addUtilityItem(label("继续说", subtle = true) { voice(true) })
                }
                if (quickPasteCapsule != null) {
                    val capsuleView =
                        buildQuickPasteCapsuleView(
                            context = this,
                            capsule = quickPasteCapsule,
                            dark = dark,
                            fontSp = font,
                            maxTextWidthPx = (sheetW * 3 / 5).coerceAtLeast(dp(120)),
                            mediumTypeface = mediumTypeface,
                            dp = ::dp,
                            pillBg = ::pillDrawable,
                            onPaste = ::consumeQuickPasteFromBar,
                            onDismiss = ::dismissQuickPasteFromBar,
                        )
                    addUtilityItem(capsuleView, marginHorizontalDp = 3)
                    val source = quickPasteCapsule.id
                    quickEntities.forEach { value ->
                        addUtilityItem(label(clipboardPreviewText(value, 24), highlight = true) {
                            if (!sensitive && source == pasteId && pasteVisible && !clipboardPaused) pasteFragment(value)
                        })
                    }
                }
                if (fileBoxNoticeVisible) {
                    val noticeView =
                        buildFileBoxNoticeView(
                            context = this,
                            files = dualBar.newFileBoxItems,
                            dark = dark,
                            fontSp = font,
                            maxTextWidthPx = (sheetW * 3 / 5).coerceAtLeast(dp(140)),
                            mediumTypeface = mediumTypeface,
                            dp = ::dp,
                            pillBg = ::pillDrawable,
                            onOpenFileBox = {
                                dualBar.dismissFileBoxNotice()
                                refreshUtilityBar()
                                openSettingsRoute(ROUTE_FILEBOX)
                            },
                            onDismiss = {
                                dualBar.dismissFileBoxNotice()
                                refreshUtilityBar()
                            },
                        )
                    addUtilityItem(noticeView, marginHorizontalDp = 3)
                }
                if (showUndoCommit) {
                    addUtilityItem(
                        label("↩ 重选", subtle = true) {
                            currentInputConnection?.let { ic ->
                                if (!performUndoLastCommit(ic, allowUnsettledCursor = true)) {
                                    clearUndoCommitAnchor()
                                    refreshUtilityBar()
                                }
                            }
                        }
                    )
                }
                if (showUndoDelete) {
                    addUtilityItem(
                        label("↩ 撤销删除", highlight = true) {
                            val undoBefore = lastDeletedBefore
                            val undoAfter = lastDeletedAfter
                            if (undoBefore.isEmpty() && undoAfter.isEmpty()) return@label
                            val ic = currentInputConnection
                            if (ic != null && verifyLiveDeletedUndoAnchor(ic)) {
                                ic.beginBatchEdit()
                                try {
                                    ic.commitText(undoBefore + undoAfter, 1)
                                    if (undoAfter.isNotEmpty()) {
                                        val extracted =
                                            ic.getExtractedText(
                                                android.view.inputmethod.ExtractedTextRequest(),
                                                0,
                                            )
                                        if (extracted != null && extracted.startOffset >= 0 && extracted.selectionEnd >= 0) {
                                            val cursor = extracted.startOffset + extracted.selectionEnd
                                            val target = (cursor - undoAfter.length).coerceAtLeast(0)
                                            ic.setSelection(target, target)
                                        }
                                    }
                                } finally {
                                    ic.endBatchEdit()
                                }
                                invalidateSurroundingCache()
                            }
                            clearDeletedUndoState()
                            refreshUtilityBar()
                        }
                    )
                }
                if (showSelectionAi) {
                    listOf("润色" to "polish", "精简" to "concise", "中英互译" to "translate",
                        "改正式" to "formal", "口语" to "casual", "纠错" to "fix_grammar").forEach { (title, action) ->
                        addUtilityItem(label(title, highlight = action == "polish") { inlineAi(action) })
                    }
                    addUtilityItem(label("复制", subtle = true) {
                        if (!sensitive && anchor.selected) currentInputConnection?.performContextMenuAction(android.R.id.copy)
                    })
                }
                if (showPredictions) {
                    if (predictionWord(predictionText) != predictionText)
                        addUtilityItem(label("接受一词", subtle = true) { acceptPrediction(word = true) })
                    val maxChipW = resources.displayMetrics.widthPixels * 2 / 3
                    predictionCandidates.forEachIndexed { idx, choice ->
                        val chipText = if (idx == 0) "✨ $choice" else choice
                        addUtilityItem(
                            label(chipText, highlight = idx == 0, subtle = idx > 0) {
                                acceptPrediction(choice)
                            }.apply {
                                setSingleLine(true)
                                maxWidth = maxChipW
                                ellipsize = android.text.TextUtils.TruncateAt.END
                                contentDescription = "预测补全：$choice"
                            }
                        )
                    }
                }
                if (showInlineAutofill) {
                    val inlineViews = inlineSuggestionViews + inlinePinnedViews
                    inlineViews.forEach { v ->
                        (v.parent as? ViewGroup)?.removeView(v)
                        val lp =
                            LinearLayout.LayoutParams(
                                    LinearLayout.LayoutParams.WRAP_CONTENT,
                                    dp(32),
                                )
                                .apply {
                                    gravity = Gravity.CENTER_VERTICAL
                                    setMargins(dp(3), 0, dp(3), 0)
                                }
                        utilityBar.addView(v, lp)
                    }
                }
            }
        }

        val hadDynamicItems = utilityBar.childCount > 0
        if (hadDynamicItems) {
            utilityBar.addView(
                View(this).apply { setBackgroundColor(if (dark) 0x26FFFFFF else 0x1A0F172A) },
                LinearLayout.LayoutParams(dp(1), dp(18)).apply {
                    gravity = Gravity.CENTER_VERTICAL
                    setMargins(dp(4), 0, dp(4), 0)
                },
            )
        }
        val spreadTools = !hasDynamicUtility && !floating && sheetW >= dp(360)
        addPersistentUtilityTools(spread = spreadTools)
    }

    /**
     * Refreshes ONLY the Bottom Typing Candidate Bar (`typingScroll` / `typingBar`).
     * Strictly renders pure typing candidates (never quick paste, function actions, or utility tools).
     */
    private fun refreshTypingBar() {
        if (!::typingBar.isInitialized) return
        if (querying) {
            typingIdleSignature = null
            composingStripActive = false
            if (queryField?.isAttachedToWindow == true) refreshQuery()
            return
        }
        if (mode == "lookup" || mode == "continuous") {
            typingIdleSignature = null
            composingStripActive = false
            return
        }
        if (mode != "keys" && mode != "candidates") {
            typingIdleSignature = null
            composingStripActive = false
            return
        }
        if (mode == "keys" && composing) {
            typingIdleSignature = null
            updateComposingStrip()
            return
        }
        composingStripActive = false
        val candidatesList = dualBar.typingCandidates
        if (mode == "candidates") {
            typingIdleSignature = null
            typingBar.removeAllViews()
            typingScroll.scrollTo(0, 0)
            if (preeditText.isNotEmpty()) {
                val preView = label("", mono = true) {}.apply {
                    text = styledPreeditText()
                    background = preeditPillBackground(isDarkTheme)
                }
                bindEditablePreeditTap(preView)
                addTypingItem(preView, marginHorizontalDp = 3)
            }
            if (hasPreviousPage)
                addTypingItem(
                    label("‹ 上页", subtle = true) {
                        processKeyDirect(0xff55) {
                            applyAction(it)
                            if (mode == "candidates") showCandidateGrid()
                        }
                    }
                )
            if (hasNextPage)
                addTypingItem(
                    label("下页 ›", subtle = true) {
                        processKeyDirect(0xff56) {
                            applyAction(it)
                            if (mode == "candidates") showCandidateGrid()
                        }
                    }
                )
            return
        }

        if (candidatesList.isNotEmpty()) {
            typingIdleSignature = null
            typingBar.removeAllViews()
            typingScroll.scrollTo(0, 0)
            val dark = isDarkTheme
            val sheetW = sheet.width.takeIf { it > 0 } ?: resources.displayMetrics.widthPixels
            val normalMaxW = (sheetW / 3).coerceAtLeast(dp(56))
            for (i in candidatesList.indices) {
                val candidate = candidatesList[i]
                val spec = formatCandidateDisplay(candidate)
                val highlight = i == 0 && composing
                val view =
                    label("", highlight = highlight) {
                        selectCandidateDirect(checkedCandidate(candidate.raw)) {
                            applyAction(it)
                        }
                    }.apply {
                        text = buildCandidateSpannable(spec, dark, highlight)
                        maxWidth =
                            if (candidate.isIdiomSuggestion) (sheetW / 2).coerceAtLeast(normalMaxW)
                            else normalMaxW
                        setSingleLine(true)
                        ellipsize = android.text.TextUtils.TruncateAt.END
                        contentDescription = spec.contentDescription
                        if (candidate.isIdiomSuggestion && !highlight) {
                            background =
                                pillDrawable(
                                    if (dark) 0x14FFFFFFL else 0x0A0F172AL,
                                    T.Radius.candidateActivePillPx,
                                    if (dark) 0x24FFFFFFL else 0x180F172AL,
                                )
                        }
                        bindCandidateMenu(this, candidate)
                    }
                addTypingItem(view)
            }
            if (hasPreviousPage)
                addTypingItem(label("‹", subtle = true) { processKeyDirect(0xff55) { applyAction(it) } })
            if (hasNextPage)
                addTypingItem(label("›", subtle = true) { processKeyDirect(0xff56) { applyAction(it) } })
            return
        }

        // Idle & no typing candidates: render quick punctuation chips independently of Utility Bar state.
        val sig = "typing-idle:$fieldKind:$english:$quoteStyle:$isDarkTheme:$font"
        if (typingIdleSignature == sig && typingBar.childCount > 0) return
        typingIdleSignature = sig
        typingBar.removeAllViews()
        typingScroll.scrollTo(0, 0)
        val basePunc =
            when {
                fieldKind == "email" && english -> listOf("@", ".", "_", "-", ".com", ".cn", "gmail.com")
                fieldKind == "uri" && english -> listOf("https://", ".", "/", ":", "?", "=", "-", ".com")
                english -> listOf(",", ".", "?", "!", "@", "/", "-", "_", ":", "#")
                quoteStyle == "corner" -> listOf("，", "。", "？", "！", "、", "：", "……", "（）", "「」", "『』", "《》")
                else -> listOf("，", "。", "？", "！", "、", "：", "……", "（）", "“”", "《》")
            }
        val quickPunc =
            if (fieldKind == "text") {
                val recent = storedRecentSymbols().filter { sym ->
                    if (english) sym.all { it.code < 128 } else true
                }
                (recent + basePunc).distinct().take(12)
            } else {
                basePunc
            }
        quickPunc.forEach { p ->
            addTypingItem(
                label(p, subtle = true) {
                    commitSmartText(p)
                    if (fieldKind == "text") recordSymbol(p)
                }.apply {
                    setPadding(dp(12), dp(2), dp(12), dp(2))
                },
                marginHorizontalDp = 1,
            )
        }
    }

    private fun candidates() {
        refreshUtilityBar()
        refreshTypingBar()
    }

    private fun commitSmartText(text: String) {
        val ic = currentInputConnection ?: return
        ic.commitText(text, 1)
        invalidateSurroundingCache()
        if (text in setOf("（）", "“”", "《》", "「」", "『』", "【】", "〈〉", "〔〕", "()", "\"\"", "[]", "{}")) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_DPAD_LEFT)
        }
    }

    private fun currentPreeditDisplay(): PreeditDisplay =
        buildPreeditDisplay(
            preeditText,
            dualBar.typingCandidates.firstOrNull()?.comment.orEmpty(),
            preeditCursorUtf8,
        )

    private fun displayPreedit(): String = currentPreeditDisplay().text

    private fun preeditEditingMidString(): Boolean =
        preeditText.isNotEmpty() &&
            preeditCursorUtf8 < preeditText.toByteArray(Charsets.UTF_8).size

    private fun canInsertDelimiterAtCursor(): Boolean {
        if (!composing || english || preeditText.isEmpty()) return false
        val bytes = preeditText.toByteArray(Charsets.UTF_8)
        val pos = preeditCursorUtf8.coerceIn(0, bytes.size)
        if (pos == 0) return false
        return bytes[pos - 1].toInt() != '\''.code
    }

    private fun preeditPillBackground(dark: Boolean): GradientDrawable? {
        if (!preeditEditingMidString()) return null
        return pillDrawable(
            if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb,
            T.Radius.candidateActivePillPx,
            if (dark) 0x6638BDF8L else 0x550284C7L,
        )
    }

    private fun styledPreeditText(): CharSequence {
        val display = currentPreeditDisplay()
        if (display.text.isEmpty()) return ""
        val dark = isDarkTheme
        val caretColor =
            (if (dark) T.Dark.accentPrimaryArgb else T.Light.accentPrimaryArgb).toInt()
        val caretPos = display.cursorIndex.coerceIn(0, display.text.length)
        return SpannableStringBuilder(display.text).apply {
            insert(caretPos, "|")
            setSpan(
                ForegroundColorSpan(caretColor),
                caretPos,
                caretPos + 1,
                Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
            )
            setSpan(
                StyleSpan(Typeface.BOLD),
                caretPos,
                caretPos + 1,
                Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
            )
        }
    }

    private fun bindEditablePreeditTap(view: TextView) {
        view.contentDescription = "点击定位拼音光标"
        view.setOnTouchListener { v, event ->
            if (event.actionMasked == MotionEvent.ACTION_UP && composing && preeditText.isNotEmpty()) {
                val tv = v as TextView
                val tapOffset = tv.getOffsetForPosition(event.x, event.y)
                val targetUtf8 =
                    visualTapToRawByteOffset(currentPreeditDisplay(), tapOffset, hasCaret = true)
                vibrator?.vibrate(
                    VibrationEffect.createOneShot(
                        T.Ergonomics.hapticLetterTickMs.toLong(),
                        VibrationEffect.DEFAULT_AMPLITUDE,
                    )
                )
                call("set-preedit-cursor", json("cursor_utf8" to targetUtf8)) {
                    applyAction(it)
                    if (mode == "candidates") showCandidateGrid()
                }
                true
            } else {
                event.actionMasked == MotionEvent.ACTION_DOWN
            }
        }
    }

    private fun bindCandidateMenu(view: View, candidate: TypingCandidateModel) {
        val index = candidate.index
        view.setOnLongClickListener { anchor ->
            PopupMenu(this, anchor).apply {
                menu.add("置顶此词").setOnMenuItemClickListener {
                    pinCandidateDirect(index) {
                        applyAction(it)
                        if (mode == "candidates") showCandidateGrid()
                    }
                    true
                }
                menu.add("移除此词").setOnMenuItemClickListener {
                    eraseCandidateDirect(index) {
                        applyAction(it)
                        if (mode == "candidates") showCandidateGrid()
                    }
                    true
                }
            }.show()
            true
        }
    }

    private fun candidateGridSpan(text: String): Int {
        var units = 0
        for (ch in text) {
            units += if (ch.code > 127) 2 else 1
        }
        return when {
            units <= 4 -> 1
            units <= 10 -> 2
            units <= 16 -> 3
            else -> 4
        }
    }

    private fun showCandidateGrid() {
        val dark = isDarkTheme
        body.removeAllViews()
        val scroll = ScrollView(this).apply { isVerticalScrollBarEnabled = false }
        val grid =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(6), dp(6), dp(6), dp(6))
            }
        scroll.addView(grid)
        body.addView(scroll, LinearLayout.LayoutParams(-1, -1))
        if (clueChips.isNotEmpty() && !sensitive && composing) {
            val clueScroll =
                HorizontalScrollView(this).apply { isHorizontalScrollBarEnabled = false }
            val clueRow =
                LinearLayout(this).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    setPadding(dp(3), dp(2), dp(3), dp(6))
                }
            val filterLabel =
                TextView(this).apply {
                    text = "筛选"
                    textSize = (font - 3f).coerceAtLeast(11f)
                    typeface = mediumTypeface
                    setTextColor(
                        (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
                    )
                    setPadding(dp(2), 0, dp(6), 0)
                }
            clueRow.addView(filterLabel)
            for (clue in clueChips) {
                val chip =
                    clueChipView(clue, dark) {
                        if (!sensitive && composing && clue in clueChips) {
                            call("apply-clue-chip", json("clue" to clue)) {
                                applyAction(it)
                                if (mode == "candidates") showCandidateGrid()
                            }
                        }
                    }
                clueRow.addView(
                    chip,
                    LinearLayout.LayoutParams(
                            LinearLayout.LayoutParams.WRAP_CONTENT,
                            LinearLayout.LayoutParams.WRAP_CONTENT,
                        )
                        .apply { setMargins(dp(2), 0, dp(2), 0) },
                )
            }
            clueScroll.addView(clueRow)
            grid.addView(clueScroll, LinearLayout.LayoutParams(-1, -2))
        }
        val cols = 4
        val candidatesList = dualBar.typingCandidates
        var idx = 0
        while (idx < candidatesList.size) {
            val row =
                LinearLayout(this).apply {
                    weightSum = cols.toFloat()
                }
            var usedCols = 0
            while (idx < candidatesList.size && usedCols < cols) {
                val candidate = candidatesList[idx]
                val spec = formatCandidateDisplay(candidate, showUserPhraseDot = true)
                val spanText = if (spec.badgeText != null) "${spec.mainText} ${spec.badgeText}" else spec.mainText
                val span = candidateGridSpan(spanText).coerceAtMost(cols)
                if (usedCols > 0 && usedCols + span > cols) break
                val pos = idx
                val cell =
                    label("", highlight = pos == 0) {
                        selectCandidateDirect(checkedCandidate(candidate.raw)) { r ->
                            applyAction(r)
                            if (mode == "candidates") {
                                showCandidateGrid()
                            }
                        }
                    }.apply {
                        text = buildCandidateSpannable(spec, dark, pos == 0)
                        bindCandidateMenu(this, candidate)
                        setSingleLine(true)
                        ellipsize = android.text.TextUtils.TruncateAt.END
                        contentDescription = spec.contentDescription
                        background =
                            pillDrawable(
                                when {
                                    pos == 0 -> if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb
                                    candidate.isIdiomSuggestion -> if (dark) 0x1AFFFFFFL else 0xF0F4F8FFL
                                    else -> if (dark) 0x12FFFFFFL else 0xE2FFFFFFL
                                },
                                10,
                                when {
                                    pos == 0 -> if (dark) 0x450EA5E9L else 0x350284C7L
                                    candidate.isIdiomSuggestion -> if (dark) 0x2CFFFFFFL else 0x240F172AL
                                    else -> if (dark) 0x16FFFFFFL else 0x120F172AL
                                },
                            )
                    }
                row.addView(
                    cell,
                    LinearLayout.LayoutParams(0, dp(42), span.toFloat()).apply {
                        setMargins(dp(3), dp(3), dp(3), dp(3))
                    },
                )
                usedCols += span
                idx++
            }
            if (usedCols < cols) {
                row.addView(View(this), LinearLayout.LayoutParams(0, dp(42), (cols - usedCols).toFloat()))
            }
            grid.addView(row, LinearLayout.LayoutParams(-1, -2))
        }
        val pager =
            LinearLayout(this).apply {
                gravity = Gravity.CENTER
                setPadding(0, dp(6), 0, dp(4))
            }
        if (hasPreviousPage) {
            pager.addView(
                label("‹ 上一页", subtle = true) {
                    processKeyDirect(0xff55) {
                        applyAction(it)
                        if (mode == "candidates") showCandidateGrid()
                    }
                }
            )
        }
        if (hasNextPage) {
            pager.addView(
                label("下一页 ›", highlight = true) {
                    processKeyDirect(0xff56) {
                        applyAction(it)
                        if (mode == "candidates") showCandidateGrid()
                    }
                },
                LinearLayout.LayoutParams(-2, -2).apply { setMargins(dp(8), 0, 0, 0) },
            )
        }
        grid.addView(pager, LinearLayout.LayoutParams(-1, -2))
    }

    private fun storedRecentSymbols(): List<String> {
        val raw = getSharedPreferences("vitral", 0).getString("recent_symbols", "").orEmpty()
        return raw.split('\u001F').filter { it.isNotEmpty() }
    }

    private fun recentSymbols(): List<String> {
        val stored = storedRecentSymbols()
        val defaults =
            if (english) {
                listOf(
                    ",", ".", "?", "!", ":", ";", "-", "_",
                    "()", "\"\"", "'", "/", "@", "#", "$", "%",
                    "&", "*", "+", "=", "[]", "{}", "<", ">",
                )
            } else {
                listOf(
                    "，", "。", "？", "！", "、", "：", "；", "……",
                    "（）", "“”", "《》", "——", "【】", "「」", "~", "@",
                    "#", "￥", "%", "+", "-", "×", "÷", "=",
                )
            }
        return (stored + defaults).distinct().take(28)
    }

    private fun recordSymbol(sym: String) {
        if (sym.isEmpty()) return
        val next = (listOf(sym) + storedRecentSymbols().filter { it != sym }).take(28)
        getSharedPreferences("vitral", 0)
            .edit()
            .putString("recent_symbols", next.joinToString("\u001F"))
            .apply()
        typingIdleSignature = null
    }

    private fun showSymbolPanel() {
        val dark = isDarkTheme
        body.removeAllViews()
        val list =
            when (symbolCategory) {
                1 ->
                    listOf(
                        "，", "。", "？", "！", "、", "：", "；",
                        "（）", "“”", "《》", "【】", "「」", "『』", "……",
                        "——", "‘", "’", "·", "～", "￥", "％",
                        "〈〉", "〔〕", "—", "｜", "＼", "／", "＃",
                    )
                2 ->
                    listOf(
                        ",", ".", "?", "!", ":", ";", "'",
                        "()", "\"\"", "[]", "{}", "<", ">", "-",
                        "_", "/", "\\", "|", "@", "#", "$",
                        "%", "^", "&", "*", "+", "=", "~",
                    )
                3 ->
                    listOf(
                        "+", "-", "×", "÷", "=", "≠", "≈",
                        "<", ">", "≤", "≥", "±", "√", "∞",
                        "%", "‰", "°", "℃", "π", "∑", "∫",
                        "α", "β", "γ", "Δ", "λ", "μ", "Ω",
                    )
                4 ->
                    listOf(
                        "①", "②", "③", "④", "⑤", "⑥", "⑦",
                        "⑧", "⑨", "⑩", "⑴", "⑵", "⑶", "⑷",
                        "⑸", "⒈", "⒉", "⒊", "⒋", "⒌", "Ⅰ",
                        "Ⅱ", "Ⅲ", "Ⅳ", "Ⅴ", "Ⅵ", "Ⅶ", "Ⅷ",
                    )
                5 ->
                    listOf(
                        "→", "←", "↑", "↓", "↔", "⇒", "⇔",
                        "✓", "✗", "★", "☆", "●", "○", "■",
                        "□", "▲", "△", "◆", "◇", "§", "※",
                        "©", "®", "™", "℃", "℉", "€", "£",
                    )
                else -> recentSymbols()
            }
        val scroll = ScrollView(this).apply { isVerticalScrollBarEnabled = false }
        val grid =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(6), dp(6), dp(6), dp(6))
            }
        scroll.addView(grid)
        body.addView(scroll, LinearLayout.LayoutParams(-1, -1))
        val cols = 7
        var i = 0
        while (i < list.size) {
            val row = LinearLayout(this)
            for (c in 0 until cols) {
                if (i < list.size) {
                    val sym = list[i++]
                    val tv =
                        TextView(this).apply {
                            text = sym
                            textSize = if (sym.length >= 2) 15f else 17f
                            gravity = Gravity.CENTER
                            setTextColor(
                                (if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb).toInt()
                            )
                            background =
                                pillDrawable(
                                    if (dark) 0x12FFFFFFL else 0xE2FFFFFFL,
                                    10,
                                    if (dark) 0x16FFFFFFL else 0x120F172AL,
                                )
                            setOnClickListener {
                                commitSmartText(sym)
                                recordSymbol(sym)
                            }
                        }
                    row.addView(
                        tv,
                        LinearLayout.LayoutParams(0, dp(42), 1f).apply {
                            setMargins(dp(2), dp(2), dp(2), dp(2))
                        },
                    )
                } else {
                    row.addView(View(this), LinearLayout.LayoutParams(0, dp(42), 1f))
                }
            }
            grid.addView(row, LinearLayout.LayoutParams(-1, -2))
        }
    }

    private fun recentEmojis(): List<String> {
        val raw = getSharedPreferences("vitral", 0).getString("recent_emoji", "").orEmpty()
        val stored = raw.split(',').filter { it.isNotBlank() }
        val defaults =
            listOf(
                "😂", "👍", "❤️", "😊", "🙏", "🎉", "🔥", "✨",
                "😭", "🤔", "👌", "👏", "😅", "😍", "🤝", "💪",
                "🌟", "😎", "🥳", "🚀", "☕", "💡", "✅", "⚡",
            )
        return (stored + defaults).distinct().take(28)
    }

    private fun recordEmoji(emoji: String) {
        val next = (listOf(emoji) + recentEmojis().filter { it != emoji }).take(24)
        getSharedPreferences("vitral", 0)
            .edit()
            .putString("recent_emoji", next.joinToString(","))
            .apply()
    }

    private fun showEmojiPanel() {
        val dark = isDarkTheme
        body.removeAllViews()
        val list =
            when (emojiCategory) {
                1 ->
                    listOf(
                        "😀", "😃", "😄", "😁", "😆", "😅", "😂", "🤣",
                        "😊", "😇", "🙂", "😉", "😍", "🥰", "😘", "😋",
                        "😜", "🤪", "🤨", "🧐", "🤓", "😎", "🥳", "😏",
                        "😒", "😞", "😔", "😟", "😢", "😭", "😤", "😠",
                        "🤯", "😳", "🥵", "🥶", "😱", "😨", "🤔", "🤭",
                        "🤫", "🤥", "😶", "😴", "🤤", "🤢", "🤮", "🤧",
                    )
                2 ->
                    listOf(
                        "👍", "👎", "👏", "🙌", "👐", "🤲", "🤝", "🙏",
                        "✌️", "🤞", "🤟", "🤘", "👌", "🤌", "🤏", "👈",
                        "👉", "👆", "👇", "☝️", "✋", "🤚", "🖐️", "🖖",
                        "👋", "🤙", "💪", "✍️", "🤳", "💅", "👀", "🧠",
                    )
                3 ->
                    listOf(
                        "❤️", "🧡", "💛", "💚", "💙", "💜", "🖤", "🤍",
                        "💔", "❣️", "💕", "💞", "✨", "⭐", "🌟", "💫",
                        "🔥", "💥", "⚡", "🎉", "🎊", "🎈", "🎁", "🏆",
                        "✅", "❌", "⚠️", "❓", "❗", "💡", "📌", "🚀",
                    )
                else -> recentEmojis()
            }
        val scroll = ScrollView(this).apply { isVerticalScrollBarEnabled = false }
        val grid =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(4), dp(4), dp(4), dp(4))
            }
        scroll.addView(grid)
        body.addView(scroll, LinearLayout.LayoutParams(-1, -1))
        val cols = 7
        var i = 0
        while (i < list.size) {
            val row = LinearLayout(this)
            for (c in 0 until cols) {
                if (i < list.size) {
                    val em = list[i++]
                    val tv =
                        TextView(this).apply {
                            text = em
                            textSize = 22f
                            gravity = Gravity.CENTER
                            background =
                                pillDrawable(
                                    if (dark) 0x08FFFFFFL else 0x55FFFFFFL,
                                    10,
                                )
                            setOnClickListener {
                                currentInputConnection?.commitText(em, 1)
                                invalidateSurroundingCache()
                                recordEmoji(em)
                            }
                        }
                    row.addView(
                        tv,
                        LinearLayout.LayoutParams(0, dp(42), 1f).apply {
                            setMargins(dp(2), dp(2), dp(2), dp(2))
                        },
                    )
                } else {
                    row.addView(View(this), LinearLayout.LayoutParams(0, dp(42), 1f))
                }
            }
            grid.addView(row, LinearLayout.LayoutParams(-1, -2))
        }
    }

    private fun sendEditKey(keyCode: Int) {
        val ic = currentInputConnection ?: return
        val now = SystemClock.uptimeMillis()
        val meta = if (editSelectMode) KeyEvent.META_SHIFT_ON else 0
        ic.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, keyCode, 0, meta))
        ic.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, keyCode, 0, meta))
    }

    private fun showTextEditPanel() {
        val dark = isDarkTheme
        body.removeAllViews()
        val root =
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setPadding(dp(8), dp(8), dp(8), dp(8))
            }
        body.addView(root, LinearLayout.LayoutParams(-1, -1))

        fun editBtn(text: String, active: Boolean = false, accent: Boolean = false, click: () -> Unit): TextView =
            TextView(this).apply {
                this.text = text
                textSize = 14f
                typeface = Typeface.create("sans-serif-medium", if (active || accent) Typeface.BOLD else Typeface.NORMAL)
                gravity = Gravity.CENTER
                setTextColor(
                    (when {
                            accent -> 0xFFFFFFFFL
                            active && dark -> T.Dark.accentTextArgb
                            active -> T.Light.accentTextArgb
                            dark -> T.Dark.textPrimaryArgb
                            else -> T.Light.textPrimaryArgb
                        })
                        .toInt()
                )
                background =
                    pillDrawable(
                        when {
                            accent -> if (dark) T.Dark.accentPrimaryArgb else T.Light.accentPrimaryArgb
                            active -> if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb
                            dark -> 0x16FFFFFFL
                            else -> 0xEAFFFFFFL
                        },
                        12,
                        if (active || accent) (if (dark) 0x450EA5E9L else 0x350284C7L)
                        else (if (dark) 0x1EFFFFFFL else 0x160F172AL),
                    )
                setOnClickListener { click() }
            }

        // Left: 3x3 D-pad (Home / Up / End, Left / Select / Right, Del / Down / Paste)
        val pad = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val padRows =
            listOf(
                listOf("行首" to { sendEditKey(KeyEvent.KEYCODE_MOVE_HOME) }, "↑" to { sendEditKey(KeyEvent.KEYCODE_DPAD_UP) }, "行尾" to { sendEditKey(KeyEvent.KEYCODE_MOVE_END) }),
                listOf("←" to { sendEditKey(KeyEvent.KEYCODE_DPAD_LEFT) }, (if (editSelectMode) "选择中" else "选择") to {
                    editSelectMode = !editSelectMode
                    candidates()
                    showTextEditPanel()
                }, "→" to { sendEditKey(KeyEvent.KEYCODE_DPAD_RIGHT) }),
                listOf("全选" to { currentInputConnection?.performContextMenuAction(android.R.id.selectAll) }, "↓" to { sendEditKey(KeyEvent.KEYCODE_DPAD_DOWN) }, "⌫" to {
                    currentInputConnection?.let { deleteWithSelectionOrSingle(it) }
                }),
            )
        padRows.forEach { rowItems ->
            val r = LinearLayout(this)
            rowItems.forEach { (title, act) ->
                val isSel = title.startsWith("选择") && editSelectMode
                r.addView(
                    editBtn(title, active = isSel) { act() },
                    LinearLayout.LayoutParams(0, -1, 1f).apply { setMargins(dp(3), dp(3), dp(3), dp(3)) },
                )
            }
            pad.addView(r, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        root.addView(pad, LinearLayout.LayoutParams(0, -1, 3f))

        // Right column: Copy / Cut / Paste
        val actions = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        val actItems =
            listOf(
                "复制" to {
                    currentInputConnection?.performContextMenuAction(android.R.id.copy)
                    editSelectMode = false
                    message("已复制")
                },
                "剪切" to {
                    currentInputConnection?.performContextMenuAction(android.R.id.cut)
                    lastCommittedText = ""
                    clearUndoCommitAnchor()
                    Core.call(this, "reset-commit-context")
                    cancelPrediction()
                    invalidateSurroundingCache()
                    editSelectMode = false
                    message("已剪切")
                },
                "粘贴" to {
                    currentInputConnection?.performContextMenuAction(android.R.id.paste)
                    lastCommittedText = ""
                    clearUndoCommitAnchor()
                    Core.call(this, "reset-commit-context")
                    cancelPrediction()
                    invalidateSurroundingCache()
                    editSelectMode = false
                },
            )
        actItems.forEach { (title, act) ->
            actions.addView(
                editBtn(title, accent = title == "粘贴") { act() },
                LinearLayout.LayoutParams(-1, 0, 1f).apply { setMargins(dp(5), dp(3), dp(2), dp(3)) },
            )
        }
        root.addView(actions, LinearLayout.LayoutParams(0, -1, 1.15f))
    }

    private fun syncClipboardInBackground() {
        Core.call(this, "clipboard-poll", background = true)
    }

    private fun startEditShortcutCode(item: ClipboardItemSnapshot) {
        if (!canEditClipboardShortcut(item)) return
        clipboardScrollView?.scrollY?.let { clipboardScrollY = it }
        clipboardScrollView = null
        editingShortcutItemId = item.id
        editingShortcutContent = item.content
        editingShortcutCode = normalizeShortcutCode(item.shortcutCode.orEmpty())
        mode = "clipboard_shortcut"
        layoutPanel()
        render()
    }

    private fun returnToClipboardFromShortcutEditor() {
        clearShortcutEditorState()
        mode = "clipboard"
        layoutPanel()
        render()
    }

    private fun updateShortcutCodeDisplay() {
        val dark = isDarkTheme
        val display = shortcutCodeDisplay ?: return
        if (editingShortcutCode.isEmpty()) {
            display.text = "点下方字母输入简码（留空清除）"
            display.textSize = 12.5f
            display.typeface = Typeface.create("sans-serif", Typeface.NORMAL)
            display.setTextColor(
                (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
            )
        } else {
            display.text = "${editingShortcutCode}│"
            display.textSize = 16f
            display.typeface = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
            display.setTextColor(
                (if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb).toInt()
            )
        }
        shortcutClearBtn?.visibility = if (editingShortcutCode.isNotEmpty()) View.VISIBLE else View.GONE
    }

    private fun onShortcutEditorKey(label: String) {
        if (label == "⌫-hold-begin") return
        val duration =
            if (label.length == 1 && label[0].isLetter()) T.Ergonomics.hapticLetterTickMs
            else T.Ergonomics.hapticActionThudMs
        vibrator?.vibrate(
            VibrationEffect.createOneShot(duration.toLong(), VibrationEffect.DEFAULT_AMPLITUDE)
        )
        val next = applyShortcutEditorKey(editingShortcutCode, label)
        if (next != editingShortcutCode) {
            editingShortcutCode = next
            updateShortcutCodeDisplay()
        }
    }

    private fun saveEditingShortcutCode() {
        val itemId = editingShortcutItemId
        if (itemId.isEmpty()) {
            returnToClipboardFromShortcutEditor()
            return
        }
        val normalized = normalizeShortcutCode(editingShortcutCode)
        val seq = ++clipboardMutationSeq
        val current = clipboardItems.orEmpty()
        val optimistic =
            applyOptimisticPin(
                current,
                itemId,
                pinned = true,
                shortcutCode = normalized.ifEmpty { null },
                updateShortcut = true,
            )
        clipboardItems = optimistic
        val id = editor
        Core.call(
            this,
            "clipboard-pin",
            json("id" to itemId, "shortcut_code" to normalized),
        ) { result ->
            if (!active || editor != id) return@call
            result
                .onSuccess { v ->
                    syncClipboardInBackground()
                    if (v is JSONObject && seq == clipboardMutationSeq) {
                        val parsed = parseClipboardRing(v)
                        val changed = parsed != clipboardItems
                        clipboardItems = parsed
                        if (mode == "clipboard" && changed) showRing(parsed)
                    }
                }
                .onFailure { e ->
                    message(e.message.orEmpty())
                    if (seq == clipboardMutationSeq && mode == "clipboard") {
                        call("clipboard-state") {
                            if (mode == "clipboard" && seq == clipboardMutationSeq) {
                                val parsed = parseClipboardRing(it)
                                clipboardItems = parsed
                                showRing(parsed)
                            }
                        }
                    }
                }
        }
        clearShortcutEditorState()
        mode = "clipboard"
        layoutPanel()
        render()
    }

    private fun showShortcutCodeEditor() {
        val dark = isDarkTheme
        clipboardScrollView = null
        body.removeAllViews()

        val inputBar =
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(8), dp(5), dp(6), dp(5))
                background =
                    pillDrawable(
                        if (dark) 0x1AFFFFFFL else 0xF2FFFFFFL,
                        12,
                        if (dark) 0x450EA5E9L else 0x350284C7L,
                    )
            }
        inputBar.addView(
            label("简码", highlight = true) {}.apply {
                textSize = 11.5f
                setPadding(dp(8), dp(2), dp(8), dp(2))
                isClickable = false
                isFocusable = false
            },
            LinearLayout.LayoutParams(-2, -2).apply { setMargins(0, 0, dp(8), 0) },
        )
        val display =
            TextView(this).apply {
                setSingleLine(true)
                ellipsize = android.text.TextUtils.TruncateAt.START
                gravity = Gravity.CENTER_VERTICAL
                contentDescription = "收藏简码输入区"
            }
        shortcutCodeDisplay = display
        inputBar.addView(display, LinearLayout.LayoutParams(0, -2, 1f))

        val clearBtn =
            label("✕", subtle = true) { onShortcutEditorKey("清空") }.apply {
                contentDescription = "清空简码"
                setPadding(dp(8), dp(3), dp(8), dp(3))
            }
        shortcutClearBtn = clearBtn
        inputBar.addView(
            clearBtn,
            LinearLayout.LayoutParams(-2, -2).apply { setMargins(dp(4), 0, dp(4), 0) },
        )
        inputBar.addView(
            label("保存", solidAccent = true) { saveEditingShortcutCode() }.apply {
                textSize = 13f
                setPadding(dp(12), dp(5), dp(12), dp(5))
                contentDescription = "保存简码"
            }
        )
        body.addView(
            inputBar,
            LinearLayout.LayoutParams(-1, dp(42)).apply { setMargins(dp(3), dp(3), dp(3), dp(4)) },
        )
        updateShortcutCodeDisplay()

        fun addShortcutRow(
            keys: List<String>,
            sideSpacerWeight: Float = 0f,
            weightFn: (String) -> Float = { 1f },
        ) {
            val line = LinearLayout(this)
            body.addView(line, LinearLayout.LayoutParams(-1, 0, 1f))
            if (sideSpacerWeight > 0f) {
                line.addView(View(this), LinearLayout.LayoutParams(0, -1, sideSpacerWeight))
            }
            keys.forEach { s ->
                val role = if (s == "清空" || s == "⌫") KeyRole.FUNCTION else KeyRole.PRIMARY
                val key =
                    Key(
                        this,
                        s,
                        flypy = false,
                        upper = "",
                        action = ::onShortcutEditorKey,
                        voice = null,
                        role = role,
                        displayLabel = s,
                        shiftState = 0,
                        spaceHint = "",
                        darkOverride = dark,
                        sublabelMode = SublabelMode.CLEAN,
                    )
                if (s == "空格") spaceKey = key
                line.addView(key, LinearLayout.LayoutParams(0, -1, weightFn(s)))
            }
            if (sideSpacerWeight > 0f) {
                line.addView(View(this), LinearLayout.LayoutParams(0, -1, sideSpacerWeight))
            }
        }

        addShortcutRow(rows[0].map { it.toString() })
        addShortcutRow(rows[1].map { it.toString() }, sideSpacerWeight = 0.45f)
        addShortcutRow(listOf("清空") + rows[2].map { it.toString() } + listOf("⌫")) { s ->
            if (s == "清空" || s == "⌫") 1.45f else 1f
        }
    }

    private fun toggleClipboardPin(item: ClipboardItemSnapshot) {
        val nextPinned = !item.pinned
        val seq = ++clipboardMutationSeq
        val current = clipboardItems.orEmpty()
        val optimistic = applyOptimisticPin(current, item.id, pinned = nextPinned)
        clipboardItems = optimistic
        showRing(optimistic)

        val cmd = if (nextPinned) "clipboard-pin" else "clipboard-unpin"
        val id = editor
        Core.call(this, cmd, json("id" to item.id)) { result ->
            if (!active || editor != id) return@call
            result
                .onSuccess { v ->
                    syncClipboardInBackground()
                    if (v is JSONObject && seq == clipboardMutationSeq) {
                        val parsed = parseClipboardRing(v)
                        clipboardItems = parsed
                        if (mode == "clipboard" && parsed != optimistic) {
                            showRing(parsed)
                        }
                    }
                }
                .onFailure { e ->
                    message(e.message.orEmpty())
                    if (seq == clipboardMutationSeq && mode == "clipboard") {
                        call("clipboard-state") {
                            if (mode == "clipboard" && seq == clipboardMutationSeq) {
                                val parsed = parseClipboardRing(it)
                                clipboardItems = parsed
                                showRing(parsed)
                            }
                        }
                    }
                }
        }
    }

    private fun readyClipboardImage(sha: String, path: String?): File? {
        if (path.isNullOrBlank()) return null
        val file = ClipboardFileProvider.imageFile(this, sha) ?: return null
        return file.takeIf { File(path).canonicalFile == it }
    }

    private fun copyClipboardImage(sha: String, id: String) {
        val clip = ClipData.newUri(contentResolver, "Vitral", ClipboardFileProvider.imageUri(this, sha))
        clip.description.extras = android.os.PersistableBundle().apply { putString(copyMarker, id) }
        clipboard.setPrimaryClip(clip)
        systemCopyId = id
        lastAppliedImageSha = sha
    }

    private fun sendClipboardImage(item: ClipboardItemSnapshot) {
        val sha = item.sha256 ?: return
        if (readyClipboardImage(sha, item.blobPath) == null) {
            message("请先下载原图")
            return
        }
        Core.call(this, "clipboard-promote", json("id" to item.id), background = true) { result ->
            result.onSuccess { syncClipboardInBackground() }
                .onFailure { if (alive) message("同步失败：${it.message.orEmpty()}") }
        }
        val ic = currentInputConnection
        val accepted = if (!rawKeyEditor && editorAcceptsPng(currentInputEditorInfo?.contentMimeTypes) && ic != null) {
            // An editor may advertise PNG and still reject content while its connection closes.
            runCatching {
                ic.finishComposingText()
                ic.commitContent(
                    InputContentInfo(ClipboardFileProvider.imageUri(this, sha), ClipDescription("Vitral Image", arrayOf("image/png")), null),
                    InputConnection.INPUT_CONTENT_GRANT_READ_URI_PERMISSION, null,
                )
            }.getOrDefault(false)
        } else false
        if (!accepted) {
            copyClipboardImage(sha, item.id)
            message("图片已复制，请长按输入框粘贴")
        }
        lastCommittedText = ""
        Core.call(this, "reset-commit-context")
        cancelPrediction()
        invalidateSurroundingCache()
        switch("keys")
    }

    private fun loadClipboardThumbnail(view: ImageView, item: ClipboardItemSnapshot) {
        val paths = listOfNotNull(item.thumbPath, item.blobPath).distinct()
        if (paths.isEmpty()) return
        val cacheKey = paths.joinToString("|")
        val cached = clipboardBitmaps.get(cacheKey)
        if (cached != null) {
            view.setImageBitmap(cached)
            return
        }
        val target = dp(72)
        clipboardImageLoader.execute {
            val bitmap = paths.firstNotNullOfOrNull { path -> runCatching {
                val root = noBackupFilesDir.canonicalFile
                val file = File(path).canonicalFile
                if (!file.toPath().startsWith(File(root, "clipboard-thumbs").toPath()) &&
                    !file.toPath().startsWith(File(root, "clipboard-blobs").toPath())) return@runCatching null
                val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                BitmapFactory.decodeFile(file.path, bounds)
                if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@runCatching null
                var sample = 1
                while (bounds.outWidth / sample > target * 2 || bounds.outHeight / sample > target * 2) sample *= 2
                BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample })
            }.getOrNull() }
            if (bitmap != null && !Thread.currentThread().isInterrupted) {
                clipboardBitmaps.put(cacheKey, bitmap)
                main.post { if (alive && view.isAttachedToWindow) view.setImageBitmap(bitmap) }
            }
        }
    }

    private val clipboardPendingActions = mutableSetOf<String>()

    private fun mutateClipboardPanel(command: String, args: JSONObject, key: String) {
        if (!clipboardPendingActions.add(key)) return
        val seq = ++clipboardMutationSeq
        Core.call(this, command, args, background = true) { result ->
            clipboardPendingActions.remove(key)
            result.onSuccess { syncClipboardInBackground() }.onFailure { if (alive) message(it.message.orEmpty()) }
            if (alive && active && mode == "clipboard" && seq == clipboardMutationSeq) {
                Core.call(this, "clipboard-state", background = true) { refreshed ->
                    if (alive && active && mode == "clipboard" && seq == clipboardMutationSeq) {
                        refreshed.onSuccess { value ->
                            (value as? JSONObject)?.let {
                                clipboardItems = parseClipboardRing(it)
                                showRing(clipboardItems.orEmpty())
                            }
                        }.onFailure { message(it.message.orEmpty()) }
                    }
                }
            }
        }
    }

    private fun toggleClipboardPaused() {
        if (clipboardPausePending) return
        clipboardPausePending = true
        val previous = Core.settings(this).optBoolean("clipboard_paused", false)
        val paused = !previous
        val version = Core.bumpClipboardPausedVersion()
        clipboardPaused = paused
        val settings = Core.settings(this).put("clipboard_paused", paused)
        getSharedPreferences("vitral", 0).edit().putString("settings", settings.toString()).apply()
        if (alive && active && mode == "clipboard") showRing(clipboardItems.orEmpty())
        Core.call(this, "clipboard-set-paused", json("paused" to paused), background = true) { result ->
            clipboardPausePending = false
            result.onSuccess {
                val latest = Core.settings(this)
                if (Core.clipboardPausedVersion.get() == version && latest.optBoolean("clipboard_paused", false) == paused) {
                    latest.put("clipboard_paused", paused)
                    getSharedPreferences("vitral", 0).edit().putString("settings", latest.toString()).apply()
                }
                clipboardPaused = Core.settings(this).optBoolean("clipboard_paused", false)
                if (alive && active && mode == "clipboard") showRing(clipboardItems.orEmpty())
            }
            result.onFailure {
                if (Core.clipboardPausedVersion.get() == version) {
                    Core.bumpClipboardPausedVersion()
                    val reverted = Core.settings(this).put("clipboard_paused", previous)
                    getSharedPreferences("vitral", 0).edit().putString("settings", reverted.toString()).apply()
                }
                clipboardPaused = Core.settings(this).optBoolean("clipboard_paused", false)
                if (alive) {
                    if (active && mode == "clipboard") showRing(clipboardItems.orEmpty())
                    message(it.message.orEmpty())
                }
            }
        }
    }

    private fun stopRemote() {
        val offer = remote ?: return
        main.removeCallbacks(expireRemote)
        offer.stop()
        remote = null
        remoteStatus = ""
        remoteListening = false
        microphone.cancel()
    }

    private fun sendRemote(offer: ContinuumOffer, data: JSONObject) {
        if (remote !== offer || sensitive || offline || mode != "continuum") return
        if (!offer.live) {
            switch("keys")
            return
        }
        offer.send(this, data) { result ->
            if (remote !== offer) return@send
            result.onFailure {
                message("发送失败，请检查电脑授权和网络")
                switch("keys")
            }.onSuccess {
                if (!remoteListening) remoteStatus = "已发送 · 请在电脑确认"
                candidates()
            }
        }
    }

    private fun startRemote(offer: ContinuumOffer) {
        if (remote != null || sensitive || offline || mode != "continuum" ||
            offer !== ContinuumOffer.pending || !offer.live) return
        if (offer.capability == "voice_mic" && checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            message("请先在设置中启用麦克风")
            return
        }
        remote = offer
        remoteRevision = 0
        remoteStatus = offer.name + " · " + continuumModes[offer.capability]
        main.postDelayed(expireRemote, (offer.expires - System.currentTimeMillis()).coerceAtLeast(0))
        if (offer.capability == "voice_mic") {
            remoteListening = true
            microphone.start(this, onPartial = { text ->
                if (remote === offer) {
                    remoteStatus = text
                    candidates()
                    sendRemote(offer, json("type" to "preview_text", "text" to text,
                        "stable_prefix" to "", "revision" to ++remoteRevision))
                }
            }) { result ->
                if (remote !== offer) return@start
                remoteListening = false
                result.getOrNull()?.let { reportCommit(it.action, false) }
                val text = result.getOrNull()?.transcript
                if (text.isNullOrBlank()) {
                    message(result.exceptionOrNull()?.message ?: "未检测到有效语音")
                    switch("keys")
                } else {
                    remoteStatus = text
                    candidates()
                    sendRemote(offer, json("type" to "final_offer", "text" to text,
                        "commit_id" to java.util.UUID.randomUUID().toString(), "revision" to ++remoteRevision))
                }
            }
        }
        render()
    }

    private fun showContinuum() {
        if (sensitive || offline) return
        val offer = remote
        if (offer == null) {
            val list = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
            body.addView(ScrollView(this).apply { addView(list) }, -1, -1)
            list.addView(label("扫码或粘贴一次性会话票据", highlight = true) { openSettingsRoute(ROUTE_SETTINGS_CONTINUUM) })
            call("continuum-state") { state ->
                if (!state.optBoolean("available") || !list.isAttachedToWindow || sensitive || offline) return@call
                val ticket = ContinuumOffer.pending ?: return@call
                if (ticket.live && ticket.phone == state.getString("device_id")) {
                    val name = continuumModes.getValue(ticket.capability)
                    list.addView(label("${ticket.name} · $name · 开始", highlight = true) { startRemote(ticket) })
                }
            }
            return
        }
        when (offer.capability) {
            "handwriting_pad" -> body.addView(InkView(this, true, isDarkTheme) { xs, ys, times ->
                val points = JSONArray()
                for (i in xs.indices) points.put(JSONArray().put(xs[i].toDouble()).put(ys[i].toDouble()).put(times[i]))
                sendRemote(offer, json("type" to "stroke_batch", "strokes" to points, "pen_up" to true))
            }, -1, -1)
            "draft_handoff", "clue_assist" -> {
                val clue = offer.capability == "clue_assist"
                val expected = anchor
                fun draftText() = if (sensitive || anchor != expected) null
                    else if (expected.selected) selectedText()
                    else currentInputConnection?.getTextBeforeCursor(200, 0)?.toString()
                val text = draftText()
                val kind = if (clue) "线索" else "草稿"
                val send = label("发送下方${kind}到 " + offer.name, highlight = true) {
                    if (text.isNullOrBlank() || text != draftText() || remoteRevision > 0) {
                        message("${kind}为空、已变化或已发送")
                        return@label
                    }
                    val now = System.currentTimeMillis()
                    if (clue) {
                        remoteRevision++
                        sendRemote(offer, json("type" to "clue_hint", "clue_text" to text))
                        return@label
                    }
                    sendRemote(offer, json("draft_id" to java.util.UUID.randomUUID().toString(),
                        "owner_device" to offer.phone, "revision" to ++remoteRevision, "base_revision" to 0,
                        "text" to text, "locked_spans" to JSONArray(), "language" to if (english) "en" else "zh",
                        "updated_at_ms" to now, "expires_at_ms" to offer.expires))
                }
                body.addView(send, -1, dp(42))
                body.addView(ScrollView(this).apply {
                    addView(label(text.orEmpty().ifBlank { "请先选择$kind" }, subtle = true) {}.apply { setSingleLine(false) })
                }, LinearLayout.LayoutParams(-1, 0, 1f))
            }
            "voice_mic" -> body.addView(label("无线麦克风 · 电脑确认后上屏", highlight = true) {}, -1, -1)
        }
    }

    private fun pasteFragment(value: String) {
        if (sensitive || value.isBlank() || currentInputConnection?.commitText(value, 1) != true) return
        lastCommittedText = ""
        Core.call(this, "reset-commit-context")
        cancelPrediction()
        invalidateSurroundingCache()
        if (mode != "keys") switch("keys")
    }

    private fun openQuery(retro: Boolean, initial: String = "") {
        if (sensitive) return
        query = initial
        queryChinese = false
        querySymbols = initial.startsWith("=")
        switch(if (retro) "retro" else "search")
    }

    private fun showQueryKeyboard() {
        val field = label("", subtle = true) {}.apply {
            gravity = Gravity.CENTER_VERTICAL
            setSingleLine(true)
            ellipsize = android.text.TextUtils.TruncateAt.START
        }
        queryField = field
        val header = LinearLayout(this)
        header.addView(label("返回", subtle = true) { queryKey("返回") })
        header.addView(field, LinearLayout.LayoutParams(0, -1, 1f))
        if (mode == "search" && !english) {
            val title = if (flypy) "双拼" else "拼音"
            header.addView(label(title, highlight = queryChinese) { queryKey("拼音") })
        }
        header.addView(label("清空", subtle = true) { queryKey("清空") })
        body.addView(header, LinearLayout.LayoutParams(-1, dp(34)))
        val lines = if (querySymbols) listOf("1234567890", "+-*/=().%", "_@:#,;!?") else rows
        val bottom = listOf(if (querySymbols) "ABC" else "123", "/", "=", "空格", "选区", "⌫", "完成")
        for (keys in lines.map { line -> line.map { it.toString() } } + listOf(bottom)) {
            val row = LinearLayout(this)
            for (key in keys) {
                val button = Key(this, key, false, "", ::queryKey, darkOverride = isDarkTheme,
                    role = if (key == "完成") KeyRole.ACCENT else KeyRole.PRIMARY, canScrubSpace = { false })
                row.addView(button, LinearLayout.LayoutParams(0, -1, if (key.length > 1) 1.5f else 1f))
            }
            body.addView(row, LinearLayout.LayoutParams(-1, 0, 1f))
        }
        refreshQuery()
    }

    private fun resetQueryCode() {
        if (queryCode.isNotEmpty()) Core.run(this, operation = { unpack(VitralNative.processKey(it, 27, 0, 0)) })
        queryCode = ""
        queryChoices = emptyList()
    }

    private fun chooseQueryWord(word: String) {
        resetQueryCode()
        query = (query + word).take(160)
        refreshQuery()
    }

    private fun queryKey(key: String) {
        if (!querying || sensitive) return
        if (key == "拼音") {
            resetQueryCode()
            queryChinese = !queryChinese
            render()
            return
        }
        if (queryChinese && !english && mode == "search") {
            val letter = key.singleOrNull()?.takeIf { it in 'a'..'z' }
            val back = key in listOf("⌫", "⌫-repeat") && queryCode.isNotEmpty()
            if (letter != null || back) {
                if (letter != null && queryCode.length >= 48) return
                queryCode = if (back) queryCode.dropLast(1) else queryCode + letter
                val code = queryCode
                queryChoices = emptyList()
                refreshQuery()
                // Search preedit must never be reflected to the host connection, even after a panel switch.
                val generation = inputGeneration
                Core.run(this, operation = { h ->
                    unpack(if (back) VitralNative.processKey(h, 8, 1, 0)
                        else VitralNative.processTextChar(h, letter!!.code, 0, 0))
                }) { result ->
                    if (generation != inputGeneration || sensitive || queryCode != code || code.isEmpty()) return@run
                    val items = (result.getOrNull() as? JSONObject)?.optJSONArray("candidates") ?: return@run
                    queryChoices = (0 until items.length()).mapNotNull { i ->
                        val item = items.getJSONObject(i)
                        val effect = item.optJSONObject("effect")
                        if (item.has("function_action") || (effect != null && !textEffect(effect.optString("type")))) null
                        else item.optString("text").takeIf { it.isNotEmpty() }
                    }
                    refreshQuery()
                }
                return
            }
            if (queryCode.isNotEmpty() && (key == "空格" || key == "完成")) {
                chooseQueryWord(queryChoices.firstOrNull() ?: queryCode)
                return
            }
            if (key == "清空" || key == "选区") resetQueryCode()
            else if (queryCode.isNotEmpty() && key != "返回") return
        }
        when (key) {
            "返回" -> switch(if (mode == "retro") "keys" else "clipboard")
            "完成" -> {
                if (mode == "search" && !query.startsWith("/") && !query.startsWith("=")) {
                    clipboardSearchQuery = query
                    clipboardScrollY = 0
                    switch("clipboard")
                } else refreshQuery()
            }
            "123", "ABC" -> { querySymbols = !querySymbols; render() }
            else -> {
                query = if (key == "选区") selectedText()?.take(160) ?: query else editQuery(query, key)
                refreshQuery()
            }
        }
    }

    private fun refreshQuery() {
        val rev = ++queryRevision
        typingBar.removeAllViews()
        typingScroll.scrollTo(0, 0)
        if (sensitive || !querying) return
        val retro = mode == "retro"
        queryField?.text = query.ifEmpty { if (retro) "输入读音，如 yan" else "搜索文字、/命令或 =算式" }
        if (queryCode.isNotEmpty()) {
            queryField?.text = "$query 〔$queryCode〕"
            for (word in queryChoices + queryCode) addTypingItem(label(word, highlight = true) {
                if (rev == queryRevision && !sensitive) chooseQueryWord(word)
            })
            return
        }
        val expected = anchor
        if (retro) {
            if (!expected.collapsed || query.isBlank()) {
                addTypingItem(label("请将光标放在句尾，输入要改的字音", subtle = true) {})
                return
            }
            val before = currentInputConnection?.getTextBeforeCursor(200, 0)?.toString()
            call("retroactive-query", editorArgs().put("query", query).put("text", before)) { result ->
                if (rev != queryRevision || sensitive || anchor != expected) return@call
                val targets = result.getJSONArray("targets")
                val original = result.getString("surface")
                for (i in 0 until targets.length()) {
                    val target = targets.getJSONObject(i)
                    val choices = target.getJSONArray("candidates")
                    for (j in 0 until minOf(choices.length(), 12)) {
                        val text = choices.getString(j)
                        val title = target.getString("before_preview") + "〔" + target.getString("target_text") +
                            "→" + text + "〕" + target.getString("after_preview")
                        addTypingItem(label(title, highlight = j == 0) {
                            if (rev != queryRevision || sensitive || anchor != expected) return@label
                            val ic = currentInputConnection ?: return@label
                            if (original.isEmpty() || before == null || !before.endsWith(original) ||
                                !liveCursor(ic, expected) || ic.getTextBeforeCursor(before.length, 0)?.toString() != before
                            ) {
                                message("仅预览，无法确认句尾原文")
                                return@label
                            }
                            val args = editorArgs().put("expected_revision", result.get("revision"))
                                .put("composition_id", result.get("composition_id")).put("span_id", target.get("span_id"))
                                .put("observed_editor_text", original).put("replacement", text)
                            call("retroactive-apply", args) patch@{ response ->
                                if (rev != queryRevision || sensitive || expected != anchor) return@patch
                                val patch = response.getJSONObject("patch")
                                val range = patch.getJSONArray("utf16_range")
                                val changed = response.getString("text")
                                if (patch.getString("expected_full_text") == original &&
                                    validTailPatch(original, range.getInt(0), range.getInt(1),
                                        target.getString("target_text"), text, changed) &&
                                    replaceTail(expected, original, before, changed)
                                ) {
                                    switch("keys")
                                } else message("仅预览，未能确认替换")
                            }
                        })
                    }
                }
                if (typingBar.childCount == 0) addTypingItem(label("没有匹配的字", subtle = true) {})
            }
            return
        }
        val command = query.startsWith("/") || query.startsWith("=")
        if (!command) {
            filterClipboardItems(clipboardItems.orEmpty(), query, clipboardFilterPreset).take(12).forEach { item ->
                val content = item.ocrText?.takeIf { it.contains(query, true) } ?: item.content
                if (content.isNotBlank()) addTypingItem(label(clipboardPreviewText(content, 20), subtle = true) {
                    if (queryRevision == rev) pasteFragment(content)
                })
            }
        }
        val selection = selectedText()
        val input = if (command) query else "/tpl $query"
        call("palette-query", editorArgs().put("input", input).put("selection", selection)) { result ->
            if (rev != queryRevision || sensitive || expected != anchor) return@call
            val hits = result.getJSONArray("candidates")
            for (i in 0 until minOf(24, hits.length())) {
                val hit = hits.getJSONObject(i)
                val effect = hit.getJSONObject("effect")
                addTypingItem(label(clipboardPreviewText(hit.getString("label"), 32), highlight = true) {
                    if (sensitive || rev != queryRevision || expected != anchor || selectedText() != selection) return@label
                    if (effect.optString("type") == "complete_command") {
                        query = effect.getString("command")
                        refreshQuery()
                        return@label
                    }
                    val args = editorArgs().put("idx", i).put("snapshot_revision", result.get("snapshot_revision"))
                    Core.call(this, "palette-execute", args) execute@{ response ->
                        if (sensitive || rev != queryRevision || expected != anchor || selectedText() != selection) return@execute
                        val action = response.getOrNull() as? JSONObject
                        if (action == null) {
                            message(response.exceptionOrNull()?.message.orEmpty())
                            return@execute
                        }
                        switch("keys")
                        applyAction(action)
                    }
                })
            }
            if (typingBar.childCount == 0) addTypingItem(label("没有匹配结果", subtle = true) {})
        }
    }

    private fun showRing(items: List<ClipboardItemSnapshot>) {
        val dark = isDarkTheme
        clipboardScrollView?.scrollY?.let { clipboardScrollY = it }
        val scroll = ScrollView(this)
        val list =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(6), dp(4), dp(6), dp(6))
            }
        scroll.addView(list)
        body.removeAllViews()
        body.addView(scroll, -1, -1)
        clipboardScrollView = scroll

        val headerRow =
            LinearLayout(this).apply {
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(4), dp(2), dp(2), dp(6))
            }
        headerRow.addView(
            TextView(this).apply {
                text = "共 ${items.size} 条 · 点击粘贴/发图"
                textSize = 11.5f
                setTextColor(
                    (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
                )
            },
            LinearLayout.LayoutParams(0, -2, 1f),
        )
        headerRow.addView(label(if (clipboardPaused) "恢复" else "暂停", highlight = clipboardPaused, subtle = true) {
            toggleClipboardPaused()
        })
        headerRow.addView(
            label("清空未置顶", subtle = true) {
                val seq = ++clipboardMutationSeq
                val optimistic = applyOptimisticClearUnpinned(clipboardItems.orEmpty())
                clipboardItems = optimistic
                showRing(optimistic)
                val id = editor
                Core.call(this, "clipboard-clear-unpinned") { result ->
                    if (!active || editor != id) return@call
                    result
                        .onSuccess { v ->
                            syncClipboardInBackground()
                            if (v is JSONObject && seq == clipboardMutationSeq) {
                                val parsed = parseClipboardRing(v)
                                clipboardItems = parsed
                                if (mode == "clipboard" && parsed != optimistic) {
                                    showRing(parsed)
                                }
                            }
                        }
                        .onFailure { e ->
                            message(e.message.orEmpty())
                            if (seq == clipboardMutationSeq && mode == "clipboard") {
                                call("clipboard-state") {
                                    if (mode == "clipboard" && seq == clipboardMutationSeq) {
                                        val parsed = parseClipboardRing(it)
                                        clipboardItems = parsed
                                        showRing(parsed)
                                    }
                                }
                            }
                        }
                }
            }
        )
        list.addView(headerRow)

        // Keep all presets reachable on narrow floating keyboards.
        val filterRow =
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                setPadding(dp(2), 0, dp(2), dp(6))
            }
        val presets = listOf("all" to "全部", "pinned" to "置顶", "images" to "图片", "links" to "链接", "numbers" to "数字")
        for ((presetKey, presetLabel) in presets) {
            val selected = clipboardFilterPreset == presetKey
            filterRow.addView(
                label(presetLabel, highlight = selected, subtle = !selected) {
                    clipboardFilterPreset = presetKey
                    clipboardScrollY = 0
                    showRing(items)
                }.apply {
                    setPadding(dp(10), dp(4), dp(10), dp(4))
                },
                LinearLayout.LayoutParams(-2, -2).apply { setMargins(0, 0, dp(6), 0) },
            )
        }
        list.addView(HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            addView(filterRow)
        })

        val cards = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        if (!sensitive) {
            val search = label(clipboardSearchQuery.ifBlank { "搜索剪贴板、图片文字、模板或 / 命令" }, subtle = true) {
                openQuery(false, clipboardSearchQuery)
            }.apply { contentDescription = "搜索剪贴板"; maxLines = 1; ellipsize = android.text.TextUtils.TruncateAt.END }
            list.addView(search, LinearLayout.LayoutParams(-1, dp(40)))
            val entities = LinearLayout(this)
            list.addView(HorizontalScrollView(this).apply { addView(entities) })
            call("clipboard-entities", editorArgs().put("field_kind", coreFieldKind)) { result ->
                if (!sensitive && entities.isAttachedToWindow) entityValues(result).take(8).forEach { value ->
                    entities.addView(label(clipboardPreviewText(value, 30), highlight = true) { pasteFragment(value) })
                }
            }
        }
        list.addView(cards)
        showClipboardCards(cards, items)
        val targetScrollY = clipboardScrollY
        if (targetScrollY > 0) scroll.post { scroll.scrollTo(0, targetScrollY) }
    }

    private fun showClipboardCards(list: LinearLayout, items: List<ClipboardItemSnapshot>) {
        val dark = isDarkTheme
        list.removeAllViews()
        val visibleItems = filterClipboardItems(items, clipboardSearchQuery, preset = clipboardFilterPreset)
        if (visibleItems.isEmpty()) {
            list.addView(
                TextView(this).apply {
                    text = if (items.isEmpty()) "暂无剪贴板记录，复制文本或图片后显示在此处" else "没有匹配的剪贴板记录"
                    textSize = 12.5f
                    gravity = Gravity.CENTER
                    setPadding(dp(12), dp(20), dp(12), dp(20))
                    setTextColor(
                        (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
                    )
                }
            )
            return
        }

        for (pinnedGroup in listOf(true, false)) {
            var headerAdded = false
            for (item in visibleItems) {
                val isPinned = item.pinned
                if (isPinned != pinnedGroup) continue
                if (!headerAdded) {
                    headerAdded = true
                    list.addView(
                        TextView(this).apply {
                            text = if (pinnedGroup) "置顶收藏" else "最近复制"
                            textSize = 11.5f
                            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
                            setPadding(dp(4), dp(6), dp(4), dp(4))
                            setTextColor(
                                (if (pinnedGroup) {
                                        if (dark) T.Dark.accentTextArgb else T.Light.accentTextArgb
                                    } else {
                                        if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb
                                    })
                                    .toInt()
                            )
                        }
                    )
                }

                val card =
                    LinearLayout(this).apply {
                        orientation = LinearLayout.HORIZONTAL
                        gravity = Gravity.CENTER_VERTICAL
                        setPadding(dp(11), dp(8), dp(6), dp(8))
                        background =
                            pillDrawable(
                                if (isPinned) {
                                    if (dark) 0x1AFFFFFFL else 0xF0FFFFFFL
                                } else {
                                    if (dark) 0x0EFFFFFFL else 0xC8FFFFFFL
                                },
                                12,
                                if (isPinned)
                                    (if (dark) 0x450EA5E9L else 0x350284C7L)
                                else (if (dark) 0x14FFFFFFL else 0x100F172AL),
                            )
                    }
                val content = item.content
                val codeText = item.shortcutCode
                if (item.kind == "image") {
                    val thumbnail = ImageView(this).apply {
                        scaleType = ImageView.ScaleType.CENTER_CROP
                        background = pillDrawable(if (dark) 0x20FFFFFFL else 0x180F172AL, 8)
                        clipToOutline = true
                        contentDescription = item.sourceName ?: "图片 ${item.width}×${item.height}"
                        isFocusable = true
                        setOnClickListener { sendClipboardImage(item) }
                    }
                    card.addView(thumbnail, LinearLayout.LayoutParams(dp(56), dp(56)).apply { setMargins(0, 0, dp(8), 0) })
                    loadClipboardThumbnail(thumbnail, item)
                }
                if (codeText != null && item.kind != "image") {
                    val codeBadge =
                        label(codeText, highlight = true, mono = true) {
                            currentInputConnection?.commitText(content, 1)
                            lastCommittedText = ""
                            Core.call(this, "reset-commit-context")
                            cancelPrediction()
                            invalidateSurroundingCache()
                            switch("keys")
                        }
                    if (canEditClipboardShortcut(item)) {
                        codeBadge.setOnLongClickListener {
                            startEditShortcutCode(item)
                            true
                        }
                    }
                    card.addView(
                        codeBadge,
                        LinearLayout.LayoutParams(-2, -2).apply { setMargins(0, 0, dp(8), 0) },
                    )
                }
                val textView =
                    TextView(this).apply {
                        val preview = clipboardPreviewText(content, 220)
                        text = if (item.kind == "image") {
                            val size = android.text.format.Formatter.formatShortFileSize(this@VitralIme, item.byteLen)
                            val name = item.sourceName ?: "图片 ${item.width}×${item.height}"
                            "$name\n$size · ${item.sourceDevice ?: "未知设备"}" +
                                (item.ocrText?.let { "\n${clipboardPreviewText(it, 60)}" } ?: "")
                        } else if (content.length > 220) "$preview (${content.length}字)" else preview
                        textSize = 13.5f
                        maxLines = if (item.kind == "image" && item.ocrText != null) 3 else 2
                        ellipsize = android.text.TextUtils.TruncateAt.END
                        setTextColor(
                            (if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb).toInt()
                        )
                        setOnClickListener {
                            if (item.kind == "image") {
                                sendClipboardImage(item)
                                return@setOnClickListener
                            }
                            currentInputConnection?.commitText(content, 1)
                            lastCommittedText = ""
                            Core.call(this@VitralIme, "reset-commit-context")
                            cancelPrediction()
                            invalidateSurroundingCache()
                            switch("keys")
                        }
                        if (canEditClipboardShortcut(item)) {
                            setOnLongClickListener {
                                startEditShortcutCode(item)
                                true
                            }
                        }
                    }
                card.addView(textView, LinearLayout.LayoutParams(0, -2, 1f))

                val actions = if (item.kind == "image") LinearLayout(this).apply {
                    orientation = LinearLayout.VERTICAL
                    gravity = Gravity.CENTER_HORIZONTAL
                    card.addView(this, LinearLayout.LayoutParams(-2, -2))
                } else card
                if (item.kind == "image" && readyClipboardImage(item.sha256.orEmpty(), item.blobPath) == null) {
                    actions.addView(label("下载原图", subtle = true) {
                        val sha = item.sha256 ?: return@label
                        mutateClipboardPanel("clipboard-fetch-blob", json("sha256" to sha), "fetch:$sha")
                    }.apply { textSize = 11.5f; setPadding(dp(4), dp(6), dp(4), dp(6)) })
                }
                if (item.kind != "image" && content.length >= 4) {
                    val splitBtn =
                        label("分词", subtle = true) {
                            showClipboardTokenize(content)
                        }.apply {
                            setPadding(dp(7), dp(4), dp(7), dp(4))
                            textSize = 11.5f
                            contentDescription = "分词局部取词"
                        }
                    card.addView(
                        splitBtn,
                        LinearLayout.LayoutParams(-2, -2).apply { setMargins(dp(4), 0, dp(2), 0) },
                    )
                }

                val pinBtn =
                    ImageButton(this).apply {
                        setImageResource(R.drawable.pin)
                        scaleType = ImageView.ScaleType.CENTER_INSIDE
                        setColorFilter(
                            (when {
                                    isPinned && dark -> T.Dark.accentTextArgb
                                    isPinned -> T.Light.accentPrimaryArgb
                                    dark -> T.Dark.textSecondaryArgb
                                    else -> T.Light.textSecondaryArgb
                                })
                                .toInt()
                        )
                        background =
                            if (isPinned)
                                pillDrawable(
                                    if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb,
                                    9,
                                )
                            else null
                        contentDescription = if (isPinned) "取消置顶" else "置顶"
                        setPadding(dp(6), dp(5), dp(6), dp(5))
                        setOnClickListener {
                            performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK)
                            toggleClipboardPin(item)
                        }
                    }
                actions.addView(pinBtn, LinearLayout.LayoutParams(dp(34), dp(30)))
                actions.addView(label("删除", subtle = true) {
                    mutateClipboardPanel("clipboard-delete", json("id" to item.id), "delete:${item.id}")
                }.apply { textSize = 11.5f; setPadding(dp(5), dp(6), dp(5), dp(6)) })

                val lp =
                    LinearLayout.LayoutParams(-1, -2).apply { setMargins(0, dp(3), 0, dp(3)) }
                list.addView(card, lp)
            }
        }
    }

    private fun showClipboardTokenize(content: String) {
        if (sensitive) return
        call("clipboard-entities", editorArgs().put("text", content).put("field_kind", coreFieldKind)) {
            if (!sensitive && mode == "clipboard") showFragments(clipboardFragments(content, entityValues(it)))
        }
    }

    private fun showFragments(tokens: List<String>) {
        val dark = isDarkTheme
        val picked = LinkedHashSet<Int>()
        val scroll = ScrollView(this)
        val container =
            LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(8), dp(6), dp(8), dp(8))
            }
        scroll.addView(container)
        body.removeAllViews()
        body.addView(scroll, -1, -1)

        var pasteBtn: TextView? = null
        fun updatePasteLabel() {
            pasteBtn?.text = if (picked.isEmpty()) "点击片段取词" else "粘贴选中 (${picked.size})"
        }

        val topBar =
            LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(0, 0, 0, dp(8))
            }
        topBar.addView(
            label("← 返回", subtle = true) { showRing(clipboardItems.orEmpty()) },
            LinearLayout.LayoutParams(-2, -2).apply { setMargins(0, 0, dp(6), 0) },
        )
        pasteBtn =
            label("点击片段取词", solidAccent = true) {
                val joined = tokens.filterIndexed { i, _ -> i in picked }.joinToString("")
                if (joined.isNotEmpty()) {
                    currentInputConnection?.commitText(joined, 1)
                    lastCommittedText = ""
                    Core.call(this, "reset-commit-context")
                    cancelPrediction()
                    invalidateSurroundingCache()
                    switch("keys")
                }
            }
        topBar.addView(pasteBtn, LinearLayout.LayoutParams(0, -2, 1f))
        container.addView(topBar)

        val chipRows = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        var row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
        var approxChars = 0
        for ((idx, tok) in tokens.withIndex()) {
            val weightCost = tok.length.coerceAtLeast(2) + 2
            if (approxChars > 0 && approxChars + weightCost > 18) {
                chipRows.addView(row, LinearLayout.LayoutParams(-1, -2).apply { setMargins(0, 0, 0, dp(5)) })
                row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
                approxChars = 0
            }
            lateinit var chip: TextView
            chip =
                label(tok, subtle = true) {
                    if (idx in picked) picked.remove(idx) else picked.add(idx)
                    val sel = idx in picked
                    chip.background =
                        pillDrawable(
                            if (sel) (if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb)
                            else (if (dark) T.Dark.surfaceKeyFunctionArgb else T.Light.surfaceKeyFunctionArgb),
                            10,
                            if (sel) (if (dark) T.Dark.accentTextArgb else T.Light.accentPrimaryArgb) else null,
                        )
                    chip.setTextColor(
                        (if (sel) (if (dark) T.Dark.accentTextArgb else T.Light.accentTextArgb)
                        else (if (dark) T.Dark.textPrimaryArgb else T.Light.textPrimaryArgb)).toInt()
                    )
                    updatePasteLabel()
                }.apply {
                    setPadding(dp(9), dp(5), dp(9), dp(5))
                    textSize = 13f
                }
            row.addView(chip, LinearLayout.LayoutParams(-2, -2).apply { setMargins(0, 0, dp(5), 0) })
            approxChars += weightCost
        }
        if (row.childCount > 0) {
            chipRows.addView(row, LinearLayout.LayoutParams(-1, -2))
        }
        container.addView(chipRows)
    }

    private fun showInk(r: JSONObject) {
        val dark = isDarkTheme
        lastInkResult = r
        refreshUtilityBar()
        typingBar.removeAllViews()
        typingScroll.scrollTo(0, 0)
        if (mode == "lookup") {
            val choices = r.optJSONArray("candidates") ?: return
            for (i in 0 until choices.length()) {
                val c = choices.getJSONObject(i)
                val text = c.getString("char")
                val py = c.optString("toned_pinyin")
                val code =
                    if (T.Handwriting.showXiaoheCodeInLookupMode) c.optString("xiaohe_code") else ""
                val badge = if (code.isNotEmpty()) "$text  $py · $code" else "$text  $py"
                addTypingItem(
                    label(badge, highlight = i > 0, solidAccent = i == 0) {
                        currentInputConnection?.commitText(text, 1)
                        invalidateSurroundingCache()
                        switch("lookup")
                    }
                )
            }
        } else {
            val inkComposing = r.optString("composing_text")
            if (!rawKeyEditor) currentInputConnection?.setComposingText(inkComposing, 1)
            hwComposing = inkComposing.isNotEmpty()
            val slots = r.optJSONArray("slots") ?: return
            val glowColor =
                (if (dark) T.Dark.retroactiveFixGlowArgb else T.Light.retroactiveFixGlowArgb).toInt()
            for (i in 0 until slots.length()) {
                val s = slots.getJSONObject(i)
                val choice =
                    label(s.getString("char"), highlight = true) {
                        typingBar.removeAllViews()
                        addTypingItem(label("←", subtle = true) { lastInkResult?.let { showInk(it) } })
                        val options = s.getJSONArray("top8")
                        for (j in 0 until options.length()) {
                            addTypingItem(
                                label(
                                    options.getJSONObject(j).getString("char"),
                                    solidAccent = j == 0,
                                ) {
                                    hwOverrideSlot(i, j)
                                }
                            )
                        }
                    }
                if (s.optBoolean("changed_retroactively")) {
                    choice.background =
                        pillDrawable(
                            glowColor.toLong() and 0xFFFFFFFFL,
                            T.Radius.candidateActivePillPx,
                        )
                    choice.postDelayed(
                        {
                            choice.background =
                                pillDrawable(
                                    if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb,
                                    T.Radius.candidateActivePillPx,
                                )
                        },
                        T.Handwriting.retroactiveHighlightDurationMs.toLong(),
                    )
                }
                addTypingItem(choice)
            }
        }
    }

    private fun hwOverrideSlot(slot: Int, idx: Int) {
        val gen = canvasGeneration
        call("hw-override-slot", json("slot_idx" to slot, "candidate_idx" to idx)) {
            if (gen == canvasGeneration) showInk(it)
        }
    }

    private fun refreshKeyboardCase(force: Boolean = false) {
        if (!::body.isInitialized) return
        if (
            !force &&
                lastKeyboardCaseComposing == composing &&
                lastKeyboardCaseEnglish == english &&
                lastKeyboardCaseShift == shiftState
        ) {
            return
        }
        lastKeyboardCaseComposing = composing
        lastKeyboardCaseEnglish = english
        lastKeyboardCaseShift = shiftState
        fun refresh(view: View) {
            when (view) {
                is Key -> {
                    view.onCompositionChanged(composing)
                    view.refreshCase(english, shiftState)
                }
                is AeviouKeyboard -> {
                    view.onCompositionChanged(composing)
                    view.refreshCase(shiftState)
                }
                is android.view.ViewGroup -> for (i in 0 until view.childCount) refresh(view.getChildAt(i))
            }
        }
        refresh(body)
    }

    private fun keyboard() {
        val dark = isDarkTheme

        fun roleFor(s: String): KeyRole =
            when (s) {
                "↵" -> KeyRole.ACCENT
                "123",
                "ABC",
                "符号",
                "⇧",
                "⌫",
                "⌦",
                "空格",
                "，",
                "。",
                ",",
                "." -> KeyRole.FUNCTION
                else -> KeyRole.PRIMARY
            }

        fun addKeyRow(
            keys: List<String>,
            altRow: Int = -1,
            sideSpacerWeight: Float = 0f,
            upperOverride: ((String) -> String)? = null,
            weightFn: (String) -> Float = { 1f },
        ) {
            val line = LinearLayout(this)
            body.addView(line, LinearLayout.LayoutParams(-1, 0, 1f))
            if (sideSpacerWeight > 0f) {
                line.addView(View(this), LinearLayout.LayoutParams(0, -1, sideSpacerWeight))
            }
            var letterCol = 0
            keys.forEach { s ->
                val isLetter = s.length == 1 && s[0] in 'a'..'z'
                val upper =
                    upperOverride?.invoke(s)
                        ?: if (altRow >= 0 && isLetter) alternate(altRow, letterCol++) else ""
                // Uppercase letters in Chinese mode (clean zero-descender symmetry matching prototype);
                // dynamic case in English mode following Shift / CapsLock.
                val display =
                    when {
                        s == "↵" -> enterLabel
                        isLetter && (!english || shiftState > 0) -> s.uppercase()
                        else -> s
                    }
                val spaceHint =
                    if (s == "空格") {
                        when {
                            numbers -> "空格"
                            english -> "English"
                            flypy -> "Vitral · 双拼"
                            else -> "Vitral · 全拼"
                        }
                    } else ""
                val key =
                    Key(
                        this,
                        s,
                        flypy && !english,
                        upper,
                        ::key,
                        if (s == "空格") { start -> voice(start) } else null,
                        roleFor(s),
                        displayLabel = display,
                        shiftState = if (s == "⇧") shiftState else 0,
                        spaceHint = spaceHint,
                        darkOverride = dark,
                        sublabelMode = sublabelMode,
                        isComposing = { composing },
                        canScrubSpace = { true },
                    )
                if (s == "空格") spaceKey = key
                line.addView(key, LinearLayout.LayoutParams(0, -1, weightFn(s)))
            }
            if (sideSpacerWeight > 0f) {
                line.addView(View(this), LinearLayout.LayoutParams(0, -1, sideSpacerWeight))
            }
        }

        if (numbers) {
            addKeyRow(listOf("+", "1", "2", "3", "⌫")) { if (it == "+" || it == "⌫") 1.05f else 1.25f }
            addKeyRow(listOf("-", "4", "5", "6", "⌦")) { if (it == "-" || it == "⌦") 1.05f else 1.25f }
            addKeyRow(listOf("×", "7", "8", "9", "符号")) { if (it == "×" || it == "符号") 1.05f else 1.25f }
            addKeyRow(listOf("ABC", "÷", "0", ".", "空格", "↵")) {
                when (it) {
                    "0" -> 1.20f
                    "ABC", "↵" -> 1.05f
                    "空格" -> 1.00f
                    "÷" -> 0.80f
                    else -> 0.75f
                }
            }
            return
        }

        val count = if (flypy) T.Ergonomics.flypyRows else T.Ergonomics.quanpinRows
        if (!flypy && aeviouExperimental) {
            val view =
                AeviouKeyboard(
                    this,
                    env = effectiveAeviouEnv(),
                    shiftState = shiftState,
                    leftHanded = aeviouLeftHanded,
                    darkOverride = dark,
                    onVoice = ::voice,
                    onSyllable = { syl ->
                        commitAeviouSyllable(syl)
                    },
                    onActionKey = { act -> key(act) },
                    isComposing = { composing },
                )
            aeviouView = view
            refreshAeviouContextHints()
            body.addView(view, LinearLayout.LayoutParams(-1, -1))
            return
        }
        aeviouView = null
        if (count == 5) {
            addKeyRow("1234567890".map { it.toString() })
        }
        addKeyRow(rows[0].map { it.toString() }, altRow = 0)
        addKeyRow(rows[1].map { it.toString() }, altRow = 1, sideSpacerWeight = 0.45f)
        addKeyRow(listOf("⇧") + rows[2].map { it.toString() } + listOf("⌫"), altRow = 2) { s ->
            when (s) {
                "⇧", "⌫" -> 1.45f
                else -> 1f
            }
        }
        val leftPunct =
            when {
                fieldKind == "email" && english -> "@"
                fieldKind == "uri" && english -> "/"
                english -> ","
                else -> "，"
            }
        val rightPunct = if (english) "." else "。"
        addKeyRow(
            listOf("123", leftPunct, "空格", rightPunct, "⌦", "↵"),
            upperOverride = { s ->
                when (s) {
                    "123" -> "符号"
                    "，" -> "？"
                    "。" -> "！"
                    "," -> "?"
                    "." -> if (fieldKind == "text") "!" else "-"
                    "@" -> "_"
                    "/" -> ":"
                    else -> ""
                }
            },
        ) { s ->
            when (s) {
                "空格" -> 2.65f
                "↵" -> 1.55f
                "123" -> 1.4f
                else -> 0.95f
            }
        }
    }

    private fun commitAeviouSyllable(syl: String) {
        if (syl.isEmpty()) return
        if (syl.length == 1 && (english || !AeviouKeyboard.isSyllable(syl))) {
            key(if (syl[0] == ' ') "空格" else syl)
            return
        }
        cancelPrediction()
        cancelInline()
        val ic = currentInputConnection ?: return
        vibrateKey(true)
        val effective =
            if (english && shiftState > 0) {
                if (shiftState == 1) {
                    shiftState = 0
                    refreshKeyboardCase()
                    syl.replaceFirstChar { if (it in 'a'..'z') it.uppercaseChar() else it }
                } else {
                    syl.uppercase()
                }
            } else {
                syl
            }
        if (hasDeletedUndo || holdDeletedBefore.isNotEmpty() || holdDeletedAfter.isNotEmpty() || batchDeleteStep != 0) {
            clearDeletedUndoState()
        }
        lastSpaceTapMs =
            if (english && fieldKind == "text" && !passwordEditor && effective.endsWith(" "))
                SystemClock.uptimeMillis()
            else 0L
        if (english || !AeviouKeyboard.isSyllable(effective)) {
            // Mixed-mode swipes can also produce English words or unfinished pinyin.
            if (!english && AeviouKeyboard.isIncompleteSyllable(effective)) {
                effective.forEach { key(it.toString()) }
                return
            }
            if (composing) {
                processKeyDirect(32) { applyAction(it); commitSmartText(effective) }
                return
            }
            ic.commitText(effective, 1)
            invalidateSurroundingCache()
            updateAutoCap(redraw = true)
            return
        }
        val reqEditor = editor
        val generation = inputGeneration
        pendingKeyOps += 1
        runNativeAction(
            operation = { h ->
                unpack(VitralNative.processBatchSyllables(h, JSONArray(listOf(effective)).toString())) as JSONObject
            },
            onComplete = {
                if (editor == reqEditor && generation == inputGeneration && pendingKeyOps > 0) {
                    pendingKeyOps -= 1
                }
            },
        ) { r ->
            applyAction(r)
        }
    }

    private fun vibrateKey(isLetter: Boolean) {
        val (ms, amp) = hapticParamsFor(hapticStrength, isLetter) ?: return
        vibrator?.vibrate(VibrationEffect.createOneShot(ms, amp))
    }

    private fun key(rawLabel: String) {
        if (mode != "keys" && rawLabel != "cancel-voice") return
        if (rawLabel == "⌫-hold-begin" || rawLabel == "⌦-hold-begin") {
            batchDeleteStep = 0
            holdDeletedBefore = ""
            holdDeletedAfter = ""
            return
        }
        val isRepeatDelete = rawLabel == "⌫-repeat"
        val isRepeatForwardDelete = rawLabel == "⌦-repeat"
        if (backspaceFlight.shouldDrop(isRepeatDelete)) return
        val label =
            when {
                isRepeatDelete -> "⌫"
                isRepeatForwardDelete -> "⌦"
                else -> rawLabel
            }
        cancelPrediction()
        cancelInline()
        val ic = currentInputConnection ?: return
        vibrateKey(label.length == 1 && label[0].isLetter())
        val isDeleteKey =
            label == "⌫" ||
                label == "⌦" ||
                label == "delete-word" ||
                label == "⌫-batch" ||
                label == "⌦-batch" ||
                label == "delete-before-cursor" ||
                label == "delete-after-cursor"
        if (sensitive && isDeleteKey && label != "⌫") return
        if (voiceActive && label != "cancel-voice") cancelVoice()
        if (!isDeleteKey && label != "cancel-voice") {
            if (
                hasDeletedUndo ||
                    holdDeletedBefore.isNotEmpty() ||
                    holdDeletedAfter.isNotEmpty() ||
                    batchDeleteStep != 0
            ) {
                val hadUndo = hasDeletedUndo
                clearDeletedUndoState()
                if (hadUndo) candidates()
            }
        }
        when (label) {
            "123" -> {
                numbers = true
                layoutPanel()
                render()
                return
            }
            "符号" -> {
                numbers = false
                symbolCategory = 0
                switch("symbols")
                return
            }
            "ABC" -> {
                numbers = false
                layoutPanel()
                render()
                return
            }
            "☺" -> {
                switch("emoji")
                return
            }
            "（）", "“”", "《》", "「」", "『』", "【】", "……", "——" -> {
                if (composing) {
                    processKeyDirect(
                        32,
                        onSameEditorPanelSwitched = { commitSmartText(label) },
                    ) { r ->
                        applyAction(r)
                        commitSmartText(label)
                    }
                } else {
                    commitSmartText(label)
                }
                return
            }
            "⇧" -> {
                if (!english) {
                    manualLangOverride = true
                    processKeyDirect(0, MOD_LANG_TOGGLE) {
                        applyAction(it)
                    }
                } else {
                    val now = SystemClock.uptimeMillis()
                    val previousShift = shiftState
                    shiftState =
                        when {
                            shiftState == 1 && now - lastShiftTapMs <= 340L -> 2
                            shiftState > 0 -> 0
                            else -> 1
                        }
                    manualLowercaseOverride = previousShift > 0 && shiftState == 0
                    lastShiftTapMs = now
                    refreshKeyboardCase()
                }
                return
            }
            "cancel-voice" -> {
                cancelVoice()
                return
            }
            "cursor-left",
            "cursor-right" -> {
                if (composing) {
                    processKeyDirect(if (label == "cursor-left") 0xff51 else 0xff53) {
                        applyAction(it)
                    }
                    return
                }
                sendDownUpKeyEvents(
                    if (label == "cursor-left") KeyEvent.KEYCODE_DPAD_LEFT
                    else KeyEvent.KEYCODE_DPAD_RIGHT
                )
                invalidateSurroundingCache()
                return
            }
            "⌦" -> {
                deleteForwardWithSelectionOrSingle(ic, isRepeatDelete = isRepeatForwardDelete)
                return
            }
            "delete-word" -> {
                deleteWordSafely(ic)
                return
            }
            "⌫-batch" -> {
                deleteBatchSafely(ic)
                return
            }
            "⌦-batch" -> {
                deleteForwardBatchSafely(ic)
                return
            }
            "delete-before-cursor" -> {
                deleteBeforeCursor(ic)
                return
            }
            "delete-after-cursor" -> {
                deleteAfterCursor(ic)
                return
            }
        }
        val effectiveLabel =
            if (english && shiftState > 0 && label.length == 1 && label[0] in 'a'..'z') {
                val out = label.uppercase()
                if (shiftState == 1) {
                    shiftState = 0
                    refreshKeyboardCase()
                }
                out
            } else {
                label
            }
        if (lastUndoCommitText.isNotEmpty() && effectiveLabel != "⌫") {
            clearUndoCommitAnchor()
        }
        if (effectiveLabel == "空格" || effectiveLabel == "↵") {
            manualLowercaseOverride = false
        }
        if (lastVoiceCommitted.isNotEmpty() || voiceCommitEnd >= 0) {
            clearVoiceCommitAnchor()
        }
        // English double-space -> ". " (standard mobile UX)
        if (
            effectiveLabel == "空格" &&
                english &&
                !composing &&
                fieldKind == "text" &&
                !sensitive
        ) {
            val now = SystemClock.uptimeMillis()
            if (now - lastSpaceTapMs <= 340L) {
                val before = ic.getTextBeforeCursor(3, 0)?.toString().orEmpty()
                if (
                    before.length >= 2 &&
                        before.last() == ' ' &&
                        before[before.length - 2].isLetterOrDigit()
                ) {
                    lastSpaceTapMs = 0L
                    ic.deleteSurroundingText(1, 0)
                    ic.commitText(". ", 1)
                    invalidateSurroundingCache()
                    updateAutoCap(redraw = true)
                    return
                }
            }
            lastSpaceTapMs = now
        } else {
            lastSpaceTapMs = 0L
        }
        // Stage 4B B1 contract: Backspace handles ONLY preedit, undo commit, and editor text.
        // Quick Paste lives exclusively in the Top Utility Bar with its own `×` dismiss button.
        // Direct English input stays local; Chinese uses the non-learning engine session.
        if (passwordEditor && english && !composing) {
            when (effectiveLabel) {
                "⌫" -> deleteWithSelectionOrSingle(ic, isRepeatDelete = isRepeatDelete)
                "↵" ->
                    if (!sendDefaultEditorAction(true)) sendDownUpKeyEvents(KeyEvent.KEYCODE_ENTER)
                    else Unit
                "空格" -> {
                    ic.commitText(" ", 1)
                    invalidateSurroundingCache()
                }
                else -> {
                    ic.commitText(effectiveLabel, 1)
                    invalidateSurroundingCache()
                    updateAutoCap(redraw = true)
                }
            }
            return
        }
        val code =
            when (effectiveLabel) {
                "空格" -> "space"
                "⌫" -> "BackSpace"
                "↵" -> "Return"
                else -> effectiveLabel
            }
        val startedComposing = composing
        val backspace = effectiveLabel == "⌫"
        val rawEnterCommit = startedComposing && effectiveLabel == "↵"
        // When no earlier keystrokes are in flight and we are idle, decide undo synchronously
        // BEFORE sending BackSpace to core so refusing editors or repeat-delete never desync core.
        if (backspace && !startedComposing && pendingKeyOps == 0) {
            when (
                resolveIdleBackspaceAction(
                    undoCommitEnabled = backspaceUndoCommitEnabled,
                    hasUndoCommitAnchor = lastUndoCommitText.isNotEmpty(),
                    isRepeatDelete = isRepeatDelete,
                )
            ) {
                IdleBackspaceAction.UNDO_LAST_COMMIT -> {
                    if (performUndoLastCommit(ic, allowUnsettledCursor = false)) {
                        return
                    }
                }
                IdleBackspaceAction.DELETE_EDITOR_TEXT -> {
                    if (lastUndoCommitText.isNotEmpty()) {
                        clearUndoCommitAnchor()
                        refreshUtilityBar()
                    }
                }
            }
            deleteWithSelectionOrSingle(ic, isRepeatDelete = isRepeatDelete)
            updateAutoCap(redraw = true)
            return
        }
        val reqEditor = editor
        val generation = inputGeneration
        pendingKeyOps += 1
        if (backspace) backspaceFlight.onDispatched()
        val onComplete = {
            if (editor == reqEditor && generation == inputGeneration) {
                if (pendingKeyOps > 0) pendingKeyOps -= 1
                if (backspace) backspaceFlight.onCompleted()
            }
        }
        val onResult: (JSONObject) -> Unit = { r ->
            when {
                shouldDeleteHostText(composing, startedComposing, isRepeatDelete)
                    && effectiveLabel == "⌫" -> {
                    deleteWithSelectionOrSingle(
                        ic,
                        coreAlreadyNotifiedOne = true,
                        isRepeatDelete = isRepeatDelete,
                    )
                    updateAutoCap(redraw = true)
                }
                !composing && effectiveLabel == "↵" -> {
                    if (!sendDefaultEditorAction(true)) sendDownUpKeyEvents(KeyEvent.KEYCODE_ENTER)
                    updateAutoCap(redraw = true)
                }
                else -> applyAction(r, allowUndoAnchor = !rawEnterCommit)
            }
        }
        val nativeCode = nativeKeycode(code)
        // Non-zero modifier prevents core from triggering undo on queued BackSpace when host
        // has not pre-verified & deleted the committed text synchronously.
        val keyModifiers = if (backspace) 1 else 0
        val touchHint =
            if (::body.isInitialized) {
                val isChineseLetter = !english && keyModifiers == 0 && nativeCode in 'a'.code..'z'.code
                val hint = body.consumeCommittedTouchHint(recordBias = isChineseLetter)
                if (isChineseLetter && !hint.isEmpty) hint else null
            } else {
                null
            }
        if (nativeCode >= 0) {
            processKeyDirect(
                nativeCode,
                modifiers = keyModifiers,
                touchHint = touchHint,
                literal = code.codePointCount(0, code.length) == 1,
                onComplete = onComplete,
                done = onResult,
            )
        } else {
            call("process-key", json("keycode" to code), onComplete = onComplete, done = onResult)
        }
    }

    private fun extractCollapsedCursor(ic: android.view.inputmethod.InputConnection): Int? {
        if (sensitive) return null
        val extracted = ic.getExtractedText(android.view.inputmethod.ExtractedTextRequest(), 0) ?: return null
        if (extracted.startOffset < 0 || extracted.selectionStart < 0 || extracted.selectionEnd < 0) return null
        if (extracted.selectionStart != extracted.selectionEnd) return null
        return extracted.startOffset + extracted.selectionStart
    }

    private fun recordDeletedUndo(
        ic: android.view.inputmethod.InputConnection,
        before: String,
        after: String,
        deletedBeforeLen: Int = 0,
        fallbackCursor: Int? = null,
    ) {
        if (sensitive || (before.isEmpty() && after.isEmpty())) return
        val liveCursor = extractCollapsedCursor(ic)
        val expected =
            liveCursor
                ?: fallbackCursor
                ?: if (currentSelStart >= 0 && currentSelEnd >= 0) {
                    (minOf(currentSelStart, currentSelEnd) - deletedBeforeLen).coerceAtLeast(0)
                } else {
                    -1
                }
        lastDeletedBefore = before
        lastDeletedAfter = after
        deletedUndoAnchor.record(
            expectedCursor = expected,
            currentSelStart = currentSelStart,
            currentSelEnd = currentSelEnd,
            snapshotBefore = ic.getTextBeforeCursor(32, 0)?.toString(),
            snapshotAfter = ic.getTextAfterCursor(32, 0)?.toString(),
        )
    }

    private fun verifyLiveDeletedUndoAnchor(ic: android.view.inputmethod.InputConnection): Boolean {
        if (sensitive) return false
        val extracted = ic.getExtractedText(android.view.inputmethod.ExtractedTextRequest(), 0)
        val liveSelStart =
            if (extracted != null && extracted.startOffset >= 0 && extracted.selectionStart >= 0) {
                extracted.startOffset + extracted.selectionStart
            } else {
                null
            }
        val liveSelEnd =
            if (extracted != null && extracted.startOffset >= 0 && extracted.selectionEnd >= 0) {
                extracted.startOffset + extracted.selectionEnd
            } else {
                null
            }
        val hasSelectedText = !ic.getSelectedText(0).isNullOrEmpty()
        val liveBefore = ic.getTextBeforeCursor(32, 0)?.toString()
        val liveAfter = ic.getTextAfterCursor(32, 0)?.toString()
        return deletedUndoAnchor.verifyLive(
            currentSelStart = currentSelStart,
            currentSelEnd = currentSelEnd,
            liveSelStart = liveSelStart,
            liveSelEnd = liveSelEnd,
            hasSelectedText = hasSelectedText,
            liveBefore = liveBefore,
            liveAfter = liveAfter,
        )
    }

    private fun performUndoLastCommit(
        ic: android.view.inputmethod.InputConnection,
        allowUnsettledCursor: Boolean,
    ): Boolean {
        if (sensitive || composing || pendingKeyOps > 0 || lastUndoCommitText.isEmpty()) return false
        val withinWindow = SystemClock.uptimeMillis() - lastUndoCommitAtMs <= 4500L
        val expectedEnd = lastUndoCommitEnd
        val wasAwaitingCursor = awaitingUndoCommitCursor
        val initialSelStart = currentSelStart
        val initialSelEnd = currentSelEnd
        val atCommitPos =
            expectedEnd >= 0 &&
                ((allowUnsettledCursor && wasAwaitingCursor) ||
                    (!wasAwaitingCursor &&
                        currentSelStart == expectedEnd &&
                        currentSelEnd == expectedEnd))
        val snapLen = lastUndoCommitSnapshot.length.coerceAtLeast(lastUndoCommitText.length)
        val expectedSnapshot = lastUndoCommitSnapshot
        val snapshotMatches =
            expectedSnapshot.isNotEmpty() &&
                ic.getTextBeforeCursor(snapLen, 0)?.toString() == expectedSnapshot
        val eligibleUndo =
            withinWindow &&
                atCommitPos &&
                snapshotMatches &&
                ic.getSelectedText(0).isNullOrEmpty()
        val candidateUndo = lastUndoCommitText
        clearUndoCommitAnchor()
        if (!eligibleUndo) return false
        val reqEditor = editor
        val generation = inputGeneration
        pendingKeyOps += 1
        backspaceFlight.onDispatched()
        val onComplete = {
            if (editor == reqEditor && generation == inputGeneration) {
                if (pendingKeyOps > 0) pendingKeyOps -= 1
                backspaceFlight.onCompleted()
            }
        }
        processKeyDirect(
            8,
            modifiers = 0,
            onComplete = onComplete,
        ) { r ->
            val liveIc = currentInputConnection
            val undoChars = r.optInt("undo_commit_chars", 0)
            if (!sensitive && undoChars > 0 && liveIc != null) {
                val stillAtPos =
                    (currentSelStart == expectedEnd && currentSelEnd == expectedEnd) ||
                        (allowUnsettledCursor &&
                            wasAwaitingCursor &&
                            currentSelStart == initialSelStart &&
                            currentSelEnd == initialSelEnd)
                val stillMatches =
                    stillAtPos &&
                        liveIc.getSelectedText(0).isNullOrEmpty() &&
                        liveIc.getTextBeforeCursor(snapLen, 0)?.toString() == expectedSnapshot
                val nextPre = r.optJSONObject("preedit")?.optString("text").orEmpty()
                liveIc.beginBatchEdit()
                val deleted =
                    stillMatches &&
                        nextPre.isNotEmpty() &&
                        liveIc.deleteSurroundingText(candidateUndo.length, 0)
                if (deleted) {
                    if (liveIc.setComposingText(nextPre, 1)) {
                        invalidateSurroundingCache()
                        lastCommittedText = ""
                        applyAction(r)
                        liveIc.endBatchEdit()
                    } else {
                        liveIc.commitText(candidateUndo, 1)
                        invalidateSurroundingCache()
                        liveIc.endBatchEdit()
                        processKeyDirect(27) { esc -> applyAction(esc) }
                    }
                } else {
                    liveIc.endBatchEdit()
                    processKeyDirect(27) { esc -> applyAction(esc) }
                }
            } else if (liveIc != null) {
                if (!allowUnsettledCursor) {
                    deleteWithSelectionOrSingle(liveIc, coreAlreadyNotifiedOne = true)
                    updateAutoCap(redraw = true)
                } else {
                    candidates()
                }
            }
        }
        return true
    }

    private fun deleteWithSelectionOrSingle(
        ic: android.view.inputmethod.InputConnection,
        coreAlreadyNotifiedOne: Boolean = false,
        isRepeatDelete: Boolean = false,
    ) {
        if (sensitive) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
            return
        }
        val selected = ic.getSelectedText(0)?.toString().orEmpty()
        if (selected.isNotEmpty()) {
            if (ic.commitText("", 1)) {
                invalidateSurroundingCache()
                if (!passwordEditor) {
                    if (isRepeatDelete) {
                        holdDeletedBefore = selected + holdDeletedBefore
                        recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
                    } else {
                        holdDeletedBefore = ""
                        holdDeletedAfter = ""
                        batchDeleteStep = 0
                        recordDeletedUndo(ic, selected, "")
                    }
                    val count =
                        selected.codePointCount(0, selected.length) -
                            if (coreAlreadyNotifiedOne) 1 else 0
                    if (count > 0) {
                        Core.call(this, "notify-deleted-chars", json("count" to count))
                    }
                }
                if (hasDeletedUndo) candidates()
                return
            }
        } else if (isRepeatDelete && !passwordEditor) {
            var win = 64
            var beforeStr = ic.getTextBeforeCursor(win, 0)?.toString()
            if (beforeStr != null) {
                if (beforeStr.isEmpty()) return
                while (beforeStr != null && beforeStr.length >= win && win < 65_536) {
                    val firstIdx = if (Character.isLowSurrogate(beforeStr[0])) 1 else 0
                    if (firstIdx >= beforeStr.length) break
                    val firstCp = beforeStr.codePointAt(firstIdx)
                    if (firstCp !in 0x1F1E6..0x1F1FF) break
                    win *= 4
                    beforeStr = ic.getTextBeforeCursor(win, 0)?.toString()
                }
                if (beforeStr != null) {
                    if (beforeStr.isEmpty()) return
                    if (beforeStr.length > 1 && Character.isLowSurrogate(beforeStr[0])) {
                        beforeStr = beforeStr.substring(1)
                    }
                    val bi = android.icu.text.BreakIterator.getCharacterInstance()
                    bi.setText(beforeStr)
                    val lastStart = bi.preceding(beforeStr.length).coerceAtLeast(0)
                    val slice = beforeStr.substring(lastStart)
                    if (ic.deleteSurroundingText(slice.length, 0)) {
                        invalidateSurroundingCache()
                        holdDeletedBefore = slice + holdDeletedBefore
                        val notifyCount =
                            slice.codePointCount(0, slice.length) -
                                if (coreAlreadyNotifiedOne) 1 else 0
                        if (notifyCount > 0) {
                            Core.call(this, "notify-deleted-chars", json("count" to notifyCount))
                        }
                        return
                    }
                }
            }
        }
        if (!isRepeatDelete) {
            holdDeletedBefore = ""
            holdDeletedAfter = ""
            batchDeleteStep = 0
        }
        val mayDeleteChar =
            !passwordEditor &&
                !coreAlreadyNotifiedOne &&
                ic.getTextBeforeCursor(1, 0)?.isNotEmpty() != false
        sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
        invalidateSurroundingCache()
        if (mayDeleteChar) {
            Core.call(this, "notify-deleted-chars", json("count" to 1))
        }
    }

    private fun deleteForwardWithSelectionOrSingle(
        ic: android.view.inputmethod.InputConnection,
        isRepeatDelete: Boolean = false,
    ) {
        if (composing || pendingKeyOps > 0) return
        if (lastUndoCommitText.isNotEmpty()) clearUndoCommitAnchor()
        if (lastVoiceCommitted.isNotEmpty() || voiceCommitEnd >= 0) clearVoiceCommitAnchor()
        lastSpaceTapMs = 0L
        val hadUndo = hasDeletedUndo
        if (sensitive) return
        val selected = ic.getSelectedText(0)?.toString().orEmpty()
        if (selected.isNotEmpty()) {
            if (ic.commitText("", 1)) {
                invalidateSurroundingCache()
                if (!passwordEditor) {
                    if (isRepeatDelete) {
                        holdDeletedAfter += selected
                        recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
                    } else {
                        holdDeletedBefore = ""
                        holdDeletedAfter = ""
                        batchDeleteStep = 0
                        recordDeletedUndo(ic, "", selected)
                    }
                    Core.call(
                        this,
                        "notify-deleted-chars",
                        json("count" to selected.codePointCount(0, selected.length)),
                    )
                }
                if (hasDeletedUndo && (!isRepeatDelete || !hadUndo)) candidates()
                updateAutoCap(redraw = true)
                return
            }
        } else if (isRepeatDelete && !passwordEditor) {
            var afterStr = ic.getTextAfterCursor(64, 0)?.toString()
            if (afterStr != null) {
                if (afterStr.isEmpty()) return
                if (afterStr.length > 1 && Character.isHighSurrogate(afterStr.last())) {
                    afterStr = afterStr.substring(0, afterStr.length - 1)
                }
                val bi = android.icu.text.BreakIterator.getCharacterInstance()
                bi.setText(afterStr)
                val firstEnd = bi.following(0)
                if (firstEnd != android.icu.text.BreakIterator.DONE && firstEnd > 0) {
                    val slice = afterStr.substring(0, firstEnd)
                    if (ic.deleteSurroundingText(0, slice.length)) {
                        invalidateSurroundingCache()
                        holdDeletedAfter += slice
                        Core.call(
                            this,
                            "notify-deleted-chars",
                            json("count" to slice.codePointCount(0, slice.length)),
                        )
                        updateAutoCap(redraw = true)
                        return
                    }
                }
            }
        }
        if (!isRepeatDelete) {
            holdDeletedBefore = ""
            holdDeletedAfter = ""
            batchDeleteStep = 0
        }
        val mayDeleteChar =
            !passwordEditor && ic.getTextAfterCursor(1, 0)?.isNotEmpty() != false
        sendDownUpKeyEvents(KeyEvent.KEYCODE_FORWARD_DEL)
        invalidateSurroundingCache()
        if (mayDeleteChar) {
            Core.call(this, "notify-deleted-chars", json("count" to 1))
        }
        updateAutoCap(redraw = true)
    }

    private fun deleteWordSafely(ic: android.view.inputmethod.InputConnection) {
        if (composing) {
            processKeyDirect(27) { applyAction(it) }
            return
        }
        if (sensitive) return
        val selected = ic.getSelectedText(0)?.toString().orEmpty()
        if (selected.isNotEmpty()) {
            if (ic.commitText("", 1)) {
                invalidateSurroundingCache()
                if (!passwordEditor) {
                    holdDeletedBefore = ""
                    holdDeletedAfter = ""
                    batchDeleteStep = 0
                    recordDeletedUndo(ic, selected, "")
                    Core.call(
                        this,
                        "notify-deleted-chars",
                        json("count" to selected.codePointCount(0, selected.length)),
                    )
                }
                if (hasDeletedUndo) candidates()
            }
            return
        }
        if (passwordEditor) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
            invalidateSurroundingCache()
            return
        }
        val before = ic.getTextBeforeCursor(48, 0)?.toString()
        if (before == null) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
            invalidateSurroundingCache()
            return
        }
        val (deleted, matchedLastCommit) = trailingWordDeleteSlice(before, lastCommittedText)
        if (deleted.isEmpty()) return
        if (matchedLastCommit) lastCommittedText = ""
        if (ic.deleteSurroundingText(deleted.length, 0)) {
            invalidateSurroundingCache()
            Core.call(
                this,
                "notify-deleted-chars",
                json("count" to deleted.codePointCount(0, deleted.length)),
            )
            holdDeletedBefore = ""
            holdDeletedAfter = ""
            batchDeleteStep = 0
            recordDeletedUndo(ic, deleted, "", deletedBeforeLen = deleted.length)
            candidates()
        }
    }

    private fun deleteBatchSafely(ic: android.view.inputmethod.InputConnection) {
        if (composing) return
        if (lastUndoCommitText.isNotEmpty()) clearUndoCommitAnchor()
        if (lastVoiceCommitted.isNotEmpty() || voiceCommitEnd >= 0) clearVoiceCommitAnchor()
        lastCommittedText = ""
        val step = batchDeleteStep
        if (sensitive) return
        val selected = ic.getSelectedText(0)?.toString().orEmpty()
        if (selected.isNotEmpty()) {
            if (ic.commitText("", 1)) {
                invalidateSurroundingCache()
                batchDeleteStep = step + 1
                if (!passwordEditor) {
                    holdDeletedBefore = selected + holdDeletedBefore
                    recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
                    Core.call(
                        this,
                        "notify-deleted-chars",
                        json("count" to selected.codePointCount(0, selected.length)),
                    )
                }
                candidates()
                updateAutoCap(redraw = true)
            }
            return
        }
        if (passwordEditor) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
            invalidateSurroundingCache()
            batchDeleteStep = step + 1
            return
        }
        val before = ic.getTextBeforeCursor(4096, 0)?.toString()
        if (before == null) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
            invalidateSurroundingCache()
            return
        }
        val deleted = trailingBatchDeleteSlice(before, step)
        if (deleted.isEmpty()) {
            if (!passwordEditor && (holdDeletedBefore.isNotEmpty() || holdDeletedAfter.isNotEmpty())) {
                recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
                candidates()
            }
            return
        }
        if (ic.deleteSurroundingText(deleted.length, 0)) {
            invalidateSurroundingCache()
            batchDeleteStep = step + 1
            holdDeletedBefore = deleted + holdDeletedBefore
            recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter, deletedBeforeLen = deleted.length)
            Core.call(
                this,
                "notify-deleted-chars",
                json("count" to deleted.codePointCount(0, deleted.length)),
            )
            candidates()
            updateAutoCap(redraw = true)
        }
    }

    private fun deleteForwardBatchSafely(ic: android.view.inputmethod.InputConnection) {
        if (composing || pendingKeyOps > 0) return
        if (lastUndoCommitText.isNotEmpty()) clearUndoCommitAnchor()
        if (lastVoiceCommitted.isNotEmpty() || voiceCommitEnd >= 0) clearVoiceCommitAnchor()
        lastCommittedText = ""
        val step = batchDeleteStep
        if (sensitive) return
        val selected = ic.getSelectedText(0)?.toString().orEmpty()
        if (selected.isNotEmpty()) {
            if (ic.commitText("", 1)) {
                invalidateSurroundingCache()
                batchDeleteStep = step + 1
                if (!passwordEditor) {
                    holdDeletedAfter += selected
                    recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
                    Core.call(
                        this,
                        "notify-deleted-chars",
                        json("count" to selected.codePointCount(0, selected.length)),
                    )
                }
                candidates()
                updateAutoCap(redraw = true)
            }
            return
        }
        if (passwordEditor) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_FORWARD_DEL)
            invalidateSurroundingCache()
            batchDeleteStep = step + 1
            return
        }
        val after = ic.getTextAfterCursor(4096, 0)?.toString()
        if (after == null) {
            sendDownUpKeyEvents(KeyEvent.KEYCODE_FORWARD_DEL)
            invalidateSurroundingCache()
            return
        }
        val deleted = leadingBatchDeleteSlice(after, step)
        if (deleted.isEmpty()) {
            if (!passwordEditor && (holdDeletedBefore.isNotEmpty() || holdDeletedAfter.isNotEmpty())) {
                recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
                candidates()
            }
            return
        }
        if (ic.deleteSurroundingText(0, deleted.length)) {
            invalidateSurroundingCache()
            batchDeleteStep = step + 1
            holdDeletedAfter += deleted
            recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
            Core.call(
                this,
                "notify-deleted-chars",
                json("count" to deleted.codePointCount(0, deleted.length)),
            )
            candidates()
            updateAutoCap(redraw = true)
        }
    }

    private fun deleteSideTextInChunks(
        ic: android.view.inputmethod.InputConnection,
        before: Boolean,
        capture: Boolean,
    ): Pair<String, Int> {
        if (sensitive) return "" to 0
        val chunkSize = 65_536
        val maxIterations = 4096
        val beforeChunks = if (capture && before) ArrayList<String>() else null
        val afterBuilder = if (capture && !before) StringBuilder() else null
        var deletedCodePoints = 0
        var rawChunk =
            (if (before) ic.getTextBeforeCursor(chunkSize, 0) else ic.getTextAfterCursor(chunkSize, 0))
                ?.toString()
                .orEmpty()
        var guard = 0
        while (rawChunk.isNotEmpty() && guard < maxIterations) {
            guard++
            val chunk =
                if (before && rawChunk.length == chunkSize && rawChunk.length > 1 && Character.isLowSurrogate(rawChunk[0])) {
                    rawChunk.substring(1)
                } else if (!before && rawChunk.length == chunkSize && rawChunk.length > 1 && Character.isHighSurrogate(rawChunk.last())) {
                    rawChunk.substring(0, rawChunk.length - 1)
                } else {
                    rawChunk
                }
            val ok =
                if (before) ic.deleteSurroundingText(chunk.length, 0)
                else ic.deleteSurroundingText(0, chunk.length)
            if (!ok) break
            beforeChunks?.add(chunk)
            afterBuilder?.append(chunk)
            deletedCodePoints += chunk.codePointCount(0, chunk.length)
            rawChunk =
                (if (before) ic.getTextBeforeCursor(chunkSize, 0) else ic.getTextAfterCursor(chunkSize, 0))
                    ?.toString()
                    .orEmpty()
        }
        val captured =
            when {
                beforeChunks != null -> {
                    val sb = StringBuilder()
                    for (i in beforeChunks.lastIndex downTo 0) {
                        sb.append(beforeChunks[i])
                    }
                    sb.toString()
                }
                afterBuilder != null -> afterBuilder.toString()
                else -> ""
            }
        return captured to deletedCodePoints
    }

    private fun deleteBeforeCursor(ic: android.view.inputmethod.InputConnection) {
        if (sensitive) return
        ic.finishComposingText()
        ic.beginBatchEdit()
        var deletedCount = 0
        val selected = ic.getSelectedText(0)?.toString().orEmpty()
        val deletedSelected =
            if (selected.isNotEmpty() && ic.commitText("", 1)) {
                deletedCount += selected.codePointCount(0, selected.length)
                selected
            } else {
                ""
            }
        val (capturedBefore, beforeCodePoints) =
            deleteSideTextInChunks(ic, before = true, capture = !passwordEditor)
        deletedCount += beforeCodePoints
        ic.endBatchEdit()

        val captured = if (passwordEditor) "" else capturedBefore + deletedSelected
        lastCommittedText = ""
        predictionText = ""
        predictionCandidates = emptyList()
        predictionContext = ""
        predictionContextAfter = ""
        clearUndoCommitAnchor()
        clearVoiceCommitAnchor()
        invalidateSurroundingCache()
        if (!passwordEditor && deletedCount > 0) {
            Core.call(this, "notify-deleted-chars", json("count" to deletedCount))
        }
        val applyUndo = {
            if (!passwordEditor) {
                if (captured.isNotEmpty()) {
                    holdDeletedBefore = captured + holdDeletedBefore
                }
                if (holdDeletedBefore.isNotEmpty() || holdDeletedAfter.isNotEmpty()) {
                    currentInputConnection?.let { liveIc ->
                        recordDeletedUndo(
                            liveIc,
                            holdDeletedBefore,
                            holdDeletedAfter,
                            deletedBeforeLen = capturedBefore.length,
                        )
                    }
                }
            }
            batchDeleteStep = 0
        }
        if (composing) {
            processKeyDirect(27) {
                applyAction(it)
                applyUndo()
                candidates()
            }
        } else {
            applyUndo()
            candidates()
        }
        updateAutoCap(redraw = true)
    }

    private fun deleteAfterCursor(ic: android.view.inputmethod.InputConnection) {
        if (sensitive || composing || pendingKeyOps > 0) return
        ic.finishComposingText()
        ic.beginBatchEdit()
        var deletedCount = 0
        val selected = ic.getSelectedText(0)?.toString().orEmpty()
        val deletedSelected =
            if (selected.isNotEmpty() && ic.commitText("", 1)) {
                deletedCount += selected.codePointCount(0, selected.length)
                selected
            } else {
                ""
            }
        val (capturedAfter, afterCodePoints) =
            deleteSideTextInChunks(ic, before = false, capture = !passwordEditor)
        deletedCount += afterCodePoints
        ic.endBatchEdit()

        val captured = if (passwordEditor) "" else deletedSelected + capturedAfter
        lastCommittedText = ""
        predictionText = ""
        predictionCandidates = emptyList()
        predictionContext = ""
        predictionContextAfter = ""
        clearUndoCommitAnchor()
        clearVoiceCommitAnchor()
        invalidateSurroundingCache()
        if (!passwordEditor && deletedCount > 0) {
            Core.call(this, "notify-deleted-chars", json("count" to deletedCount))
        }
        if (!passwordEditor) {
            if (captured.isNotEmpty()) {
                holdDeletedAfter += captured
            }
            if (holdDeletedBefore.isNotEmpty() || holdDeletedAfter.isNotEmpty()) {
                recordDeletedUndo(ic, holdDeletedBefore, holdDeletedAfter)
            }
        }
        batchDeleteStep = 0
        candidates()
        updateAutoCap(redraw = true)
    }

    private fun detectAeviouEnvFromContext(): AeviouEnv {
        if (sensitive) return if (english) AeviouEnv.PURE_EN else AeviouEnv.PURE_ZH
        val ic = currentInputConnection
        val before = readBeforeCursor(ic, 48)
        val after = readAfterCursor(ic)
        val sample = "$before $after"
        var cjkCount = 0
        var enWordCount = 0
        var enLetterCount = 0
        var runLen = 0
        for (ch in sample) {
            when {
                ch in '\u4E00'..'\u9FFF' -> {
                    cjkCount++
                    if (runLen >= 2) enWordCount++
                    runLen = 0
                }
                ch in 'a'..'z' || ch in 'A'..'Z' -> {
                    enLetterCount++
                    runLen++
                }
                else -> {
                    if (runLen >= 2) enWordCount++
                    runLen = 0
                }
            }
        }
        if (runLen >= 2) enWordCount++
        return when {
            cjkCount == 0 && (enWordCount >= 2 || enLetterCount >= 8) -> AeviouEnv.PURE_EN
            cjkCount >= 1 && enWordCount >= 1 -> AeviouEnv.MIXED
            cjkCount >= 3 && enWordCount == 0 -> AeviouEnv.PURE_ZH
            english -> AeviouEnv.PURE_EN
            else -> AeviouEnv.MIXED
        }
    }

    private fun effectiveAeviouEnv(): AeviouEnv {
        if (english) return AeviouEnv.PURE_EN
        return if (detectedAeviouEnv == AeviouEnv.PURE_ZH) AeviouEnv.PURE_ZH else AeviouEnv.MIXED
    }

    private fun syncAutoAeviouEnv(triggerLangSync: Boolean, forceRender: Boolean = true): Boolean {
        if (flypy || !aeviouExperimental || composing) {
            return false
        }
        val next = detectAeviouEnvFromContext()
        val prevEffective = effectiveAeviouEnv()
        detectedAeviouEnv = next
        if (!manualLangOverride) {
            val wantEnglish = next == AeviouEnv.PURE_EN
            if (triggerLangSync && wantEnglish != english) {
                processKeyDirect(0, MOD_LANG_TOGGLE) {
                    applyAction(it)
                }
                return true
            }
        }
        val nextEffective = effectiveAeviouEnv()
        if (nextEffective != prevEffective && forceRender && mode == "keys") {
            render()
            return true
        }
        return false
    }

    private fun buildEnglishContextHints(
        before: String,
        pred: String,
    ): LinkedHashMap<String, Triple<String, String, Int>> {
        val hints = LinkedHashMap<String, Triple<String, String, Int>>()
        val predWord = pred.trim().takeWhile { it in 'a'..'z' || it in 'A'..'Z' }
        if (predWord.length >= 2) {
            val init = predWord.take(1).lowercase()
            hints[init] = Triple(predWord.lowercase(), predWord, 0)
        }
        val lastWord =
            before
                .trimEnd()
                .takeLastWhile { it in 'a'..'z' || it in 'A'..'Z' }
                .lowercase()
        if (lastWord.isNotEmpty()) {
            AeviouKeyboard.ENGLISH_BIGRAM_HINTS[lastWord]?.forEach { (tok, disp) ->
                val init = tok.take(1)
                if (init.isNotEmpty() && init !in hints) {
                    hints[init] = Triple(tok, disp, hints.size)
                }
            }
        }
        return hints
    }

    private fun refreshAeviouContextHints() {
        val hintEpoch = ++aeviouHintEpoch
        val view = aeviouView ?: return
        if (sensitive) {
            view.setContextHints(emptyMap())
            return
        }
        val before = readBeforeCursor(currentInputConnection, 24)
        val pred = predictionText
        val curEnv = effectiveAeviouEnv()
        if (curEnv == AeviouEnv.PURE_EN) {
            view.setContextHints(buildEnglishContextHints(before, pred))
            return
        }
        // In MIXED mode, if the preceding word is English, surface English bigram hints immediately
        val engFallback =
            if (curEnv == AeviouEnv.MIXED) buildEnglishContextHints(before, pred)
            else LinkedHashMap()
        // Instant optimistic fallback for common Chinese chars before async core response lands
        val fallback = LinkedHashMap<String, Triple<String, String, Int>>()
        var r = 0
        before.lastOrNull()?.let { ch ->
            AeviouKeyboard.CHAR_CONTEXT_HINTS[ch]?.forEach { (syl, target) ->
                val init = syl.take(1)
                if (init.isNotEmpty() && init !in fallback) fallback[init] = Triple(syl, target, r++)
            }
        }
        if (curEnv == AeviouEnv.MIXED) {
            for ((init, v) in engFallback) {
                if (init !in fallback) fallback[init] = Triple(v.first, v.second, fallback.size)
            }
        }
        if (fallback.isNotEmpty()) {
            view.setContextHints(fallback)
        } else {
            view.setContextHints(emptyMap())
        }
        if (before.isEmpty() && pred.isEmpty()) {
            return
        }
        val gen = editor
        call(
            "context-next-hints",
            json("context_before" to before, "prediction_text" to pred),
            auxiliary = true,
        ) { resp ->
            if (!active || gen != editor || hintEpoch != aeviouHintEpoch || aeviouView !== view) return@call
            val arr = resp.optJSONArray("hints") ?: return@call
            val live = LinkedHashMap<String, Triple<String, String, Int>>()
            for (i in 0 until arr.length()) {
                val h = arr.optJSONObject(i) ?: continue
                val init = h.optString("initial")
                val syl = h.optString("syllable")
                val ch = h.optString("ch")
                if (init.isNotEmpty() && syl.isNotEmpty() && ch.isNotEmpty() && init !in live) {
                    live[init] = Triple(syl, ch, live.size)
                }
            }
            if (curEnv == AeviouEnv.MIXED) {
                for ((init, v) in engFallback) {
                    if (init !in live && live.size < 6) {
                        live[init] = Triple(v.first, v.second, live.size)
                    }
                }
            }
            if (live.isNotEmpty() || fallback.isEmpty()) {
                view.setContextHints(live)
            }
        }
    }

    private fun applyCursorDelta(ic: InputConnection, committed: String, delta: Int) {
        if (delta == 0) return
        invalidateSurroundingCache()
        if (delta < 0 && delta >= -committed.codePointCount(0, committed.length)) {
            val cursor = if (!sensitive && Build.VERSION.SDK_INT >= 31) {
                ic.getSurroundingText(1, 1, 0)?.takeIf { it.offset >= 0 && it.selectionStart == it.selectionEnd }
                    ?.let { it.offset + it.selectionStart }
            } else extractCollapsedCursor(ic)
            val moved = cursor?.let { it - committed.length + committed.offsetByCodePoints(committed.length, delta) }
            if (moved != null && moved >= 0 && ic.setSelection(moved, moved)) return
        }
        val key = if (delta < 0) KeyEvent.KEYCODE_DPAD_LEFT else KeyEvent.KEYCODE_DPAD_RIGHT
        repeat(kotlin.math.abs(delta)) { sendDownUpKeyEvents(key) }
    }

    private fun reportCommit(action: JSONObject, applied: Boolean) {
        commitReceipt(action, editor, applied)?.let { Core.call(this, "commit-receipt", it) }
    }

    private fun commitAction(ic: InputConnection?, action: JSONObject, text: String): Boolean {
        val applied = ic?.commitText(text, 1) == true
        reportCommit(action, applied)
        return applied
    }

    private fun applyAction(r: JSONObject, allowUndoAnchor: Boolean = true) {
        val ic = currentInputConnection ?: return reportCommit(r, false)
        if (r.optString("function_action") == "toggle_language") manualLangOverride = true
        val wasComposing = composing
        val clipboardCommit = r.optBoolean("clipboard_commit", false)
        executedTransform(r)?.let { transform ->
            if (composing || mode != "keys") switch("keys")
            inlineAi(transform.getString("mode"), transform.opt("instruction") as? String)
            return
        }
        val effect = r.optJSONObject("effect")
        val committed = if (!r.isNull("commit_text") && (effect == null || textEffect(effect.optString("type"))))
            r.getString("commit_text") else ""
        if (committed.isNotEmpty()) {
            val baseStart =
                if (lastComposingStart >= 0) lastComposingStart
                else if (currentSelStart >= 0 && currentSelEnd >= 0) minOf(currentSelStart, currentSelEnd)
                else -1
            if (!commitAction(ic, r, committed)) {
                message("编辑器拒绝输入")
                return
            }
            invalidateSurroundingCache()
            if (!sensitive) {
                lastCommittedText = if (clipboardCommit) "" else committed
                if (
                    allowUndoAnchor &&
                        !rawKeyEditor &&
                        !clipboardCommit &&
                        wasComposing &&
                        baseStart >= 0
                ) {
                    val snapshot = ic.getTextBeforeCursor(40, 0)?.toString().orEmpty()
                    if (snapshot.endsWith(committed)) {
                        lastUndoCommitEnd = baseStart + committed.length
                        awaitingUndoCommitCursor = true
                        lastUndoCommitText = committed
                        lastUndoCommitSnapshot = snapshot
                        lastUndoCommitAtMs = SystemClock.uptimeMillis()
                        scheduleUndoCommitExpiry()
                    } else {
                        clearUndoCommitAnchor()
                    }
                } else {
                    clearUndoCommitAnchor()
                }
            }
        }
        applyCursorDelta(ic, committed, r.optInt("cursor_delta"))
        val preObj = r.optJSONObject("preedit")
        val pre = preObj?.optString("text").orEmpty()
        preeditText = pre
        preeditCursorUtf8 =
            if (pre.isNotEmpty()) {
                preObj?.optInt("cursor_utf8", pre.toByteArray(Charsets.UTF_8).size)
                    ?: pre.toByteArray(Charsets.UTF_8).size
            } else {
                0
            }
        val chips = r.optJSONArray("clue_chips")
        clueChips =
            if (chips == null || sensitive) emptyList()
            else List(chips.length()) { chips.getJSONObject(it).getString("label") }
        dualBar.updateFromInputAction(r, sensitive, clipboardPaused)
        pasteId = dualBar.quickPaste?.id.orEmpty()
        pasteVisible = dualBar.quickPaste != null
        if (!pasteVisible) quickEntities = emptyList()
        if (!rawKeyEditor) {
            if (pre.isNotEmpty()) ic.setComposingText(displayPreedit(), 1)
            else if (composing && committed.isEmpty()) ic.setComposingText("", 1)
        }
        composing = pre.isNotEmpty()
        if (!composing && syllableSplit) {
            syllableSplit = false
            Core.call(this, "set-syllable-split", json("enabled" to false))
        }
        var needsRender = false
        if (!composing && mode == "candidates") {
            mode = "keys"
            needsRender = true
        }
        if (composing || clipboardCommit) cancelPrediction()
        else if (committed.isNotEmpty() && !passwordEditor && !rawKeyEditor) schedulePrediction("live")
        val previousEnglish = english
        english = r.optString("lang_mode") == "en"
        if (!english && shiftState != 0) shiftState = 0
        else if (english && !composing) updateAutoCap(redraw = false)
        hasPreviousPage = r.optJSONObject("page")?.optBoolean("has_prev") ?: false
        hasNextPage = r.optJSONObject("page")?.optBoolean("has_next") ?: false
        if (needsRender || english != previousEnglish) {
            render()
        } else {
            refreshKeyboardCase()
            candidates()
        }
        if (!composing && committed.isNotEmpty()) {
            if (!syncAutoAeviouEnv(triggerLangSync = true)) {
                refreshAeviouContextHints()
            }
        } else {
            refreshAeviouContextHints()
        }
        when (r.optString("function_action")) {
            "settings" -> openSettingsRoute(ROUTE_SETTINGS)
            "clipboard" -> switch("clipboard")
            "lookup" -> switch("lookup")
            "handwriting" -> switch("continuous")
            "retroactive_fix" -> openQuery(true)
            "continuum_assist" -> if (!sensitive && !offline) switch("continuum")
        }
    }

    private fun cancelVoice() {
        microphone.cancel()
        if (voiceActive) {
            voiceActive = false
            voicePartialText = ""
            refreshUtilityBar()
        }
    }

    private fun rememberVoice(start: Int, text: String, raw: String) {
        if (sensitive || text.length > 4000) return
        val snapshot = currentInputConnection?.getTextBeforeCursor(text.length + 32, 0)?.toString() ?: return
        if (!snapshot.endsWith(text)) return
        lastVoiceCommitted = text
        lastVoiceRawTranscript = raw
        lastVoiceCleaned = raw.isNotEmpty() && raw != text
        lastVoiceCommitAtMs = SystemClock.uptimeMillis()
        voiceCommitEnd = start + text.length
        voiceCommitAwaitingCursor = !anchor.collapsed || currentSelStart != voiceCommitEnd
        voiceCommitSnapshot = snapshot
        voiceCommitSeq++
        val seq = voiceCommitSeq
        main.postDelayed({
            if (seq == voiceCommitSeq) {
                clearVoiceCommitAnchor()
                refreshUtilityBar()
            }
        }, 15_000L)
    }

    private fun voice(start: Boolean, command: ((String) -> Unit)? = null) {
        if (!start) {
            microphone.stop()
            return
        }
        if (voiceActive || remote != null) return
        val ic = currentInputConnection ?: return
        val expected = anchor
        if (sensitive || composing || pendingKeyOps != 0 || !liveCursor(ic, expected)) {
            message("请在普通输入框中确认光标位置后再录音")
            return
        }
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            message("请在设置中启用麦克风")
            return
        }
        val before = ic.getTextBeforeCursor(32, 0)?.toString() ?: return
        val after = ic.getTextAfterCursor(32, 0)?.toString() ?: return
        cancelInline()
        cancelPrediction()
        voiceActive = true
        voicePartialText = ""
        if (command == null) clearVoiceCommitAnchor()
        refreshUtilityBar()
        microphone.start(this,
            onLevel = { spaceKey?.updateVoiceLevel(it) },
            onPartial = { partial ->
                if (expected == anchor && voiceActive && !sensitive) {
                    voicePartialText = partial
                    refreshUtilityBar()
                }
            },
        ) { result ->
            voiceActive = false
            voicePartialText = ""
            refreshUtilityBar()
            if (!liveCursor(ic, expected) || composing || pendingKeyOps != 0 ||
                ic.getTextBeforeCursor(32, 0)?.toString() != before ||
                ic.getTextAfterCursor(32, 0)?.toString() != after
            ) {
                result.getOrNull()?.let { reportCommit(it.action, false) }
                return@start
            }
            result.onSuccess { outcome ->
                val text = outcome.transcript
                when {
                    text.isEmpty() -> message("未检测到有效语音")
                    command != null -> { reportCommit(outcome.action, false); command(text) }
                    !commitAction(ic, outcome.action, text) -> message("编辑器拒绝语音输入")
                    else -> {
                        invalidateSurroundingCache()
                        rememberVoice(expected.start, text, outcome.rawTranscript)
                        candidates()
                        schedulePrediction("live")
                    }
                }
            }.onFailure { message(it.message.orEmpty()) }
        }
    }

    companion object {
        private const val MOD_LANG_TOGGLE = 1 shl 30
    }
}
