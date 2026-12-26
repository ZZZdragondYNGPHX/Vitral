package dev.vitral.ime.ui.settings

import android.os.Handler
import android.os.Looper
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.ContinuumOffer
import dev.vitral.ime.continuumModes
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.json
import dev.vitral.ime.ui.*
import org.json.JSONObject

@Composable
fun ContinuumScreen(
    scannedPairingCode: String,
    onConsumeScannedCode: () -> Unit,
    onLaunchQrScan: () -> Unit,
    onBack: () -> Unit,
    onNotice: (String) -> Unit,
) {
    val context = LocalContext.current
    val g = LocalGlass.current
    val focus = LocalFocusManager.current
    val scrollState = rememberScrollState()

    val offline = remember { Core.settings(context).optBoolean("pure_offline", false) }
    var phone by remember { mutableStateOf("") }
    var paired by remember { mutableStateOf(emptyList<JSONObject>()) }
    var pairingCode by remember { mutableStateOf("") }
    var candidate by remember { mutableStateOf<ContinuumOffer?>(null) }

    LaunchedEffect(scannedPairingCode) {
        if (scannedPairingCode.isNotEmpty()) {
            pairingCode = scannedPairingCode
            candidate = null
            onConsumeScannedCode()
        }
    }

    fun refresh() {
        Core.call(context, "continuum-state") { result ->
            result.onSuccess {
                val state = it as JSONObject
                phone = state.getString("device_id")
                val devices = state.getJSONArray("grants")
                paired =
                    List(devices.length()) { i -> devices.getJSONObject(i) }
                        .filterNot { it.getBoolean("revoked") }
            }.onFailure { onNotice(it.message.orEmpty()) }
        }
    }

    LaunchedEffect(Unit) { refresh() }
    DisposableEffect(Unit) { onDispose { pairingCode = "" } }

    Column(
        Modifier.fillMaxSize()
            .statusBarsPadding()
            .verticalScroll(scrollState)
            .padding(horizontal = 16.dp)
            .padding(top = 12.dp, bottom = 36.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        GlassTopBar(title = "协同输到电脑", subtitle = "Continuum · 无线麦、手写板与草稿接力", onBack = onBack)

        if (offline) {
            GlassPanel(tinted = true) {
                GlassSectionHeader("纯离线模式已开启", "关闭纯离线模式后即可使用 Continuum 与电脑协同输入")
            }
        } else {
            GlassPanel {
                GlassSectionHeader(
                    "设备身份与配对授权",
                    "在电脑上授权此手机，再导入电脑签发的一次性会话票据。确认后从键盘工具栏开始。",
                )
                SelectionContainer {
                    Text("本机 ID · $phone", fontSize = 12.sp, color = g.textSecondary)
                }
                if (paired.isNotEmpty()) {
                    Spacer(Modifier.height(10.dp))
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        paired.forEach { device ->
                            Row(
                                Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text(
                                    device.getString("device_name"),
                                    fontSize = 13.5.sp,
                                    color = g.textPrimary,
                                    modifier = Modifier.weight(1f),
                                )
                                GlassButton(
                                    "解除配对",
                                    style = GlassButtonStyle.DangerGhost,
                                    compact = true,
                                    onClick = {
                                        val id = device.getString("device_id")
                                        ContinuumOffer.pending?.takeIf { it.computer == id }?.stop()
                                        Core.call(context, "continuum-revoke-device", json("device_id" to id)) {
                                            it.onFailure { error -> onNotice(error.message.orEmpty()) }
                                            refresh()
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
                Spacer(Modifier.height(12.dp))
                GlassTextField(
                    value = pairingCode,
                    onValueChange = {
                        pairingCode = it.take(16384)
                        candidate = null
                    },
                    label = "一次性会话票据",
                    placeholder = "粘贴电脑签发的 ticket 或完整 JSON",
                    secret = true,
                )
                Spacer(Modifier.height(10.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    GlassButton(
                        "扫码导入",
                        style = GlassButtonStyle.Ghost,
                        onClick = {
                            candidate = null
                            onLaunchQrScan()
                        },
                    )
                    GlassButton(
                        "核对会话码",
                        style = GlassButtonStyle.AccentSoft,
                        enabled = pairingCode.isNotBlank() && phone.isNotEmpty(),
                        onClick = {
                            focus.clearFocus()
                            candidate = ContinuumOffer.parse(pairingCode, phone)
                            pairingCode = ""
                            if (candidate == null) onNotice("授权无效、已过期或不属于本机")
                        },
                    )
                }
                candidate?.let { offer ->
                    Spacer(Modifier.height(12.dp))
                    GlassHairline()
                    Spacer(Modifier.height(10.dp))
                    Text(
                        "${offer.name} · ${offer.computer} · ${continuumModes[offer.capability]}",
                        fontSize = 13.5.sp,
                        color = g.textPrimary,
                    )
                    Text(offer.baseUrl, fontSize = 12.sp, color = g.textSecondary)
                    Spacer(Modifier.height(8.dp))
                    GlassButton(
                        "确认本次协同",
                        style = GlassButtonStyle.Primary,
                        onClick = {
                            if (!offer.live) {
                                onNotice("会话已过期")
                                candidate = null
                                return@GlassButton
                            }
                            if (offer.phone != phone || Core.settings(context).optBoolean("pure_offline")) {
                                return@GlassButton
                            }
                            ContinuumOffer.pending?.stop()
                            ContinuumOffer.pending = offer
                            Handler(Looper.getMainLooper())
                                .postDelayed({ offer.stop() }, (offer.expires - System.currentTimeMillis()).coerceAtLeast(0L))
                            candidate = null
                            onNotice("请在键盘工具中打开「协同输到电脑」")
                        },
                    )
                }
            }
        }
    }
}
