@file:UseSerializers(StrictUuidSerializer::class)

package live.renoa.rcp

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.UseSerializers
import kotlinx.serialization.json.JsonClassDiscriminator
import kotlinx.serialization.json.JsonElement
import kotlin.uuid.Uuid

/**
 * The records inside RCP frames, as binding 15 shapes them. Frame fields are snake_case and
 * live in [ClientMessage] and [ServerMessage]; the records below use the camelCase names the
 * binding gives them.
 */

@Serializable
data class DeviceCredentials(val deviceId: Uuid, val credential: String) {
    /** The credential is a bearer secret: printing the record must not print it. */
    override fun toString(): String = "DeviceCredentials(deviceId=$deviceId, credential=<secret>)"
}

/** A task's state, from its latest command. */
@Serializable
enum class TaskStatus {
    /** The latest command has not ended. */
    @SerialName("working")
    Working,

    /** No command, or the latest one completed or was cancelled. */
    @SerialName("idle")
    Idle,

    /** The latest command failed. */
    @SerialName("failed")
    Failed,
}

/**
 * One task of the directory. [throughSequence] is the task's last committed sequence, the value
 * `attached` reports, or `null` for an empty task; the field is required, and `null` is sent.
 */
@Serializable
data class TaskSummary(val taskId: Uuid, val target: String, val status: TaskStatus, val throughSequence: Long?)

/** An agent a node offers. [name] is what the owner calls it; [target] is its identity. */
@Serializable
data class TargetSummary(val nodeId: Uuid, val target: String, val name: String)

/** The methods of a call to the owner's Host. */
@Serializable
enum class HostMethod {
    @SerialName("GET")
    Get,

    @SerialName("POST")
    Post,

    @SerialName("PUT")
    Put,

    @SerialName("DELETE")
    Delete,
}

/** The Host's answer to a call: its HTTP status and JSON text, a result or its own refusal. */
data class HostAnswer(val status: Int, val body: String)

/** A computer this device signed in: the kind it is, such as `mac`, and the name it gave. */
data class ApprovedDevice(val surface: String, val label: String)

/** A setup notice the coordinator holds for this device: ciphertext only, which [NoticeKey.open] reads. */
@Serializable
data class HeldNotice(
    @SerialName("notice_id") val noticeId: Uuid,
    val sealed: String,
    @SerialName("expires_at_ms") val expiresAtMs: Long,
)

@Serializable
enum class StopOutcome {
    /** The stop is recorded; the command's terminal event tells whether it won. */
    @SerialName("requested")
    Requested,

    /** The command had already ended before any stop, and nothing was recorded. */
    @SerialName("already_ended")
    AlreadyEnded,
}

/** What a running turn shows before its durable `assistant_message` supersedes it. */
@Serializable
sealed interface LiveActivity {
    /** Visible text since the previous frame. [sequence] counts from zero for each message of the turn. */
    @Serializable
    @SerialName("text_delta")
    data class TextDelta(val sequence: Long, val text: String) : LiveActivity

    /** Drop what was shown for the message in progress. */
    @Serializable
    @SerialName("text_reset")
    data object TextReset : LiveActivity

    /** One normalized single-line plain-text summary of what the agent is doing. */
    @Serializable
    @SerialName("activity")
    data class Activity(val text: String) : LiveActivity
}

@Serializable
enum class Author {
    /** Text written by someone other than the principal, such as a member of a shared channel. */
    @SerialName("guest")
    Guest,
}

/** The only command input the binding defines. */
@Serializable
sealed interface CommandInput {
    @Serializable
    @SerialName("text")
    data class Text(
        val text: String,
        /** Where the submitting surface received the text, in its own words. */
        val context: String? = null,
        val author: Author? = null,
        /** Files uploaded to the Host for this text; at most [Attachment.MAX_PER_COMMAND]. */
        val attachments: List<Attachment> = emptyList(),
        /** Asks to join the turn already running on the task instead of waiting for it to end. */
        val steer: Boolean = false,
    ) : CommandInput
}

/**
 * A file uploaded to the Host, attached to a command's text under the name and media type it is
 * shown with. It refuses what the coordinator refuses, so a command it cannot take is never queued.
 */
@Serializable
data class Attachment(val uploadId: Uuid, val name: String, val mimeType: String) {
    init {
        require(validName(name)) { "An attachment name is 1 to $MAX_NAME_BYTES bytes with no control character." }
        require(validMediaType(mimeType)) { "An attachment media type is type/subtype in printable ASCII, at most $MAX_MEDIA_TYPE_BYTES bytes." }
    }

    companion object {
        /** The most attachments one command may carry. */
        const val MAX_PER_COMMAND = 10

        /** The most bytes a name may have. */
        const val MAX_NAME_BYTES = 255

        /** The most bytes a media type may have. */
        const val MAX_MEDIA_TYPE_BYTES = 255

        fun validName(name: String): Boolean = name.isNotEmpty() && name.encodeToByteArray().size <= MAX_NAME_BYTES && name.none { it.isISOControl() }

        fun validMediaType(type: String): Boolean {
            if (type.length > MAX_MEDIA_TYPE_BYTES || type.any { it !in '!'..'~' }) return false
            val kind = type.substringBefore('/', "")
            val subtype = type.substringAfter('/', "")
            return kind.isNotEmpty() && subtype.isNotEmpty() && '/' !in subtype
        }
    }
}

/** Whether another agent's message asks, answers, or says it could not answer. */
@Serializable
enum class AgentMessageKind {
    @SerialName("request")
    Request,

    @SerialName("reply")
    Reply,

    @SerialName("failure")
    Failure,
}

/** Which agent caused a command, as the coordinator sets it on an agent's message. */
@Serializable
data class AgentOrigin(val name: String, val kind: AgentMessageKind)

/** [origin] is set only on a command another agent caused, whose [surface] is then `agent`. */
@Serializable
data class CommandEnvelope(
    val commandId: Uuid,
    val principalId: Uuid,
    val surface: String,
    val target: String,
    val input: CommandInput,
    val origin: AgentOrigin? = null,
)

@OptIn(ExperimentalSerializationApi::class)
@Serializable
@JsonClassDiscriminator("status")
sealed interface ExecutionTerminal {
    @Serializable
    @SerialName("completed")
    data object Completed : ExecutionTerminal

    @Serializable
    @SerialName("failed")
    data class Failed(val error: String) : ExecutionTerminal

    @Serializable
    @SerialName("cancelled")
    data class Cancelled(val reason: String) : ExecutionTerminal
}

/** Durable execution activity. It carries whole messages, never token deltas. */
@Serializable
sealed interface ExecutionEventKind {
    @Serializable
    @SerialName("execution_started")
    data object ExecutionStarted : ExecutionEventKind

    @Serializable
    @SerialName("turn_started")
    data object TurnStarted : ExecutionEventKind

    @Serializable
    @SerialName("assistant_message")
    data class AssistantMessage(val text: String, val note: Boolean = false) : ExecutionEventKind

    @Serializable
    @SerialName("tool_started")
    data class ToolStarted(
        @SerialName("call_id") val callId: String,
        val name: String,
        val arguments: JsonElement,
        val activity: String? = null,
    ) : ExecutionEventKind

    @Serializable
    @SerialName("tool_finished")
    data class ToolFinished(
        @SerialName("call_id") val callId: String,
        val output: String,
        @SerialName("is_error") val isError: Boolean,
    ) : ExecutionEventKind

    @Serializable
    @SerialName("execution_terminated")
    data class ExecutionTerminated(val terminal: ExecutionTerminal) : ExecutionEventKind
}

@Serializable
data class ExecutionEvent(
    val eventId: Uuid,
    val executionId: Uuid,
    val sequence: Long,
    val recordedAtMs: Long,
    val kind: ExecutionEventKind,
)

@Serializable
sealed interface TaskEventKind {
    @Serializable
    @SerialName("command_submitted")
    data class CommandSubmitted(val command: CommandEnvelope) : TaskEventKind

    @Serializable
    @SerialName("execution_event")
    data class ExecutionRecorded(val commandId: Uuid, val event: ExecutionEvent) : TaskEventKind
}

@Serializable
data class TaskEvent(
    val eventId: Uuid,
    val taskId: Uuid,
    val sequence: Long,
    val kind: TaskEventKind,
)

/** Every error code binding 15 defines. */
@Serializable
enum class RcpErrorCode {
    @SerialName("authentication_failed")
    AuthenticationFailed,

    @SerialName("invalid_message")
    InvalidMessage,

    @SerialName("invalid_role")
    InvalidRole,

    @SerialName("node_offline")
    NodeOffline,

    @SerialName("not_found")
    NotFound,

    @SerialName("conflict")
    Conflict,

    @SerialName("internal")
    Internal,

    @SerialName("replay_required")
    ReplayRequired,

    @SerialName("version_mismatch")
    VersionMismatch,
}
