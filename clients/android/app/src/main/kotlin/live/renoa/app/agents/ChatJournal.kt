package live.renoa.app.agents

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonPrimitive
import live.renoa.rcp.AgentMessageKind
import live.renoa.rcp.Attachment
import live.renoa.rcp.CommandInput
import live.renoa.rcp.ExecutionEventKind
import live.renoa.rcp.ExecutionTerminal
import live.renoa.rcp.LiveActivity
import live.renoa.rcp.TaskEvent
import live.renoa.rcp.TaskEventKind
import java.util.UUID
import kotlin.uuid.Uuid

/**
 * The one chat the app keeps with an agent: a task whose identity every app of the owner derives
 * from the agent's node and target, so all of them, and a reinstall, open the same conversation.
 * The coordinator delivers other agents' messages into it with the same derivation
 * (`app_chat_task_id` in `renoa-rcp-wire`); a test there pins the vector [ChatJournalTest] pins.
 */
internal fun chatTaskId(nodeId: Uuid, target: String): Uuid =
    Uuid.parse(UUID.nameUUIDFromBytes("renoa app chat v1\n$nodeId\n$target".toByteArray(Charsets.UTF_8)).toString())

/** How the app names an agent: the node that offers it and its target there. */
internal fun agentId(nodeId: Uuid, target: String): String = "$nodeId/$target"

/** The node and target an [agentId] names, or null for an id it did not make. */
internal fun agentAddress(agentId: String): Pair<Uuid, String>? {
    val node = Uuid.parseOrNull(agentId.substringBefore('/')) ?: return null
    return agentId.substringAfter('/', "").takeIf { it.isNotEmpty() }?.let { node to it }
}

/** How a node names the target of a Host agent. */
internal const val AGENT_TARGET = "agent:"

/** The Host's id for the agent behind [agentId], or null when it names no Host agent. */
internal fun hostAgentId(agentId: String): Uuid? {
    val target = agentAddress(agentId)?.second ?: return null
    if (!target.startsWith(AGENT_TARGET)) return null
    return Uuid.parseOrNull(target.removePrefix(AGENT_TARGET))
}

/** A message the owner sent, as it waits to be admitted. */
internal data class Outgoing(val text: String, val attachments: List<Attachment>)

/**
 * One agent's chat, rebuilt from its task's journal and the live text of the turn that is running.
 * Not thread-safe: the caller serializes [apply], [live] and [markSeen].
 */
internal class ChatJournal {
    private val messages = mutableListOf<ChatMessage>()
    private val applied = HashSet<Uuid>()
    private val terminals = HashMap<Uuid, ExecutionTerminal>()

    /** How many assistant messages each command has recorded, which numbers the next one. */
    private val recorded = HashMap<Uuid, Int>()
    private var latestCommand: Uuid? = null

    /** Every command in the order the journal admitted it, which is the order the node runs them in. */
    private val submitted = mutableListOf<Uuid>()

    /** Messages the owner sent that the coordinator has not admitted yet, by command. */
    private val unsent = LinkedHashMap<Uuid, Outgoing>()

    /** Local echoes inserted at 0ms while the outbox write finishes, keyed by local id. */
    private val optimistic = LinkedHashMap<Uuid, Outgoing>()

    /** Stable UI keys mapping promoted command ids back to their initial optimistic local key. */
    private val stableKeys = HashMap<String, String>()

    /** Commands that will never arrive, refused or deleted, so a late [sending] from an older read of the outbox cannot bring one back. */
    private val gone = HashSet<Uuid>()

    /** Messages in [unsent] the app stopped sending, until the owner sends them again. */
    private val notSent = HashSet<Uuid>()

    /** Incoming peer `Request` commands whose replies fold into their exchange pill. */
    private val requestIndexes = HashMap<Uuid, Int>()

    /** In-flight `message_agent` tool calls awaiting a non-error `ToolFinished`. */
    private val pendingSends = HashMap<Pair<Uuid, String>, Pair<String, String>>()
    private val trace = WorkTraceTracker()
    internal var libraryRevision: Long = 0L
        private set
    private var draft: Draft? = null
    private var doing: String? = null
    private var latestNote: String? = null
    private var seen: String? = null
    private var through: Long? = null

    /** The live text of one message; [next] is the sequence its next frame must carry. */
    private class Draft(val commandId: Uuid, val index: Int, val text: String, val next: Long)

    /** Applies one journal record. A record applied before is ignored, so a replay is harmless. */
    fun apply(event: TaskEvent) {
        if (through != null && event.sequence <= through!!) return
        if (!applied.add(event.eventId)) return
        through = event.sequence
        when (val kind = event.kind) {
            is TaskEventKind.CommandSubmitted -> {
                val input = kind.command.input as CommandInput.Text
                val id = kind.command.commandId.toString()
                val origin = kind.command.origin
                val chatEvt = chatEvent(kind.command)
                if (origin != null) {
                    val exchangeKind =
                        when (origin.kind) {
                            AgentMessageKind.Request -> ExchangeKind.Received
                            AgentMessageKind.Reply -> ExchangeKind.Replied
                            AgentMessageKind.Failure -> ExchangeKind.Failed
                        }
                    messages +=
                        ChatMessage(
                            id = id,
                            speaker = Speaker.OtherAgent,
                            text = input.text,
                            from = agentHeading(origin),
                            exchange = AgentExchange(peer = origin.name, kind = exchangeKind),
                        )
                    if (exchangeKind == ExchangeKind.Received) {
                        requestIndexes[kind.command.commandId] = messages.lastIndex
                    }
                } else {
                    messages +=
                        when {
                            chatEvt != null -> ChatMessage(id, Speaker.Event, chatEvt)
                            else -> ChatMessage(id, Speaker.Owner, input.text, attachments = input.attachments)
                        }
                }
                latestCommand = kind.command.commandId
                submitted += kind.command.commandId
                doing = null
                latestNote = null
                unsent.remove(kind.command.commandId)
                notSent.remove(kind.command.commandId)
            }
            is TaskEventKind.ExecutionRecorded ->
                when (val activity = kind.event.kind) {
                    is ExecutionEventKind.AssistantMessage -> {
                        val index = recorded[kind.commandId] ?: 0
                        recorded[kind.commandId] = index + 1
                        val requestIdx = requestIndexes[kind.commandId]
                        if (requestIdx != null) {
                            val trimmed = activity.text.trim()
                            if (!activity.note && trimmed.isNotEmpty()) {
                                appendExchangeReply(requestIdx, ExchangeTurn(trimmed, failed = false))
                            }
                        } else if (activity.note) {
                            val text = activity.text.trim()
                            if (text.isNotEmpty()) {
                                messages += ChatMessage(messageId(kind.commandId, index), Speaker.Agent, text, progressNote = true)
                                trace.onProgressNote(kind.commandId, text)
                                latestNote = normalizeNoteLine(text)
                                doing = latestNote
                            }
                        } else {
                            messages += ChatMessage(messageId(kind.commandId, index), Speaker.Agent, activity.text)
                            trace.onAssistantMessage(kind.commandId, messages.lastIndex, messages)
                            doing = null
                            latestNote = null
                        }
                        // The record supersedes the live text it completes.
                        if (draft?.let { it.commandId == kind.commandId && it.index <= index } == true) draft = null
                    }
                    is ExecutionEventKind.ToolStarted -> {
                        val sanitized = normalizeActivityLine(activity.activity)
                        doing = sanitized ?: latestNote
                        trace.onToolStarted(kind.commandId, activity.callId, activity.name, activity.arguments, sanitized, kind.event.recordedAtMs)
                        if (activity.name == "message_agent") {
                            parseMessageAgentArgs(activity.arguments)?.let { pendingSends[kind.commandId to activity.callId] = it }
                        }
                    }
                    is ExecutionEventKind.ToolFinished -> {
                        if (trace.onToolFinished(kind.commandId, activity.callId, activity.output, activity.isError, kind.event.recordedAtMs) != null) {
                            libraryRevision++
                        }
                        val pending = pendingSends.remove(kind.commandId to activity.callId)
                        if (pending != null && !activity.isError) {
                            val (to, body) = pending
                            messages +=
                                ChatMessage(
                                    id = "${kind.commandId}-send-${activity.callId}",
                                    speaker = Speaker.OtherAgent,
                                    text = body,
                                    from = "Messaged $to",
                                    exchange = AgentExchange(peer = to, kind = ExchangeKind.Sent),
                                )
                        }
                    }
                    is ExecutionEventKind.ExecutionTerminated -> {
                        terminals[kind.commandId] = activity.terminal
                        pendingSends.keys.removeAll { it.first == kind.commandId }
                        trace.onTerminated(kind.commandId, messages)
                        val requestIdx = requestIndexes.remove(kind.commandId)
                        failureNotice(activity.terminal)?.let { notice ->
                            if (requestIdx != null) {
                                appendExchangeReply(requestIdx, ExchangeTurn(notice, failed = true))
                            } else {
                                messages += ChatMessage("${kind.commandId}-failed", Speaker.Event, notice)
                            }
                        }
                        doing = null
                        latestNote = null
                        if (draft?.commandId == kind.commandId) draft = null
                    }
                    ExecutionEventKind.ExecutionStarted,
                    ExecutionEventKind.TurnStarted -> {}
                }
        }
    }

    private fun appendExchangeReply(index: Int, turn: ExchangeTurn) {
        val current = messages.getOrNull(index) ?: return
        val exchange = current.exchange ?: return
        messages[index] = current.copy(exchange = exchange.copy(replies = exchange.replies + turn))
    }

    private fun parseMessageAgentArgs(arguments: JsonElement): Pair<String, String>? {
        val obj = arguments as? JsonObject ?: return null
        val to = obj["to"]?.jsonPrimitive?.contentOrNull?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        val text = obj["text"]?.jsonPrimitive?.contentOrNull?.trim().orEmpty()
        return to to text
    }

    /**
     * Applies one live frame. `sequence` 0 opens a message, so a 0 that arrives while the previous
     * message's draft has text opens the next one, even before that message's record arrives; a 0
     * after a reset starts the same message over. A frame out of sequence means one was missed, so
     * the draft is dropped until the next message opens.
     */
    fun live(commandId: Uuid, activity: LiveActivity) {
        if (commandId in terminals) return
        if (activity is LiveActivity.Activity) {
            if (running.let { it != null && commandId != it }) return
            doing = normalizeActivityLine(activity.text)
            return
        }
        if (activity is LiveActivity.TextReset && running.let { it == null || commandId == it }) {
            doing = null
        }
        if (commandId in requestIndexes) return
        val current = draft?.takeIf { it.commandId == commandId }
        val first = recorded[commandId] ?: 0
        draft =
            when (activity) {
                is LiveActivity.TextReset -> current?.let { Draft(commandId, it.index, "", next = 0) }
                is LiveActivity.TextDelta -> {
                    val sequence = activity.sequence
                    when {
                        sequence == 0L && current != null && current.text.isNotEmpty() ->
                            Draft(commandId, maxOf(current.index + 1, first), activity.text, next = 1)
                        sequence == 0L -> Draft(commandId, maxOf(current?.index ?: first, first), activity.text, next = 1)
                        current != null && sequence == current.next ->
                            Draft(commandId, maxOf(current.index, first), current.text + activity.text, next = sequence + 1)
                        else -> null
                    }
                }
                is LiveActivity.Activity -> draft
            }
    }

    /** The connection dropped: live frames sent meanwhile are gone, so the draft and live activity cannot be trusted. */
    fun connectionLost() {
        draft = null
        doing = null
        latestNote = null
    }

    /** Inserts an optimistic echo immediately on Send tap before the outbox write completes. */
    fun sendingOptimistic(localId: Uuid, text: String, attachments: List<Attachment> = emptyList()) {
        optimistic[localId] = Outgoing(text, attachments)
    }

    /** Promotes an optimistic echo to its durable [commandId] while preserving its UI list key. */
    fun confirmOptimistic(localId: Uuid, commandId: Uuid, text: String, attachments: List<Attachment> = emptyList()) {
        if (optimistic.remove(localId) != null) {
            stableKeys[commandId.toString()] = localId.toString()
        }
        sending(commandId, text, attachments)
    }

    /** Removes an optimistic echo cleanly when pre-outbox validation or persistence fails. */
    fun rollbackOptimistic(localId: Uuid) {
        optimistic.remove(localId)
    }

    /** Shows a message the owner sent until its record arrives; it keeps the record's id, so nothing jumps. */
    fun sending(commandId: Uuid, text: String, attachments: List<Attachment> = emptyList()) {
        if (commandId !in gone && messages.none { it.id == commandId.toString() }) unsent[commandId] = Outgoing(text, attachments)
    }

    /** The coordinator refused the message, so it will never arrive. */
    fun refused(commandId: Uuid) {
        gone += commandId
        unsent.remove(commandId)
        notSent.remove(commandId)
        stableKeys.remove(commandId.toString())
    }

    /** The app stopped sending the message. It stays, marked, so the owner can send it again. */
    fun notSent(commandId: Uuid) {
        if (commandId in unsent) notSent += commandId
    }

    /** The words of a message the app stopped sending, now sent again; null if there is none. */
    fun resend(commandId: Uuid): Outgoing? = unsent[commandId]?.takeIf { notSent.remove(commandId) }

    /** The owner deleted a message the app stopped sending. Returns whether there was one. */
    fun delete(commandId: Uuid): Boolean {
        if (!notSent.remove(commandId)) return false
        unsent.remove(commandId)
        gone += commandId
        stableKeys.remove(commandId.toString())
        return true
    }

    val conversation: Conversation
        get() =
            Conversation(
                messages =
                    messages +
                        unsent.map { (commandId, outgoing) ->
                            ChatMessage(commandId.toString(), Speaker.Owner, outgoing.text, notSent = commandId in notSent, attachments = outgoing.attachments)
                        } +
                        optimistic.map { (localId, outgoing) ->
                            ChatMessage(localId.toString(), Speaker.Owner, outgoing.text, attachments = outgoing.attachments)
                        },
                streaming = draft?.takeIf { it.text.isNotEmpty() }?.let { StreamingReply(messageId(it.commandId, it.index), it.text) },
                liveSteps = trace.liveSteps(running),
                stableKeys = if (stableKeys.isEmpty()) emptyMap() else HashMap(stableKeys),
            )

    /** The state the task's journal defines: working until the latest command ends, stuck if it failed. */
    val state: AgentState
        get() {
            val latest = latestCommand ?: return AgentState.Resting
            return when (terminals[latest]) {
                null -> AgentState.Working
                is ExecutionTerminal.Failed -> AgentState.Stuck
                ExecutionTerminal.Completed, is ExecutionTerminal.Cancelled -> AgentState.Resting
            }
        }

    /**
     * The command a stop would end: the one the node is running or runs next. Commands run one at a
     * time in the order they were admitted, so it is the first after the last one that ended; another
     * agent's message can queue behind it, and stopping must not reach that one instead.
     */
    val running: Uuid?
        get() = submitted.subList(submitted.indexOfLast { it in terminals } + 1, submitted.size).firstOrNull()

    val glance: Glance
        get() {
            val said = messages.lastOrNull { it.speaker == Speaker.Agent && !it.progressNote }
            val last = messages.lastOrNull { !it.progressNote }
            val working = state == AgentState.Working
            return Glance(
                line = said?.text,
                doing = doing.takeIf { working },
                unread = last?.speaker == Speaker.Agent && last.id != seen,
                steps = if (working) trace.compactMarks(running) else emptyList(),
            )
        }

    /** The owner has read everything so far. */
    fun markSeen() {
        seen = messages.lastOrNull()?.id
    }

    /** Exports the durable chat state for disk caching, or null before any event was applied. */
    fun snapshot(): ChatSnapshot? {
        val seq = through ?: return null
        val tailStart = (submitted.indexOfLast { it in terminals }).coerceAtLeast(0)
        val keptSubmitted = submitted.subList(tailStart, submitted.size)
        val keptIds = HashSet<Uuid>(keptSubmitted)
        latestCommand?.let { keptIds += it }
        val keptTerminals =
            keptIds.mapNotNull { id ->
                terminals[id]?.let { term ->
                    id.toString() to
                        when (term) {
                            ExecutionTerminal.Completed -> TerminalSnapshot("completed")
                            is ExecutionTerminal.Cancelled -> TerminalSnapshot("cancelled", term.reason)
                            is ExecutionTerminal.Failed -> TerminalSnapshot("failed", term.error)
                        }
                }
            }.toMap()
        val keptRecorded =
            recorded.entries
                .filter { (id, _) -> id !in terminals }
                .associate { (id, count) -> id.toString() to count }
        val keptRequests = requestIndexes.entries.associate { (id, idx) -> id.toString() to idx }
        val keptSends =
            pendingSends.entries.map { (key, value) ->
                PendingSendSnapshot(key.first.toString(), key.second, value.first, value.second)
            }
        val activeCommands = keptSubmitted.filterTo(HashSet()) { it !in terminals }
        return ChatSnapshot(
            through = seq,
            messages = messages.toList(),
            latestCommand = latestCommand?.toString(),
            submitted = keptSubmitted.map(Uuid::toString),
            terminals = keptTerminals,
            recorded = keptRecorded,
            requestIndexes = keptRequests,
            pendingSends = keptSends,
            pendingTraces = trace.snapshot(activeCommands),
            seen = seen,
        )
    }

    /** Restores a cached snapshot at rest before the live connection attaches. */
    fun restore(snapshot: ChatSnapshot) {
        reset()
        through = snapshot.through
        messages += snapshot.messages
        latestCommand = snapshot.latestCommand?.let(Uuid::parseOrNull)
        snapshot.submitted.mapNotNullTo(submitted, Uuid::parseOrNull)
        for ((rawId, term) in snapshot.terminals) {
            val id = Uuid.parseOrNull(rawId) ?: continue
            terminals[id] =
                when (term.kind) {
                    "completed" -> ExecutionTerminal.Completed
                    "cancelled" -> ExecutionTerminal.Cancelled(term.error.orEmpty())
                    "failed" -> ExecutionTerminal.Failed(term.error.orEmpty())
                    else -> continue
                }
        }
        for ((rawId, count) in snapshot.recorded) {
            Uuid.parseOrNull(rawId)?.let { recorded[it] = count }
        }
        for ((rawId, idx) in snapshot.requestIndexes) {
            val id = Uuid.parseOrNull(rawId) ?: continue
            if (idx in messages.indices && messages[idx].exchange != null) {
                requestIndexes[id] = idx
            }
        }
        for (send in snapshot.pendingSends) {
            val cmd = Uuid.parseOrNull(send.commandId) ?: continue
            pendingSends[cmd to send.callId] = send.peer to send.body
        }
        trace.restore(snapshot.pendingTraces)
        seen = snapshot.seen
    }

    /** Clears all journaled history (e.g. when a cached cursor is rejected after a Host reset). */
    fun reset() {
        messages.clear()
        applied.clear()
        terminals.clear()
        recorded.clear()
        latestCommand = null
        submitted.clear()
        requestIndexes.clear()
        pendingSends.clear()
        trace.clear()
        draft = null
        doing = null
        latestNote = null
        seen = null
        through = null
    }

    private fun messageId(commandId: Uuid, index: Int) = "$commandId-$index"
}
/**
 * What a failed turn says in the chat: only a notice the model adapter words for people
 * (`adapters/model-provider-node`, `conciseMessage`). Any other failure is plumbing; the agent's
 * stuck face says enough.
 */
private fun failureNotice(terminal: ExecutionTerminal): String? =
    (terminal as? ExecutionTerminal.Failed)?.error?.takeIf { it == "Vertex busy" }
