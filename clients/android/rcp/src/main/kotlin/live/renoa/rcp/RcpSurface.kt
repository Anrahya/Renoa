package live.renoa.rcp

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.channels.Channel
import kotlin.uuid.Uuid

/** How a surface proves itself on a new connection. The principal and surface role come from the enrollment. */
sealed interface Authentication {
    /**
     * A signed-in device. One that registered a key at sign-in also proves the key on every
     * connection: [sign] returns an ECDSA P-256 SHA-256 signature, ASN.1 DER, over the bytes it is
     * given, made with the key that never leaves the device. It runs before the client reads any
     * other frame, and the coordinator ends a connection not authenticated within 10 seconds, so
     * it must not wait for the user.
     */
    class Device(val credentials: DeviceCredentials, val sign: (suspend (ByteArray) -> ByteArray)? = null) : Authentication

    /** A one-use, 60-second connection ticket. Each connection attempt asks for a new one. */
    class Ticket(val get: suspend () -> String) : Authentication
}

/** A command the surface wrote down before sending it, so a lost acknowledgement can be retried exactly. */
data class PendingTextCommand(
    val commandId: Uuid,
    val taskId: Uuid,
    val text: String,
    val attachments: List<Attachment> = emptyList(),
    val steer: Boolean = false,
)

/**
 * What the host app keeps across connections and restarts. The client calls these in order:
 * a command is enqueued before it is sent, and a cursor advances only after the app applied
 * the event, so nothing the app has not stored is ever acknowledged.
 */
interface RcpState {
    suspend fun cursor(taskId: Uuid): Long?

    suspend fun advanceCursor(taskId: Uuid, sequence: Long)

    /** Drops a task's cursor so the next attach replays from sequence 0 (e.g. after a Host reset). */
    suspend fun clearCursor(taskId: Uuid) {}

    suspend fun enqueueCommand(command: PendingTextCommand)

    /** Pending commands in the order they were enqueued. */
    suspend fun pendingCommands(): List<PendingTextCommand>

    suspend fun removeCommand(commandId: Uuid)
}

/** A command written to the outbox. [accepted] completes when the coordinator durably admitted it. */
class CommandSubmission(val commandId: Uuid, val accepted: Deferred<Unit>)

/**
 * Receives one live frame of a task's running turn, called in arrival order with the task's
 * events: a frame the node published before a record arrives before it, and one published just
 * after may too. Frames are advisory: one may be missed and none is replayed, and the command's
 * `assistant_message` record supersedes the text. The client ignores an exception the callback
 * throws, so drawing a draft never ends the connection.
 */
typealias ApplyLiveActivity = (commandId: Uuid, activity: LiveActivity) -> Unit

/** The surface side of RCP: discover, open a task, follow its journal, submit text, and stop a command. */
interface RcpSurface {
    suspend fun connect()

    suspend fun disconnect()

    /** Suspends until the most recent connection ends and returns the exact reason. */
    suspend fun awaitDisconnect(): Throwable

    /**
     * Checks the connection with a small request on a short deadline, as when the phone may have
     * changed networks. If Renoa sends nothing at all within it, the connection ends, which
     * [awaitDisconnect] then reports; a connection still delivering frames is only busy.
     */
    suspend fun probe()

    suspend fun listTasks(): List<TaskSummary>

    suspend fun listTargets(): List<TargetSummary>

    /** Safe to repeat with the same [taskId]: the coordinator converges on one task. */
    suspend fun openTask(taskId: Uuid, nodeId: Uuid, target: String)

    /** Also stops following the task, so a later [connect] does not attach it again, and drops its unsent commands. */
    suspend fun deleteTask(taskId: Uuid)

    /**
     * Replays the journal after the stored cursor, then follows live events, calling [apply]
     * for each event in sequence order. Returns when replay is complete. The cursor moves only
     * after [apply] returns, so an event whose cursor could not be stored is delivered again on
     * the next connection: [apply] must tolerate a repeat, which [TaskEvent.eventId] identifies.
     * [connect] attaches the task again after a disconnect; if the coordinator then reports it
     * gone, that connect fails with `not_found` and the task is no longer followed.
     * Passing [live] also asks for the live activity of the task's running turns, on this and
     * every later connection.
     */
    suspend fun attach(taskId: Uuid, live: ApplyLiveActivity? = null, apply: suspend (TaskEvent) -> Unit)

    /**
     * Same as [attach], but invokes [onReset] and retries once from sequence 0 if the coordinator
     * rejects a non-null cached cursor (both on initial attach and on reconnect re-attach).
     */
    suspend fun attach(taskId: Uuid, live: ApplyLiveActivity?, onReset: suspend () -> Unit, apply: suspend (TaskEvent) -> Unit) =
        attach(taskId, live, apply)

    /**
     * Sends [text] with [files], already uploaded to the Host. With [steer] it asks to join the turn
     * already running on the task; one the turn does not take in runs as its own command in queue order.
     */
    suspend fun submitText(taskId: Uuid, text: String, files: List<Attachment> = emptyList(), steer: Boolean = false): CommandSubmission

    /**
     * Asks the task's node to stop [commandId]. Safe to repeat after an uncertain answer: a recorded
     * stop answers [StopOutcome.Requested] again. The command's terminal event says whether it won.
     */
    suspend fun stopCommand(taskId: Uuid, commandId: Uuid): StopOutcome

    /**
     * Calls the owner's Host at [path] under `/v1/host`, with [body] as JSON text for a change. The
     * Host's own refusal is an answer, not an exception. An [RcpException] with `node_offline` leaves
     * a change's outcome unknown: repeat it under the same `operation_id`, which the Host answers
     * from its receipt. Only a device that proved its key may call.
     */
    suspend fun callHost(method: HostMethod, path: String, body: String?): HostAnswer

    /**
     * A one-time link to [shareId], a file an agent shared with the owner: a path on Renoa's own
     * address that opens the file once, within two minutes. Asking again gives another link. Only a
     * device that proved its key may ask.
     */
    suspend fun shareLink(shareId: Uuid): String

    /**
     * Signs in the computer showing [code] as the owner: it collects its own credential next. The code
     * is the eight letters and digits it shows, in any case, with spaces or dashes. A code no computer
     * shows is refused with `not_found`, one that cannot be a code with `invalid_message`, and one the
     * owner's sign-in rules refuse, such as a computer that was signed out, with `conflict`. Repeating
     * it succeeds again. Only a device that proved its key may approve.
     */
    suspend fun approveDevice(code: String): ApprovedDevice

    /**
     * Registers [token], issued by Firebase Cloud Messaging, as this device's push token, so Renoa can
     * wake the app while it holds no connection. A new token replaces the old one, and repeating it is
     * safe. A connection opened with a ticket is refused with `invalid_role`.
     */
    suspend fun setPushToken(token: String)

    /** Stops Renoa waking this device. Safe to repeat, and it succeeds when no token is registered. */
    suspend fun clearPushToken()

    /**
     * Revokes [deviceId], one of the owner's signed-in apps, this one included: Renoa forgets its push
     * token and its key never signs in again. Answered once the revocation is kept, and again on a retry.
     */
    suspend fun revokeDevice(deviceId: Uuid)

    /**
     * Registers [publicKey], a 65-byte uncompressed P-256 point, as the key this device's setup notices
     * are sealed to, replacing any it held. Only a device that proved its key may hold notices; any other
     * connection is refused with `invalid_role`.
     */
    suspend fun setNoticeKey(publicKey: ByteArray)

    /** This device's unexpired setup notices, soonest to expire first; acknowledging some lets the next list carry the rest. */
    suspend fun listNotices(): List<HeldNotice>

    /** Deletes one of this device's notices. Safe to repeat: one it does not hold is acknowledged too. */
    suspend fun acknowledgeNotice(noticeId: Uuid)

    /**
     * Sends [command] again with its original identity if the outbox still holds it, and removes it
     * once the coordinator admitted it. Safe to repeat: the coordinator converges on one command, and
     * one no longer in the outbox is not sent. The caller decides the order and when to stop.
     */
    suspend fun resendPending(command: PendingTextCommand)

    fun close()
}

/** State that lives only as long as the process. Tests use it; an app that must survive restarts brings its own. */
class InMemoryRcpState : RcpState {
    private val lock = Any()
    private val cursors = mutableMapOf<Uuid, Long>()
    private val pending = LinkedHashMap<Uuid, PendingTextCommand>()

    override suspend fun cursor(taskId: Uuid): Long? = synchronized(lock) { cursors[taskId] }

    override suspend fun advanceCursor(taskId: Uuid, sequence: Long) {
        synchronized(lock) { cursors[taskId] = sequence }
    }

    override suspend fun clearCursor(taskId: Uuid) {
        synchronized(lock) { cursors.remove(taskId) }
    }

    override suspend fun enqueueCommand(command: PendingTextCommand) {
        synchronized(lock) { pending[command.commandId] = command }
    }

    override suspend fun pendingCommands(): List<PendingTextCommand> = synchronized(lock) { pending.values.toList() }

    override suspend fun removeCommand(commandId: Uuid) {
        synchronized(lock) { pending.remove(commandId) }
    }
}

/** Replay of one attachment: complete once the event at [through] has been applied. [applied] hears each event applied before then. */
internal class Replay {
    val done = CompletableDeferred<Unit>()
    val applied = Channel<Unit>(Channel.CONFLATED)

    @Volatile
    var through: Long? = null
}

internal class TaskAttachment(val taskId: Uuid, val live: ApplyLiveActivity?, val apply: suspend (TaskEvent) -> Unit, val onReset: (suspend () -> Unit)? = null) {
    @Volatile
    var cursor: Long? = null

    @Volatile
    var replay: Replay? = null
}

/** Runs [attempt]; on stale-cursor rejection (`InvalidMessage` / `ReplayRequired`) when a cursor was sent, resets once and retries. */
internal suspend fun attachWithStaleCursorReset(
    state: RcpState,
    taskId: Uuid,
    onReset: (suspend () -> Unit)?,
    attempt: suspend () -> Unit,
) {
    try {
        attempt()
    } catch (refused: RcpException) {
        val stale =
            onReset != null &&
                refused.requestId != null &&
                (refused.code == RcpErrorCode.InvalidMessage || refused.code == RcpErrorCode.ReplayRequired) &&
                state.cursor(taskId) != null
        if (!stale) throw refused
        state.clearCursor(taskId)
        onReset()
        attempt()
    }
}
