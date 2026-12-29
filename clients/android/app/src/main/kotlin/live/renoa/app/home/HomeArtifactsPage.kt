package live.renoa.app.home

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import live.renoa.app.agents.HostAppState
import live.renoa.app.agents.HostLiveApp
import live.renoa.app.agents.HostSite
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.wordsOr
import live.renoa.app.chat.PreviewArtifact
import live.renoa.design.CardSection
import live.renoa.design.Palette
import live.renoa.design.SecondaryButton
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.semibold

/** Published sites and live apps the owner can preview, stop or unpublish from the Renoa tab. */
@Composable
internal fun HomeArtifactsPage(state: HomeUiState, act: RenoaActions) {
    if (HomePage.Artifacts in state.unread) return Unread("Published sites and live apps could not be read.") { act.retry(HomePage.Artifacts) }
    val snapshot = state.artifacts ?: return LoadingPage("Checking published sites and live apps…")
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<String?>(null) }
    var confirming by remember { mutableStateOf<String?>(null) }

    fun runAction(key: String, success: String, fallback: String, work: suspend () -> Unit) {
        if (busy != null) return
        busy = key
        notice = null
        scope.launch {
            try {
                work()
                notice = success
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (refused: RepositoryException) {
                notice = refused.wordsOr(fallback)
            } finally {
                busy = null
            }
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        notice?.let { Text(it, Modifier.padding(horizontal = 2.dp), style = Type.footnote, color = Palette.secondary) }
        if (snapshot.sites.isEmpty() && snapshot.apps.isEmpty()) {
            Empty("Nothing published yet", "Ask an agent to publish a site or start a live app, and it appears here.")
        } else {
            if (snapshot.sites.isNotEmpty()) {
                CardSection(title = "Published sites", footer = "Preview a site here, or unpublish it when it is no longer needed.") {
                    for (site in snapshot.sites) {
                        row {
                            SiteRow(
                                site = site,
                                enabled = busy == null,
                                confirming = confirming == site.name,
                                onPreview = { act.preview(PreviewArtifact.Site(site)) },
                                onUnpublish = { confirming = site.name },
                                onConfirm = {
                                    confirming = null
                                    runAction("site:${site.name}", "Unpublished ${site.name}.", "That site could not be unpublished. Try again.") {
                                        act.unpublishSite(site.name)
                                    }
                                },
                                onCancel = { confirming = null },
                            )
                        }
                    }
                }
            }
            if (snapshot.apps.isNotEmpty()) {
                CardSection(title = "Live apps", footer = "A running app can be previewed here or stopped; a stopped app starts again when asked.") {
                    for (app in snapshot.apps) {
                        row {
                            LiveAppRow(
                                app = app,
                                enabled = busy == null,
                                onPreview = { act.preview(PreviewArtifact.LiveApp(app)) },
                                onStop = {
                                    runAction("app:${app.name}", "Stopped ${app.name}.", "That app could not be stopped. Try again.") {
                                        act.stopApp(app.name)
                                    }
                                },
                            )
                        }
                    }
                }
            }
        }
        SecondaryButton("Refresh", enabled = busy == null) { act.retry(HomePage.Artifacts) }
    }
}

@Composable
private fun SiteRow(
    site: HostSite,
    enabled: Boolean,
    confirming: Boolean,
    onPreview: () -> Unit,
    onUnpublish: () -> Unit,
    onConfirm: () -> Unit,
    onCancel: () -> Unit,
) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(site.name, style = Type.subheadline.semibold, color = Palette.text)
                Text(site.path, style = Type.caption, color = Palette.secondary)
            }
            if (confirming) {
                SecondaryButton("Confirm", enabled = enabled, action = onConfirm)
                SecondaryButton("Cancel", enabled = enabled, action = onCancel)
            } else {
                SecondaryButton("Preview", enabled = enabled, action = onPreview)
                SecondaryButton("Unpublish", enabled = enabled, action = onUnpublish)
            }
        }
        if (confirming) {
            Text("Unpublish ${site.name}?", Modifier.fillMaxWidth(), style = Type.caption.medium, color = Palette.secondary)
        }
    }
}

@Composable
private fun LiveAppRow(
    app: HostLiveApp,
    enabled: Boolean,
    onPreview: () -> Unit,
    onStop: () -> Unit,
) {
    val status = when (app.state) {
        HostAppState.Running -> "Running"
        HostAppState.Stopped -> "Stopped"
        HostAppState.Failed -> "Failed"
    }
    val tint = when (app.state) {
        HostAppState.Running -> Palette.running
        HostAppState.Stopped -> Palette.secondary
        HostAppState.Failed -> Palette.danger
    }
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(app.name, style = Type.subheadline.semibold, color = Palette.text)
            Text("$status · ${app.path}", style = Type.caption, color = tint)
        }
        SecondaryButton("Preview", enabled = enabled, action = onPreview)
        if (app.state == HostAppState.Running) {
            SecondaryButton("Stop", enabled = enabled, action = onStop)
        }
    }
}
