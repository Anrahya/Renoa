package live.renoa.app.library

import kotlinx.serialization.Serializable
import live.renoa.app.agents.HostClient
import live.renoa.rcp.HostMethod
import java.net.URLEncoder

@Serializable
private data class DeleteReceipt(val deleted: Boolean = true)

/** Host `/v1/host/library` operations over RCP, matching `clients/mac/src/library/`. */
internal class HostLibrary(private val host: HostClient) {
    suspend fun list(cursor: String? = null): LibraryPage {
        val path =
            if (cursor == null) {
                "/v1/host/library"
            } else {
                "/v1/host/library/after/${cursor.encodedSegment()}"
            }
        return host.call(HostMethod.Get, path, null, LibraryPage.serializer())
    }

    suspend fun get(slug: String): LibraryItem =
        host.call(HostMethod.Get, "/v1/host/library/${slug.encodedSegment()}", null, LibraryItem.serializer())

    suspend fun patch(slug: String, patch: LibraryPatch): LibraryItem {
        val body = libraryJson.encodeToString(LibraryPatch.serializer(), patch)
        return host.call(HostMethod.Post, "/v1/host/library/${slug.encodedSegment()}/patch", body, LibraryItem.serializer())
    }

    suspend fun delete(slug: String, delete: LibraryDelete) {
        val body = libraryJson.encodeToString(LibraryDelete.serializer(), delete)
        host.call(HostMethod.Post, "/v1/host/library/${slug.encodedSegment()}/delete", body, DeleteReceipt.serializer())
    }
}

private fun String.encodedSegment(): String = URLEncoder.encode(this, "UTF-8").replace("+", "%20")
