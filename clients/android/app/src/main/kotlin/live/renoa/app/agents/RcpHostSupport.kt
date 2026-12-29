package live.renoa.app.agents

import kotlin.time.Duration.Companion.seconds

/** How long making an agent waits for a node to offer its chat. */
internal val AGENT_JOIN_WITHIN = 30.seconds

/** How often making an agent asks whether a node offers its chat. */
internal val AGENT_JOIN_EVERY = 1.seconds

internal fun notYet(): Nothing = throw RepositoryException(Problem.NotYet, "the Host cannot change this from the app yet")

internal fun AgentRecord.toProfile(agentId: String): AgentProfile =
    AgentProfile(agentId, name, operational.purpose.orEmpty(), abilities = emptyList(), model = operational.model)
