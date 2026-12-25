package live.renoa.app.agents

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.Json
import live.renoa.rcp.ApplyLiveActivity
import live.renoa.rcp.RcpErrorCode
import live.renoa.rcp.RcpException
import live.renoa.rcp.RcpState
import live.renoa.rcp.RcpSurface
import live.renoa.rcp.TargetSummary
import live.renoa.rcp.TaskEvent
import java.io.File
import java.io.IOException
import kotlin.uuid.Uuid

/** One in-flight `message_agent` call kept so delta events after restart still emit its pill. */
@Serializable
data class PendingSendSnapshot(
    val commandId: String,
    val callId: String,
    val peer: String,
    val body: String,
)

/** Durable terminal state for one command in a cached [ChatSnapshot]. */
@Serializable
data class TerminalSnapshot(
    val kind: String,
    val error: String? = null,
)

/**
 * The durable projection of one chat task plus its last contiguous applied sequence.
 * Ephemeral live drafts and activity are never persisted.
 */
@Serializable
data class ChatSnapshot(
    val through: Long,
    val messages: List<ChatMessage>,
    val latestCommand: String? = null,
    val submitted: List<String> = emptyList(),
    val terminals: Map<String, TerminalSnapshot> = emptyMap(),
    val recorded: Map<String, Int> = emptyMap(),
    val requestIndexes: Map<String, Int> = emptyMap(),
    val pendingSends: List<PendingSendSnapshot> = emptyList(),
    val pendingTraces: List<PendingTraceSnapshot> = emptyList(),
    val seen: String? = null,
)

/**
 * Per-task chat snapshots kept in app-private storage (excluded from backups), scoped by [owner]
 * (`origin + deviceId`), written atomically, and wiped completely on sign-out.
 *
 * The Host/coordinator remains the sole source of truth: a snapshot that fails validation or whose
 * cursor the coordinator rejects is dropped and rebuilt cleanly from sequence 0.
 */
class SavedChats(
    private val dir: File,
    private val owner: String,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    private val debounceMs: Long = 400L,
) {
    @Serializable
    private data class Saved(
        val version: Int,
        val owner: String,
        val taskId: String,
        val chat: ChatSnapshot,
    )

    /** Serializes writes, single-task forgets, and sign-out wipes so a write never resurrects deleted state. */
    private val changing = Mutex()
    private var forgotten = false
    private val lastSavedThrough = HashMap<Uuid, Long>()
    private val queueLock = Any()
    private val dirtyTasks = LinkedHashSet<Uuid>()
    private val urgentTasks = HashSet<Uuid>()
    private val resetEpochs = HashMap<Uuid, Long>()
    private val nudges = Channel<Unit>(Channel.CONFLATED)
    private val urgent = Channel<Unit>(Channel.CONFLATED)

    /** Reads one cached chat snapshot for [owner], or null if missing, oversized, or invalid. */
    fun load(taskId: Uuid): ChatSnapshot? {
        val file = taskFile(taskId)
        return try {
            if (!file.isFile || file.length() > MAX_CACHE_BYTES) return null
            val parsed = Json.decodeFromString(Saved.serializer(), file.readText())
            parsed
                .takeIf { it.version == VERSION && it.owner == owner && it.taskId == taskId.toString() && it.chat.through >= 0L }
                ?.chat
        } catch (_: IOException) {
            null
        } catch (_: SerializationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    /** Atomically writes [snapshot] for [taskId], ignoring regressive, stale-epoch, oversized, and post-sign-out writes. */
    suspend fun save(taskId: Uuid, snapshot: ChatSnapshot, expectedEpoch: Long? = null) {
        currentCoroutineContext().ensureActive()
        changed {
            if (forgotten) return@changed
            if (expectedEpoch != null && synchronized(queueLock) { resetEpochs[taskId] ?: 0L } != expectedEpoch) return@changed
            val prev = lastSavedThrough[taskId]
            if (prev != null && snapshot.through < prev) return@changed
            try {
                val payload = Saved(VERSION, owner, taskId.toString(), snapshot)
                val encoded = Json.encodeToString(Saved.serializer(), payload).toByteArray(Charsets.UTF_8)
                if (encoded.size.toLong() > MAX_CACHE_BYTES) return@changed
                if (!dir.exists() && !dir.mkdirs()) return@changed
                taskFile(taskId).replaceAtomically(encoded)
                lastSavedThrough[taskId] = snapshot.through
            } catch (_: IOException) {
                // Non-fatal: the coordinator remains the source of truth.
            }
        }
    }

    /** Drops one task's cached snapshot (e.g. when the coordinator rejects a stale cursor). */
    suspend fun forgetTask(taskId: Uuid) {
        synchronized(queueLock) {
            dirtyTasks.remove(taskId)
            urgentTasks.remove(taskId)
            resetEpochs[taskId] = (resetEpochs[taskId] ?: 0L) + 1L
        }
        changed {
            lastSavedThrough.remove(taskId)
            val file = taskFile(taskId)
            file.replacement.delete()
            file.delete()
        }
    }

    /** Drops every cached chat snapshot, as on sign-out, and blocks any later saves from resurrecting files. */
    suspend fun forget() {
        synchronized(queueLock) {
            dirtyTasks.clear()
            urgentTasks.clear()
        }
        changed {
            forgotten = true
            lastSavedThrough.clear()
            dir.listFiles()?.forEach { child -> child.delete() }
            dir.delete()
        }
    }

    /** Returns the cached [Conversation] for [agentId] on [io] if available on disk. */
    internal suspend fun cachedConversation(agentId: String): Conversation? =
        withContext(io) {
            agentAddress(agentId)?.let { (nodeId, target) -> load(chatTaskId(nodeId, target))?.let { Conversation(it.messages) } }
        }

    /** Hydrates [journal] and [state] from disk on [io] once when no events have been applied yet. */
    internal suspend fun hydrate(taskId: Uuid, state: RcpState, restore: (ChatSnapshot) -> Boolean) {
        val cached = withContext(io) { load(taskId) } ?: return
        if (restore(cached)) state.advanceCursor(taskId, cached.through)
    }

    /** Marks [taskId] dirty for coalesced background persistence so bursts avoid repeated fsyncs. */
    internal fun enqueue(taskId: Uuid) {
        synchronized(queueLock) { dirtyTasks += taskId }
        nudges.trySend(Unit)
    }

    /** Marks [taskId] dirty and wakes the writer immediately (used on terminal events and read marks). */
    internal fun flush(taskId: Uuid) {
        synchronized(queueLock) {
            dirtyTasks += taskId
            urgentTasks += taskId
        }
        urgent.trySend(Unit)
        nudges.trySend(Unit)
    }

    /** Drains dirty task notifications sequentially, coalescing mid-turn bursts while flushing urgent writes at once. */
    internal suspend fun keep(snapshotOf: (Uuid) -> ChatSnapshot?) {
        for (signal in nudges) {
            if (debounceMs > 0L && synchronized(queueLock) { urgentTasks.isEmpty() }) {
                withTimeoutOrNull(debounceMs) { urgent.receive() }
            }
            while (true) {
                val next =
                    synchronized(queueLock) {
                        val iter = dirtyTasks.iterator()
                        if (!iter.hasNext()) {
                            null
                        } else {
                            val id = iter.next()
                            iter.remove()
                            urgentTasks.remove(id)
                            id to (resetEpochs[id] ?: 0L)
                        }
                    } ?: break
                val (taskId, epoch) = next
                snapshotOf(taskId)?.let { save(taskId, it, expectedEpoch = epoch) }
            }
        }
    }

    private fun taskFile(taskId: Uuid): File = File(dir, taskId.toString())

    private suspend fun <T> changed(block: () -> T): T = changing.withLock { withContext(NonCancellable + io) { block() } }

    private companion object {
        const val VERSION = 1
        const val MAX_CACHE_BYTES = 16L * 1024L * 1024L
    }
}

/** One followed agent's live chat state held by [RcpAgentRepository]. */
internal class ChatRoom(val target: TargetSummary, val taskId: Uuid) {
    val journal = ChatJournal()
    val conversation = MutableStateFlow(Conversation())

    /** Set once [RcpSurface.attach] returned; from then on [RcpSurface.connect] re-attaches it. */
    var attached = false

    /** Whether cached disk history was hydrated for this room already. */
    var hydrated = false
}

/**
 * Attaches [taskId] on [surface], recovering once from a stale cached cursor (e.g. after a Host
 * reset) by clearing the cursor, forgetting the cached snapshot, calling [onReset], and re-attaching
 * from sequence 0.
 */
internal suspend fun attachWithCursorRecovery(
    surface: RcpSurface,
    state: RcpState,
    chats: SavedChats?,
    taskId: Uuid,
    live: ApplyLiveActivity,
    onReset: () -> Unit,
    apply: suspend (TaskEvent) -> Unit,
) {
    try {
        surface.attach(taskId, live = live, onReset = {
            onReset()
            chats?.forgetTask(taskId)
        }, apply = apply)
    } catch (refused: RcpException) {
        val stale =
            refused.requestId != null &&
                (refused.code == RcpErrorCode.InvalidMessage || refused.code == RcpErrorCode.ReplayRequired) &&
                state.cursor(taskId) != null
        if (!stale) throw refused
        state.clearCursor(taskId)
        onReset()
        chats?.forgetTask(taskId)
        surface.attach(taskId, live = live, apply = apply)
    }
}
