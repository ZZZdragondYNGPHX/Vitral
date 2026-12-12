package dev.vitral.ime

import dev.vitral.ime.core.json
import java.util.concurrent.atomic.AtomicBoolean
import org.json.JSONArray
import org.junit.Assert.*
import org.junit.Test

class HostContractTest {
    private fun ticket(capability: String) = json(
        "base_url" to "http://192.168.0.2:53317",
        "device_name" to "电脑",
        "grant" to json("device_id" to "phone", "device_name" to "手机",
            "paired_at_ms" to 1L, "revoked" to false, "shared_secret_hex" to "ab".repeat(32),
            "capabilities" to JSONArray().put(capability)),
        "session" to json("session_id" to "session", "target_device_id" to "pc",
            "peer_device_id" to "phone", "capability" to capability, "state" to "pending",
            "last_seq" to 0, "expires_at_ms" to System.currentTimeMillis() + 60000,
            "binding" to json("editor_id" to "desktop", "editor_epoch" to 5, "is_sensitive" to false)))

    @Test fun importsOpenResponseRenewedTicketAndBareQr() {
        for (cap in listOf("voice_mic", "handwriting_pad", "draft_handoff", "clue_assist")) {
            val packet = ticket(cap)
            for (code in listOf(packet, json("ticket" to packet),
                json("session_id" to "session", "ticket" to packet))) {
                val offer = requireNotNull(ContinuumOffer.parse(code.toString(), "phone"))
                assertEquals(cap, offer.capability)
                assertEquals("pc", offer.computer)
                assertTrue(offer.live)
                offer.stop()
                assertFalse(offer.live)
            }
        }
    }

    @Test fun rejectsWrongPhoneReusedAndOverbroadTickets() {
        val packet = ticket("voice_mic")
        assertNull(ContinuumOffer.parse(packet.toString(), "other"))
        packet.getJSONObject("session").put("last_seq", 1)
        assertNull(ContinuumOffer.parse(packet.toString(), "phone"))
        packet.getJSONObject("session").put("last_seq", 0)
        packet.getJSONObject("grant").getJSONArray("capabilities").put("draft_handoff")
        assertNull(ContinuumOffer.parse(packet.toString(), "phone"))
        assertNull(ContinuumOffer.parse(ticket("unknown").toString(), "phone"))
    }

    @Test fun verifiesAbsoluteUtf16RangeSelectionAndBothNeighbors() {
        val prefix = "前".repeat(32)
        val window = prefix + "😀字后"
        val expected = requireNotNull(selectionSnapshot(9, 35, 32, window, "😀字"))
        assertEquals(41, expected.start)
        assertEquals(44, expected.end)
        assertNotEquals(expected, selectionSnapshot(10, 32, 35, window, "😀字"))
        assertNotEquals(expected, selectionSnapshot(9, 32, 35, window.replace('前','变'), "😀字"))
        assertNotEquals(expected, selectionSnapshot(9, 32, 35, window.dropLast(1), "😀字"))
        assertNull(selectionSnapshot(-1, 32, 35, window, "😀字"))
        assertNull(selectionSnapshot(9, 32, 35, window, null))
        assertNull(selectionSnapshot(9, 32, 34, window, "😀字"))
    }

    @Test fun restoresOnlyAfterVerifiedDeletion() {
        val original = requireNotNull(selectionSnapshot(0, 1, 3, "甲😀乙", "😀"))
        for (after in listOf("甲乙", "甲丙", "丙乙")) {
            val writes = mutableListOf<String>()
            assertFalse(commitSelection(original.text, "替换", { writes.add(it); it == original.text },
                { false }, {}, { original.removedAt(selectionSnapshot(0, 1, 1, after, null)) }, { fail() }))
            assertEquals(if (after == "甲乙") listOf("替换", "😀") else listOf("替换"), writes)
        }
    }

    @Test fun fiveMinuteLimitStopsCaptureAndFinalizesWithoutCancel() {
        val capturing = AtomicBoolean(true)
        val cancelled = AtomicBoolean(false)
        assertFalse(reachedVoiceLimit(json("limit_reached" to false), capturing))
        assertTrue(capturing.get())
        assertTrue(reachedVoiceLimit(json("limit_reached" to true, "sample_count" to 0), capturing))
        assertFalse(capturing.get())
        val result = finishVoice(cancelled.get(), { fail("voiceCancel") }, { json("transcript" to "定稿") })
        assertEquals("定稿", result.getString("transcript"))
    }

    @Test fun selectionCarriesRenderedIdentityAcrossSlotReuse() {
        val item = json("index" to 2, "candidate_id" to 9007199254740991L, "snapshot_revision" to 7)
        val sent = checkedCandidate(item)
        item.put("candidate_id", 99).put("snapshot_revision", 8)
        assertEquals(2, sent.getInt("idx"))
        assertEquals(9007199254740991L, sent.getLong("candidate_id"))
        assertEquals(7L, sent.getLong("snapshot_revision"))
    }

    @Test fun receiptsPreserveStampAndNeverInventClipboardIds() {
        assertNull(commitReceipt(json("clipboard_commit" to true), 8, true))
        val action = json("commit_id" to 123, "composition_revision" to 456, "is_partial" to true)
        for (accepted in listOf(true, false)) {
            val receipt = requireNotNull(commitReceipt(action, 8, accepted))
            assertEquals(123, receipt.getInt("commit_id"))
            assertEquals(456, receipt.getInt("composition_revision"))
            assertTrue(receipt.getBoolean("is_partial"))
            assertEquals("android_ime:8", receipt.getString("editor_id"))
            assertEquals(8, receipt.getInt("editor_epoch"))
            assertEquals(if (accepted) "Applied" else "Rejected", receipt.getString("status"))
        }
    }

    @Test fun transformOnlyRunsAfterExecutionAndPreservesInstruction() {
        for (mode in listOf("custom", "fix_grammar")) {
            val instruction = "原样保留 A & B 😀"
            val effect = json("type" to "ai_transform", "mode" to mode, "instruction" to instruction)
            val key = json("candidates" to JSONArray().put(json("effect" to effect, "text" to "")))
            for (action in listOf(key, json("effect" to effect))) {
                val transform = requireNotNull(executedTransform(action))
                val args = inlineArguments(transform.getString("mode"), "原文",
                    transform.opt("instruction") as? String, "app")
                assertEquals(mode, args.getString("mode"))
                assertEquals(instruction, args.getString("custom_instruction"))
            }
            assertNull(executedTransform(key.put("preedit", json("text" to "/ai"))))
        }
    }
}
