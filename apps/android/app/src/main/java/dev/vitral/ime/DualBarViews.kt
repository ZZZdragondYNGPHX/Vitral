package dev.vitral.ime

import android.content.Context
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.TextUtils
import android.text.style.ForegroundColorSpan
import android.text.style.RelativeSizeSpan
import android.view.Gravity
import android.view.View
import android.widget.LinearLayout
import android.widget.TextView
import dev.vitral.ime.theme.VitralTokens as T

/**
 * Formats a typing candidate label for TextView rendering.
 * For `idiom_suggestion`, appends a subtle muted `建议` badge without disturbing candidate #1.
 */
internal fun buildCandidateSpannable(
    spec: CandidateDisplaySpec,
    dark: Boolean,
    highlighted: Boolean,
): CharSequence {
    val badge = spec.badgeText ?: return spec.mainText
    val badgeColor =
        (when {
                highlighted && dark -> 0xB8E0F2FEL
                highlighted -> 0xB80369A1L
                dark -> T.Dark.textSecondaryArgb
                else -> T.Light.textSecondaryArgb
            })
            .toInt()
    return SpannableStringBuilder(spec.mainText).apply {
        val start = length
        append(" ")
        append(badge)
        setSpan(RelativeSizeSpan(0.70f), start, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        setSpan(ForegroundColorSpan(badgeColor), start, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    }
}

/**
 * Builds the compound Quick Paste capsule for the Top Utility Bar:
 * left tap pastes via `consume-quick-paste`, right independent `×` dismisses via `dismiss-quick-paste`.
 */
internal fun buildQuickPasteCapsuleView(
    context: Context,
    capsule: QuickPasteCapsule,
    dark: Boolean,
    fontSp: Float,
    maxTextWidthPx: Int,
    mediumTypeface: Typeface,
    dp: (Int) -> Int,
    pillBg: (Long, Int, Long?) -> GradientDrawable,
    onPaste: () -> Unit,
    onDismiss: () -> Unit,
): LinearLayout {
    val accentSoft = if (dark) T.Dark.accentSoftArgb else T.Light.accentSoftArgb
    val accentStroke = if (dark) 0x450EA5E9L else 0x350284C7L
    val accentText = (if (dark) T.Dark.accentTextArgb else T.Light.accentTextArgb).toInt()
    val closeText = (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
    val dividerColor = if (dark) 0x30FFFFFF else 0x220F172A

    val container =
        LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = pillBg(accentSoft, T.Radius.candidateActivePillPx, accentStroke)
        }

    val preview = capsule.text.replace(Regex("\\s+"), " ").trim()
    val bodyView =
        TextView(context).apply {
            text = "粘贴 · $preview"
            textSize = (fontSp - 2f).coerceIn(11.5f, 15f)
            typeface = mediumTypeface
            setTextColor(accentText)
            gravity = Gravity.CENTER_VERTICAL
            setSingleLine(true)
            ellipsize = TextUtils.TruncateAt.END
            maxWidth = maxTextWidthPx
            setPadding(dp(10), dp(2), dp(8), dp(2))
            contentDescription = "快捷粘贴：$preview"
            setOnClickListener { onPaste() }
        }
    container.addView(
        bodyView,
        LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            LinearLayout.LayoutParams.MATCH_PARENT,
        ),
    )

    if (capsule.dismissible) {
        container.addView(
            View(context).apply { setBackgroundColor(dividerColor) },
            LinearLayout.LayoutParams(dp(1), dp(14)).apply { gravity = Gravity.CENTER_VERTICAL },
        )
        val closeView =
            TextView(context).apply {
                text = "×"
                textSize = (fontSp - 1f).coerceIn(13f, 17f)
                typeface = mediumTypeface
                setTextColor(closeText)
                gravity = Gravity.CENTER
                setPadding(dp(8), dp(2), dp(9), dp(2))
                contentDescription = "关闭快捷粘贴"
                setOnClickListener { onDismiss() }
            }
        container.addView(
            closeView,
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.MATCH_PARENT,
            ),
        )
    }
    return container
}

/**
 * Builds the dismissible FileBox new-file notification capsule for the Top Utility Bar.
 */
internal fun buildFileBoxNoticeView(
    context: Context,
    files: List<dev.vitral.ime.filebox.FileBoxItem>,
    dark: Boolean,
    fontSp: Float,
    maxTextWidthPx: Int,
    mediumTypeface: Typeface,
    dp: (Int) -> Int,
    pillBg: (Long, Int, Long?) -> GradientDrawable,
    onOpenFileBox: () -> Unit,
    onDismiss: () -> Unit,
): LinearLayout {
    val fill = if (dark) 0x2622C55EL else 0x1F16A34AL
    val stroke = if (dark) 0x554ADE80L else 0x4416A34AL
    val textColor = (if (dark) 0xFF86EFACL else 0xFF15803DL).toInt()
    val closeColor = (if (dark) T.Dark.textSecondaryArgb else T.Light.textSecondaryArgb).toInt()
    val dividerColor = if (dark) 0x30FFFFFF else 0x220F172A

    val labelText =
        if (files.size == 1) {
            "文件盒有新文件：${files[0].fileName} · 去查看"
        } else {
            "文件盒有 ${files.size} 个新文件 · 去查看"
        }

    val container =
        LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = pillBg(fill, T.Radius.candidateActivePillPx, stroke)
        }
    val bodyView =
        TextView(context).apply {
            text = labelText
            textSize = (fontSp - 2.5f).coerceIn(11f, 14f)
            typeface = mediumTypeface
            setTextColor(textColor)
            gravity = Gravity.CENTER_VERTICAL
            setSingleLine(true)
            ellipsize = TextUtils.TruncateAt.END
            maxWidth = maxTextWidthPx
            setPadding(dp(10), dp(2), dp(8), dp(2))
            contentDescription = labelText
            setOnClickListener { onOpenFileBox() }
        }
    container.addView(
        bodyView,
        LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            LinearLayout.LayoutParams.MATCH_PARENT,
        ),
    )
    container.addView(
        View(context).apply { setBackgroundColor(dividerColor) },
        LinearLayout.LayoutParams(dp(1), dp(14)).apply { gravity = Gravity.CENTER_VERTICAL },
    )
    val closeView =
        TextView(context).apply {
            text = "×"
            textSize = (fontSp - 1f).coerceIn(13f, 17f)
            typeface = mediumTypeface
            setTextColor(closeColor)
            gravity = Gravity.CENTER
            setPadding(dp(8), dp(2), dp(9), dp(2))
            contentDescription = "关闭文件盒提醒"
            setOnClickListener { onDismiss() }
        }
    container.addView(
        closeView,
        LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            LinearLayout.LayoutParams.MATCH_PARENT,
        ),
    )
    return container
}
