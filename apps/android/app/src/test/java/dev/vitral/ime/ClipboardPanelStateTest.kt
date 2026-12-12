package dev.vitral.ime

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ClipboardPanelStateTest {
    @Test
    fun imageExtensionRecognizesOnlySupportedMagic() {
        fun bytes(vararg values: Int) = values.map(Int::toByte).toByteArray()
        for ((header, ext) in listOf(
            bytes(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0) to "png",
            bytes(0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0) to "jpg",
            "RIFF1234WEBP".toByteArray() to "webp",
            "GIF87a".toByteArray() to "gif",
            "GIF89a".toByteArray() to "gif",
            "BM1234567890".toByteArray() to "bmp",
        )) {
            assertEquals(ext, clipboardImageExtension(header))
        }
    }

    @Test
    fun imageExtensionRejectsUnknownOrTruncatedSignatures() {
        for (header in listOf(
            byteArrayOf(), byteArrayOf(0x89.toByte()),
            byteArrayOf(0xff.toByte(), 0xd8.toByte()),
            byteArrayOf(0x89.toByte(), 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a),
            "unknown-data".toByteArray(), "photo.png".toByteArray(),
            "image/jpeg".toByteArray(), "<svg></svg>".toByteArray(),
            "RIFF1234WAVE".toByteArray(), "RIFF1234WEB".toByteArray(),
            "GIF88a".toByteArray(), "GIF89".toByteArray(),
        )) assertNull(clipboardImageExtension(header))
        val bmp = "BM1234567890".toByteArray()
        for (length in 0 until 12) assertNull(clipboardImageExtension(bmp.copyOf(length)))
        assertEquals("bmp", clipboardImageExtension(bmp))
    }

    @Test
    fun parsesImageMediaHtmlAndMissingFields() {
        val sha = "ab".repeat(32)
        val image = requireNotNull(parseClipboardItem(mapOf(
            "id" to "image", "kind" to "image", "pinned" to true,
            "group" to "旅行", "source_device" to "PC",
            "media" to mapOf(
                "sha256" to sha, "width" to 1920, "height" to 1080,
                "byte_len" to 5_000_000_000L, "blob_path" to "/local/image.png",
                "thumb_path" to "/local/thumb.png", "source_name" to "Trip.PNG",
                "ocr_text" to "杭州 West Lake",
            ),
        )))
        assertEquals("image", image.kind)
        assertEquals(sha, image.sha256)
        assertEquals(1920, image.width)
        assertEquals(1080, image.height)
        assertEquals(5_000_000_000L, image.byteLen)
        assertEquals("/local/image.png", image.blobPath)
        assertEquals("/local/thumb.png", image.thumbPath)
        assertEquals("Trip.PNG", image.sourceName)
        assertEquals("杭州 West Lake", image.ocrText)
        assertEquals("旅行", image.group)
        assertEquals("PC", image.sourceDevice)
        assertFalse(canEditClipboardShortcut(image))
        val html = requireNotNull(parseClipboardItem(mapOf("id" to "html", "kind" to "html", "content" to "https://example.com 12345")))
        assertEquals("html", html.kind)
        assertNull(html.sha256)
        val text = requireNotNull(parseClipboardItem(mapOf("id" to "text", "shortcut_code" to "null")))
        assertEquals("text", text.kind)
        assertEquals(0L, text.byteLen)
        assertNull(text.shortcutCode)
        assertNull(parseClipboardItem(emptyMap()))
        assertNull(parseClipboardItem(mapOf("id" to "")))
        val items = listOf(image, html, text)
        assertEquals(listOf(image), filterClipboardItems(items, "", "images"))
        assertEquals(listOf(image), filterClipboardItems(items, "west LAKE", "images"))
        assertEquals(listOf(image), filterClipboardItems(items, "trip.png"))
        assertEquals(listOf(image), filterClipboardItems(items, "旅行", "pinned"))
        assertEquals(listOf(html), filterClipboardItems(items, "example", "links"))
        assertEquals(listOf(html), filterClipboardItems(items, "12345", "numbers"))
        assertEquals(items, filterClipboardItems(items, "  ", "all"))
        assertTrue(filterClipboardItems(items, "missing", "images").isEmpty())
    }

    @Test
    fun pngEditorMimeTypesMatchOnlySupportedPatterns() {
        assertFalse(editorAcceptsPng(null))
        assertFalse(editorAcceptsPng(emptyArray()))
        for (mime in listOf("image/png", "IMAGE/PNG", "image/*", "IMAGE/*", "*/*")) {
            assertTrue(mime, editorAcceptsPng(arrayOf("text/plain", mime)))
        }
        for (mime in listOf("", "image/jpeg", "image/pngx", "*/png", "image", " image/png", "image/png; charset=utf-8")) {
            assertFalse(mime, editorAcceptsPng(arrayOf(mime)))
        }
    }

    @Test
    fun providerImagePathIsAnExactLowercaseSha256PngWhitelist() {
        val sha = "0123456789abcdef".repeat(4)
        assertEquals(sha, clipboardImageShaFromPath("/image/$sha.png"))
        assertNull(clipboardImageShaFromPath(null))
        for (path in listOf(
            "/image/${sha.uppercase()}.png", "/image/${"g".repeat(64)}.png",
            "/image/${sha.dropLast(1)}.png", "/image/${sha}0.png",
            "/image/$sha.jpg", "/image/$sha.PNG", "/image/$sha.png/",
            "/image/../$sha.png", "/image/$sha.png/../../secret",
            "/image/%2e%2e/$sha.png", "/image/%61${sha.drop(1)}.png",
            "image/$sha.png", "//image/$sha.png", "/image/$sha.png?query=1",
            "/image/$sha.png\n", "/image/$sha.png\u0000",
        )) assertNull(path, clipboardImageShaFromPath(path))
    }

    @Test
    fun onlyPinnedItemsCanEditShortcutCode() {
        val pinned = ClipboardItemSnapshot("p1", "收藏内容", pinned = true, shortcutCode = null)
        val normal = ClipboardItemSnapshot("n1", "普通剪贴板", pinned = false, shortcutCode = null)
        assertTrue(canEditClipboardShortcut(pinned))
        assertFalse(canEditClipboardShortcut(normal))
    }

    @Test
    fun optimisticPinAndUnpinReorderAndClearShortcut() {
        val initial =
            listOf(
                ClipboardItemSnapshot("p1", "one", pinned = true, shortcutCode = "aa"),
                ClipboardItemSnapshot("n1", "two", pinned = false, shortcutCode = null),
                ClipboardItemSnapshot("n2", "three", pinned = false, shortcutCode = null),
            )

        val afterPin = applyOptimisticPin(initial, "n2", pinned = true)
        assertEquals(listOf("p1", "n2", "n1"), afterPin.map { it.id })
        assertTrue(afterPin[1].pinned)
        assertNull(afterPin[1].shortcutCode)

        val afterCode =
            applyOptimisticPin(
                afterPin,
                "n2",
                pinned = true,
                shortcutCode = " KSB!123 ",
                updateShortcut = true,
            )
        assertEquals("ksb", afterCode[1].shortcutCode)

        val afterUnpin = applyOptimisticPin(afterCode, "n2", pinned = false)
        assertEquals(listOf("p1", "n2", "n1"), afterUnpin.map { it.id })
        assertFalse(afterUnpin[1].pinned)
        assertNull(afterUnpin[1].shortcutCode)

        val afterClear = applyOptimisticClearUnpinned(afterUnpin)
        assertEquals(listOf("p1"), afterClear.map { it.id })
    }

    @Test
    fun shortcutEditorKeyHandlesLettersBackspaceAndClear() {
        var code = ""
        code = applyShortcutEditorKey(code, "K")
        code = applyShortcutEditorKey(code, "s")
        code = applyShortcutEditorKey(code, "b")
        code = applyShortcutEditorKey(code, "1")
        assertEquals("ksb", code)

        code = applyShortcutEditorKey(code, "⌫")
        assertEquals("ks", code)

        code = applyShortcutEditorKey(code, "清空")
        assertEquals("", code)

        val longCode = (1..24).fold("") { acc, _ -> applyShortcutEditorKey(acc, "a") }
        assertEquals(MAX_SHORTCUT_CODE_LENGTH, longCode.length)
    }

    @Test
    fun clipboardFilterPreviewAndTokenizeHandleLongTextAndSegments() {
        val items =
            listOf(
                ClipboardItemSnapshot("1", "订单号 SF1234567890 请查收", pinned = false, shortcutCode = null),
                ClipboardItemSnapshot("2", "https://example.com/docs/vitral", pinned = true, shortcutCode = "doc"),
            )
        assertEquals(listOf("2"), filterClipboardItems(items, "doc").map { it.id })
        assertEquals(listOf("2"), filterClipboardItems(items, "", preset = "links").map { it.id })
        assertEquals(listOf("1"), filterClipboardItems(items, "", preset = "numbers").map { it.id })

        val huge = "甲".repeat(500)
        val preview = clipboardPreviewText(huge, maxChars = 100)
        assertTrue(preview.length <= 101)
        assertTrue(preview.endsWith("…"))

        val segs = clipboardFragments("快递单号 SF1234567890 链接 https://vitral.dev/a", listOf("SF1234567890", "https://vitral.dev/a"))
        assertTrue("SF1234567890" in segs)
        assertTrue("https://vitral.dev/a" in segs)
        assertTrue("快递单号" in segs)

        val singleAscii = clipboardFragments("A 组 7 号", emptyList())
        assertTrue("A" in singleAscii)
        assertTrue("7" in singleAscii)
        assertTrue("组" in singleAscii)
        assertTrue("号" in singleAscii)
    }

    @Test
    fun coreEntitiesKeepTheirRankingAndChineseIsNeverCutIntoTriples() {
        val text = "上海市浦东新区世纪大道一号"
        assertEquals(listOf("123456", text), clipboardFragments(text, listOf("123456", text, "123456")))
        val ocr = ClipboardItemSnapshot("ocr", "", false, null, kind = "image", ocrText = "检索文字")
        assertEquals(listOf(ocr), filterClipboardItems(listOf(ocr), "文字"))
        assertEquals("/tpl ", editQuery("/tpl 😀", "⌫"))
        assertEquals("=1", editQuery("=1", "⌫-hold-begin"))
        assertEquals("", editQuery("/ocr", "清空"))
    }
}
