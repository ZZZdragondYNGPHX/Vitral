package dev.vitral.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class KeyboardInteractionTest {
    @Test
    fun preeditBackspaceLocksUntilNextPress() {
        val hold = BackspaceHold()
        hold.begin(composing = true)
        assertTrue(hold.startedComposing)
        assertTrue(hold.allowsDelete(composing = true))
        assertFalse(hold.allowsDelete(composing = false))
        // Another finger starting new preedit must not unlock the original hold.
        assertFalse(hold.allowsDelete(composing = true))
        hold.begin(composing = false)
        assertFalse(hold.startedComposing)
        assertTrue(hold.allowsDelete(composing = false))
    }

    @Test
    fun hostBackspaceRemainsContinuous() {
        val hold = BackspaceHold()
        hold.begin(composing = false)
        repeat(100) { assertTrue(hold.allowsDelete(composing = false)) }
        assertTrue(hold.allowsDelete(composing = true))
        assertTrue(hold.allowsDelete(composing = false))
    }

    @Test
    fun backspaceFlightGateCoalescesRepeatsButKeepsDiscreteTaps() {
        val gate = BackspaceFlightGate()
        assertFalse(gate.shouldDrop(isRepeat = false))
        gate.onDispatched()
        // Rapid second discrete tap must NOT be dropped while first tap is in flight.
        assertFalse(gate.shouldDrop(isRepeat = false))
        // Auto-repeat tick IS coalesced while a delete is in flight.
        assertTrue(gate.shouldDrop(isRepeat = true))
        gate.onDispatched()
        assertEquals(2, gate.inFlight)
        gate.onCompleted()
        assertTrue(gate.shouldDrop(isRepeat = true))
        gate.onCompleted()
        assertEquals(0, gate.inFlight)
        assertFalse(gate.shouldDrop(isRepeat = true))
    }

    @Test
    fun rapidTwoTapsCrossPreeditBoundaryWhileHoldStaysStopped() {
        // Tap 1 & Tap 2 both dispatched while 1 preedit char ("a") was still composing:
        // Tap 1 callback sees composingAtCallback=true -> clears preedit, does NOT delete host.
        assertFalse(
            shouldDeleteHostText(
                composingAtCallback = true,
                startedComposingAtDispatch = true,
                isRepeat = false,
            )
        )
        // Tap 2 callback now sees composingAtCallback=false -> discrete tap deletes 1 host char!
        assertTrue(
            shouldDeleteHostText(
                composingAtCallback = false,
                startedComposingAtDispatch = true,
                isRepeat = false,
            )
        )
        // Queued repeat tick from a preedit hold sees isRepeat=true -> blocked at boundary!
        assertFalse(
            shouldDeleteHostText(
                composingAtCallback = false,
                startedComposingAtDispatch = true,
                isRepeat = true,
            )
        )
        // Normal host-text hold (startedComposingAtDispatch=false) continues deleting host text.
        assertTrue(
            shouldDeleteHostText(
                composingAtCallback = false,
                startedComposingAtDispatch = false,
                isRepeat = true,
            )
        )
    }

    @Test
    fun wordDeletePreservesSurrogatePairsAcrossCodePoints() {
        val (slice1, matched1) = trailingWordDeleteSlice("😀甲乙丙", "")
        assertFalse(matched1)
        assertEquals("😀甲乙丙", slice1)
        assertEquals(4, slice1.codePointCount(0, slice1.length))

        val (slice2, matched2) = trailingWordDeleteSlice("前😀乙丙丁", "")
        assertFalse(matched2)
        assertEquals("😀乙丙丁", slice2)
        assertFalse(Character.isLowSurrogate(slice2.first()))

        val (slice3, matched3) = trailingWordDeleteSlice("今天我们去吃饭", "我们去吃饭")
        assertTrue(matched3)
        assertEquals("我们去吃饭", slice3)
    }

    @Test
    fun completeAnnotationSeparatesSyllablesWithoutChangingCase() {
        assertEquals("si'hu'you'dian", formatPreedit("sihuyoudian", "si hu you dian"))
        assertEquals("Ni'Hao", formatPreedit("NiHao", "ni hao"))
        assertEquals("ni'hao", formatPreedit("ni'hao", "ni hao"))
        assertEquals("xi'an", formatPreedit("xian", "xi'an"))
        assertEquals("ni'hao", formatPreedit("nihao", "  ni   hao  "))
    }

    @Test
    fun incompleteOrUnreliableAnnotationKeepsRawPreedit() {
        assertEquals("nih", formatPreedit("nih", "ni hao"))
        assertEquals("nh", formatPreedit("nh", "ni hao"))
        assertEquals("nihao", formatPreedit("nihao", "ni3 hao3"))
        assertEquals("nihao", formatPreedit("nihao", "ni hao · 你好"))
        assertEquals("nihao", formatPreedit("nihao", "ni hao!"))
        assertEquals("nihao", formatPreedit("nihao", ""))
        assertEquals("nǐhǎo", formatPreedit("nǐhǎo", "ni hao"))
        assertEquals("ni2hao", formatPreedit("ni2hao", "ni hao"))
        assertEquals("", formatPreedit("", "ni hao"))
    }

    @Test
    fun preeditDisplayMapsCursorAndTapOffsetsAcrossFormattedAndCjkPreedit() {
        val d = buildPreeditDisplay("nihao", "ni hao", 2)
        assertEquals("ni'hao", d.text)
        // Byte 2 is at the boundary between "ni" and "hao"
        assertEquals(3, d.cursorIndex)
        assertEquals(0, visualTapToRawByteOffset(d, 0, hasCaret = true))
        assertEquals(1, visualTapToRawByteOffset(d, 1, hasCaret = true))
        assertEquals(2, visualTapToRawByteOffset(d, 2, hasCaret = true))
        assertEquals(3, visualTapToRawByteOffset(d, 5, hasCaret = true))
        assertEquals(5, visualTapToRawByteOffset(d, 7, hasCaret = true))

        val cjk = buildPreeditDisplay("你好wo", "", 6)
        assertEquals("你好wo", cjk.text)
        assertEquals(2, cjk.cursorIndex)
        assertEquals(3, visualTapToRawByteOffset(cjk, 1, hasCaret = true))
        assertEquals(7, visualTapToRawByteOffset(cjk, 4, hasCaret = true))
    }

    @Test
    fun spatialHitboxRescuesIllegalBorderTapWithoutOverridingLegalKeys() {
        // Quanpin: after 'q', 'o' is illegal while left neighbor 'i' is legal (qi).
        assertEquals(
            'i',
            pickSpatialHitKey(
                rawPreedit = "q",
                flypy = false,
                english = false,
                xInKey = 5f,
                keyWidth = 100f,
                primaryChar = 'o',
                leftNeighbor = 'i',
                rightNeighbor = 'p',
            ),
        )
        // Xiaohe Flypy: after 'q', 'w' (ei) is illegal while right neighbor 'e' is illegal and left 'q' (iu -> qiu) is legal!
        assertEquals(
            'q',
            pickSpatialHitKey(
                rawPreedit = "q",
                flypy = true,
                english = false,
                xInKey = 10f,
                keyWidth = 100f,
                primaryChar = 'w',
                leftNeighbor = 'q',
                rightNeighbor = 'e',
            ),
        )
        // Center tap stays on primary even if illegal; English mode never redirects.
        assertEquals(
            'o',
            pickSpatialHitKey("q", false, false, 50f, 100f, 'o', 'i', 'p'),
        )
        assertEquals(
            'o',
            pickSpatialHitKey("q", false, true, 5f, 100f, 'o', 'i', 'p'),
        )
        // When primary is already legal (after 'n', 'i' is legal), never override to neighbor 'u'.
        assertEquals(
            'i',
            pickSpatialHitKey("n", false, false, 5f, 100f, 'i', 'u', 'o'),
        )
        // Xiaohe Flypy accepts qv -> qu; tapping 'v' near 'c' must NOT rewrite legal 'v'.
        assertEquals(
            'v',
            pickSpatialHitKey("q", true, false, 5f, 100f, 'v', 'c', 'b'),
        )
    }

    @Test
    fun hapticStrengthMapsOffAndTiers() {
        assertEquals(null, hapticParamsFor("off", true))
        val light = hapticParamsFor("light", true)!!
        val strong = hapticParamsFor("strong", true)!!
        assertTrue(strong.first > light.first)
        assertTrue(strong.second > light.second)
    }

    @Test
    fun spatial2dTouchHintCapturesEightNeighborhoodAndPersonalThumbBias() {
        val w = 100f
        val h = 120f
        val keys =
            listOf(
                SpatialKeyCenter('r', 350f, 60f, w, h),
                SpatialKeyCenter('t', 450f, 60f, w, h),
                SpatialKeyCenter('f', 375f, 180f, w, h),
                SpatialKeyCenter('g', 475f, 180f, w, h),
                SpatialKeyCenter('h', 575f, 180f, w, h),
                SpatialKeyCenter('v', 425f, 300f, w, h),
                SpatialKeyCenter('b', 525f, 300f, w, h),
            )
        val primaryG = keys.first { it.ch == 'g' }
        // Clean dead-center tap must not spray bogus neighbor wildcards (even with vertically aligned keys).
        val withVertical = keys + SpatialKeyCenter('b', primaryG.cx, primaryG.cy + h, w, h)
        val center = computeSpatialTouchHint(primaryG.cx, primaryG.cy, primaryG, withVertical)
        assertTrue(center.isEmpty)
        // Tap near top-left corner of 'g' -> vertical/diagonal neighbors 't' and 'f' rank ahead of 'h'.
        val topLeft = computeSpatialTouchHint(432f, 128f, primaryG, keys)
        assertEquals('t'.code, topLeft.alt1Char)
        assertEquals('f'.code, topLeft.alt2Char)
        assertTrue(topLeft.alt1Penalty > 0f && topLeft.alt1Penalty < topLeft.alt2Penalty)

        // Personal thumb bias shifts effective tap back toward center; EMA stays clamped within 0.25 * size.
        val estimator = ThumbBiasEstimator()
        repeat(40) { estimator.observe(38f, -40f, w, h) }
        assertTrue(estimator.biasX in 18f..25f)
        assertTrue(estimator.biasY in -30f..-20f)
        // Wild outlier outside 0.45 * size and non-finite inputs must not move or poison bias.
        val prevX = estimator.biasX
        val prevY = estimator.biasY
        estimator.observe(-90f, 90f, w, h)
        estimator.observe(Float.NaN, 0f, w, h)
        estimator.observe(0f, Float.POSITIVE_INFINITY, w, h)
        assertEquals(prevX, estimator.biasX)
        assertEquals(prevY, estimator.biasY)
    }

    @Test
    fun batchHoldDurationIsOnePointFiveSeconds() {
        assertEquals(1500L, HOLD_BATCH_MS)
        assertEquals(300L, BATCH_DELETE_INTERVAL_MS)
        assertEquals(1500L, Key.BATCH_HOLD_MS)
        assertEquals(1500L, AeviouKeyboard.BATCH_HOLD_MS)
    }

    @Test
    fun batchDeleteSliceDeletesSentencesThenUpgradesToParagraphsAndPreservesEmoji() {
        // Sentence-end punctuation (Chinese & English) for first 3 jumps (batchStep 0..2)
        assertEquals("第二句。", trailingBatchDeleteSlice("第一句。第二句。", batchStep = 0))
        assertEquals("第二句！", trailingBatchDeleteSlice("第一句？第二句！", batchStep = 1))
        assertEquals("分句；", trailingBatchDeleteSlice("前文；分句；", batchStep = 2))
        assertEquals(" World!", trailingBatchDeleteSlice("Hello? World!", batchStep = 0))
        assertEquals(" second;", trailingBatchDeleteSlice("first. second;", batchStep = 1))

        // Consecutive punctuation & trailing whitespace are consumed together with the sentence
        assertEquals("第二句！！！   ", trailingBatchDeleteSlice("第一句。第二句！！！   ", batchStep = 0))
        assertEquals(" World...  ", trailingBatchDeleteSlice("Hello? World...  ", batchStep = 1))

        // Newline acts as sentence boundary too, and trailing newline deletes the preceding sentence cleanly
        assertEquals("第二句。", trailingBatchDeleteSlice("第一句。\n第二句。", batchStep = 0))
        assertEquals("第一句。\n", trailingBatchDeleteSlice("第一句。\n", batchStep = 1))

        // 4th jump onward (batchStep >= 3) upgrades to paragraph deletion across sentence punctuation
        assertEquals(
            "第三句。第四句！",
            trailingBatchDeleteSlice("第一句。第二句。\n第三句。第四句！", batchStep = 3),
        )
        assertEquals(
            "第一句。第二句。\n",
            trailingBatchDeleteSlice("第一句。第二句。\n", batchStep = 4),
        )

        // Caps at 400 code points without splitting UTF-16 surrogate pairs (Emoji)
        val emojis = "😀".repeat(500)
        val emojiSlice = trailingBatchDeleteSlice(emojis, batchStep = 0)
        assertEquals(400, emojiSlice.codePointCount(0, emojiSlice.length))
        assertEquals(800, emojiSlice.length)
        assertFalse(Character.isLowSurrogate(emojiSlice.first()))

        val boundaryEmoji = "x😀" + "a".repeat(399)
        val boundarySlice = trailingBatchDeleteSlice(boundaryEmoji, batchStep = 0)
        assertEquals(400, boundarySlice.codePointCount(0, boundarySlice.length))
        assertTrue(boundarySlice.startsWith("😀"))
        assertFalse(Character.isLowSurrogate(boundarySlice.first()))

        val leaveEmojiIntact = "😀" + "a".repeat(400)
        val asciiSlice = trailingBatchDeleteSlice(leaveEmojiIntact, batchStep = 0)
        assertEquals("a".repeat(400), asciiSlice)
    }

    @Test
    fun forwardBatchDeleteSliceDeletesSentencesThenParagraphsAndPreservesEmoji() {
        // Empty and whitespace-only strings
        assertEquals("", leadingBatchDeleteSlice("", batchStep = 0))
        assertEquals("", leadingBatchDeleteSlice("", batchStep = 3))
        assertEquals("   ", leadingBatchDeleteSlice("   ", batchStep = 0))

        // First 3 steps (batchStep 0..2) delete by sentence
        assertEquals("第一句。", leadingBatchDeleteSlice("第一句。第二句。", batchStep = 0))
        assertEquals("第一句？", leadingBatchDeleteSlice("第一句？第二句！", batchStep = 1))
        assertEquals("前文；", leadingBatchDeleteSlice("前文；分句；", batchStep = 2))
        assertEquals("Hello? ", leadingBatchDeleteSlice("Hello? World!", batchStep = 0))
        assertEquals("first. ", leadingBatchDeleteSlice("first. second;", batchStep = 1))

        // Consecutive punctuation & trailing horizontal spaces are consumed with the sentence
        assertEquals("第一句！！！   ", leadingBatchDeleteSlice("第一句！！！   第二句。", batchStep = 0))
        assertEquals("Hello...  ", leadingBatchDeleteSlice("Hello...  World!", batchStep = 2))

        // Newlines terminate sentences/paragraphs cleanly without leaving orphaned blank lines
        assertEquals("第一句。\n", leadingBatchDeleteSlice("第一句。\n第二句。", batchStep = 0))
        assertEquals("第一行\r\n", leadingBatchDeleteSlice("第一行\r\n第二行", batchStep = 1))
        assertEquals("\n第二句。", leadingBatchDeleteSlice("\n第二句。", batchStep = 2))

        // 4th step onward (batchStep >= 3) deletes whole paragraphs across sentence punctuation
        assertEquals(
            "第一句。第二句。\n",
            leadingBatchDeleteSlice("第一句。第二句。\n第三句。第四句！", batchStep = 3),
        )
        assertEquals(
            "第三句。第四句！",
            leadingBatchDeleteSlice("第三句。第四句！", batchStep = 4),
        )

        // Caps at 400 code points without splitting UTF-16 surrogate pairs (Emoji)
        val emojis = "😀".repeat(500)
        val emojiSlice = leadingBatchDeleteSlice(emojis, batchStep = 0)
        assertEquals(400, emojiSlice.codePointCount(0, emojiSlice.length))
        assertEquals(800, emojiSlice.length)
        assertFalse(Character.isHighSurrogate(emojiSlice.last()))

        val boundaryEmoji = "a".repeat(399) + "😀x"
        val boundarySlice = leadingBatchDeleteSlice(boundaryEmoji, batchStep = 0)
        assertEquals(400, boundarySlice.codePointCount(0, boundarySlice.length))
        assertTrue(boundarySlice.endsWith("😀"))
        assertFalse(Character.isHighSurrogate(boundarySlice.last()))

        val leaveEmojiIntact = "a".repeat(400) + "😀"
        val asciiSlice = leadingBatchDeleteSlice(leaveEmojiIntact, batchStep = 0)
        assertEquals("a".repeat(400), asciiSlice)
    }

    @Test
    fun deleteHoldGestureHandlesBatchSwipeUpClearSideAndRevertWithHysteresis() {
        val gesture = DeleteHoldGesture(swipeUpEnterPx = 20f, swipeUpExitPx = 14f)

        // 1. Inactive before begin()
        assertEquals(DeleteHoldIntent.INACTIVE, gesture.intent)
        assertFalse(gesture.isActive)
        assertEquals(DeleteHoldIntent.INACTIVE, gesture.update(50f))

        // 2. Holding near anchor stays BATCH
        gesture.begin(anchorY = 100f)
        assertTrue(gesture.isActive)
        assertEquals(DeleteHoldIntent.BATCH, gesture.intent)
        assertEquals(DeleteHoldIntent.BATCH, gesture.update(90f))
        assertEquals(DeleteHoldIntent.BATCH, gesture.update(81f))
        // Downward drift stays BATCH (no swipe-down override)
        assertEquals(DeleteHoldIntent.BATCH, gesture.update(140f))

        // 3. Swipe up >= 20px enters CLEAR_SIDE; hysteresis holds at 15px..19px; returning < 14px reverts to BATCH
        assertEquals(DeleteHoldIntent.CLEAR_SIDE, gesture.update(80f))
        assertEquals(DeleteHoldIntent.CLEAR_SIDE, gesture.update(86f))
        assertEquals(DeleteHoldIntent.BATCH, gesture.update(87f))

        // 4. Re-entering CLEAR_SIDE and jumping straight back to anchor reverts to BATCH
        assertEquals(DeleteHoldIntent.CLEAR_SIDE, gesture.update(70f))
        assertEquals(DeleteHoldIntent.BATCH, gesture.update(100f))

        // 5. Releasing in CLEAR_SIDE leaves intent at CLEAR_SIDE for caller dispatch, then reset() clears state
        assertEquals(DeleteHoldIntent.CLEAR_SIDE, gesture.update(75f))
        assertEquals(DeleteHoldIntent.CLEAR_SIDE, gesture.intent)
        gesture.reset()
        assertEquals(DeleteHoldIntent.INACTIVE, gesture.intent)
        assertFalse(gesture.isActive)
    }

    @Test
    fun shortcutEditorClearsOnBatchAndCursorSideDeleteKeys() {
        assertEquals("abc", applyShortcutEditorKey("abc", "⌫-hold-begin"))
        assertEquals("", applyShortcutEditorKey("abc", "⌫-batch"))
        assertEquals("", applyShortcutEditorKey("abc", "delete-before-cursor"))
        assertEquals("", applyShortcutEditorKey("abc", "delete-after-cursor"))
    }

    @Test
    fun autoCapDefaultsOffAndNeverTriggersOnRawOrNullContextEditors() {
        assertEquals(0, resolveAutoCapMode("text", android.text.InputType.TYPE_NULL))
        assertEquals(0, resolveAutoCapMode("text", android.text.InputType.TYPE_CLASS_TEXT))
        assertEquals(
            1,
            resolveAutoCapMode(
                "text",
                android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_FLAG_CAP_SENTENCES,
            ),
        )
        assertFalse(shouldAutoCapitalize(autoCapEnabled = false, autoCapMode = 1, beforeCursor = "", manualLowercaseOverride = false))
        assertFalse(shouldAutoCapitalize(autoCapEnabled = true, autoCapMode = 1, beforeCursor = null, manualLowercaseOverride = false))
        assertFalse(shouldAutoCapitalize(autoCapEnabled = true, autoCapMode = 1, beforeCursor = "", manualLowercaseOverride = true))
        assertTrue(shouldAutoCapitalize(autoCapEnabled = true, autoCapMode = 1, beforeCursor = "", manualLowercaseOverride = false))
        assertFalse(shouldAutoCapitalize(autoCapEnabled = true, autoCapMode = 1, beforeCursor = "a", manualLowercaseOverride = false))
    }

    @Test
    fun spatial2dTouchHintIgnoresNormalInKeyTapsAndKeepsEdgeNeighbors() {
        val w = 100f
        val h = 120f
        // Vertically aligned and staggered neighbors mirroring h/u, j/n, c/d layout.
        val primaryH = SpatialKeyCenter('h', 500f, 180f, w, h)
        val keys =
            listOf(
                SpatialKeyCenter('y', 450f, 60f, w, h),
                SpatialKeyCenter('u', 500f, 60f, w, h),
                SpatialKeyCenter('g', 400f, 180f, w, h),
                primaryH,
                SpatialKeyCenter('j', 600f, 180f, w, h),
                SpatialKeyCenter('b', 450f, 300f, w, h),
                SpatialKeyCenter('n', 500f, 300f, w, h),
            )

        // Normal taps within +-15%..+-20% of center (vertical, horizontal, diagonal) stay silent.
        val interiorOffsets =
            listOf(
                0f to -0.15f,
                0f to 0.15f,
                0f to -0.20f,
                0f to 0.20f,
                -0.18f to 0f,
                0.18f to 0f,
                -0.20f to -0.20f,
                0.20f to 0.20f,
            )
        for ((dxRatio, dyRatio) in interiorOffsets) {
            val hint =
                computeSpatialTouchHint(
                    tapX = primaryH.cx + w * dxRatio,
                    tapY = primaryH.cy + h * dyRatio,
                    primary = primaryH,
                    allLetters = keys,
                )
            assertTrue(
                "Expected empty spatial hint for interior offset ($dxRatio, $dyRatio)",
                hint.isEmpty,
            )
        }

        // Genuine top-edge tap still captures vertically aligned 'u'.
        val topEdge =
            computeSpatialTouchHint(
                tapX = primaryH.cx,
                tapY = primaryH.cy - h * 0.36f,
                primary = primaryH,
                allLetters = keys,
            )
        assertFalse(topEdge.isEmpty)
        assertEquals('u'.code, topEdge.alt1Char)

        // Genuine bottom-edge tap still captures vertically aligned 'n'.
        val bottomEdge =
            computeSpatialTouchHint(
                tapX = primaryH.cx,
                tapY = primaryH.cy + h * 0.36f,
                primary = primaryH,
                allLetters = keys,
            )
        assertFalse(bottomEdge.isEmpty)
        assertEquals('n'.code, bottomEdge.alt1Char)

        // Genuine left-edge tap still captures horizontal neighbor 'g'.
        val leftEdge =
            computeSpatialTouchHint(
                tapX = primaryH.cx - w * 0.36f,
                tapY = primaryH.cy,
                primary = primaryH,
                allLetters = keys,
            )
        assertFalse(leftEdge.isEmpty)
        assertEquals('g'.code, leftEdge.alt1Char)
    }

    @Test
    fun rawKeyEditorHostComposingAndRestartPreservationPolicy() {
        assertFalse(shouldUseHostComposing(android.text.InputType.TYPE_NULL))
        assertTrue(shouldUseHostComposing(android.text.InputType.TYPE_CLASS_TEXT))
        assertTrue(shouldUseHostComposing(android.text.InputType.TYPE_CLASS_NUMBER))

        // Same TYPE_NULL remote-stream app restarting input preserves active session.
        assertTrue(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = false,
                nextInputType = android.text.InputType.TYPE_NULL,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = false,
            )
        )
        assertTrue(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = true,
                nextInputType = android.text.InputType.TYPE_NULL,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = true,
            )
        )
        // Fresh start (restarting = false) always resets editor.
        assertFalse(
            shouldPreserveRawRestart(
                restarting = false,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = false,
                nextInputType = android.text.InputType.TYPE_NULL,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = false,
            )
        )
        // Inactive IME session never preserves.
        assertFalse(
            shouldPreserveRawRestart(
                restarting = true,
                active = false,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = false,
                nextInputType = android.text.InputType.TYPE_NULL,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = false,
            )
        )
        // Normal text editor restart still resets editor.
        assertFalse(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = false,
                activePackageName = "com.example.chat",
                currentNoPersonalizedLearning = false,
                nextInputType = android.text.InputType.TYPE_CLASS_TEXT,
                nextPackageName = "com.example.chat",
                nextNoPersonalizedLearning = false,
            )
        )
        // Switching to a different app or to a real text input or null EditorInfo resets editor.
        assertFalse(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = false,
                nextInputType = android.text.InputType.TYPE_NULL,
                nextPackageName = "com.other.app",
                nextNoPersonalizedLearning = false,
            )
        )
        assertFalse(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = false,
                nextInputType = android.text.InputType.TYPE_CLASS_TEXT,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = false,
            )
        )
        assertFalse(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = false,
                nextInputType = null,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = false,
            )
        )
        // Changing noPersonalizedLearning policy in either direction must not preserve the old session.
        assertFalse(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = false,
                nextInputType = android.text.InputType.TYPE_NULL,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = true,
            )
        )
        assertFalse(
            shouldPreserveRawRestart(
                restarting = true,
                active = true,
                rawKeyEditor = true,
                activePackageName = "com.limelight",
                currentNoPersonalizedLearning = true,
                nextInputType = android.text.InputType.TYPE_NULL,
                nextPackageName = "com.limelight",
                nextNoPersonalizedLearning = false,
            )
        )
    }

    @Test
    fun deletedUndoAnchorConfirmsOwnSettlementAndInvalidatesOnCursorMoveOrSelection() {
        val anchor = DeletedUndoAnchor()

        // Backward delete from offset 10 -> expected offset 6 (awaiting async onUpdateSelection)
        anchor.record(
            expectedCursor = 6,
            currentSelStart = 10,
            currentSelEnd = 10,
            snapshotBefore = "hello ",
            snapshotAfter = "!",
        )
        assertEquals(6, anchor.expectedCursor)
        assertTrue(anchor.awaitingCursor)

        // Delete's own onUpdateSelection settles the anchor.
        assertTrue(anchor.onSelectionUpdated(candidatesStart = -1, newSelStart = 6, newSelEnd = 6))
        assertFalse(anchor.awaitingCursor)

        // Live verification succeeds when cursor and surrounding text match.
        assertTrue(
            anchor.verifyLive(
                currentSelStart = 6,
                currentSelEnd = 6,
                liveSelStart = 6,
                liveSelEnd = 6,
                hasSelectedText = false,
                liveBefore = "hello ",
                liveAfter = "!",
            )
        )

        // Immediate cursor move (no 400ms grace period) invalidates the anchor.
        assertFalse(anchor.onSelectionUpdated(candidatesStart = -1, newSelStart = 2, newSelEnd = 2))

        // Re-record and verify non-empty selection or composing also invalidates immediately.
        anchor.record(
            expectedCursor = 6,
            currentSelStart = 6,
            currentSelEnd = 6,
            snapshotBefore = "hello ",
            snapshotAfter = "",
        )
        assertFalse(anchor.awaitingCursor)
        assertFalse(anchor.onSelectionUpdated(candidatesStart = -1, newSelStart = 4, newSelEnd = 6))
        assertFalse(anchor.onSelectionUpdated(candidatesStart = 6, newSelStart = 6, newSelEnd = 6))
    }

    @Test
    fun deletedUndoAnchorVerifyLiveRejectsMovedCursorSelectionMutatedTextOrUnconfirmedFallback() {
        val anchor = DeletedUndoAnchor()
        anchor.record(
            expectedCursor = 6,
            currentSelStart = 10,
            currentSelEnd = 10,
            snapshotBefore = "hello ",
            snapshotAfter = "end",
        )

        // ExtractedText shows cursor already moved elsewhere before onUpdateSelection arrived -> reject!
        assertFalse(
            anchor.verifyLive(
                currentSelStart = 10,
                currentSelEnd = 10,
                liveSelStart = 2,
                liveSelEnd = 2,
                hasSelectedText = false,
                liveBefore = "he",
                liveAfter = "llo end",
            )
        )

        // Non-empty selection -> reject!
        assertFalse(
            anchor.verifyLive(
                currentSelStart = 6,
                currentSelEnd = 6,
                liveSelStart = 6,
                liveSelEnd = 6,
                hasSelectedText = true,
                liveBefore = "hello ",
                liveAfter = "end",
            )
        )

        // Surrounding text changed at same offset (e.g. single forward delete after batch delete) -> reject!
        assertFalse(
            anchor.verifyLive(
                currentSelStart = 6,
                currentSelEnd = 6,
                liveSelStart = 6,
                liveSelEnd = 6,
                hasSelectedText = false,
                liveBefore = "hello ",
                liveAfter = "nd",
            )
        )

        // ExtractedText unavailable while awaitingCursor: matching live snapshots allow immediate undo;
        // mismatched snapshots still reject.
        assertTrue(
            anchor.verifyLive(
                currentSelStart = 10,
                currentSelEnd = 10,
                liveSelStart = null,
                liveSelEnd = null,
                hasSelectedText = false,
                liveBefore = "hello ",
                liveAfter = "end",
            )
        )
        assertFalse(
            anchor.verifyLive(
                currentSelStart = 10,
                currentSelEnd = 10,
                liveSelStart = null,
                liveSelEnd = null,
                hasSelectedText = false,
                liveBefore = "hello ",
                liveAfter = "moved",
            )
        )

        // Once onUpdateSelection confirms cursor at 6, ExtractedText-less editor can verify via settled cursor + snapshots.
        assertTrue(anchor.onSelectionUpdated(candidatesStart = -1, newSelStart = 6, newSelEnd = 6))
        assertTrue(
            anchor.verifyLive(
                currentSelStart = 6,
                currentSelEnd = 6,
                liveSelStart = null,
                liveSelEnd = null,
                hasSelectedText = false,
                liveBefore = "hello ",
                liveAfter = "end",
            )
        )

        // Reset clears anchor so live verification fails.
        anchor.reset()
        assertEquals(-1, anchor.expectedCursor)
        assertFalse(
            anchor.verifyLive(
                currentSelStart = 6,
                currentSelEnd = 6,
                liveSelStart = 6,
                liveSelEnd = 6,
                hasSelectedText = false,
                liveBefore = "hello ",
                liveAfter = "end",
            )
        )
    }

    @Test
    fun contextAndSelectionFailClosed() {
        assertTrue(supportsContext(true, false, false, false))
        assertFalse(supportsContext(true, true, false, false))
        assertFalse(supportsContext(true, false, true, false))
        assertFalse(supportsContext(true, false, false, true))
        assertFalse(supportsContext(false, false, false, false))
        assertFalse(EditorAnchor(2, -1, -1).collapsed)
        assertFalse(EditorAnchor(2, 2, 3).collapsed)
        assertTrue(EditorAnchor(2, 3, 2).selected)
        val cursor = EditorAnchor(2, 3, 3)
        assertTrue(cursor.collapsed)
        assertFalse(cursor == cursor.copy(editor = 3))
        assertFalse(cursor == cursor.copy(start = 2, end = 2))
    }

    @Test
    fun predictionPrefixesKeepWhitespaceAndWholeScalars() {
        assertEquals("  my-widget", predictionWord("  my-widget then"))
        assertEquals("你好", predictionWord("你好世界"))
        assertEquals("今天下午", predictionWord("今天下午，见"))
        assertEquals("😀", predictionWord("😀!"))
        assertEquals("", predictionWord("   "))
    }

    @Test
    fun voiceLevelAndMotionRespectSilenceAndSettings() {
        assertTrue(voiceBarHeight(0f, 1f, true) < voiceBarHeight(.12f, 1f, true))
        assertEquals(voiceBarHeight(0f, 1f, false), voiceBarHeight(1f, 1f, false))
        assertEquals(voiceBarHeight(1f, 1f, true), voiceBarHeight(2f, 1f, true))
    }

    @Test
    fun patchRequiresExactRangeAndSurroundingTextAndEffectsAreTyped() {
        assertTrue(validTailPatch("😀林言", 3, 4, "言", "妍", "😀林妍"))
        assertFalse(validTailPatch("😀林言", 2, 3, "言", "妍", "😀林妍"))
        assertFalse(validTailPatch("😀林言", 3, 4, "言", "妍", "😀李妍"))
        assertFalse(validTailPatch("😀林言", 3, 5, "言", "妍", "😀林妍"))
        for (type in listOf("eval_result", "insert_template", "insert_entity", "commit_text")) assertTrue(textEffect(type))
        for (type in listOf("ai_transform", "run_shortcut", "patch_span", "complete_command", "unknown")) assertFalse(textEffect(type))
    }

    @Test
    fun continuumRequiresTheRightPeerCapabilityAndFreshNonSensitiveBinding() {
        fun accepts(sender: String = "phone", target: String = "pc", cap: String = "voice_mic",
                    expires: Long = 11, revoked: Boolean = false, sensitive: Boolean = false) =
            validOffer("phone", sender, target, cap, expires, 10, revoked, sensitive)
        assertTrue(accepts())
        assertTrue(accepts(cap = "draft_handoff"))
        assertTrue(accepts(cap = "handwriting_pad"))
        assertFalse(accepts(sender = "other"))
        assertFalse(accepts(target = "phone"))
        assertFalse(accepts(cap = "unknown"))
        assertFalse(accepts(expires = 10))
        assertFalse(accepts(revoked = true))
        assertFalse(accepts(sensitive = true))
    }
}
