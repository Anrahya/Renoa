package live.renoa.app.chat

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.webkit.MimeTypeMap
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.ui.platform.UriHandler
import androidx.core.content.FileProvider
import live.renoa.app.SHARED_FILES
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.job
import kotlinx.coroutines.withContext
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File
import java.io.IOException
import java.net.URLDecoder
import java.util.concurrent.TimeUnit

/** Where a file the phone has no page for is kept to hand to an app that opens it: one at a time. */
internal const val SHARED_FILE_DIR = "shared"

/** A file fetched to hand to another app, and its media type without parameters. */
internal class Fetched(val file: File, val type: String)

/** Shared viewer copy, kept in one place for both the preview chrome and its tests. */
internal const val OPENING_FILE = "Opening the file"
internal const val NOT_OPENED = "This file could not be opened. Try again."

// The coordinator reads each part from the Host as it sends it, so a slow Host is slow between bytes.
internal val sharedHttp: OkHttpClient by lazy { OkHttpClient.Builder().readTimeout(60, TimeUnit.SECONDS).build() }

/**
 * A sandboxed view for a shared file, site or live app. Scripts may run, but the view lends it no
 * file, no app content, no bridge and no new windows; only http(s) stays loadable, and pages can
 * leave the view only for a same-artifact address or an owner tap on an external link.
 */
@SuppressLint("SetJavaScriptEnabled")
internal fun artifactWebView(
    context: Context,
    browser: UriHandler,
    stayUnder: HttpUrl? = null,
    onDownload: (() -> Unit)? = null,
    onGone: () -> Unit,
): WebView =
    WebView(context).apply {
        settings.javaScriptEnabled = true
        settings.allowFileAccess = false
        settings.allowContentAccess = false
        settings.javaScriptCanOpenWindowsAutomatically = false
        settings.setSupportMultipleWindows(false)
        settings.builtInZoomControls = true
        settings.displayZoomControls = false
        settings.loadWithOverviewMode = true
        settings.useWideViewPort = true
        if (onDownload != null) setDownloadListener { _, _, _, _, _ -> onDownload() }
        webViewClient = ArtifactPage(browser, stayUnder, onGone)
    }

/**
 * Where a preview page may go. An address under [stayUnder] stays in the view; a web link the
 * owner taps outside it opens in the phone's browser. The page never leaves on its own, by a
 * script or redirect, and non-http(s) schemes (javascript:, file:, content:, intent:) are refused.
 * A crashed renderer goes to [onGone] rather than taking the app with it.
 */
internal open class ArtifactPage(
    private val browser: UriHandler,
    private val stayUnder: HttpUrl?,
    private val onGone: () -> Unit,
) : WebViewClient() {
    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
        // Scheme allowlisting comes first so no subframe can load javascript:, file:, content: or intent:.
        val target = request.url.toString().toHttpUrlOrNull() ?: return true
        if (!request.isForMainFrame) return false
        if (stayUnder != null && sameArtifact(target, stayUnder)) return false
        if (request.hasGesture() && !request.isRedirect) WebLinks(browser).openUri(target.toString())
        return true
    }

    override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
        onGone()
        return true
    }
}

/** A shared file's page has nowhere to stay: an external tap opens the browser, nothing else leaves. */
internal class SharedPage(browser: UriHandler, onGone: () -> Unit) : ArtifactPage(browser, stayUnder = null, onGone)

private fun sameArtifact(target: HttpUrl, base: HttpUrl): Boolean {
    if (target.scheme != base.scheme || target.host != base.host || target.port != base.port) return false
    val basePath = base.encodedPath.trimEnd('/')
    return target.encodedPath == basePath || target.encodedPath.startsWith("$basePath/")
}

/**
 * Fetches the file at [url] into [dir], in place of the one fetched before, named as Renoa names it.
 * A body that ends short of its stated length fails and keeps nothing; cancelling stops the call.
 */
internal suspend fun fetchShared(http: OkHttpClient, url: String, dir: File): Fetched =
    withContext(Dispatchers.IO) {
        val call = http.newCall(Request.Builder().url(url).build())
        val stop = currentCoroutineContext().job.invokeOnCompletion { call.cancel() }
        try {
            call.execute().use { response ->
                if (!response.isSuccessful) throw IOException("the shared file answered ${response.code}")
                dir.deleteRecursively()
                dir.mkdirs()
                val file = File(dir, sharedName(response.header("Content-Disposition")))
                try {
                    var written = 0L
                    response.body.byteStream().use { input ->
                        file.outputStream().use { output ->
                            val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
                            while (true) {
                                currentCoroutineContext().ensureActive()
                                val read = input.read(buffer)
                                if (read < 0) break
                                written += read
                                output.write(buffer, 0, read)
                            }
                        }
                    }
                    val length = response.body.contentLength()
                    if (length >= 0 && written != length) throw IOException("the shared file ended at $written of $length bytes")
                } catch (failed: Exception) {
                    file.delete()
                    throw failed
                }
                Fetched(file, mediaType(response.body.contentType()?.let { "${it.type}/${it.subtype}" }, file.name))
            }
        } finally {
            stop.dispose()
        }
    }

/**
 * The type an app opens [name] as: Renoa's, unless it is the generic one, which no app offers to
 * open, and the name's extension says better.
 */
internal fun mediaType(served: String?, name: String): String =
    served?.takeIf { it != GENERIC_TYPE }
        ?: MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
        ?: GENERIC_TYPE

private const val GENERIC_TYPE = "application/octet-stream"

/**
 * The name Renoa gives a shared file, from its `filename*=UTF-8''…` disposition, as a name alone:
 * no folder, and never a hidden file. Without one it is "file".
 */
internal fun sharedName(disposition: String?): String {
    val encoded = disposition?.let { NAMED.find(it)?.groupValues?.get(1) } ?: return FALLBACK_NAME
    val name = runCatching { URLDecoder.decode(encoded.replace("+", "%2B"), "UTF-8") }.getOrNull() ?: return FALLBACK_NAME
    return fitted(name.substringAfterLast('/').substringAfterLast('\\').trimStart('.')).ifEmpty { FALLBACK_NAME }
}

/** [name] cut, whole characters at a time, to the 255 bytes a file system keeps for one. */
private fun fitted(name: String): String {
    var bytes = 0
    var end = 0
    while (end < name.length) {
        val next = name.offsetByCodePoints(end, 1)
        bytes += name.substring(end, next).toByteArray(Charsets.UTF_8).size
        if (bytes > MAX_NAME_BYTES) break
        end = next
    }
    return name.substring(0, end)
}

private val NAMED = Regex("filename\\*=UTF-8''([^;\\s]+)", RegexOption.IGNORE_CASE)
private const val FALLBACK_NAME = "file"
private const val MAX_NAME_BYTES = 255

/** Hands [fetched] to the app the owner opens it with. */
internal fun openElsewhere(context: Context, fetched: Fetched) {
    val uri = FileProvider.getUriForFile(context, context.packageName + SHARED_FILES, fetched.file)
    val open = Intent(Intent.ACTION_VIEW).setDataAndType(uri, fetched.type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    open.clipData = ClipData.newRawUri(fetched.file.name, uri)
    context.startActivity(open)
}
