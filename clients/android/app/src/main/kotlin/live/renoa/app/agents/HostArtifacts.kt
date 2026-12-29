package live.renoa.app.agents

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import live.renoa.rcp.HostMethod
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import java.net.URLEncoder

/** A published static site as the Host lists it, at `/sites/<name>/`. */
@Serializable
data class HostSite(
    val name: String,
    @SerialName("agent_id") val agentId: String,
    @SerialName("source_folder") val sourceFolder: String,
    @SerialName("file_count") val fileCount: Long,
    @SerialName("total_bytes") val totalBytes: Long,
    @SerialName("published_at_ms") val publishedAtMs: Long,
    val path: String,
    val url: String? = null,
)

/** A supervised live app's state, as the Host names it. */
@Serializable
enum class HostAppState {
    @SerialName("running") Running,
    @SerialName("stopped") Stopped,
    @SerialName("failed") Failed,
}

/** A live app as the Host lists it, at `/apps/<name>/`. */
@Serializable
data class HostLiveApp(
    val name: String,
    @SerialName("agent_id") val agentId: String,
    @SerialName("source_folder") val sourceFolder: String,
    val command: String,
    val port: Int,
    val state: HostAppState,
    @SerialName("failure_reason") val failureReason: String? = null,
    @SerialName("updated_at_ms") val updatedAtMs: Long,
    @SerialName("last_active_ms") val lastActiveMs: Long,
    val path: String,
    val url: String? = null,
)

/** The Host artifact lists a screen last read. */
data class HostArtifactsSnapshot(
    val sites: List<HostSite> = emptyList(),
    val apps: List<HostLiveApp> = emptyList(),
    val loaded: Boolean = false,
)

/** `POST /v1/host/sites/{name}/unpublish` receipt. */
@Serializable
internal data class HostUnpublish(val name: String, val unpublished: Boolean)

@Serializable
private data class SitesAnswer(val sites: List<HostSite>)

@Serializable
private data class AppsAnswer(val apps: List<HostLiveApp>)

/**
 * Only an absolute http(s) address with no control characters may load in a preview or open in a
 * browser. OkHttp's [toHttpUrlOrNull] accepts http and https alone, so every other scheme fails.
 */
fun safeArtifactUrl(raw: String?): String? {
    val value = raw?.trim() ?: return null
    if (value.isEmpty() || value.any { it.isISOControl() || it.isWhitespace() }) return null
    val parsed = value.toHttpUrlOrNull() ?: return null
    return if (parsed.host.isNotEmpty()) value else null
}

/** Host `/v1/host/sites` and `/v1/host/apps` reads and controls over RCP. */
internal class HostArtifacts(private val host: HostClient) {
    suspend fun sites(): List<HostSite> =
        host.call(HostMethod.Get, "/v1/host/sites", null, SitesAnswer.serializer()).sites

    suspend fun apps(): List<HostLiveApp> =
        host.call(HostMethod.Get, "/v1/host/apps", null, AppsAnswer.serializer()).apps

    suspend fun unpublish(name: String): Boolean {
        val receipt =
            host.call(
                HostMethod.Post,
                "/v1/host/sites/${name.encodedSegment()}/unpublish",
                "{}",
                HostUnpublish.serializer(),
            )
        if (receipt.name != name) throw RepositoryException(Problem.Unavailable, "the Host answered an unpublish for another site")
        return receipt.unpublished
    }

    suspend fun stop(name: String): HostLiveApp {
        val stopped =
            host.call(
                HostMethod.Post,
                "/v1/host/apps/${name.encodedSegment()}/stop",
                "{}",
                HostLiveApp.serializer(),
            )
        if (stopped.name != name) throw RepositoryException(Problem.Unavailable, "the Host answered a stop for another app")
        return stopped
    }
}

private fun String.encodedSegment(): String = URLEncoder.encode(this, "UTF-8").replace("+", "%20")
