package dev.vitral.ime

import android.content.Context
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.PlatformCommands
import dev.vitral.ime.core.json
import dev.vitral.ime.core.unpack
import org.json.JSONObject

internal val continuumModes = mapOf(
    "voice_mic" to "无线麦克风",
    "handwriting_pad" to "手写补字板",
    "clue_assist" to "线索辅助",
    "draft_handoff" to "活句草稿接力",
)

internal fun validOffer(phone: String, sender: String, target: String, capability: String,
    expires: Long, now: Long, revoked: Boolean, sensitive: Boolean): Boolean =
    phone.isNotBlank() && phone == sender && target.isNotBlank() && target != phone &&
        capability in continuumModes && expires > now && !revoked && !sensitive

// Only the target can issue the sender grant and bind a session to its editor.
// Keep that credential in memory, distinct from the local, redacted device list.
internal class ContinuumOffer private constructor(
    val computer: String,
    val name: String,
    val capability: String,
    val expires: Long,
    val phone: String,
    val baseUrl: String,
    private val sessionId: String,
    private val grant: JSONObject,
) {
    @Volatile private var stopped = false
    private var seq = 0L
    val live get() = !stopped && System.currentTimeMillis() < expires

    fun stop() {
        stopped = true
        if (pending === this) pending = null
    }

    fun send(context: Context, payload: JSONObject, done: (Result<Any>) -> Unit) {
        if (!live) return
        val draft = capability == "draft_handoff"
        val serial = ++seq
        val args = json("session_id" to sessionId, "base_url" to baseUrl, "grant" to grant,
            "seq" to serial, (if (draft) "draft" else "payload") to payload)
        Core.run(context, background = true, operation = { handle ->
            check(live)
            if (draft) unpack(PlatformCommands.execute(handle, "continuum-handoff-stage",
                json("draft" to payload).toString()))
            check(live)
            val response = unpack(PlatformCommands.execute(handle, "continuum-send", args.toString())) as JSONObject
            check(response.optBoolean("sent")) { "电脑未接收" }
        }) { if (live) done(it) }
    }

    companion object {
        var pending: ContinuumOffer? = null
        fun parse(code: String, phone: String): ContinuumOffer? = runCatching {
            require(code.length in 1..16384)
            val response = JSONObject(code)
            val packet = if (response.has("ticket")) response.getJSONObject("ticket") else response
            val grant = packet.getJSONObject("grant")
            val session = packet.getJSONObject("session")
            val target = session.getString("target_device_id")
            val cap = session.getString("capability")
            val expires = session.getLong("expires_at_ms")
            val url = packet.getString("base_url")
            val address = java.net.URI(url)
            require(address.scheme in listOf("http", "https") && !address.host.isNullOrBlank() &&
                address.userInfo == null && address.query == null && address.fragment == null && address.path in listOf("", "/"))
            require(validOffer(phone, session.getString("peer_device_id"), target, cap, expires,
                System.currentTimeMillis(), grant.getBoolean("revoked"), session.getJSONObject("binding").getBoolean("is_sensitive")))
            require(session.getString("state") == "pending" && session.getString("session_id").isNotBlank())
            require(grant.getString("device_id") == phone && grant.getString("shared_secret_hex").matches(Regex("[a-fA-F0-9]{64}")))
            val caps = grant.getJSONArray("capabilities")
            require(caps.length() == 1 && caps.getString(0) == cap)
            require(session.getLong("last_seq") == 0L)
            require(grant.getLong("paired_at_ms") >= 0 && grant.get("device_name") is String)
            require(!packet.has("session_id") || packet.getString("session_id") == session.getString("session_id"))
            require(!packet.has("target_device_id") || packet.getString("target_device_id") == target)
            ContinuumOffer(target, packet.optString("device_name", address.host), cap, expires, phone,
                url, session.getString("session_id"), grant)
        }.getOrNull()
    }
}
