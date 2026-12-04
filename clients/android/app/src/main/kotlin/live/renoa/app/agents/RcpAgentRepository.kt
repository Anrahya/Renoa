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
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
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
 * [ChatMessage.notSent] until [retry] or [discard]. A message the outbox held when the chat opened
 * shows until it arrives.
 *
 * Making an agent, reading its profile, the routines, the feed and which agent is main are Host
 * control, carried by the same connection ([HostAgents], [HostRoutines], [HostFeed]). The routines
 * and the main agent come from one read of the Host's observation, and the feed from its own read,
 * on every roster check and when the owner comes back; each Host agent's purpose and look are read
 * until the Host has answered for them. An open question in the feed is its agent's [Glance.ask].
 * A new agent is an `agent:<id>` target once its node next advertises; [create] waits for that and
 * follows its chat. Abilities and edits are not on the Host's agent API yet, so those calls are
 * refused as [Problem.NotYet] and nothing is sent.
 *
 * Until Renoa first answers, the screens show what [home] kept from the last launch, and each
 * answer is kept there in turn; a call that needs Renoa before then is [Problem.Unavailable].
 *
 * [onConnected] runs once for every connection Renoa accepts, beside following the chats; whatever
 * it throws is dropped.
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
    private val hostClient = HostClient(surface)
    private val host = HostAgents(hostClient)
    private val profiles = HostProfiles(host)
    private val owner = HostOwner(hostClient)
    private val uploads = HostUploads(hostClient)
    private val heldRoutines = HeldRoutines(HostRoutines(hostClient), changed = ::publish)
    private val hostFeed = HostFeed(hostClient)
    private val heldFeed = HeldFeed(hostFeed, changed = ::publish)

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
                    readObservation()
                    heldFeed.read()
                    readProfiles()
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
                                    readObservation()
                                    heldFeed.read()
                                    readProfiles()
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
                // A nudge never hurries the retry after a refused sign-in: refused twice running signs the phone out.
                // One that came meanwhile is spent, so it cannot cut the wait after that retry either.
                val wait = retryAfter(attempt++)
                if (refusals > 0) delay(wait).also { nudges.tryReceive() } else withTimeoutOrNull(wait) { nudges.receive() }
            }
        }
    }

    /**
     * For when the owner comes back to the app or the phone changes networks. While connected, it
     * [probes][RcpSurface.probe] the connection, so a dead one is found in seconds. Otherwise it ends
     * the wait before the next attempt, or during one the wait after it, unless the last attempt's
     * sign-in was refused.
     */
    fun retryNow() {
        val connected = synchronized(lock) { (linkState.value == Link.Connected).also { if (!it) nudges.trySend(Unit) } }
        if (!connected) return
        scope.launch { runCatching { surface.probe() } }
        scope.launch { heldFeed.read() }
    }

    /**
     * Opens and attaches the chat of each agent not attached yet; [RcpSurface.connect] re-attaches the
     * rest. A room outlives a failed attach, because the client keeps the cursor of what it applied
     * and replays only what follows. One agent that cannot be opened does not hold up the others; a
     * connection that ends partway, as when a replay stalls, leaves the rest to the next connect.
     */
    private suspend fun follow(targets: List<TargetSummary>) = following.withLock {
        for (target in targets) {
            val room = synchronized(lock) { rooms.getOrPut(agentId(target)) { ChatRoom(target, chatTaskId(target.nodeId, target.target)) } }
            if (room.attached) continue
            if (synchronized(lock) { !room.hydrated.also { room.hydrated = true } }) {
                chats?.hydrate(room.taskId, state) { cached ->
                    synchronized(lock) {
                        (room.journal.snapshot() == null).also { if (it) { room.journal.restore(cached); room.conversation.value = room.journal.conversation } }
                    }
                }
            }
            // Sent before the app last closed: shown until its record arrives. Read once the room exists,
            // so a refusal from here on reaches the room and outlasts this read.
            val held = state.pendingCommands().filter { it.taskId == room.taskId }
            if (held.isNotEmpty()) update(room) { held.forEach { sending(it.commandId, it.text, it.attachments) } }
            try {
                surface.openTask(room.taskId, target.nodeId, target.target)
                attachWithCursorRecovery(
                    surface, state, chats, room.taskId,
                    live = { commandId, activity -> update(room) { live(commandId, activity) } },
                    onReset = { update(room) { reset() } },
                ) { event ->
                    update(room) { apply(event) }
                    if (synchronized(lock) { room.attached }) persistSnapshot(room)
                }
            } catch (refused: RcpException) {
                if (refused.requestId == null) throw refused
                continue
            }
            synchronized(lock) { room.attached = true }
            persistSnapshot(room)
            publish()
        }
    }

    private fun persistSnapshot(room: ChatRoom) {
        chats?.enqueue(room.taskId)
    }

    private fun update(room: ChatRoom, change: ChatJournal.() -> Unit) {
        synchronized(lock) {
            room.journal.change()
            room.conversation.value = room.journal.conversation
        }
        publish()
    }

    /**
     * Lists the attached agents, marks the one the Host names as main, and names each routine's agent
     * from them. It writes under the lock, so an older roster never overwrites a newer one.
     */
    private fun publish() {
        synchronized(lock) {
            // Read under the lock too, so a publish holding an ask the owner has since answered never lands last.
            val asks = heldFeed.asks()
            roster.value =
                rooms.filterValues { it.attached }.map { (id, room) ->
                    // A question the agent asked, in its chat or elsewhere, is the owner's to answer first.
                    val hostId = hostAgentId(id)
                    val ask = hostId?.let { asks[it.toString()] }?.ask
                    val state = if (ask != null && room.journal.state.homeRank > AgentState.Wants.homeRank) AgentState.Wants else room.journal.state
                    AgentSummary(
                        id, room.target.name, purpose = hostId?.let(profiles::purpose).orEmpty(), state = state,
                        glance = room.journal.glance.copy(ask = ask),
                        look = hostId?.let(profiles::look) ?: fallbackLookForTarget(room.target.target),
                    )
                }
            // A Host that names no agent, or one not on this roster, marks no one, so the first stands in.
            val named = main?.id
            shown.show(rooms.keys, roster.value, main?.let { { id: String -> named != null && hostAgentId(id) == named } })
            val rosterId = { agent: String -> rooms.entries.firstOrNull { (_, room) -> room.attached && room.target.target == "$AGENT_TARGET$agent" }?.key }
            heldRoutines.shown(rosterId, here())?.let { shown.routines.value = it }
            heldFeed.shown(rosterId)?.let { shownFeed.value = it }
        }
    }

    /** Reads what each followed Host agent is for and how it looks, as [HostProfiles] says. */
    private suspend fun readProfiles() {
        val agents = synchronized(lock) { rooms.filterValues { it.attached }.keys.mapNotNull(::hostAgentId) }
        profiles.read(agents, ::publish)
    }

    /**
     * Reads the Host's observation once, for the routines and the main agent. While the Host cannot
     * be read, or names its main agent by something that is not an id, the last answer stands.
     */
    private suspend fun readObservation() {
        val observed = heldRoutines.read() ?: return
        val named = observed.mainAgent
        val id = if (named == null) null else Uuid.parseOrNull(named.id) ?: return
        synchronized(lock) { main = MainAnswer(id) }
        publish()
    }

    override suspend fun hasAgents(): Boolean = owner.hasAgents()

    override suspend fun ownerProfile(): OwnerProfile = owner.profile()

    override suspend fun saveOwnerProfile(expectedRevision: String, content: String): OwnerProfile = owner.saveProfile(expectedRevision, content)

    override suspend fun setRoutine(routineId: String, on: Boolean, operationId: String) = heldRoutines.set(routineId, on, operationId)

    override suspend fun runRoutine(routineId: String, operationId: String) = hostFeed.runNow(routineId, operationId)

    override suspend fun memory(): OwnerMemory = owner.memory()

    override suspend fun apps(agentId: String): List<AgentApp> = host.apps(onHost(agentId))

    override suspend fun setApp(agentId: String, connection: String, on: Boolean): List<AgentApp> = host.setApp(onHost(agentId), connection, on)

    private fun onHost(agentId: String): Uuid = hostAgentId(agentId) ?: throw RepositoryException(Problem.NotFound, "$agentId is not an agent on the Host")

    /** The agent's chat, once it is followed. One Renoa lists whose chat could not be opened yet is [Problem.Unavailable]. */
    private fun room(agentId: String): ChatRoom {
        val room = synchronized(lock) { rooms[agentId]?.takeIf { it.attached } }
        return room ?: throw RepositoryException(notHeld(shown.heard.value && synchronized(lock) { agentId !in rooms }), "no agent $agentId")
    }

    /**
     * Waits for the agent's chat to be followed, as after a restart that reopened it before the first
     * connect. Once Renoa has answered without the agent, it is [Problem.NotFound].
     */
    override fun conversation(agentId: String): Flow<Conversation> =
        flow {
            if (synchronized(lock) { rooms[agentId]?.attached != true }) {
                chats?.cachedConversation(agentId)?.let { emit(it) }
            }
            combine(roster, shown.heard) { agents, heard -> agents.any { it.id == agentId } || (heard && synchronized(lock) { agentId !in rooms }) }.first { it }
            emitAll(room(agentId).conversation)
        }

    /**
     * Returns once the message is in the outbox and shown. A refusal takes it back out and throws;
     * any other failure leaves it to be sent again.
     */
    override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
        val room = room(agentId)
        if (text.isBlank() && files.isEmpty()) throw RepositoryException(Problem.Invalid, "A message needs some words in it.")
        val attachments = files.map { uploads.upload(it) }
        val submission =
            try {
                surface.submitText(room.taskId, text.trim(), attachments, steer)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (offline: IllegalStateException) {
                // Nothing reached the outbox: the client refuses a message while it is not connected,
                // and the outbox refuses one it cannot keep.
                throw RepositoryException(Problem.Unavailable, offline.message.orEmpty())
            } catch (tooLong: IllegalArgumentException) {
                throw RepositoryException(Problem.Invalid, tooLong.message.orEmpty())
            }
        update(room) { sending(submission.commandId, text.trim(), attachments) }
        try {
            submission.accepted.await()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            if (failure !is RcpException || !failure.refusesTheRequest) {
                // Answered but not taken: the wait to give it up starts now.
                if (failure is RcpException && failure.answered) unsent.notTaken(submission.commandId)
                return
            }
            state.removeCommand(submission.commandId)
            update(room) { refused(submission.commandId) }
            throw failure.asProblem()
        }
    }

    /**
     * Shows the message as sending again and sends it now under its own identity. One that cannot go
     * yet waits, as any unsent message does; a refusal takes it out of the chat and throws.
     */
    override suspend fun retry(agentId: String, messageId: String) {
        val room = room(agentId)
        val commandId = Uuid.parseOrNull(messageId) ?: return
        var outgoing: Outgoing? = null
        update(room) { outgoing = resend(commandId) }
        val message = outgoing ?: return
        try {
            // The outbox's copy is resent as it was first sent, steer included; the chat's copy has only what it shows.
            val saved = state.pendingCommands().firstOrNull { it.commandId == commandId }
            unsent.retry(saved ?: PendingTextCommand(commandId, room.taskId, message.text, message.attachments))
        } catch (refused: RcpException) {
            update(room) { refused(commandId) }
            throw refused.asProblem()
        }
    }

    /** Takes the message out of the outbox and the chat together, even if the caller is cancelled. */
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
        heldFeed.answer(hostAgentId(agentId)?.let { heldFeed.asks()[it.toString()] }, room.taskId, choice) { send(agentId, it) }
    }

    override suspend fun dismiss(noteId: String) = heldFeed.dismiss(noteId)

    override suspend fun runAgain(noteId: String) = heldFeed.runAgain(noteId, Uuid.random().toString())

    override suspend fun markSeen(agentId: String) {
        val room = room(agentId)
        synchronized(lock) { room.journal.markSeen() }
        persistSnapshot(room)
        publish()
    }

    override suspend fun stop(agentId: String) {
        val room = room(agentId)
        val running = synchronized(lock) { room.journal.running } ?: return
        reaching { surface.stopCommand(room.taskId, running) }
    }

    override suspend fun shareLink(shareId: Uuid): String = reaching { surface.shareLink(shareId) }

    override suspend fun approveComputer(code: String): String = reaching { surface.approveDevice(code) }.label

    override suspend fun profile(agentId: String): AgentProfile {
        return host.definition(onHost(agentId)).profile(agentId)
    }

    /** The Host's agent API does not list abilities yet, so a new agent starts with none shown. */
    override suspend fun starterAbilities(): List<AbilitySwitch> = emptyList()

    /**
     * Makes the agent on the Host, waits up to [JOIN_WITHIN] for a node to advertise it, and returns
     * once its chat is followed. Any failure after the Host call leaves an agent that exists; the
     * same request under the same [CreateAgent.operationId] returns it again.
     */
    override suspend fun create(request: CreateAgent): AgentProfile {
        if (request.litAbilities.isNotEmpty()) throw RepositoryException(Problem.Invalid, "the Host cannot switch abilities yet")
        val record = host.create(request.operationId, request.name, request.purpose.trim().ifEmpty { null })
        // The Host may have just named this agent main; read that before its chat is shown.
        readObservation()
        val target = "$AGENT_TARGET${record.id}"
        val joined =
            reaching { withTimeoutOrNull(JOIN_WITHIN) { advertised(target) }?.also { follow(listOf(it)) } }
                ?: throw RepositoryException(Problem.Unavailable, "agent ${record.id} was made, but no node has offered it yet")
        // follow passes over a chat it could not open, as when the node dropped after advertising it.
        if (synchronized(lock) { rooms[agentId(joined)]?.attached } != true) {
            throw RepositoryException(Problem.Unavailable, "agent ${record.id} was made, but its chat could not be opened")
        }
        val made = Uuid.parse(record.id)
        profiles.learned(made, record.operational.purpose.orEmpty())
        publish()
        // The Host picked its look as it made it; one it could not tell now, the next roster check reads.
        profiles.read(listOf(made), ::publish)
        return record.profile(agentId(joined))
    }

    /** Checks the targets every [JOIN_EVERY] until one is [target]. */
    private suspend fun advertised(target: String): TargetSummary {
        while (true) {
            surface.listTargets().firstOrNull { it.target == target }?.let { return it }
            delay(JOIN_EVERY)
        }
    }

    override suspend fun edit(agentId: String, edit: EditProfile): AgentProfile = notYet()

    override suspend fun setAbility(agentId: String, abilityId: String, lit: Boolean): AbilitySwitch = notYet()

    private fun notYet(): Nothing = throw RepositoryException(Problem.NotYet, "the Host cannot change this from the app yet")

    private fun agentId(target: TargetSummary) = agentId(target.nodeId, target.target)

    private companion object {
        val JOIN_WITHIN = 30.seconds
        val JOIN_EVERY = 1.seconds

        fun AgentRecord.profile(agentId: String) = AgentProfile(agentId, name, operational.purpose.orEmpty(), abilities = emptyList())
    }
}

/** Refused sign-ins in a row after which the phone counts as signed out. */
private const val SIGN_OUT_AFTER = 2
