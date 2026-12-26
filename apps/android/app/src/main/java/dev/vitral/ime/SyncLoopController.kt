package dev.vitral.ime

import android.content.Context
import android.os.Handler
import android.os.PowerManager
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import dev.vitral.ime.filebox.FileBoxItem
import dev.vitral.ime.filebox.FileBoxNotifier
import dev.vitral.ime.filebox.parseFileBoxList
import java.util.concurrent.atomic.AtomicBoolean
import org.json.JSONObject

internal const val FAST_CLIPBOARD_POLL_ACTIVE_MS = 400L
internal const val FAST_CLIPBOARD_POLL_IDLE_MS = 3_000L
internal const val FAST_CLIPBOARD_POLL_POWERSAVE_MS = 5_000L
internal const val FAST_CLIPBOARD_POLL_OFFLINE_MS = 15_000L
internal const val HEAVY_SERVICE_POLL_INTERVAL_MS = 15_000L
internal const val SYNC_WAIT_EVENT_TIMEOUT_MS = 5_000L

internal enum class SlowPollClipboardAction {
    REFRESH_VIA_FAST_LANE,
    IGNORE,
}

/** Pure cadence calculation for the active WebDAV clipboard fast lane. */
internal fun computeFastPollIntervalMs(
    active: Boolean,
    screenInteractive: Boolean,
    powerSave: Boolean,
    clipboardPaused: Boolean,
    pureOffline: Boolean = false,
): Long =
    when {
        pureOffline -> FAST_CLIPBOARD_POLL_OFFLINE_MS
        !screenInteractive || powerSave || clipboardPaused -> FAST_CLIPBOARD_POLL_POWERSAVE_MS
        active -> FAST_CLIPBOARD_POLL_ACTIVE_MS
        else -> FAST_CLIPBOARD_POLL_IDLE_MS
    }

/**
 * Contract for heavy slow-lane (`poll-services`) completion:
 * Slow-lane results MUST NEVER be applied directly to the system clipboard because `poll-services`
 * runs on the slow background queue and can complete after newer fast-lane updates. On success
 * (when not pure-offline or clipboard-paused), trigger a serialized `quick-paste-state` read on
 * the single-threaded fast lane (`Core.callClipboardFast`).
 */
internal fun resolveSlowPollClipboardAction(
    succeeded: Boolean,
    pureOffline: Boolean,
    clipboardPaused: Boolean,
): SlowPollClipboardAction =
    if (succeeded && !pureOffline && !clipboardPaused) {
        SlowPollClipboardAction.REFRESH_VIA_FAST_LANE
    } else {
        SlowPollClipboardAction.IGNORE
    }

/**
 * Coordinates Android Stage 4B event-driven & fast/slow separated sync loops:
 * 1. Dedicated daemon thread running `sync-wait-event` (timeout 5000ms) for zero-delay LAN wakeup.
 * 2. Independent 400ms fast timer running `clipboard-poll-fast` on `Core.callClipboardFast`
 *    (backs off to 3-5s when inactive / screen-off / power-save).
 * 3. Independent 15s low-frequency timer running heavy `poll-services` (auto file inbox &
 *    device cards) on `Core`'s background service queue, never blocking the fast lane.
 */
internal class SyncLoopController(
    private val context: Context,
    private val main: Handler,
    private val isActive: () -> Boolean,
    private val isPowerSave: () -> Boolean,
    private val getClipboardRevision: () -> Int,
    private val onCheckLocalClipboard: () -> Unit,
    private val onClipboardState: (JSONObject) -> Unit,
    private val onReconcileClipboard: () -> Unit,
    private val onNewFileBoxItems: (List<FileBoxItem>) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private var eventThread: Thread? = null
    private var fastPollInFlight = false
    private var servicePollInFlight = false

    private val fastPollRunnable =
        object : Runnable {
            override fun run() {
                if (!running.get()) return
                val settings = Core.settings(context)
                val paused = settings.optBoolean("clipboard_paused", false)
                val pureOffline = settings.optBoolean("pure_offline", false)
                syncEventThreadForOffline(pureOffline)
                val activeNow = isActive()
                val interactive = isScreenInteractive()
                val powerSaveNow = isPowerSave()
                if (activeNow && !paused) {
                    onCheckLocalClipboard()
                }
                val delayMs = computeFastPollIntervalMs(activeNow, interactive, powerSaveNow, paused, pureOffline)
                if (pureOffline || paused || fastPollInFlight) {
                    main.removeCallbacks(this)
                    main.postDelayed(this, delayMs)
                    return
                }
                fastPollInFlight = true
                val revision = getClipboardRevision()
                Core.callClipboardFast(context, "clipboard-poll-fast") { result ->
                    fastPollInFlight = false
                    if (!running.get()) return@callClipboardFast
                    if (revision == getClipboardRevision()) {
                        result
                            .onSuccess { value ->
                                (value as? JSONObject)?.let(onClipboardState)
                            }
                            .onFailure { onReconcileClipboard() }
                    }
                    val nextSettings = Core.settings(context)
                    val nextDelay =
                        computeFastPollIntervalMs(
                            active = isActive(),
                            screenInteractive = isScreenInteractive(),
                            powerSave = isPowerSave(),
                            clipboardPaused = nextSettings.optBoolean("clipboard_paused", false),
                            pureOffline = nextSettings.optBoolean("pure_offline", false),
                        )
                    main.removeCallbacks(this)
                    main.postDelayed(this, nextDelay)
                }
            }
        }

    private val servicePollRunnable =
        object : Runnable {
            override fun run() {
                if (!running.get()) return
                val settings = Core.settings(context)
                val pureOffline = settings.optBoolean("pure_offline", false)
                syncEventThreadForOffline(pureOffline)
                if (pureOffline || servicePollInFlight) {
                    main.removeCallbacks(this)
                    main.postDelayed(this, HEAVY_SERVICE_POLL_INTERVAL_MS)
                    return
                }
                servicePollInFlight = true
                Core.call(context, "poll-services", background = true) { result ->
                    servicePollInFlight = false
                    if (!running.get()) return@call
                    val latestSettings = Core.settings(context)
                    if (
                        resolveSlowPollClipboardAction(
                            succeeded = result.isSuccess,
                            pureOffline = latestSettings.optBoolean("pure_offline", false),
                            clipboardPaused = latestSettings.optBoolean("clipboard_paused", false),
                        ) == SlowPollClipboardAction.REFRESH_VIA_FAST_LANE
                    ) {
                        fetchLatestClipboardState()
                    }
                    refreshFileBoxSummary()
                    main.removeCallbacks(this)
                    main.postDelayed(this, HEAVY_SERVICE_POLL_INTERVAL_MS)
                }
            }
        }

    fun start() {
        if (!running.compareAndSet(false, true)) return
        val pureOffline = Core.settings(context).optBoolean("pure_offline", false)
        syncEventThreadForOffline(pureOffline)
        main.removeCallbacks(fastPollRunnable)
        main.removeCallbacks(servicePollRunnable)
        main.post(fastPollRunnable)
        main.post(servicePollRunnable)
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        main.removeCallbacks(fastPollRunnable)
        main.removeCallbacks(servicePollRunnable)
        syncEventThreadForOffline(true)
        fastPollInFlight = false
        servicePollInFlight = false
    }

    /** Call when IME visibility, power-save, or offline mode changes to immediately switch cadence. */
    fun rescheduleFastPoll(immediate: Boolean = false) {
        if (!running.get()) return
        val settings = Core.settings(context)
        val paused = settings.optBoolean("clipboard_paused", false)
        val pureOffline = settings.optBoolean("pure_offline", false)
        syncEventThreadForOffline(pureOffline)
        main.removeCallbacks(fastPollRunnable)
        if (immediate && !pureOffline) {
            main.post(fastPollRunnable)
        } else {
            val delayMs =
                computeFastPollIntervalMs(isActive(), isScreenInteractive(), isPowerSave(), paused, pureOffline)
            main.postDelayed(fastPollRunnable, delayMs)
        }
    }

    @Synchronized
    private fun syncEventThreadForOffline(pureOffline: Boolean) {
        if (!running.get() || pureOffline) {
            eventThread?.interrupt()
            eventThread = null
            return
        }
        if (eventThread?.isAlive == true) return
        startEventListenerThread()
    }

    private fun startEventListenerThread() {
        val thread =
            Thread(
                {
                    var seq =
                        (Core.executeBlocking(context, "sync-event-seq").getOrNull() as? Number)
                            ?.toLong()
                            ?: 0L
                    while (running.get() && !Core.settings(context).optBoolean("pure_offline", false)) {
                        val waited =
                            Core.executeBlocking(
                                context,
                                "sync-wait-event",
                                json("since_seq" to seq, "timeout_ms" to SYNC_WAIT_EVENT_TIMEOUT_MS),
                            )
                        if (!running.get() || Core.settings(context).optBoolean("pure_offline", false)) break
                        val nextSeq = (waited.getOrNull() as? Number)?.toLong()
                        if (nextSeq == null) {
                            // Back off gently on error / offline so we never busy-spin.
                            try {
                                Thread.sleep(1_000L)
                            } catch (_: InterruptedException) {
                                break
                            }
                            continue
                        }
                        if (nextSeq != seq) {
                            seq = nextSeq
                            // Zero-delay wakeup: immediately pull quick-paste-state and staged files.
                            main.post {
                                if (!running.get()) return@post
                                handleInstantSyncWakeup()
                            }
                        }
                    }
                },
                "vitral-sync-wait",
            )
        thread.isDaemon = true
        eventThread = thread
        thread.start()
    }

    private fun fetchLatestClipboardState() {
        val revision = getClipboardRevision()
        Core.callClipboardFast(context, "quick-paste-state") { result ->
            if (!running.get() || revision != getClipboardRevision()) return@callClipboardFast
            result.onSuccess { value ->
                (value as? JSONObject)?.let(onClipboardState)
            }
        }
    }

    private fun handleInstantSyncWakeup() {
        fetchLatestClipboardState()
        refreshFileBoxSummary()
    }

    fun refreshFileBoxSummary() {
        if (!running.get()) return
        Core.call(context, "filebox-list", json("arrivals_only" to true), background = true) { result ->
            if (!running.get()) return@call
            result.onSuccess { value ->
                val arrivals = parseFileBoxList(value as? JSONObject)
                val newlyArrived = FileBoxNotifier.notifyArrivals(context, arrivals)
                if (newlyArrived.isNotEmpty()) {
                    onNewFileBoxItems(newlyArrived)
                }
            }
        }
    }

    private fun isScreenInteractive(): Boolean {
        val pm = context.getSystemService(PowerManager::class.java)
        return pm?.isInteractive ?: true
    }
}
