package live.renoa.app.agents

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import live.renoa.app.dictation.DictationToken
import live.renoa.app.library.LibraryDelete
import live.renoa.app.library.LibraryItem
import live.renoa.app.library.LibraryPage
import live.renoa.app.library.LibraryPatch
import live.renoa.rcp.LiveActivity
import live.renoa.rcp.PendingTextCommand
import live.renoa.rcp.RcpException
import live.renoa.rcp.RcpState
import live.renoa.rcp.RcpSurface
import live.renoa.rcp.TargetSummary
import java.time.ZoneId
import kotlin.time.Duration
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
import kotlin.uuid.Uuid

/**
 * The screens' Renoa over RCP. The agents are the targets the owner's nodes advertise; each has
 * one chat task ([chatTaskId]), followed with its live text while the app runs.
 *
 * [state] is the outbox [surface] writes to. A message the coordinator refused is dropped; any other
 * failure leaves it there, and it is sent again with the same identity after the next connect and
 * on every roster check, as [UnsentMessages] decides. A message it gives up stays in the chat marked
 * [ChatMessage.notSent] until [retry] or [discard].
 *
 * Target opens/attaches and Host control reads (observation, feed, and profiles) execute with
 * bounded concurrency via [RcpSync], while streaming text deltas update only the active chat room
 * without re-publishing Home's flows.
 */
class RcpAgentRepository(
    private val surface: RcpSurface,
    private val state: RcpState,
    private val scope: CoroutineScope,
    private val retryAfter: (attempt: Int) -> Duration = { attempt -> (1L shl minOf(attempt, 5)).seconds },
    private val rosterEvery: Duration = 1.minutes,
    private val here: () -> ZoneId = { ZoneId.systemDefault() },
    private val clock: TimeSource = TimeSource.Monotonic,
    private val home: SavedHome? = null,
    private val chats: SavedChats? = null,
    private val onConnected: suspend () -> Unit = {},
) : AgentRepository {
    /** The Host's answer to which agent is main: [id] is its Host agent id, or null when the Host has no agent. */
    private class MainAnswer(val id: Uuid?)

    /** Null until the Host has said which agent is main; the last answer stands while it cannot be read. */
    private var main: MainAnswer? = null

    private val lock = Any()
    private val rooms = LinkedHashMap<String, ChatRoom>()
    internal var publishCount = 0
        private set

    /** The attached agents. The screens see [shown], which keeps the last launch's until the first roster check answers. */
    private val roster = MutableStateFlow<List<AgentSummary>>(emptyList())
    private val shown = ShownHome(home)
    private val unsent =
        UnsentMessages(
            surface,
            state,
            clock,
            shown = { taskId -> synchronized(lock) { rooms.values.any { it.taskId == taskId && it.attached } } },
            dropped = { taskId, change -> synchronized(lock) { rooms.values.firstOrNull { it.taskId == taskId } }?.let { update(it, change) } },
        )
    private val services = HostServices(surface, ::publish)
    private val libraryChanges = MutableStateFlow(0L)
    override val libraryVersion: StateFlow<Long> = libraryChanges.asStateFlow()

    /** One [follow] at a time, so the roster check and a new agent never open the same chat twice. */
    private val following = Mutex()

    /** At most one [retryNow] held for the reconnect wait. */
    private val nudges = Channel<Unit>(Channel.CONFLATED)

    private val linkState = MutableStateFlow(Link.Connecting)

    override val link: StateFlow<Link> = linkState.asStateFlow()

    override val agents: StateFlow<List<AgentSummary>> = shown.agents.asStateFlow()

    override val rosterKnown: StateFlow<Boolean> = shown.known

    private val shownFeed = MutableStateFlow(Feed())

    override val feed: StateFlow<Feed> = shownFeed.asStateFlow()

    override val routines: StateFlow<List<Routine>> = shown.routines.asStateFlow()

    /**
     * Connects, follows every agent's chat, and reconnects after a drop, until [scope] is cancelled
     * or Renoa refuses this phone's sign-in, which no retry can fix.
     */
    fun start() {
        scope.launch { shown.keep() }
        chats?.let { store ->
            scope.launch {
                store.keep { taskId -> synchronized(lock) { rooms.values.firstOrNull { it.taskId == taskId }?.journal?.snapshot() } }
            }
        }
        scope.launch {
            var attempt = 0
            var refusals = 0
            while (true) {
                try {
                    surface.connect()
                    // Beside the chats, not before them: it may wait on another service, and its failure is its own.
                    scope.launch { runCatching { onConnected() } }
                    unsent.send()
                    follow(surface.listTargets())
                    shown.heard.value = true
                    publish()
                    synchronized(lock) {
                        linkState.value = Link.Connected
                        nudges.tryReceive()
                    }
                    refusals = 0
                    RcpSync.refreshHost(::readObservation, services.heldFeed::read, ::readProfiles)
                    // Only a connection that got this far resets the wait, so one that fails at once backs off.
                    attempt = 0
                    coroutineScope {
                        // An agent made elsewhere joins, and a message the node could not take yet goes, without a reconnect.
                        val roll =
                            launch {
                                while (true) {
                                    delay(rosterEvery)
                                    unsent.send()
                                    follow(surface.listTargets())
                                    RcpSync.refreshHost(::readObservation, services.heldFeed::read, ::readProfiles)
                                }
                            }
                        surface.awaitDisconnect()
                        roll.cancel()
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failure: Exception) {
                    // Once could be a glitch in the handshake; refused twice running, the sign-in is gone.
                    refusals = if (failure.signsOut) refusals + 1 else 0
                    if (refusals >= SIGN_OUT_AFTER) {
                        linkState.value = Link.SignedOut
                        surface.close()
                        return@launch
                    }
                    // A connection that failed partway is closed before the next attempt.
                    runCatching { surface.disconnect() }
                }
                linkState.value = Link.Lost
                unsent.connectionLost()
                // Live text is not replayed, so a draft cut by the drop would be glued to text from after it.
                synchronized(lock) { rooms.values.toList() }.forEach { update(it) { connectionLost() } }
                val wait = retryAfter(attempt++)
                if (refusals > 0) delay(wait).also { nudges.tryReceive() } else withTimeoutOrNull(wait) { nudges.receive() }
            }
        }
    }

    fun retryNow() {
        val connected = synchronized(lock) { (linkState.value == Link.Connected).also { if (!it) nudges.trySend(Unit) } }
        if (!connected) return
        scope.launch { runCatching { surface.probe() } }
        scope.launch { services.heldFeed.read() }
    }

    private suspend fun follow(targets: List<TargetSummary>) = following.withLock {
        RcpSync.followTargets(
            targets = targets,
            surface = surface,
            state = state,
            chats = chats,
            lock = lock,
            rooms = rooms,
            onLive = ::updateLive,
            onUpdate = ::update,
            onPersist = ::persistSnapshot,
            onPublish = ::publish,
        )
    }

    private fun persistSnapshot(room: ChatRoom, urgent: Boolean) {
        if (urgent) chats?.flush(room.taskId) else chats?.enqueue(room.taskId)
    }

    /** Applies a live frame to [room] and only republishes Home's flows if the visible summary changed. */
    private fun updateLive(room: ChatRoom, commandId: Uuid, activity: LiveActivity) {
        val summaryChanged =
            synchronized(lock) {
                val beforeDoing = room.journal.glance.doing
                room.journal.live(commandId, activity)
                room.conversation.value = room.journal.conversation
                room.journal.glance.doing != beforeDoing
            }
        if (summaryChanged) publish()
    }

    private fun update(room: ChatRoom, change: ChatJournal.() -> Unit) {
        val libraryChanged =
            synchronized(lock) {
                val beforeLib = room.journal.libraryRevision
                room.journal.change()
                room.conversation.value = room.journal.conversation
                room.journal.libraryRevision != beforeLib
            }
        if (libraryChanged) libraryChanges.value++
        publish()
    }

    private fun updateConversationOnly(room: ChatRoom, change: ChatJournal.() -> Unit) {
        synchronized(lock) {
            room.journal.change()
            room.conversation.value = room.journal.conversation
        }
    }

    /**
     * Lists the attached agents, marks the one the Host names as main, and names each routine's agent
     * from them. It writes under the lock, so an older roster never overwrites a newer one.
     */
    private fun publish() {
        synchronized(lock) {
            publishCount++
            // Read under the lock too, so a publish holding an ask the owner has since answered never lands last.
            val asks = services.heldFeed.asks()
            roster.value =
                rooms.filterValues { it.attached }.map { (id, room) ->
                    val hostId = hostAgentId(id)
                    val ask = hostId?.let { asks[it.toString()] }?.ask
                    val state = if (ask != null && room.journal.state.homeRank > AgentState.Wants.homeRank) AgentState.Wants else room.journal.state
                    AgentSummary(
                        id, room.target.name, purpose = hostId?.let(services.profiles::purpose).orEmpty(), state = state,
                        glance = room.journal.glance.copy(ask = ask),
                        look = hostId?.let(services.profiles::look) ?: fallbackLookForTarget(room.target.target),
                    )
                }
            val named = main?.id
            shown.show(rooms.keys, roster.value, main?.let { { id: String -> named != null && hostAgentId(id) == named } })
            val rosterId = { agent: String -> rooms.entries.firstOrNull { (_, room) -> room.attached && room.target.target == "$AGENT_TARGET$agent" }?.key }
            services.heldRoutines.shown(rosterId, here())?.let { shown.routines.value = it }
            services.heldFeed.shown(rosterId)?.let { shownFeed.value = it }
        }
    }

    /** Reads what each followed Host agent is for and how it looks, as [HostProfiles] says. */
    private suspend fun readProfiles() {
        val agents = synchronized(lock) { rooms.filterValues { it.attached }.keys.mapNotNull(::hostAgentId) }
        services.profiles.read(agents, ::publish)
    }

    /**
     * Reads the Host's observation once, for the routines and the main agent. While the Host cannot
     * be read, or names its main agent by something that is not an id, the last answer stands.
     */
    private suspend fun readObservation() {
        val observed = services.heldRoutines.read() ?: return
        val named = observed.mainAgent
        val id = if (named == null) null else Uuid.parseOrNull(named.id) ?: return
        synchronized(lock) { main = MainAnswer(id) }
        publish()
    }

    override suspend fun hasAgents(): Boolean = services.owner.hasAgents()

    override suspend fun ownerProfile(): OwnerProfile = services.owner.profile()

    override suspend fun saveOwnerProfile(expectedRevision: String, content: String): OwnerProfile = services.owner.saveProfile(expectedRevision, content)

    override suspend fun setRoutine(routineId: String, on: Boolean, operationId: String) = services.heldRoutines.set(routineId, on, operationId)

    override suspend fun runRoutine(routineId: String, operationId: String) = services.hostFeed.runNow(routineId, operationId)

    override suspend fun memory(): OwnerMemory = services.owner.memory()

    override suspend fun apps(agentId: String): List<AgentApp> = services.host.apps(onHost(agentId))

    override suspend fun setApp(agentId: String, connection: String, on: Boolean): List<AgentApp> = services.host.setApp(onHost(agentId), connection, on)

    override suspend fun libraryList(cursor: String?): LibraryPage = services.hostLibrary.list(cursor)

    override suspend fun libraryBoard(slug: String): LibraryItem = services.hostLibrary.get(slug)

    override suspend fun patchLibrary(slug: String, patch: LibraryPatch): LibraryItem =
        services.hostLibrary.patch(slug, patch).also { libraryChanges.update { v -> v + 1L } }

    override suspend fun deleteLibrary(slug: String, delete: LibraryDelete) {
        services.hostLibrary.delete(slug, delete)
        libraryChanges.update { v -> v + 1L }
    }

    override suspend fun dictationToken(): DictationToken = services.hostDictation.mint()

    override suspend fun hostSites(): List<HostSite> = services.hostArtifacts.sites()

    override suspend fun hostApps(): List<HostLiveApp> = services.hostArtifacts.apps()

    override suspend fun unpublishSite(name: String): Boolean = services.hostArtifacts.unpublish(name)

    override suspend fun stopLiveApp(name: String): HostLiveApp = services.hostArtifacts.stop(name)

    override suspend fun networkSecrets(): List<NetworkSecret> = services.hostSecrets.list()

    override suspend fun createNetworkSecret(request: CreateNetworkSecret): NetworkSecret = services.hostSecrets.create(request)

    override suspend fun deleteNetworkSecret(id: String): Boolean = services.hostSecrets.delete(id)

    private fun onHost(agentId: String): Uuid = hostAgentId(agentId) ?: throw RepositoryException(Problem.NotFound, "$agentId is not an agent on the Host")

    private fun room(agentId: String): ChatRoom {
        val room = synchronized(lock) { rooms[agentId]?.takeIf { it.attached } }
        return room ?: throw RepositoryException(notHeld(shown.heard.value && synchronized(lock) { agentId !in rooms }), "no agent $agentId")
    }

    override fun conversation(agentId: String): Flow<Conversation> {
        synchronized(lock) { rooms[agentId]?.takeIf { it.attached }?.conversation }?.let { return it }
        return flow {
            if (synchronized(lock) { rooms[agentId]?.attached != true }) {
                chats?.cachedConversation(agentId)?.let { emit(it) }
            }
            combine(roster, shown.heard) { agents, heard -> agents.any { it.id == agentId } || (heard && synchronized(lock) { agentId !in rooms }) }.first { it }
            emitAll(room(agentId).conversation)
        }
    }

    /**
     * Shows a connected text-only message at 0ms while the outbox persists it, then promotes it to
     * its durable command id with zero visual jump. Any rejection rolls back cleanly.
     */
    override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
        val room = room(agentId)
        val trimmed = text.trim()
        if (trimmed.isEmpty() && files.isEmpty()) throw RepositoryException(Problem.Invalid, "A message needs some words in it.")
        val attachments = files.map { services.uploads.upload(it) }
        val localId =
            if (files.isEmpty() && linkState.value == Link.Connected) {
                Uuid.random().also { id -> updateConversationOnly(room) { sendingOptimistic(id, trimmed) } }
            } else {
                null
            }
        val submission =
            try {
                surface.submitText(room.taskId, trimmed, attachments, steer)
            } catch (cancelled: CancellationException) {
                localId?.let { updateConversationOnly(room) { rollbackOptimistic(it) } }
                throw cancelled
            } catch (offline: IllegalStateException) {
                localId?.let { updateConversationOnly(room) { rollbackOptimistic(it) } }
                throw RepositoryException(Problem.Unavailable, offline.message.orEmpty())
            } catch (tooLong: IllegalArgumentException) {
                localId?.let { updateConversationOnly(room) { rollbackOptimistic(it) } }
                throw RepositoryException(Problem.Invalid, tooLong.message.orEmpty())
            }
        if (localId != null) {
            update(room) { confirmOptimistic(localId, submission.commandId, trimmed, attachments) }
        } else {
            update(room) { sending(submission.commandId, trimmed, attachments) }
        }
        try {
            submission.accepted.await()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            if (failure !is RcpException || !failure.refusesTheRequest) {
                if (failure is RcpException && failure.answered) unsent.notTaken(submission.commandId)
                return
            }
            state.removeCommand(submission.commandId)
            update(room) { refused(submission.commandId) }
            throw failure.asProblem()
        }
    }

    override suspend fun retry(agentId: String, messageId: String) {
        val room = room(agentId)
        val commandId = Uuid.parseOrNull(messageId) ?: return
        var outgoing: Outgoing? = null
        update(room) { outgoing = resend(commandId) }
        val message = outgoing ?: return
        try {
            val saved = state.pendingCommands().firstOrNull { it.commandId == commandId }
            unsent.retry(saved ?: PendingTextCommand(commandId, room.taskId, message.text, message.attachments))
        } catch (refused: RcpException) {
            update(room) { refused(commandId) }
            throw refused.asProblem()
        }
    }

    override suspend fun discard(agentId: String, messageId: String) {
        val room = room(agentId)
        val commandId = Uuid.parseOrNull(messageId) ?: return
        withContext(NonCancellable) {
            var deleted = false
            update(room) { deleted = delete(commandId) }
            if (deleted) {
                state.removeCommand(commandId)
                unsent.forget(commandId)
            }
        }
    }

    override suspend fun answer(agentId: String, choice: String) {
        val room = room(agentId)
        services.heldFeed.answer(hostAgentId(agentId)?.let { services.heldFeed.asks()[it.toString()] }, room.taskId, choice) { send(agentId, it) }
    }

    override suspend fun dismiss(noteId: String) = services.heldFeed.dismiss(noteId)

    override suspend fun runAgain(noteId: String) = services.heldFeed.runAgain(noteId, Uuid.random().toString())

    override suspend fun markSeen(agentId: String) {
        val room = room(agentId)
        synchronized(lock) { room.journal.markSeen() }
        persistSnapshot(room, urgent = true)
        publish()
    }

    override suspend fun stop(agentId: String) {
        val room = room(agentId)
        val running = synchronized(lock) { room.journal.running } ?: return
        reaching { surface.stopCommand(room.taskId, running) }
    }

    override suspend fun shareLink(shareId: Uuid): String = reaching { surface.shareLink(shareId) }

    override suspend fun approveComputer(code: String): String = reaching { surface.approveDevice(code) }.label

    override suspend fun profile(agentId: String): AgentProfile = services.host.definition(onHost(agentId)).toProfile(agentId)

    override suspend fun starterAbilities(): List<AbilitySwitch> = emptyList()

    override suspend fun modelOptions(): ModelCatalog = services.modelCatalog.get()

    override suspend fun heartbeat(agentId: String): Int = services.host.heartbeat(onHost(agentId))

    override suspend fun setHeartbeat(agentId: String, hours: Int, operationId: String): Int = services.host.setHeartbeat(onHost(agentId), hours, operationId)

    override suspend fun create(request: CreateAgent): AgentProfile {
        if (request.litAbilities.isNotEmpty()) throw RepositoryException(Problem.Invalid, "the Host cannot switch abilities yet")
        val record = services.host.create(request.operationId, request.name, request.purpose.trim().ifEmpty { null })
        readObservation()
        val target = "$AGENT_TARGET${record.id}"
        val joined =
            reaching { withTimeoutOrNull(AGENT_JOIN_WITHIN) { advertised(target) }?.also { follow(listOf(it)) } }
                ?: throw RepositoryException(Problem.Unavailable, "agent ${record.id} was made, but no node has offered it yet")
        if (synchronized(lock) { rooms[agentId(joined)]?.attached } != true) {
            throw RepositoryException(Problem.Unavailable, "agent ${record.id} was made, but its chat could not be opened")
        }
        val made = Uuid.parse(record.id)
        services.profiles.learned(made, record.operational.purpose.orEmpty())
        publish()
        services.profiles.read(listOf(made), ::publish)
        return record.toProfile(agentId(joined))
    }

    private suspend fun advertised(target: String): TargetSummary {
        while (true) {
            surface.listTargets().firstOrNull { it.target == target }?.let { return it }
            delay(AGENT_JOIN_EVERY)
        }
    }

    override suspend fun edit(agentId: String, edit: EditProfile): AgentProfile = notYet()

    override suspend fun setAbility(agentId: String, abilityId: String, lit: Boolean): AbilitySwitch = notYet()

    private fun agentId(target: TargetSummary) = agentId(target.nodeId, target.target)
}

/** Refused sign-ins in a row after which the phone counts as signed out. */
private const val SIGN_OUT_AFTER = 2
