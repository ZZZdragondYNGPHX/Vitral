package dev.vitral.ime

import dev.vitral.ime.core.json
import dev.vitral.ime.filebox.*
import dev.vitral.ime.ui.*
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

        val capsule = requireNotNull(state.quickPaste)
        assertEquals("clip-42", capsule.id)
        assertEquals("验证码 884210", capsule.text)
        assertTrue(capsule.dismissible)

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

        val pasteState =
            json(
                "candidate_visible" to true,
                "quick_paste" to json("id" to "lan-1", "kind" to "text", "content" to "远端复制内容"),
            )
        assertTrue(state.updateQuickPasteState(pasteState, sensitive = false, clipboardPaused = false))
        assertNotNull(state.quickPaste)

        val newFile =
            FileBoxItem(
                id = "a1b2c3d4",
                fileName = "report.pdf",
                sizeBytes = 2048L,
                sha256 = "0".repeat(64),
                senderDeviceId = "pc-1",
                senderDeviceName = "Workstation",
                createdAtMs = 1_700_000_000_000L,
                isOwn = false,
                localPath = null,
                localUri = null,
            )
        assertTrue(state.updateFileBoxNotice(listOf(newFile)))
        assertTrue(state.hasVisibleFileBoxNotice())

        state.clearQuickPaste()
        state.dismissFileBoxNotice()
        assertNull(state.quickPaste)
        assertFalse(state.hasVisibleFileBoxNotice())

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
        assertEquals("qp-9", state.quickPaste?.id)

        state.clearQuickPaste()
        assertNull(state.quickPaste)
    }

    @Test
    fun fastPollCadenceAndSlowPollContract() {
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

        assertEquals(
            SlowPollClipboardAction.REFRESH_VIA_FAST_LANE,
            resolveSlowPollClipboardAction(succeeded = true, pureOffline = false, clipboardPaused = false),
        )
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

    @Test
    fun fileBoxArrivalsDedupAndTerminalOutcomeAndOrphanCacheAndDeleteNotice() {
        val remoteA =
            FileBoxItem(
                id = "id_a",
                fileName = "a.pdf",
                sizeBytes = 100L,
                sha256 = "a".repeat(64),
                senderDeviceId = "pc",
                senderDeviceName = "PC",
                createdAtMs = 1000L,
                isOwn = false,
                localPath = null,
                localUri = null,
            )
        val ownItem = remoteA.copy(id = "id_own", fileName = "mine.jpg", isOwn = true, senderDeviceId = "phone")
        val remoteB = remoteA.copy(id = "id_b", fileName = "b.zip", isOwn = false)

        // Core `arrivals_only` already applies first-sync baseline; Android only deduplicates notified IDs & skips own items
        val (fresh1, ids1) = filterUnnotifiedArrivals(emptySet(), listOf(remoteA, ownItem))
        assertEquals(listOf("id_a"), fresh1.map { it.id })
        assertTrue("id_a" in ids1)
        assertFalse("id_own" in ids1)

        val (fresh2, ids2) = filterUnnotifiedArrivals(ids1, listOf(remoteA, remoteB))
        assertEquals(listOf("id_b"), fresh2.map { it.id })
        assertTrue(ids2.containsAll(setOf("id_a", "id_b")))

        val (fresh3, _) = filterUnnotifiedArrivals(ids2, listOf(remoteA, remoteB))
        assertTrue(fresh3.isEmpty())

        // H2: missing/evicted task MUST NEVER be treated as "completed"
        assertEquals("missing", resolveTerminalTransferOutcome(null))
        val completedTask =
            FileBoxTransferTask(
                taskId = "t1",
                id = "f1",
                direction = "upload",
                state = "completed",
                fileName = "ok.bin",
                bytesDone = 10L,
                bytesTotal = 10L,
                errorCode = null,
                error = null,
                localPath = null,
                localUri = null,
            )
        assertEquals("completed", resolveTerminalTransferOutcome(completedTask))
        assertEquals("failed", resolveTerminalTransferOutcome(completedTask.copy(state = "failed")))
        assertEquals("cancelled", resolveTerminalTransferOutcome(completedTask.copy(state = "cancelled")))

        // H3: cold-start orphan cache dir filter (only > 1h & not active)
        val now = 10_000_000L
        assertTrue(isOrphanUploadCacheDir("filebox-up-123", now - ORPHAN_UPLOAD_CACHE_MAX_AGE_MS, now, emptySet()))
        assertFalse(isOrphanUploadCacheDir("filebox-up-123", now - ORPHAN_UPLOAD_CACHE_MAX_AGE_MS, now, setOf("filebox-up-123")))
        assertFalse(isOrphanUploadCacheDir("filebox-up-123", now - 60_000L, now, emptySet()))
        assertFalse(isOrphanUploadCacheDir("other-dir", 0L, now, emptySet()))

        // Low-risk polish: WebDAV configured requires endpoint/webdav_url only (no username required)
        assertTrue(isWebDavConfigured(json("koofr_endpoint" to "https://dav.example.com")))
        assertTrue(isWebDavConfigured(json("webdav_url" to "http://127.0.0.1:8080/dav")))
        assertFalse(isWebDavConfigured(json("koofr_endpoint" to "   ")))

        // Low-risk polish: delete notice reflects `deleted` and `cleanup_pending` accurately
        assertTrue(formatFileBoxDeleteNotice("a.bin", deleted = false, cleanupPending = false, hasLocalCopy = false).contains("未找到"))
        assertTrue(formatFileBoxDeleteNotice("a.bin", deleted = true, cleanupPending = true, hasLocalCopy = false).contains("后台"))
        assertTrue(formatFileBoxDeleteNotice("a.bin", deleted = true, cleanupPending = true, hasLocalCopy = true).contains("本机文件保留"))
        assertTrue(formatFileBoxDeleteNotice("a.bin", deleted = true, cleanupPending = false, hasLocalCopy = true).contains("本机文件保留"))
    }

    @Test
    fun parseFileBoxListRefreshAndTasksAndCleanupGuard() {
        val listPayload =
            json(
                "files" to
                    JSONArray()
                        .put(
                            json(
                                "id" to "0123456789abcdef0123456789abcdef",
                                "file_name" to "../../secret/demo.pdf",
                                "size_bytes" to 1536L,
                                "sha256" to "b".repeat(64),
                                "sender_device_id" to "dev-linux",
                                "sender_device_name" to "Arch Laptop",
                                "created_at_ms" to 1_700_000_000_000L,
                                "is_own" to false,
                                "local_path" to JSONObject.NULL,
                                "local_uri" to "content://media/external/downloads/42",
                            )
                        )
                        .put(json("id" to "", "file_name" to "invalid")),
                "added_ids" to JSONArray().put("0123456789abcdef0123456789abcdef"),
                "removed_ids" to JSONArray(),
                "failed_count" to 1,
            )

        val refresh = parseFileBoxRefresh(listPayload)
        assertEquals(1, refresh.files.size)
        assertEquals("demo.pdf", refresh.files[0].fileName)
        assertEquals("content://media/external/downloads/42", refresh.files[0].localUri)
        assertNull(refresh.files[0].localPath)
        assertTrue(refresh.files[0].hasLocalCopy)
        assertEquals(listOf("0123456789abcdef0123456789abcdef"), refresh.addedIds)
        assertEquals(1, refresh.failedCount)
        assertEquals("1.5 KB", formatBytes(refresh.files[0].sizeBytes))
        assertEquals("8.0 GB", formatBytes(MAX_FILEBOX_FILE_BYTES))

        val tasksPayload =
            json(
                "tasks" to
                    JSONArray()
                        .put(
                            json(
                                "task_id" to "t_run",
                                "id" to "f1",
                                "direction" to "upload",
                                "state" to "running",
                                "file_name" to "big.bin",
                                "bytes_done" to 256L,
                                "bytes_total" to 1024L,
                                "error_code" to JSONObject.NULL,
                                "error" to JSONObject.NULL,
                                "local_path" to JSONObject.NULL,
                                "local_uri" to JSONObject.NULL,
                            )
                        )
                        .put(
                            json(
                                "task_id" to "t_fail",
                                "id" to "f2",
                                "direction" to "download",
                                "state" to "failed",
                                "file_name" to "bad.bin",
                                "bytes_done" to 0L,
                                "bytes_total" to 512L,
                                "error_code" to "integrity",
                                "error" to "SHA-256 校验失败",
                                "local_path" to JSONObject.NULL,
                                "local_uri" to JSONObject.NULL,
                            )
                        )
                        .put(
                            json(
                                "task_id" to "t_done",
                                "id" to "f3",
                                "direction" to "upload",
                                "state" to "completed",
                                "file_name" to "ok.txt",
                                "bytes_done" to 10L,
                                "bytes_total" to 10L,
                            )
                        ),
            )
        val tasks = parseFileBoxTransferTasks(tasksPayload)
        assertEquals(3, tasks.size)
        assertEquals(0.25f, requireNotNull(tasks[0].progressFraction), 0.0001f)
        assertEquals("integrity", tasks[1].errorCode)

        val visible = selectVisibleFileBoxTasks(tasks)
        assertEquals(listOf("t_run", "t_fail"), visible.map { it.taskId })

        val readyCleanup = findCleanupReadyFileBoxUploadIds(tasks, setOf("t_run", "t_done", "t_evicted"))
        assertFalse("t_run" in readyCleanup)
        assertEquals(setOf("t_done", "t_evicted"), readyCleanup)
    }

    @Test
    fun semanticRouteStackMappingCoversAllEntryPoints() {
        assertEquals(listOf(AppRoute.FileBox), resolveAppRouteStack(null))
        assertEquals(listOf(AppRoute.FileBox), resolveAppRouteStack(""))
        assertEquals(listOf(AppRoute.FileBox), resolveAppRouteStack(ROUTE_FILEBOX))
        assertEquals(listOf(AppRoute.Clipboard), resolveAppRouteStack(ROUTE_CLIPBOARD))
        assertEquals(listOf(AppRoute.SettingsMenu), resolveAppRouteStack(ROUTE_SETTINGS))
        assertEquals(
            listOf(AppRoute.SettingsMenu, AppRoute.ModelCenter("multimodal", "handwriting")),
            resolveAppRouteStack(ROUTE_SETTINGS_MODELS, "multimodal", "handwriting"),
        )
        assertEquals(
            listOf(AppRoute.SettingsMenu, AppRoute.Continuum),
            resolveAppRouteStack(ROUTE_SETTINGS_CONTINUUM),
        )
        assertEquals(
            listOf(AppRoute.SettingsMenu, AppRoute.SyncNetwork),
            resolveAppRouteStack(ROUTE_SETTINGS_SYNC),
        )
        assertEquals(
            listOf(AppRoute.SettingsMenu, AppRoute.ClipboardPolicy),
            resolveAppRouteStack(ROUTE_SETTINGS_CLIPBOARD_POLICY),
        )
        assertEquals(AppRoute.FileBox, topLevelRouteForTab(0))
        assertEquals(AppRoute.Clipboard, topLevelRouteForTab(1))
        assertEquals(AppRoute.SettingsMenu, topLevelRouteForTab(2))
    }
}
