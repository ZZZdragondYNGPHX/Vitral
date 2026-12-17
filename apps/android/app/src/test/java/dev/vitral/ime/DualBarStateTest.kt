package dev.vitral.ime

import dev.vitral.ime.core.json
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DualBarStateTest {
    @Test
    fun utilityQuickPasteNeverEntersTypingCandidatesAndPreservesIdiomSuggestion() {
        val action =
            json(
                "preedit" to json("text" to "shisuiruwei"),
                "utility_items" to
                    JSONArray()
                        .put(
                            json(
                                "id" to "clip-42",
                                "kind" to "quick_paste",
                                "label" to "快捷粘贴",
                                "text" to "验证码 884210",
                                "dismissible" to true,
                                "action" to null,
                            )
                        ),
                "candidates" to
                    JSONArray()
                        .put(
                            json(
                                "index" to 0,
                                "text" to "食髓入味",
                                "kind" to "typing",
                                "comment" to "shi'sui'ru'wei",
                                "candidate_id" to 101L,
                                "snapshot_revision" to 9L,
                            )
                        )
                        .put(
                            json(
                                "index" to 1,
                                "text" to "食髓知味",
                                "kind" to "idiom_suggestion",
                                "comment" to "",
                                "candidate_id" to 102L,
                                "snapshot_revision" to 9L,
                            )
                        )
                        .put(
                            json(
                                "index" to 2,
                                "text" to "legacy-paste",
                                "quick_paste_id" to "clip-legacy",
                                "kind" to "typing",
                            )
                        )
                        .put(
                            json(
                                "index" to 3,
                                "text" to "设置",
                                "kind" to "function_action",
                                "function_action" to "settings",
                            )
                        )
                        .put(
                            json(
                                "index" to 4,
                                "text" to "hello",
                                "kind" to "english",
                                "candidate_id" to 105L,
                                "snapshot_revision" to 9L,
                            )
                        ),
            )

        val state = DualBarState()
        state.updateFromInputAction(action, sensitive = false, clipboardPaused = false)

        // Top Utility Bar gets Quick Paste capsule from utility_items
        val capsule = requireNotNull(state.quickPaste)
        assertEquals("clip-42", capsule.id)
        assertEquals("验证码 884210", capsule.text)
        assertTrue(capsule.dismissible)

        // Bottom Typing Candidate Bar strictly excludes quick_paste_id and function_action
        assertEquals(3, state.typingCandidates.size)
        assertEquals("食髓入味", state.typingCandidates[0].text)
        assertFalse(state.typingCandidates[0].isIdiomSuggestion)
        assertNull(formatCandidateDisplay(state.typingCandidates[0]).badgeText)

        assertEquals("食髓知味", state.typingCandidates[1].text)
        assertEquals(1, state.typingCandidates[1].index)
        assertTrue(state.typingCandidates[1].isIdiomSuggestion)
        val idiomDisplay = formatCandidateDisplay(state.typingCandidates[1])
        assertEquals("食髓知味", idiomDisplay.mainText)
        assertEquals("建议", idiomDisplay.badgeText)
        assertEquals("食髓知味（容错建议）", idiomDisplay.contentDescription)

        assertEquals("hello", state.typingCandidates[2].text)
        assertEquals(CANDIDATE_KIND_ENGLISH, state.typingCandidates[2].kind)
    }

    @Test
    fun utilityBarMutationsNeverShiftOrAlterTypingCandidates() {
        val state = DualBarState()
        val typingAction =
            json(
                "preedit" to json("text" to "nihao"),
                "candidates" to
                    JSONArray()
                        .put(json("index" to 0, "text" to "你好", "kind" to "typing", "candidate_id" to 1L, "snapshot_revision" to 3L))
                        .put(json("index" to 1, "text" to "拟好", "kind" to "typing", "candidate_id" to 2L, "snapshot_revision" to 3L)),
            )
        state.updateFromInputAction(typingAction, sensitive = false, clipboardPaused = false)
        val before = state.typingCandidates.map { it.index to it.text }

        // Remote LAN clipboard arrives while typing
        val pasteState =
            json(
                "candidate_visible" to true,
                "quick_paste" to json("id" to "lan-1", "kind" to "text", "content" to "远端复制内容"),
            )
        assertTrue(state.updateQuickPasteState(pasteState, sensitive = false, clipboardPaused = false))
        assertNotNull(state.quickPaste)

        // New staged file arrives via background auto-inbox
        val stagedResponse =
            json(
                "files" to
                    JSONArray()
                        .put(json("transfer_id" to "tx-1", "file_name" to "report.pdf", "size_bytes" to 2048L, "source" to "lan"))
            )
        assertTrue(state.updateStagedFiles(parseStagedInboxFiles(stagedResponse)))
        assertTrue(state.hasVisibleStagedBanner())

        // Dismiss both utility capsules
        state.clearQuickPaste()
        state.dismissStagedBanner()
        assertNull(state.quickPaste)
        assertFalse(state.hasVisibleStagedBanner())

        // Core invariant: bottom typing candidates and indices are completely untouched
        assertEquals(before, state.typingCandidates.map { it.index to it.text })
    }

    @Test
    fun quickPasteDismissIsIndependentFromIdleBackspace() {
        val state = DualBarState()
        val pasteState =
            json(
                "candidate_visible" to true,
                "quick_paste" to json("id" to "qp-9", "kind" to "text", "content" to "https://vitral.dev"),
            )
        state.updateQuickPasteState(pasteState, sensitive = false, clipboardPaused = false)
        assertNotNull(state.quickPaste)

        // Idle Backspace without undo anchor deletes editor text and does NOT dismiss quick paste
        assertEquals(
            IdleBackspaceAction.DELETE_EDITOR_TEXT,
            resolveIdleBackspaceAction(undoCommitEnabled = false, hasUndoCommitAnchor = false, isRepeatDelete = false),
        )
        assertEquals(
            IdleBackspaceAction.UNDO_LAST_COMMIT,
            resolveIdleBackspaceAction(undoCommitEnabled = true, hasUndoCommitAnchor = true, isRepeatDelete = false),
        )
        assertEquals(
            IdleBackspaceAction.DELETE_EDITOR_TEXT,
            resolveIdleBackspaceAction(undoCommitEnabled = true, hasUndoCommitAnchor = true, isRepeatDelete = true),
        )
        // Quick paste remains intact until explicitly dismissed via its dedicated `×` button
        assertEquals("qp-9", state.quickPaste?.id)

        state.clearQuickPaste()
        assertNull(state.quickPaste)
    }

    @Test
    fun relayTransferStatusMappingAndErrorGuard() {
        val lanReceived =
            formatRelaySendFeedback(
                Result.success(json("transfer_status" to "received", "transport" to "lan"))
            )
        assertTrue(lanReceived.success)
        assertEquals("对方已接收（局域网直连）", lanReceived.message)

        val cloudDelivered =
            formatRelaySendFeedback(
                Result.success(json("transfer_status" to "delivered", "transport" to "webdav"))
            )
        assertTrue(cloudDelivered.success)
        assertEquals("已投递云端，对方上线将自动接收", cloudDelivered.message)

        val failedWithReason =
            formatRelaySendFeedback(
                Result.success(json("transfer_status" to "failed", "error" to "校验失败"))
            )
        assertFalse(failedWithReason.success)
        assertEquals("发送失败：校验失败", failedWithReason.message)
        assertFalse(failedWithReason.message.contains("文件已发送"))

        val missingStatus = formatRelaySendFeedback(Result.success(JSONObject()))
        assertFalse(missingStatus.success)
        assertFalse(missingStatus.message.contains("文件已发送"))

        val thrownError = formatRelaySendFeedback(Result.failure(IllegalStateException("网络超时")))
        assertFalse(thrownError.success)
        assertEquals("发送失败：网络超时", thrownError.message)
        assertFalse(thrownError.message.contains("文件已发送"))
    }

    @Test
    fun relayDeviceChannelLabelsAndFastPollCadence() {
        val lanDevice = json("device_id" to "d1", "tier" to "lan", "lan_online" to true, "wan_online" to true)
        assertEquals("同网直连可用", formatRelayDeviceChannel(lanDevice).label)
        assertTrue(formatRelayDeviceChannel(lanDevice).lanAvailable)

        val wanDevice = json("device_id" to "d2", "tier" to "wan", "lan_online" to false, "wan_online" to true)
        assertEquals("云端可投递", formatRelayDeviceChannel(wanDevice).label)
        assertFalse(formatRelayDeviceChannel(wanDevice).lanAvailable)
        assertTrue(formatRelayDeviceChannel(wanDevice).wanDeliverable)

        val offlineDevice = json("device_id" to "d3", "tier" to "offline", "lan_online" to false, "wan_online" to false)
        assertEquals("离线 · 云端可投递", formatRelayDeviceChannel(offlineDevice, cloudConfigured = true).label)
        assertEquals("离线", formatRelayDeviceChannel(offlineDevice, cloudConfigured = false).label)
        assertFalse(formatRelayDeviceChannel(offlineDevice, cloudConfigured = false).wanDeliverable)

        // Stale tier=lan + localsend_url must NEVER show LAN available when lan_online == false
        val staleLanDevice =
            json(
                "device_id" to "d4",
                "tier" to "lan",
                "lan_online" to false,
                "wan_online" to false,
                "localsend_url" to "https://192.168.1.9:53317",
            )
        val staleNoCloud = formatRelayDeviceChannel(staleLanDevice, cloudConfigured = false)
        assertEquals("离线", staleNoCloud.label)
        assertFalse(staleNoCloud.lanAvailable)
        assertFalse(staleNoCloud.wanDeliverable)

        val staleWithCloud = formatRelayDeviceChannel(staleLanDevice, cloudConfigured = true)
        assertEquals("离线 · 云端可投递", staleWithCloud.label)
        assertFalse(staleWithCloud.lanAvailable)

        val staleLanWanOnline =
            json(
                "device_id" to "d5",
                "tier" to "lan",
                "lan_online" to false,
                "wan_online" to true,
                "localsend_url" to "https://192.168.1.9:53317",
            )
        val wanOnlyCloud = formatRelayDeviceChannel(staleLanWanOnline, cloudConfigured = true)
        assertEquals("云端可投递", wanOnlyCloud.label)
        assertFalse(wanOnlyCloud.lanAvailable)
        assertTrue(wanOnlyCloud.wanDeliverable)

        val wanOnlyNoCloud = formatRelayDeviceChannel(staleLanWanOnline, cloudConfigured = false)
        assertEquals("离线", wanOnlyNoCloud.label)
        assertFalse(wanOnlyNoCloud.lanAvailable)
        assertFalse(wanOnlyNoCloud.wanDeliverable)

        // Fast poll cadence: 400ms active, 3s inactive, 5s screen-off / power-save / paused, 15s pure_offline
        assertEquals(
            400L,
            computeFastPollIntervalMs(active = true, screenInteractive = true, powerSave = false, clipboardPaused = false),
        )
        assertEquals(
            3_000L,
            computeFastPollIntervalMs(active = false, screenInteractive = true, powerSave = false, clipboardPaused = false),
        )
        assertEquals(
            5_000L,
            computeFastPollIntervalMs(active = true, screenInteractive = false, powerSave = false, clipboardPaused = false),
        )
        assertEquals(
            5_000L,
            computeFastPollIntervalMs(active = true, screenInteractive = true, powerSave = true, clipboardPaused = false),
        )
        assertEquals(
            5_000L,
            computeFastPollIntervalMs(active = true, screenInteractive = true, powerSave = false, clipboardPaused = true),
        )
        assertEquals(
            FAST_CLIPBOARD_POLL_OFFLINE_MS,
            computeFastPollIntervalMs(
                active = true,
                screenInteractive = true,
                powerSave = false,
                clipboardPaused = false,
                pureOffline = true,
            ),
        )
    }

    @Test
    fun slowPollNeverAppliesStaleSnapshotDirectlyContract() {
        // On slow-lane success (online & unpaused), refresh via serialized fast lane instead of direct apply
        assertEquals(
            SlowPollClipboardAction.REFRESH_VIA_FAST_LANE,
            resolveSlowPollClipboardAction(succeeded = true, pureOffline = false, clipboardPaused = false),
        )
        // Failure, pure_offline, or paused must ignore clipboard refresh
        assertEquals(
            SlowPollClipboardAction.IGNORE,
            resolveSlowPollClipboardAction(succeeded = false, pureOffline = false, clipboardPaused = false),
        )
        assertEquals(
            SlowPollClipboardAction.IGNORE,
            resolveSlowPollClipboardAction(succeeded = true, pureOffline = true, clipboardPaused = false),
        )
        assertEquals(
            SlowPollClipboardAction.IGNORE,
            resolveSlowPollClipboardAction(succeeded = true, pureOffline = false, clipboardPaused = true),
        )
    }
}
