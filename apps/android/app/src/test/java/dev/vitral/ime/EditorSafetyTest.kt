package dev.vitral.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EditorSafetyTest {
    private val writes = mutableListOf<String>()
    private var restoredCursor = false
    private var undo = false

    private fun replace(accept: Boolean = false, intact: Boolean = false,
                        removed: Boolean = false, canRestore: Boolean = true) =
        commitSelection("原文", "润色",
            commit = { writes.add(it); if (it == "润色") accept else canRestore },
            stillSelected = { intact },
            restoreCursor = { restoredCursor = true },
            removed = { removed },
            saveUndo = { undo = true },
        )

    @Test
    fun onlySuccessfulReplacementReturnsTrue() {
        assertTrue(replace(accept = true))
        assertEquals(listOf("润色"), writes)
        assertFalse(undo)
    }

    @Test
    fun rejectedReplacementPreservesIntactSelectionWithoutDuplicatingText() {
        assertFalse(replace(intact = true))
        assertEquals(listOf("润色"), writes)
        assertTrue(restoredCursor)
    }

    @Test
    fun rejectedReplacementRestoresOriginalOnlyWhenRemovalIsVerified() {
        assertFalse(replace(removed = true))
        assertEquals(listOf("润色", "原文"), writes)
        assertFalse(undo)
        writes.clear()
        assertFalse(replace())
        assertEquals(listOf("润色"), writes)
    }

    @Test
    fun rejectedRollbackKeepsUndoAvailable() {
        assertFalse(replace(removed = true, canRestore = false))
        assertTrue(undo)
    }
}
