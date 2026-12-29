package live.renoa.app.chat

import android.webkit.URLUtil
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.core.net.toUri
import com.mikepenz.markdown.annotator.DefaultAnnotatorSettings
import com.mikepenz.markdown.annotator.buildMarkdownAnnotatedString
import com.mikepenz.markdown.model.MarkdownAnnotator
import com.mikepenz.markdown.model.ReferenceLinkHandler
import com.mikepenz.markdown.model.markdownAnnotator
import com.mikepenz.markdown.utils.getUnescapedTextInNode
import com.mikepenz.markdown.utils.resolveImageAlt
import live.renoa.app.agents.HostLiveApp
import live.renoa.app.agents.HostSite
import live.renoa.app.agents.safeArtifactUrl
import live.renoa.app.library.librarySlug
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import org.intellij.markdown.MarkdownElementTypes
import org.intellij.markdown.MarkdownTokenTypes
import org.intellij.markdown.ast.ASTNode
import org.intellij.markdown.ast.findChildOfType
import org.intellij.markdown.flavours.gfm.GFMTokenTypes
import kotlin.uuid.Uuid

/** A web address: http or https in any case, or a bare `www.` one, which opens over https. */
internal fun isWebLink(uri: String): Boolean = URLUtil.isNetworkUrl(uri) || uri.startsWith("www.", ignoreCase = true)

/**
 * The file an agent shared, for a link `/s/<id>` as its `share_file` gave it. Renoa names a share
 * by its id in lowercase alone, so nothing else is one.
 */
internal fun sharedFile(uri: String): Uuid? = SHARED_FILE.matchEntire(uri)?.let { Uuid.parse(it.groupValues[1]) }

private val SHARED_FILE = Regex("/s/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")

/** Opens a file an agent shared, where a screen can show one; elsewhere a link to one is drawn as its words. */
internal val LocalSharedFiles = staticCompositionLocalOf<((Uuid) -> Unit)?> { null }

/** Opens a Library board when the owner taps a `renoa-library:<slug>` link. */
internal val LocalLibraryLinks = staticCompositionLocalOf<((String) -> Unit)?> { null }

/** The Host's known sites and live apps, and where a matching link opens in the app. */
internal class ArtifactLinks(
    val sites: List<HostSite> = emptyList(),
    val apps: List<HostLiveApp> = emptyList(),
    val open: (PreviewArtifact) -> Unit,
)

/** Opens a published site or live app in the in-app preview sheet when its address is known. */
internal val LocalArtifacts = staticCompositionLocalOf<ArtifactLinks?> { null }

private data class Origin(val scheme: String, val host: String, val port: Int)

private fun HttpUrl.origin(): Origin = Origin(scheme, host, port)

private fun underPath(target: HttpUrl, path: String): Boolean {
    val base = path.trimEnd('/')
    return target.encodedPath == base || target.encodedPath.startsWith("$base/")
}

private fun sameOrigin(left: HttpUrl, right: HttpUrl): Boolean =
    left.scheme == right.scheme && left.host == right.host && left.port == right.port

/**
 * A known Host published site or live app for [uri], matching its validated artifact address or
 * the same gateway origin with the exact `/sites/<name>/` or `/apps/<name>/` path. Ordinary web
 * addresses on any other origin return null and open in the browser as before.
 */
internal fun artifactForUri(uri: String, sites: List<HostSite>, apps: List<HostLiveApp>): PreviewArtifact? {
    val target = uri.toHttpUrlOrNull() ?: return null
    val bases = (sites.mapNotNull { safeArtifactUrl(it.url) } + apps.mapNotNull { safeArtifactUrl(it.url) }).mapNotNull { it.toHttpUrlOrNull() }
    val origins = bases.map { it.origin() }.toSet()
    sites.firstOrNull { site ->
        val base = safeArtifactUrl(site.url)?.toHttpUrlOrNull()
        if (base != null) sameOrigin(target, base) && underPath(target, base.encodedPath)
        else target.origin() in origins && underPath(target, "/sites/${site.name}/")
    }?.let { return PreviewArtifact.Site(it) }
    apps.firstOrNull { app ->
        val base = safeArtifactUrl(app.url)?.toHttpUrlOrNull()
        if (base != null) sameOrigin(target, base) && underPath(target, base.encodedPath)
        else target.origin() in origins && underPath(target, "/apps/${app.name}/")
    }?.let { return PreviewArtifact.LiveApp(it) }
    return null
}

/**
 * Opens a reply's links: a Library board through [library], a file an agent shared through [shared],
 * and a web address in the phone's browser through [platform]. Anything else does nothing.
 */
internal class WebLinks(
    private val platform: UriHandler,
    private val shared: ((Uuid) -> Unit)? = null,
    private val library: ((String) -> Unit)? = null,
    private val artifacts: ArtifactLinks? = null,
) : UriHandler {
    override fun openUri(uri: String) {
        val boardSlug = librarySlug(uri)
        if (boardSlug != null) return library?.invoke(boardSlug) ?: Unit
        val file = sharedFile(uri)
        if (file != null) return shared?.invoke(file) ?: Unit
        if (!isWebLink(uri)) return
        val web = if (URLUtil.isNetworkUrl(uri)) uri else "https://$uri"
        // An intent's scheme matches case-sensitively, so HTTP:// would find no browser.
        val normalized = runCatching { web.toUri().normalizeScheme().toString() }.getOrDefault(web)
        if (artifacts != null) {
            val artifact = artifactForUri(normalized, artifacts.sites, artifacts.apps)
            if (artifact != null) return artifacts.open(artifact)
        }
        runCatching { platform.openUri(normalized) }
    }
}

/**
 * How a reply's links and images become text. A link that is not a web address, a Library link
 * where [libraryLinks] is true, or a shared file where [shares] is true is drawn as its words
 * alone, so nothing looks tappable that is not; an image is drawn as its description, as a reply
 * loads nothing from the network. [links] resolves `[text][label]` references.
 */
internal class ReplyAnnotator(
    codeSpan: SpanStyle,
    highlight: SpanStyle,
    private val links: ReferenceLinkHandler,
    private val shares: Boolean = false,
    private val libraryLinks: Boolean = false,
) {
    val annotator: MarkdownAnnotator = markdownAnnotator { content, child -> annotate(content, child) }

    /** For a link's words drawn without the link: formatting kept, nothing tappable. */
    private val plain = DefaultAnnotatorSettings(TextLinkStyles(), codeSpan, annotator, highlightSpanStyle = highlight)

    private fun AnnotatedString.Builder.annotate(content: String, child: ASTNode): Boolean {
        val words: List<ASTNode>
        val destination: String?
        when (child.type) {
            MarkdownElementTypes.IMAGE -> {
                child.resolveImageAlt(content)?.let { append(it) }
                return true
            }
            MarkdownElementTypes.INLINE_LINK -> {
                words = child.findChildOfType(MarkdownElementTypes.LINK_TEXT)?.bracketed() ?: return false
                destination = child.findChildOfType(MarkdownElementTypes.LINK_DESTINATION)?.getUnescapedTextInNode(content)
            }
            MarkdownElementTypes.FULL_REFERENCE_LINK, MarkdownElementTypes.SHORT_REFERENCE_LINK -> {
                val label = child.findChildOfType(MarkdownElementTypes.LINK_LABEL) ?: return false
                val text = if (child.type == MarkdownElementTypes.FULL_REFERENCE_LINK) child.findChildOfType(MarkdownElementTypes.LINK_TEXT) else label
                words = text?.bracketed() ?: return false
                destination = links.find(label.getUnescapedTextInNode(content)).ifEmpty { null }
            }
            MarkdownElementTypes.AUTOLINK -> {
                val address = child.findChildOfType(MarkdownTokenTypes.AUTOLINK)?.getUnescapedTextInNode(content) ?: return false
                if (isWebLink(address)) return false
                append(address)
                return true
            }
            GFMTokenTypes.GFM_AUTOLINK, MarkdownTokenTypes.EMAIL_AUTOLINK -> {
                if (child.parent?.type == MarkdownElementTypes.LINK_TEXT) return false
                val address = child.getUnescapedTextInNode(content)
                if (child.type == GFMTokenTypes.GFM_AUTOLINK && isWebLink(address)) return false
                append(address)
                return true
            }
            else -> return false
        }
        // No destination: the library draws the words alone already.
        if (destination == null || isWebLink(destination) || (shares && sharedFile(destination) != null) || (libraryLinks && librarySlug(destination) != null)) return false
        buildMarkdownAnnotatedString(content, words, plain)
        return true
    }

    /** A `[ ... ]` node's children without its brackets. */
    private fun ASTNode.bracketed(): List<ASTNode>? = children.takeIf { it.size >= 2 }?.subList(1, children.size - 1)
}
