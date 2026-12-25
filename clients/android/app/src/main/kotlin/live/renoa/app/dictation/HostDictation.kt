package live.renoa.app.dictation

import live.renoa.app.agents.HostClient
import live.renoa.rcp.HostMethod

/** Requests short-lived Vertex live dictation parameters from the owner's Host over RCP. */
internal class HostDictation(private val host: HostClient) {
    suspend fun mint(): DictationToken =
        host.call(HostMethod.Post, "/v1/host/dictation/token", null, DictationToken.serializer())
}
