package live.renoa.app.agents

import java.util.UUID

/** In-memory network secret storage for previews and tests, mirroring the Host's idempotent rules. */
internal class FakeSecrets(
    private val now: () -> Long = { System.currentTimeMillis() },
    seeds: List<NetworkSecret> = emptyList(),
) {
    private val lock = Any()
    private val secrets = seeds.toMutableList()
    private val receipts = mutableMapOf<String, Pair<CreateNetworkSecret, NetworkSecret>>()

    fun list(): List<NetworkSecret> = synchronized(lock) { secrets.toList() }

    fun create(request: CreateNetworkSecret): NetworkSecret =
        synchronized(lock) {
            val draft = NetworkSecretDraft(request.name, request.secretValue, request.allowedHosts, request.authFormat, request.placeholderEnvVar)
            NetworkSecretRules.validate(draft)?.let { throw RepositoryException(Problem.Invalid, it, "invalid_secret") }
            val normalized = NetworkSecretRules.normalized(draft) ?: throw RepositoryException(Problem.Invalid, "That secret is not valid.", "invalid_secret")
            val logical =
                request.copy(
                    name = normalized.name,
                    allowedHosts = normalized.allowedHosts,
                    authFormat = normalized.authFormat,
                    placeholderEnvVar = normalized.placeholderEnvVar,
                )
            receipts[request.operationId]?.let { (original, existing) ->
                if (original != logical) {
                    throw RepositoryException(Problem.Conflict, "That request was already used for something else.", "operation_reused")
                }
                return existing
            }
            if (secrets.any { it.placeholderEnvVar == normalized.placeholderEnvVar }) {
                throw RepositoryException(Problem.Conflict, "Another secret already uses that placeholder name.", "placeholder_env_var_conflict")
            }
            val id = UUID.randomUUID().toString()
            val at = now()
            val meta = NetworkSecret(id, normalized.name, normalized.allowedHosts, normalized.authFormat, normalized.placeholderEnvVar, at, at)
            receipts[request.operationId] = logical to meta
            secrets += meta
            meta
        }

    fun delete(id: String): Boolean =
        synchronized(lock) {
            val removed = secrets.removeAll { it.id == id }
            if (removed) receipts.entries.removeAll { (_, pair) -> pair.second.id == id }
            removed
        }
}
