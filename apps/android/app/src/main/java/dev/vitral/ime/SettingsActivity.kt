package dev.vitral.ime

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.vitral.ime.core.Core
import dev.vitral.ime.core.PlatformCommands
import dev.vitral.ime.core.json
import dev.vitral.ime.core.unpack
import dev.vitral.ime.filebox.FileBoxTransferManager
import dev.vitral.ime.ui.*
import dev.vitral.ime.ui.settings.*
import java.io.File
import kotlinx.coroutines.delay
import org.json.JSONObject

class SettingsActivity : ComponentActivity() {
    private var toastText by mutableStateOf("")
    private var toastSeq by mutableIntStateOf(0)
    private var settingsRevision by mutableIntStateOf(0)
    private var notificationPermRev by mutableIntStateOf(0)
    private var imeEnabled by mutableStateOf(false)
    private var imeDefault by mutableStateOf(false)
    private var busyImportingLexicon by mutableStateOf(false)
    private var scannedPairingCode by mutableStateOf("")

    private var requestedRouteStack by mutableStateOf<List<AppRoute>>(listOf(AppRoute.FileBox))
    private var requestedRouteSeq by mutableIntStateOf(0)

    private fun showToast(msg: String) {
        val clean = summarizeNotice(msg)
        if (clean.isBlank()) return
        toastText = clean
        toastSeq++
    }

    private val microphoneLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            showToast(if (granted) "麦克风已授权，长按空格即可语音输入" else "语音输入需要麦克风权限")
        }

    private val notificationPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            notificationPermRev++
            showToast(if (granted) "已开启文件盒新文件通知" else "未授予通知权限，可在系统设置中随时开启")
        }

    private val lexiconPickerLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            if (uri == null) return@registerForActivityResult
            busyImportingLexicon = true
            Core.run(
                this,
                true,
                { h ->
                    val name =
                        contentResolver
                            .query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                            ?.use { if (it.moveToFirst()) it.getString(0) else "" }
                            .orEmpty()
                    val hint =
                        when {
                            name.endsWith(".dict.yaml", true) -> "dict_yaml"
                            name.endsWith(".scel", true) -> "scel"
                            name.endsWith(".tsv", true) -> "tsv"
                            else -> "txt"
                        }
                    val file = File.createTempFile("lexicon-", ".txt", cacheDir)
                    try {
                        requireNotNull(contentResolver.openInputStream(uri)).use { src ->
                            file.outputStream().use { src.copyTo(it) }
                        }
                        unpack(
                            PlatformCommands.execute(
                                h,
                                "import-lexicon",
                                json("path" to file.absolutePath, "format_hint" to hint).toString(),
                            )
                        )
                    } finally {
                        file.delete()
                    }
                },
            ) { r ->
                busyImportingLexicon = false
                showToast(
                    r.fold(
                        {
                            "已导入 " +
                                (it as JSONObject).optInt("imported_count") +
                                " 条，跳过 " +
                                it.optInt("skipped_count") +
                                " 条"
                        },
                        { it.message.orEmpty() },
                    )
                )
            }
        }

    private val fileBoxUploadLauncher =
        registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
            if (uris.isEmpty()) return@registerForActivityResult
            FileBoxTransferManager.uploadUris(
                context = applicationContext,
                uris = uris,
                fromShareSheet = false,
                onNotice = ::showToast,
            )
        }

    private val qrScanLauncher =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            if (result.resultCode == RESULT_OK && !Core.settings(this).optBoolean("pure_offline")) {
                scannedPairingCode = result.data?.getStringExtra("SCAN_RESULT").orEmpty().take(16384)
            }
        }

    private fun refreshImeStatus() {
        val imm = getSystemService(InputMethodManager::class.java)
        imeEnabled =
            runCatching {
                imm.enabledInputMethodList.any { it.packageName == packageName }
            }.getOrDefault(false)
        imeDefault =
            runCatching {
                val active = Settings.Secure.getString(contentResolver, Settings.Secure.DEFAULT_INPUT_METHOD)
                active?.startsWith("$packageName/") == true
            }.getOrDefault(false)
    }

    private fun applyIntentRoute(intent: Intent?) {
        val route = intent?.getStringExtra(EXTRA_ROUTE) ?: return
        requestedRouteStack =
            resolveAppRouteStack(
                route = route,
                modelGroup = intent.getStringExtra(EXTRA_MODEL_GROUP),
                modelCap = intent.getStringExtra(EXTRA_MODEL_CAP),
            )
        requestedRouteSeq++
    }

    override fun onResume() {
        super.onResume()
        settingsRevision++
        notificationPermRev++
        refreshImeStatus()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) refreshImeStatus()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        applyIntentRoute(intent)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        if (intent?.hasExtra(EXTRA_ROUTE) == true) {
            applyIntentRoute(intent)
        }
        refreshImeStatus()

        setContent {
            var themeMode by remember {
                mutableStateOf(Core.settings(this@SettingsActivity).optString("theme", "system"))
            }
            LaunchedEffect(settingsRevision) {
                themeMode = Core.settings(this@SettingsActivity).optString("theme", themeMode)
            }
            val systemDark = isSystemInDarkTheme()
            val dark =
                when (themeMode) {
                    "dark" -> true
                    "light" -> false
                    else -> systemDark
                }
            val palette = remember(dark) { glassPalette(dark) }

            LaunchedEffect(dark) {
                enableEdgeToEdge(
                    statusBarStyle =
                        if (dark) SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
                        else SystemBarStyle.light(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT),
                    navigationBarStyle =
                        if (dark) SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
                        else SystemBarStyle.light(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT),
                )
            }

            var backStack by remember { mutableStateOf(requestedRouteStack) }
            val aiWorkbenchState = remember { AiWorkbenchState() }
            LaunchedEffect(requestedRouteSeq) {
                if (requestedRouteSeq > 0) backStack = requestedRouteStack
            }

            val currentRoute = backStack.lastOrNull() ?: AppRoute.FileBox

            fun navigateTo(route: AppRoute) {
                backStack =
                    if (route.isTopLevel) listOf(route)
                    else backStack + route
            }

            fun navigateBack() {
                if (backStack.size > 1) {
                    backStack = backStack.dropLast(1)
                }
            }

            BackHandler(enabled = backStack.size > 1) { navigateBack() }

            LaunchedEffect(toastSeq) {
                if (toastSeq > 0) {
                    delay(if (toastText.length > 24) 3600 else 2400)
                    toastText = ""
                }
            }

            val m3Scheme =
                if (dark) darkColorScheme(primary = palette.accent, background = palette.canvas, surface = palette.panelTop)
                else lightColorScheme(primary = palette.accent, background = palette.canvas, surface = palette.panelTop)

            CompositionLocalProvider(LocalGlass provides palette) {
                MaterialTheme(colorScheme = m3Scheme) {
                    Box(Modifier.fillMaxSize()) {
                        LiquidGlassBackdrop()

                        when (currentRoute) {
                            AppRoute.FileBox ->
                                FileBoxScreen(
                                    settingsRevision = settingsRevision,
                                    notificationPermissionRev = notificationPermRev,
                                    onRequestNotificationPermission = {
                                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                                        }
                                    },
                                    onPickUploadFiles = { fileBoxUploadLauncher.launch(arrayOf("*/*")) },
                                    onOpenSyncSettings = {
                                        backStack = listOf(AppRoute.SettingsMenu, AppRoute.SyncNetwork)
                                    },
                                    onNotice = ::showToast,
                                )

                            AppRoute.Clipboard ->
                                ClipboardScreen(
                                    settingsRevision = settingsRevision,
                                    onOpenPolicy = { navigateTo(AppRoute.ClipboardPolicy) },
                                    onNotice = ::showToast,
                                )

                            AppRoute.SettingsMenu ->
                                SettingsMenuScreen(
                                    settingsRevision = settingsRevision,
                                    imeEnabled = imeEnabled,
                                    imeDefault = imeDefault,
                                    onRefreshImeStatus = ::refreshImeStatus,
                                    onNavigate = ::navigateTo,
                                    onNotice = ::showToast,
                                )

                            AppRoute.InputScheme ->
                                InputSchemeScreen(
                                    onBack = ::navigateBack,
                                    onRequestMicrophone = { microphoneLauncher.launch(Manifest.permission.RECORD_AUDIO) },
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            AppRoute.AppearanceFeel ->
                                AppearanceFeelScreen(
                                    onBack = ::navigateBack,
                                    onThemeChanged = { themeMode = it },
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            AppRoute.Shortcuts ->
                                ShortcutsScreen(
                                    onBack = ::navigateBack,
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            AppRoute.LexiconMemory ->
                                LexiconMemoryScreen(
                                    busyImporting = busyImportingLexicon,
                                    onBack = ::navigateBack,
                                    onPickLexicon = { lexiconPickerLauncher.launch(arrayOf("*/*")) },
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            is AppRoute.ModelCenter ->
                                ModelCenterScreen(
                                    initialGroup = currentRoute.initialGroup,
                                    initialCap = currentRoute.initialCap,
                                    onBack = ::navigateBack,
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            AppRoute.AiWorkbench ->
                                AiWorkbenchScreen(
                                    state = aiWorkbenchState,
                                    onBack = ::navigateBack,
                                    onOpenAiPrivacy = { navigateTo(AppRoute.AiPrivacy) },
                                    onRequestMicrophone = { microphoneLauncher.launch(Manifest.permission.RECORD_AUDIO) },
                                    onNotice = ::showToast,
                                )

                            AppRoute.AiPrivacy ->
                                AiPrivacyScreen(
                                    onBack = ::navigateBack,
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            AppRoute.SyncNetwork ->
                                SyncNetworkScreen(
                                    onBack = ::navigateBack,
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            AppRoute.ClipboardPolicy ->
                                ClipboardPolicyScreen(
                                    settingsRevision = settingsRevision,
                                    onBack = ::navigateBack,
                                    onSettingsChanged = { settingsRevision++ },
                                    onNotice = ::showToast,
                                )

                            AppRoute.Continuum ->
                                ContinuumScreen(
                                    scannedPairingCode = scannedPairingCode,
                                    onConsumeScannedCode = { scannedPairingCode = "" },
                                    onLaunchQrScan = {
                                        val scan =
                                            Intent("com.google.zxing.client.android.SCAN")
                                                .putExtra("SCAN_MODE", "QR_CODE_MODE")
                                        runCatching { qrScanLauncher.launch(scan) }
                                            .onFailure { showToast("未找到兼容的扫码应用，请粘贴会话码") }
                                    },
                                    onBack = ::navigateBack,
                                    onNotice = ::showToast,
                                )
                        }

                        // Floating Translucent Toast Banner
                        AnimatedVisibility(
                            visible = toastText.isNotBlank(),
                            enter = fadeIn(),
                            exit = fadeOut(),
                            modifier =
                                Modifier.align(Alignment.BottomCenter)
                                    .navigationBarsPadding()
                                    .padding(
                                        bottom = if (currentRoute.isTopLevel) 86.dp else 20.dp,
                                        start = 20.dp,
                                        end = 20.dp,
                                    ),
                        ) {
                            val toastShape = RoundedCornerShape(16.dp)
                            Box(
                                Modifier.widthIn(max = 336.dp)
                                    .shadow(10.dp, toastShape)
                                    .clip(toastShape)
                                    .background(if (dark) Color(0xEB1B2438) else Color(0xF5FFFFFF))
                                    .border(1.dp, palette.borderTop, toastShape)
                                    .clickable { toastText = "" }
                                    .padding(horizontal = 16.dp, vertical = 10.dp)
                            ) {
                                Text(
                                    toastText,
                                    fontSize = 12.5.sp,
                                    lineHeight = 18.sp,
                                    maxLines = 3,
                                    overflow = TextOverflow.Ellipsis,
                                    fontWeight = FontWeight.Medium,
                                    color = palette.textPrimary,
                                )
                            }
                        }

                        // Floating 3-Tab Bottom Navigation Bar (only on top-level tabs)
                        if (currentRoute.isTopLevel) {
                            GlassBottomNavBar(
                                selectedIndex = currentRoute.bottomTabIndex,
                                onSelect = { idx -> backStack = listOf(topLevelRouteForTab(idx)) },
                                modifier = Modifier.align(Alignment.BottomCenter),
                            )
                        }
                    }
                }
            }
        }
    }
}
