package live.renoa.app.agents

import live.renoa.app.dictation.HostDictation
import live.renoa.app.library.HostLibrary
import live.renoa.rcp.RcpSurface

/**
 * The Host control services one repository uses, wired once around its [HostClient]. Keeping their
 * construction here leaves [RcpAgentRepository] to own connection, chat rooms, and publishing.
 */
internal class HostServices(surface: RcpSurface, changed: () -> Unit) {
    val hostClient = HostClient(surface)
    val host = HostAgents(hostClient)
    val modelCatalog = ModelCatalogCache(host::options)
    val profiles = HostProfiles(host)
    val owner = HostOwner(hostClient)
    val uploads = HostUploads(hostClient)
    val heldRoutines = HeldRoutines(HostRoutines(hostClient), changed = changed)
    val hostFeed = HostFeed(hostClient)
    val heldFeed = HeldFeed(hostFeed, changed = changed)
    val hostLibrary = HostLibrary(hostClient)
    val hostDictation = HostDictation(hostClient)
    val hostArtifacts = HostArtifacts(hostClient)
    val hostSecrets = HostSecrets(hostClient)
}
