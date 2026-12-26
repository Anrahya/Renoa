package live.renoa.app.agents

import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import live.renoa.rcp.ExecutionEventKind
import live.renoa.rcp.LiveActivity
import live.renoa.rcp.RcpException
import live.renoa.rcp.RcpState
import live.renoa.rcp.RcpSurface
import live.renoa.rcp.TargetSummary
import live.renoa.rcp.TaskEvent
import live.renoa.rcp.TaskEventKind
import kotlin.uuid.Uuid

/**
 * Bounded-concurrency target synchronization and parallel Host refresh helpers for
 * [RcpAgentRepository]. Preserves target listing order and full-roster failure semantics while
 * cutting multi-agent startup and refresh latency from O(N) serial round-trips to bounded parallel
 * waves.
 */
internal object RcpSync {
    private const val FOLLOW_CONCURRENCY = 4

    /**
     * Opens and attaches each unattached target concurrently (up to [FOLLOW_CONCURRENCY] in flight).
     * Target rooms are registered in [targets] order before launching so roster ordering stays
     * deterministic. A per-target refusal (`requestId != null`) skips only that target; a connection
     * drop cancels sibling coroutines and propagates so the caller never publishes half a roster.
     */
    suspend fun followTargets(
        targets: List<TargetSummary>,
        surface: RcpSurface,
        state: RcpState,
        chats: SavedChats?,
        lock: Any,
        rooms: LinkedHashMap<String, ChatRoom>,
        onLive: (ChatRoom, Uuid, LiveActivity) -> Unit,
        onUpdate: (ChatRoom, ChatJournal.() -> Unit) -> Unit,
        onPersist: (ChatRoom, Boolean) -> Unit,
        onPublish: () -> Unit,
    ) {
        val pending =
            synchronized(lock) {
                targets.mapNotNull { target ->
                    val id = agentId(target.nodeId, target.target)
                    val room = rooms.getOrPut(id) { ChatRoom(target, chatTaskId(target.nodeId, target.target)) }
                    if (room.attached) null else target to room
                }
            }
        if (pending.isEmpty()) return

        // Read the outbox once for the whole batch instead of acquiring its file lock per target.
        val allHeld = state.pendingCommands().groupBy { it.taskId }
        val gate = Semaphore(FOLLOW_CONCURRENCY)
        coroutineScope {
            pending.map { (target, room) ->
                async {
                    gate.withPermit {
                        if (synchronized(lock) { room.attached }) return@withPermit
                        if (synchronized(lock) { !room.hydrated.also { room.hydrated = true } }) {
                            chats?.hydrate(room.taskId, state) { cached ->
                                synchronized(lock) {
                                    (room.journal.snapshot() == null).also {
                                        if (it) {
                                            room.journal.restore(cached)
                                            room.conversation.value = room.journal.conversation
                                        }
                                    }
                                }
                            }
                        }
                        val held = allHeld[room.taskId].orEmpty()
                        if (held.isNotEmpty()) {
                            onUpdate(room) { held.forEach { sending(it.commandId, it.text, it.attachments) } }
                        }
                        try {
                            surface.openTask(room.taskId, target.nodeId, target.target)
                            attachWithCursorRecovery(
                                surface,
                                state,
                                chats,
                                room.taskId,
                                live = { commandId, activity -> onLive(room, commandId, activity) },
                                onReset = { onUpdate(room) { reset() } },
                            ) { event ->
                                onUpdate(room) { apply(event) }
                                if (synchronized(lock) { room.attached }) {
                                    onPersist(room, event.isUrgentPersist())
                                }
                            }
                        } catch (refused: RcpException) {
                            if (refused.requestId == null) throw refused
                            return@withPermit
                        }
                        synchronized(lock) { room.attached = true }
                        onPersist(room, true)
                        onPublish()
                    }
                }
            }.awaitAll()
        }
    }

    /** Refreshes Host observation, feed, and agent profiles in parallel. */
    suspend fun refreshHost(
        readObservation: suspend () -> Unit,
        readFeed: suspend () -> Unit,
        readProfiles: suspend () -> Unit,
    ) = coroutineScope {
        launch { readObservation() }
        launch { readFeed() }
        launch { readProfiles() }
    }

    private fun TaskEvent.isUrgentPersist(): Boolean =
        when (val k = kind) {
            is TaskEventKind.CommandSubmitted -> true
            is TaskEventKind.ExecutionRecorded ->
                k.event.kind is ExecutionEventKind.ExecutionTerminated ||
                    k.event.kind is ExecutionEventKind.AssistantMessage
        }
}
