package live.renoa.app.agents

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/** The Host accepts 0 (off) or 1 to 24 hours between heartbeat check-ins. */
const val MAX_HEARTBEAT_HOURS = 24

@Serializable
internal data class HeartbeatState(@SerialName("heartbeat_hours") val hours: Int)

/** Whether [hours] is a heartbeat interval the Host accepts. */
fun validHeartbeatHours(hours: Int): Boolean = hours in 0..MAX_HEARTBEAT_HOURS

internal fun requireHeartbeatHours(hours: Int) {
    if (!validHeartbeatHours(hours)) {
        throw RepositoryException(Problem.Invalid, "The heartbeat must be off or between 1 and 24 hours apart.")
    }
}

/** The idempotent `PUT /v1/host/agents/{id}/heartbeat` body. */
internal fun heartbeatBody(operationId: String, hours: Int): String {
    requireHeartbeatHours(hours)
    return buildJsonObject {
        put("operation_id", operationId)
        put("heartbeat_hours", hours)
    }.toString()
}

/** How a heartbeat interval reads in the picker. */
fun heartbeatWords(hours: Int): String =
    when (hours) {
        0 -> "Off"
        1 -> "Every hour"
        else -> "Every $hours hours"
    }

/** The fake's heartbeat storage, with the same idempotent operation rule as the Host. */
internal class HeartbeatBook {
    private val hours = mutableMapOf<String, Int>()
    private val operations = mutableMapOf<String, Pair<String, Int>>()

    fun stored(agentId: String): Int? = hours[agentId]

    fun set(agentId: String, value: Int, operationId: String): Int {
        requireHeartbeatHours(value)
        operations[operationId]?.let { (owner, previous) ->
            if (owner != agentId || previous != value) {
                throw RepositoryException(Problem.Conflict, "That operation was used for another change.")
            }
            return previous
        }
        operations[operationId] = agentId to value
        hours[agentId] = value
        return value
    }
}
