package dev.vitral.ime

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.SystemClock
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.VitralNative
import dev.vitral.ime.core.unpack
import java.util.concurrent.atomic.AtomicBoolean
import org.json.JSONObject

internal data class VoiceOutcome(
    val action: JSONObject,
    val transcript: String,
    val rawTranscript: String,
    val cleaned: Boolean,
)

internal fun reachedVoiceLimit(frame: JSONObject, capturing: AtomicBoolean): Boolean {
    if (!frame.optBoolean("limit_reached")) return false
    capturing.set(false)
    return true
}

internal inline fun finishVoice(cancelled: Boolean, cancel: () -> Unit, stop: () -> JSONObject): JSONObject {
    if (!cancelled) return stop()
    cancel()
    return JSONObject()
}

internal class Microphone {
    private var current: AtomicBoolean? = null
    private var currentCancelled: AtomicBoolean? = null

    fun stop() {
        current?.set(false)
    }

    fun cancel() {
        currentCancelled?.set(true)
        stop()
        current = null
        currentCancelled = null
    }

    @SuppressLint("MissingPermission")
    fun start(
        context: Context,
        onLevel: (Float) -> Unit = {},
        onPartial: (String) -> Unit = {},
        done: (Result<VoiceOutcome>) -> Unit,
    ) {
        if (current != null) return
        val main = android.os.Handler(context.mainLooper)
        val capturing = AtomicBoolean(true)
        val cancelled = AtomicBoolean(false)
        val previewInFlight = AtomicBoolean(false)
        current = capturing
        currentCancelled = cancelled
        Core.runVoice(
            context,
            { handle ->
                val size =
                    AudioRecord.getMinBufferSize(
                        16000,
                        AudioFormat.CHANNEL_IN_MONO,
                        AudioFormat.ENCODING_PCM_16BIT,
                    )
                check(size > 0) { "麦克风不可用" }
                val mic =
                    AudioRecord(
                        MediaRecorder.AudioSource.VOICE_RECOGNITION,
                        16000,
                        AudioFormat.CHANNEL_IN_MONO,
                        AudioFormat.ENCODING_PCM_16BIT,
                        size.coerceAtLeast(4096),
                    )
                var totalSamples = 0
                var lastPreviewAt = SystemClock.uptimeMillis()
                var lastPartial = ""
                var finished = false
                try {
                    check(VitralNative.voiceStart(handle) == 0)
                    mic.startRecording()
                    val pcm = ShortArray(1024)
                    while (capturing.get()) {
                        val n = mic.read(pcm, 0, pcm.size)
                        check(n >= 0) { "无法读取音频" }
                        if (n > 0) {
                            val frame = unpack(VitralNative.voicePushPcmWithRms(handle, pcm, n)) as JSONObject
                            if (reachedVoiceLimit(frame, capturing)) {
                                main.post {
                                    if (current === capturing && !cancelled.get())
                                        android.widget.Toast.makeText(context, "录音已达 5 分钟，正在转写", android.widget.Toast.LENGTH_SHORT).show()
                                }
                                break
                            }
                            val level = frame.getDouble("rms_level").toFloat().coerceIn(0f, 1f)
                            main.post {
                                if (current === capturing && capturing.get()) onLevel(level)
                            }
                            totalSamples += n
                            val now = SystemClock.uptimeMillis()
                            if (
                                totalSamples >= 8000 &&
                                    now - lastPreviewAt >= 800L &&
                                    !cancelled.get() &&
                                    previewInFlight.compareAndSet(false, true)
                            ) {
                                lastPreviewAt = now
                                Core.call(context, "voice-preview", background = true) { previewResult ->
                                    previewInFlight.set(false)
                                    val partial =
                                        (previewResult.getOrNull() as? JSONObject)
                                            ?.optString("transcript")
                                            .orEmpty()
                                            .trim()
                                    if (
                                        current === capturing &&
                                            capturing.get() &&
                                            !cancelled.get() &&
                                            partial.isNotEmpty() &&
                                            partial != lastPartial
                                    ) {
                                        lastPartial = partial
                                        onPartial(partial)
                                    }
                                }
                            }
                        }
                    }
                    mic.stop()
                    finished = true
                    finishVoice(cancelled.get(),
                        cancel = { VitralNative.voiceCancel(handle) },
                        stop = { unpack(VitralNative.voiceStop(handle)) as JSONObject })
                } finally {
                    mic.release()
                    if (!finished) VitralNative.voiceCancel(handle)
                }
            },
        ) { result ->
            if (current === capturing) {
                current = null
                currentCancelled = null
                if (!cancelled.get()) {
                    done(
                        result.mapCatching {
                            val obj = it as JSONObject
                            val transcript = obj.optString("transcript")
                            val raw = obj.optString("raw_transcript").ifEmpty { transcript }
                            val cleaned = obj.optBoolean("cleaned", false) && raw.isNotEmpty() && raw != transcript
                            VoiceOutcome(obj, transcript, raw, cleaned)
                        }
                    )
                }
            }
        }
    }
}
