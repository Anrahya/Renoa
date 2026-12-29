// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// Adapted from Codync apps/android `SettingsView.kt`, `AppearanceSettings.kt`, `StateScreen.kt`,
// and `AccountSwitcherView.kt` at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.app.home

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalInspectionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.core.content.edit
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.kyant.shapes.Capsule
import live.renoa.app.agents.Link
import live.renoa.app.push.Notices
import live.renoa.app.signin.LocalServerOrigin
import live.renoa.app.theme.Appearance
import live.renoa.app.update.AppVersionSection
import live.renoa.rcp.PairingLink
import live.renoa.design.CardForm
import live.renoa.design.CardSection
import live.renoa.design.ChoicePicker
import live.renoa.design.DesignDialog
import live.renoa.design.DialogAction
import live.renoa.design.Palette
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.ValueRow
import live.renoa.design.bold
import live.renoa.design.plainButton
import live.renoa.design.semibold

private const val PUSH_PREFS = "push"
private const val ASKED_TO_NOTIFY = "asked-to-notify"

/**
 * The Settings tab: account overview, appearance on this phone, notification permission, signing
 * in a computer, app version, and signing out. [approveComputer] signs in the computer showing a
 * code and returns its name.
 */
@Composable
internal fun SettingsPage(
    state: HomeUiState,
    appearance: Appearance,
    onAppearance: (Appearance) -> Unit,
    onSignOut: () -> Unit,
    onNotificationsChanged: () -> Unit,
    approveComputer: suspend (String) -> String,
    bottomInset: Dp,
    onOpenSecrets: () -> Unit = {},
) {
    var confirmSignOut by remember { mutableStateOf(false) }
    var computerOpen by remember { mutableStateOf(false) }
    CardForm(
        Modifier.background(Palette.background).statusBarsPadding(),
        PaddingValues(start = 20.dp, top = 12.dp, end = 20.dp, bottom = bottomInset),
    ) {
        Text("Settings", Modifier.semantics { heading() }, style = Type.largeTitle.bold, color = Palette.text)
        AccountSection(state)
        CardSection(title = "Appearance", footer = "Only changes appearance on this device.") {
            row {
                ValueRow("Theme") {
                    ChoicePicker(appearance, Appearance.entries.map { it to it.label }, onAppearance, label = "Theme")
                }
            }
        }
        NotificationsSection(onNotificationsChanged)
        CardSection(footer = "Use Renoa on your computer as you.") {
            row { ComputerRow { computerOpen = true } }
        }
        CardSection(footer = "Keep service keys out of your environment; the proxy injects them only on requests to allowed hosts.") {
            row { NetworkSecretsRow(onOpenSecrets) }
        }
        AppVersionSection()
        CardSection {
            row {
                SignOutRow { confirmSignOut = true }
            }
        }
    }
    SignOutDialog(confirmSignOut, { confirmSignOut = false }, onSignOut)
    ComputerSheet(computerOpen, { computerOpen = false }, approveComputer)
}

/** Owner identity, live connection state, and quick studio totals inside Settings. */
@Composable
private fun AccountSection(state: HomeUiState) {
    val serverHost = PairingLink(LocalServerOrigin.current, "").displayHost
    CardSection(title = "Account") {
        row {
            Row(
                Modifier.fillMaxWidth().padding(vertical = 2.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(
                    Modifier.size(44.dp).clip(Capsule()).background(Palette.bubbleUser).clearAndSetSemantics {},
                    contentAlignment = Alignment.Center,
                ) {
                    val initial = state.ownerName?.trim()?.take(1)?.uppercase()
                    if (initial.isNullOrEmpty()) Symbol("person.fill", size = 22.dp, tint = Palette.tertiary)
                    else Text(initial, style = Type.system(18f, FontWeight.SemiBold), color = Palette.text)
                }
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        state.ownerName ?: "Signed in",
                        style = Type.body.semibold,
                        color = Palette.text,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        when (state.link) {
                            Link.Connected -> "Connected to Renoa"
                            Link.Connecting -> "Connecting to Renoa…"
                            Link.Lost -> "Reconnecting to Renoa…"
                            Link.SignedOut -> "Signed out"
                        },
                        style = Type.footnote,
                        color = Palette.secondary,
                    )
                }
            }
        }
        if (state.known) {
            row { ValueRow("Agents", "${state.roster.size}") }
            row { ValueRow("Routines", "${state.routines.count { it.on }} on") }
        }
        row { ValueRow("Server", serverHost) }
    }
}

@Composable
private fun ComputerRow(onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().plainButton(action = onClick),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Symbol("laptopcomputer", size = 20.dp, tint = Palette.text)
        Text("Sign in a computer", Modifier.weight(1f), style = Type.body, color = Palette.text)
        Symbol("chevron.right", size = 13.dp, tint = Palette.secondary)
    }
}

@Composable
private fun NetworkSecretsRow(onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().plainButton(action = onClick),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Symbol("key.fill", size = 20.dp, tint = Palette.text)
        Text("Network secrets", Modifier.weight(1f), style = Type.body, color = Palette.text)
        Symbol("chevron.right", size = 13.dp, tint = Palette.secondary)
    }
}

@Composable
private fun SignOutRow(onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().plainButton(action = onClick),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Symbol("rectangle.portrait.and.arrow.right", size = 20.dp, tint = Palette.danger)
        Text("Sign out", style = Type.body, color = Palette.danger)
    }
}

@Composable
private fun SignOutDialog(open: Boolean, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    DesignDialog(
        "Sign out of Renoa?",
        open,
        onDismiss,
        "This phone stops getting notifications from your agents, and messages that didn't send are dropped. Your agents and chats stay where they are; sign in again with a new code to return.",
    ) {
        listOf(DialogAction("Sign out", destructive = true, action = onConfirm))
    }
}

@Composable
private fun NotificationsSection(onNotificationsChanged: () -> Unit) {
    val preview = LocalInspectionMode.current
    val appContext = LocalContext.current
    var updates by remember { mutableIntStateOf(0) }
    val request =
        if (preview) {
            null
        } else {
            rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
                updates++
                onNotificationsChanged()
            }
        }
    val asked =
        if (preview) {
            false
        } else {
            rememberOnResume(updates) { appContext.getSharedPreferences(PUSH_PREFS, Context.MODE_PRIVATE).getBoolean(ASKED_TO_NOTIFY, false) }
        }
    val allowed =
        if (preview) {
            true
        } else {
            rememberOnResume(updates) {
                Notices.wanted(appContext) &&
                    (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                        ContextCompat.checkSelfPermission(appContext, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED)
            }
        }
    CardSection(
        title = "Notifications",
        footer = "Hear when an agent answers you, needs you, or a run fails. Notification previews follow your Android settings.",
    ) {
        row {
            ValueRow(
                "Notifications",
                when {
                    allowed -> "On"
                    asked -> "Off in Settings"
                    else -> "Turn on"
                },
                Modifier.plainButton {
                    if (!allowed && !asked && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && request != null) {
                        appContext.getSharedPreferences(PUSH_PREFS, Context.MODE_PRIVATE).edit { putBoolean(ASKED_TO_NOTIFY, true) }
                        request.launch(Manifest.permission.POST_NOTIFICATIONS)
                    } else {
                        openNotificationSettings(appContext)
                    }
                },
            )
        }
    }
}

@Composable
private fun <T> rememberOnResume(key: Any? = Unit, read: () -> T): T {
    val owner = LocalLifecycleOwner.current
    var value by remember(key) { mutableStateOf(read()) }
    DisposableEffect(owner, key) {
        val observer = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_RESUME) value = read() }
        owner.lifecycle.addObserver(observer)
        onDispose { owner.lifecycle.removeObserver(observer) }
    }
    return value
}

private fun openNotificationSettings(appContext: Context) {
    runCatching {
        appContext.startActivity(
            Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, appContext.packageName)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }
}
