package dev.vitral.ime.ui

import java.util.Locale

const val EXTRA_ROUTE = "route"
const val EXTRA_MODEL_GROUP = "model_group"
const val EXTRA_MODEL_CAP = "model_cap"

const val ROUTE_FILEBOX = "filebox"
const val ROUTE_CLIPBOARD = "clipboard"
const val ROUTE_SETTINGS = "settings"
const val ROUTE_SETTINGS_INPUT_SCHEME = "settings/input-scheme"
const val ROUTE_SETTINGS_APPEARANCE = "settings/appearance"
const val ROUTE_SETTINGS_SHORTCUTS = "settings/shortcuts"
const val ROUTE_SETTINGS_LEXICON = "settings/lexicon"
const val ROUTE_SETTINGS_MODELS = "settings/models"
const val ROUTE_SETTINGS_AI_WORKBENCH = "settings/ai-workbench"
const val ROUTE_SETTINGS_AI_PRIVACY = "settings/ai-privacy"
const val ROUTE_SETTINGS_SYNC = "settings/sync"
const val ROUTE_SETTINGS_CLIPBOARD_POLICY = "settings/clipboard-policy"
const val ROUTE_SETTINGS_CONTINUUM = "settings/continuum"

sealed interface AppRoute {
    val isTopLevel: Boolean
        get() = this is FileBox || this is Clipboard || this is SettingsMenu

    val bottomTabIndex: Int
        get() =
            when (this) {
                FileBox -> 0
                Clipboard -> 1
                else -> 2
            }

    data object FileBox : AppRoute
    data object Clipboard : AppRoute
    data object SettingsMenu : AppRoute

    data object InputScheme : AppRoute
    data object AppearanceFeel : AppRoute
    data object Shortcuts : AppRoute
    data object LexiconMemory : AppRoute
    data class ModelCenter(
        val initialGroup: String? = null,
        val initialCap: String? = null,
    ) : AppRoute
    data object AiWorkbench : AppRoute
    data object AiPrivacy : AppRoute
    data object SyncNetwork : AppRoute
    data object ClipboardPolicy : AppRoute
    data object Continuum : AppRoute
}

fun topLevelRouteForTab(tabIndex: Int): AppRoute =
    when (tabIndex) {
        0 -> AppRoute.FileBox
        1 -> AppRoute.Clipboard
        else -> AppRoute.SettingsMenu
    }

/**
 * Pure semantic route parser mapping Intent `EXTRA_ROUTE` (plus optional model drill-down extras)
 * into a clean back-stack whose bottom element is always a top-level tab.
 */
fun resolveAppRouteStack(
    route: String?,
    modelGroup: String? = null,
    modelCap: String? = null,
): List<AppRoute> {
    val normalized = route?.trim()?.lowercase(Locale.US).orEmpty()
    val cleanGroup = modelGroup?.trim()?.takeIf { it.isNotEmpty() }
    val cleanCap = modelCap?.trim()?.takeIf { it.isNotEmpty() }
    return when (normalized) {
        "", ROUTE_FILEBOX -> listOf(AppRoute.FileBox)
        ROUTE_CLIPBOARD -> listOf(AppRoute.Clipboard)
        ROUTE_SETTINGS -> listOf(AppRoute.SettingsMenu)
        ROUTE_SETTINGS_INPUT_SCHEME -> listOf(AppRoute.SettingsMenu, AppRoute.InputScheme)
        ROUTE_SETTINGS_APPEARANCE -> listOf(AppRoute.SettingsMenu, AppRoute.AppearanceFeel)
        ROUTE_SETTINGS_SHORTCUTS -> listOf(AppRoute.SettingsMenu, AppRoute.Shortcuts)
        ROUTE_SETTINGS_LEXICON -> listOf(AppRoute.SettingsMenu, AppRoute.LexiconMemory)
        ROUTE_SETTINGS_MODELS -> listOf(AppRoute.SettingsMenu, AppRoute.ModelCenter(cleanGroup, cleanCap))
        ROUTE_SETTINGS_AI_WORKBENCH -> listOf(AppRoute.SettingsMenu, AppRoute.AiWorkbench)
        ROUTE_SETTINGS_AI_PRIVACY -> listOf(AppRoute.SettingsMenu, AppRoute.AiPrivacy)
        ROUTE_SETTINGS_SYNC -> listOf(AppRoute.SettingsMenu, AppRoute.SyncNetwork)
        ROUTE_SETTINGS_CLIPBOARD_POLICY -> listOf(AppRoute.SettingsMenu, AppRoute.ClipboardPolicy)
        ROUTE_SETTINGS_CONTINUUM -> listOf(AppRoute.SettingsMenu, AppRoute.Continuum)
        else -> listOf(AppRoute.FileBox)
    }
}
