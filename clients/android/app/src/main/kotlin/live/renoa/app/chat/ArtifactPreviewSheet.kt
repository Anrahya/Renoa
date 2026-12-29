package live.renoa.app.chat

import android.content.ActivityNotFoundException
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.kyant.shapes.Capsule
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import live.renoa.app.agents.HostAppState
import live.renoa.app.agents.HostLiveApp
import live.renoa.app.agents.HostSite
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.safeArtifactUrl
import live.renoa.app.agents.wordsOr
import live.renoa.design.DesignSheet
import live.renoa.design.Palette
import live.renoa.design.SecondaryButton
import live.renoa.design.Spinner
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.rememberPress
import live.renoa.design.semibold
import live.renoa.design.tonalSurface
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.io.File
import java.io.IOException
import kotlin.uuid.Uuid

/** One previewable artifact: a shared file, a published site, or a supervised live app. */
internal sealed interface PreviewArtifact {
    val key: String
    val title: String

    data class Shared(val share: Uuid) : PreviewArtifact {
        override val key: String get() = "share:$share"
        override val title: String get() = "Shared file"
    }

    data class Site(val site: HostSite) : PreviewArtifact {
        override val key: String get() = "site:${site.name}"
        override val title: String get() = site.name
    }

    data class LiveApp(val app: HostLiveApp) : PreviewArtifact {
        override val key: String get() = "app:${app.name}"
        override val title: String get() = app.name
    }
}

private sealed interface ArtifactBody {
    data object Loading : ArtifactBody
    data class Page(val url: String, val stayUnder: HttpUrl?) : ArtifactBody
    data class Words(val text: String) : ArtifactBody
}

private const val SITE_GUIDANCE = "This site isn't ready to preview yet. Turn on the Host's site gateway, then publish it again."
private const val APP_GUIDANCE = "This app isn't ready to preview yet. Turn on the Host's site gateway, then start it again."

private fun pageFor(url: String?, guidance: String): ArtifactBody {
    val safe = safeArtifactUrl(url) ?: return ArtifactBody.Words(guidance)
    return ArtifactBody.Page(safe, safe.toHttpUrlOrNull())
}

@Composable
internal fun ArtifactPreviewSheet(
    artifact: PreviewArtifact?,
    origin: String,
    from: String = "",
    linkTo: suspend (Uuid) -> String,
    onClose: () -> Unit,
    onStopApp: (suspend (String) -> Unit)? = null,
    onUnpublishSite: (suspend (String) -> Unit)? = null,
) {
    var expanded by remember(artifact?.key) { mutableStateOf(false) }
    if (expanded && artifact != null) {
        BackHandler { expanded = false }
        Box(
            Modifier.fillMaxSize().background(Palette.background)
                .pointerInput(Unit) { awaitEachGesture { awaitFirstDown(requireUnconsumed = false).consume() } }
                .statusBarsPadding().navigationBarsPadding(),
        ) {
            ArtifactSheetContent(
                artifact = artifact,
                origin = origin,
                from = from,
                linkTo = linkTo,
                expanded = true,
                onExpand = { expanded = false },
                onClose = { expanded = false; onClose() },
                onStopApp = onStopApp,
                onUnpublishSite = onUnpublishSite,
            )
        }
        return
    }
    DesignSheet(artifact, onDismiss = onClose) { current ->
        ArtifactSheetContent(
            artifact = current,
            origin = origin,
            from = from,
            linkTo = linkTo,
            expanded = false,
            onExpand = { expanded = true },
            onClose = onClose,
            onStopApp = onStopApp,
            onUnpublishSite = onUnpublishSite,
        )
    }
}

@Composable
private fun ArtifactSheetContent(
    artifact: PreviewArtifact,
    origin: String,
    from: String,
    linkTo: suspend (Uuid) -> String,
    expanded: Boolean,
    onExpand: () -> Unit,
    onClose: () -> Unit,
    onStopApp: (suspend (String) -> Unit)?,
    onUnpublishSite: (suspend (String) -> Unit)?,
) {
    val context = LocalContext.current
    val browser = LocalUriHandler.current
    val scope = rememberCoroutineScope()
    val identity = when (artifact) {
        is PreviewArtifact.Shared -> "${artifact.key}|$origin"
        is PreviewArtifact.Site -> "${artifact.key}|${artifact.site.url.orEmpty()}"
        is PreviewArtifact.LiveApp -> "${artifact.key}|${artifact.app.url.orEmpty()}"
    }
    var body by remember(identity) {
        mutableStateOf(
            when (artifact) {
                is PreviewArtifact.Shared -> ArtifactBody.Loading
                is PreviewArtifact.Site -> pageFor(artifact.site.url, SITE_GUIDANCE)
                is PreviewArtifact.LiveApp -> pageFor(artifact.app.url, APP_GUIDANCE)
            },
        )
    }
    var busy by remember(artifact.key) { mutableStateOf(false) }
    var notice by remember(artifact.key) { mutableStateOf<String?>(null) }
    var fetching by remember(identity) { mutableStateOf(false) }

    fun report(refused: RepositoryException, fallback: String) {
        notice = refused.wordsOr(fallback)
    }

    LaunchedEffect(identity) {
        if (artifact !is PreviewArtifact.Shared) return@LaunchedEffect
        try {
            val path = linkTo(artifact.share)
            val url = safeArtifactUrl(origin.trimEnd('/') + path)
            body = if (url == null) ArtifactBody.Words(NOT_OPENED) else ArtifactBody.Page(url, null)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (refused: RepositoryException) {
            body = ArtifactBody.Words(refused.wordsOr(NOT_OPENED))
        } catch (_: IOException) {
            body = ArtifactBody.Words(NOT_OPENED)
        } catch (_: RuntimeException) {
            body = ArtifactBody.Words(NOT_OPENED)
        }
    }

    val relativeUrl = when (artifact) {
        is PreviewArtifact.Shared -> null
        is PreviewArtifact.Site -> safeArtifactUrl(artifact.site.url)
        is PreviewArtifact.LiveApp -> safeArtifactUrl(artifact.app.url)
    }
    val canOpenBrowser = artifact is PreviewArtifact.Shared || relativeUrl != null
    val openInBrowser: () -> Unit = open@{
        if (busy) return@open
        notice = null
        if (artifact is PreviewArtifact.Shared) {
            busy = true
            scope.launch {
                try {
                    val path = linkTo(artifact.share)
                    val url = safeArtifactUrl(origin.trimEnd('/') + path)
                    if (url == null) notice = NOT_OPENED else runCatching { browser.openUri(url) }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (refused: RepositoryException) {
                    report(refused, NOT_OPENED)
                } catch (_: IOException) {
                    notice = NOT_OPENED
                } catch (_: RuntimeException) {
                    notice = NOT_OPENED
                } finally {
                    busy = false
                }
            }
        } else if (relativeUrl != null) {
            runCatching { browser.openUri(relativeUrl) }
        }
    }
    val stopApp: () -> Unit = stop@{
        val app = (artifact as? PreviewArtifact.LiveApp)?.app ?: return@stop
        if (busy || onStopApp == null) return@stop
        busy = true
        notice = null
        scope.launch {
            try {
                onStopApp.invoke(app.name)
                notice = "Stopped ${app.name}."
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (refused: RepositoryException) {
                report(refused, "That app could not be stopped. Try again.")
            } finally {
                busy = false
            }
        }
    }
    val unpublish: () -> Unit = unpublish@{
        val site = (artifact as? PreviewArtifact.Site)?.site ?: return@unpublish
        if (busy || onUnpublishSite == null) return@unpublish
        busy = true
        notice = null
        scope.launch {
            try {
                onUnpublishSite.invoke(site.name)
                notice = "Unpublished ${site.name}."
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (refused: RepositoryException) {
                report(refused, "That site could not be unpublished. Try again.")
            } finally {
                busy = false
            }
        }
    }
    val fetch: () -> Unit = fetch@{
        val share = (artifact as? PreviewArtifact.Shared)?.share ?: return@fetch
        if (fetching) return@fetch
        fetching = true
        scope.launch {
            try {
                val path = linkTo(share)
                val url = safeArtifactUrl(origin.trimEnd('/') + path) ?: throw IOException("unsafe share link")
                val fetched = fetchShared(sharedHttp, url, File(context.cacheDir, SHARED_FILE_DIR))
                openElsewhere(context, fetched)
                onClose()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (refused: RepositoryException) {
                body = ArtifactBody.Words(refused.wordsOr(NOT_OPENED))
            } catch (_: IOException) {
                body = ArtifactBody.Words(NOT_OPENED)
            } catch (_: ActivityNotFoundException) {
                body = ArtifactBody.Words("No app on this phone opens this file.")
            } catch (_: RuntimeException) {
                body = ArtifactBody.Words(NOT_OPENED)
            } finally {
                fetching = false
            }
        }
    }

    Column(Modifier.fillMaxSize().background(Palette.background)) {
        Box(Modifier.fillMaxWidth().height(52.dp).padding(horizontal = 12.dp)) {
            val (closeSource, closePressed) = rememberPress()
            Box(
                Modifier.align(Alignment.CenterStart).minimumInteractiveComponentSize().size(40.dp)
                    .tonalSurface(Capsule(), pressed = closePressed)
                    .clickable(closeSource, null, role = Role.Button, onClick = onClose)
                    .semantics { contentDescription = "Close" },
                contentAlignment = Alignment.Center,
            ) { Symbol("chevron.left", size = 26.dp, tint = Palette.text) }
            val heading = when {
                artifact is PreviewArtifact.Shared && from.isNotBlank() -> "From $from"
                else -> artifact.title
            }
            Text(
                heading,
                Modifier.align(Alignment.Center).padding(horizontal = 56.dp),
                style = Type.system(13f).semibold,
                color = Palette.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            val (expandSource, expandPressed) = rememberPress()
            Box(
                Modifier.align(Alignment.CenterEnd).minimumInteractiveComponentSize().size(40.dp)
                    .tonalSurface(Capsule(), pressed = expandPressed)
                    .clickable(expandSource, null, role = Role.Button, onClick = onExpand)
                    .semantics { contentDescription = if (expanded) "Back to sheet" else "Expand" },
                contentAlignment = Alignment.Center,
            ) {
                Symbol(if (expanded) "arrow.down.right.and.arrow.up.left" else "arrow.up.right", size = 20.dp, tint = Palette.text)
            }
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            val app = (artifact as? PreviewArtifact.LiveApp)?.app
            if (app != null) {
                val status = when (app.state) {
                    HostAppState.Running -> "Running"
                    HostAppState.Stopped -> "Stopped"
                    HostAppState.Failed -> "Failed"
                }
                val tint = when (app.state) {
                    HostAppState.Running -> Palette.running
                    HostAppState.Failed -> Palette.danger
                    HostAppState.Stopped -> Palette.secondary
                }
                Text(status, Modifier.tonalSurface(Capsule(), fill = Palette.surface, border = Palette.border).padding(horizontal = 10.dp, vertical = 5.dp), style = Type.caption.medium, color = tint)
            }
            SecondaryButton("Open in browser", enabled = canOpenBrowser && !busy, action = openInBrowser)
            if (app != null && app.state == HostAppState.Running && onStopApp != null) {
                SecondaryButton("Stop", enabled = !busy, action = stopApp)
            }
            if (artifact is PreviewArtifact.Site && onUnpublishSite != null) {
                SecondaryButton("Unpublish", enabled = !busy, action = unpublish)
            }
        }
        notice?.let {
            Text(it, Modifier.padding(horizontal = 20.dp, vertical = 4.dp), style = Type.footnote, color = Palette.secondary)
        }
        Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.Center) {
            when (val current = body) {
                ArtifactBody.Loading ->
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        Spinner(size = 14.dp)
                        Text(OPENING_FILE, style = Type.subheadline, color = Palette.secondary)
                    }
                is ArtifactBody.Words ->
                    Text(current.text, Modifier.padding(horizontal = 32.dp), style = Type.subheadline, color = Palette.secondary, textAlign = TextAlign.Center)
                is ArtifactBody.Page -> key(current.url, identity) {
                    AndroidView(
                        factory = { viewContext ->
                            artifactWebView(
                                viewContext,
                                browser,
                                stayUnder = current.stayUnder,
                                onDownload = if (artifact is PreviewArtifact.Shared) fetch else null,
                                onGone = { body = ArtifactBody.Words(NOT_OPENED) },
                            ).apply { loadUrl(current.url) }
                        },
                        modifier = Modifier.fillMaxSize(),
                        onRelease = { it.destroy() },
                    )
                }
            }
        }
    }
}
