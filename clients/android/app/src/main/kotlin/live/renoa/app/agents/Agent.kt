package live.renoa.app.agents

import live.renoa.app.library.LibraryToolEvent
import live.renoa.rcp.Attachment

import kotlinx.serialization.Serializable
import java.time.Instant

/**
 * What an agent is doing, as the owner sees it. This is the one place the five states live:
 * the badge, Home and Chat all read it, and none of them keeps its own list.
 */
@Serializable
enum class AgentState {
    Resting,
    Working,
    Wants,
    Stuck,
    Asleep,
    ;

    /** Where an agent sits on Home: whoever needs the owner first, then the stuck, the busy, the quiet and the sleeping. */
    val homeRank: Int
        get() =
            when (this) {
                Wants -> 0
                Stuck -> 1
                Working -> 2
                Resting -> 3
                Asleep -> 4
            }

    /** Whether the owner is the one who has to act: the agent asked something, or cannot go on without them. */
    val needsOwner: Boolean
        get() = homeRank <= Stuck.homeRank
}

/** An agent as the roster shows it. */
@Serializable
data class AgentSummary(
    val id: String,
    val name: String,
    /** What the agent is for, in the owner's words. */
    val purpose: String,
    val state: AgentState,
    val glance: Glance = Glance(),
    /**
     * Whether this is the owner's main agent, the one they talk to and that hands work to the others.
     * The Host names it: the first agent made, until the owner names another.
     */
    val primary: Boolean = false,
    /** How the agent looks, as the Host picked it; null until the Host has said. */
    val look: Look? = null,
)

/** A question only the owner can answer, with the answers the agent offers, and when it was asked, where Renoa said. */
@Serializable
data class Ask(val question: String, val choices: List<String>, @Serializable(with = InstantMillis::class) val at: Instant? = null)

/**
 * What Home shows about an agent at a glance. [line] is the last thing it said, or when it wakes
 * if it is asleep; [doing] is a plain line about what it is doing while it works.
 */
@Serializable
data class Glance(
    val line: String? = null,
    val time: String? = null,
    val unread: Boolean = false,
    val ask: Ask? = null,
    val doing: String? = null,
    /** The agent it is working with right now, by id. */
    val with: String? = null,
    /** Deduplicated active/recent work marks for the running turn (up to 4). */
    val steps: List<WorkStep> = emptyList(),
)

@Serializable
enum class Speaker {
    Owner,
    Agent,

    /** Something that happened in the chat that no one typed here, such as a routine's run: one quiet line. */
    Event,

    /** Another of the owner's agents messaging this one, or answering it; [ChatMessage.from] names it. */
    OtherAgent,
}

@Serializable
enum class ExchangeKind {
    /** This chat's agent sent a message to [AgentExchange.peer] via `message_agent`. */
    Sent,

    /** [AgentExchange.peer] sent a request here; responses fold into [AgentExchange.replies]. */
    Received,

    /** [AgentExchange.peer] replied to an earlier message from this chat's agent. */
    Replied,

    /** [AgentExchange.peer] could not answer an earlier message from this chat's agent. */
    Failed,
}

/** One folded reply turn inside an [AgentExchange]. */
@Serializable
data class ExchangeTurn(val text: String, val failed: Boolean = false)

/** Compact summary and expandable thread of an agent-to-agent exchange. */
@Serializable
data class AgentExchange(
    val peer: String,
    val kind: ExchangeKind,
    val replies: List<ExchangeTurn> = emptyList(),
)

/**
 * [notSent]: the app stopped sending the owner's message because Renoa could not take it.
 * [AgentRepository.retry] sends it again and [AgentRepository.discard] deletes it.
 */
@Serializable
data class ChatMessage(
    val id: String,
    val speaker: Speaker,
    val text: String,
    val notSent: Boolean = false,
    /** The files the owner sent with the text. */
    val attachments: List<Attachment> = emptyList(),
    /** For [Speaker.OtherAgent], the line over the text that says which agent it is. */
    val from: String? = null,
    /** For [Speaker.OtherAgent], the compact exchange pill and any folded reply turns. */
    val exchange: AgentExchange? = null,
    /** Settled provenance steps for an agent reply, opened on demand in the Activity sheet. */
    val steps: List<WorkStep> = emptyList(),
    /** Mid-run progress updates folded into the Activity sheet when the final reply settled. */
    val notes: List<String> = emptyList(),
    /** True when this earlier mid-run update was superseded by a final reply in the same turn. */
    val intermediate: Boolean = false,
    /** True for a compact mid-turn progress note written alongside tool calls, never a reply bubble. */
    val progressNote: Boolean = false,
    /** Mutating `library` tool updates recorded on this turn, shown as clickable board cards. */
    val libraryUpdates: List<LibraryToolEvent> = emptyList(),
)

/**
 * A reply still arriving. It is never stored. It already has the id its whole [ChatMessage] will
 * take, so the screen keeps one piece of text from the first word to the last.
 */
data class StreamingReply(val id: String, val text: String)

/**
 * One endless chat. Whether the agent is working is the agent's [AgentState], not a second
 * flag here.
 */
data class Conversation(
    val messages: List<ChatMessage> = emptyList(),
    val streaming: StreamingReply? = null,
    /** Live work steps for the currently running turn. */
    val liveSteps: List<WorkStep> = emptyList(),
    /** Stable UI keys mapping promoted command ids back to their initial optimistic local key. */
    val stableKeys: Map<String, String> = emptyMap(),
)
