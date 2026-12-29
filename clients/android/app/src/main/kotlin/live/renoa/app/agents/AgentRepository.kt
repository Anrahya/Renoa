package live.renoa.app.agents

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import live.renoa.app.dictation.DictationToken
import live.renoa.app.library.LibraryDelete
import live.renoa.app.library.LibraryItem
import live.renoa.app.library.LibraryPage
import live.renoa.app.library.LibraryPatch
import kotlin.uuid.Uuid

/** An agent with everything the edit screen shows. */
data class AgentProfile(
    val id: String,
    val name: String,
    val purpose: String,
    val abilities: List<AbilitySwitch>,
    val model: AgentModelChoice? = null,
)

/**
 * A request to make an agent. [operationId] is chosen when the screen opens, so sending the
 * same request twice makes one agent.
 */
data class CreateAgent(
    val operationId: String,
    val name: String,
    val purpose: String,
    val litAbilities: Set<String>,
)

/** A change to name and purpose. The expected values make a stale edit a conflict, not a silent overwrite. */
data class EditProfile(
    val expectedName: String,
    val name: String,
    val expectedPurpose: String,
    val purpose: String,
)

enum class Problem {
    NotFound,
    Conflict,
    Invalid,

    /** Renoa could not be reached, so whether the request took effect is unknown. */
    Unavailable,

    /** Renoa can do this, but not from the app yet. Nothing was changed. */
    NotYet,
    ;

    /** What the owner reads. The refusal's own message is for logs: it may name fields and values. */
    val ownerWords: String
        get() =
            when (this) {
                NotFound -> "That is gone."
                Conflict -> "This was changed somewhere else. Close it and open it again."
                Invalid -> "That could not be saved. Check what you entered."
                Unavailable -> "Could not reach Renoa. Check your connection and try again."
                NotYet -> "That can't be changed from the app yet."
            }
}

/** How the app is connected to Renoa. */
enum class Link {
    /** The first connection is being made. */
    Connecting,
    Connected,

    /** The connection failed or dropped; it is being made again. */
    Lost,

    /** Renoa refused this phone's sign-in, as after it was signed out elsewhere. Only signing in again helps. */
    SignedOut,
}

/** A refusal, or a failure to reach the other side. */
/** [hostCode] is the Host's own `code` for a refusal, when the Host itself answered. */
class RepositoryException(val problem: Problem, message: String, val hostCode: String? = null) : Exception(message)

/** Not reaching Renoa has its own words; any other refusal gets the one that fits the screen asking. */
fun RepositoryException.wordsOr(fallback: String): String = if (problem == Problem.Unavailable) problem.ownerWords else fallback

/**
 * Everything the screens need from Renoa: [RcpAgentRepository] in the app, [FakeAgentRepository]
 * in tests.
 */
interface AgentRepository {
    val link: StateFlow<Link>

    val agents: StateFlow<List<AgentSummary>>

    /**
     * Whether [agents] and [routines] hold what Renoa last said: its answer, or the last one kept on
     * this phone. Until then they are empty because nothing is known yet, not because there is nothing.
     */
    val rosterKnown: StateFlow<Boolean>

    /** Home's line about the day and the notes the agents left the owner, as Renoa last said. */
    val feed: StateFlow<Feed>

    /** Puts a note away for good, on every device. */
    suspend fun dismiss(noteId: String)

    /** Runs the routine a [NoteKind.Problem] note is about again; the note goes until it fails again. */
    suspend fun runAgain(noteId: String)

    fun conversation(agentId: String): Flow<Conversation>

    /**
     * Uploads [files], then returns once the message is kept. The reply arrives later through
     * [conversation]. A message needs words or a file. With [steer] it asks to join the turn the
     * agent is running; without, or when that turn does not take it in, it waits for a turn of its own.
     */
    suspend fun send(agentId: String, text: String, files: List<OutgoingFile> = emptyList(), steer: Boolean = false)

    /** Sends again, under its own identity, a message the app stopped sending ([ChatMessage.notSent]). */
    suspend fun retry(agentId: String, messageId: String)

    /** Deletes a message the app stopped sending; it is never sent. */
    suspend fun discard(agentId: String, messageId: String)

    /**
     * Answers the agent's question ([Glance.ask]) with one of its choices or the owner's own words,
     * as the owner's message in the agent's chat. A question asked outside that chat is named in the
     * message, and put away. With no question waiting, as when it was answered elsewhere meanwhile,
     * the words go as a plain message.
     */
    suspend fun answer(agentId: String, choice: String)

    /** The owner has read what the agent said. */
    suspend fun markSeen(agentId: String)

    /** Stops what the agent is doing now. It stays stopped. */
    suspend fun stop(agentId: String)

    /**
     * A one-time path, on Renoa's own address, that opens the file an agent shared as [shareId];
     * it works once, within two minutes. Ask again to open the file again.
     */
    suspend fun shareLink(shareId: Uuid): String

    /**
     * Signs in the computer showing [code] as the owner, and returns the name it gave. A code no
     * computer shows is [Problem.NotFound]; one that cannot be a code is [Problem.Invalid]; a computer
     * the owner's sign-in rules refuse, such as one that was signed out, is [Problem.Conflict].
     */
    suspend fun approveComputer(code: String): String

    suspend fun profile(agentId: String): AgentProfile

    /** The abilities a new agent starts with, so the create screen can show them before the agent exists. */
    suspend fun starterAbilities(): List<AbilitySwitch>

    /** The Host's selectable models and reasoning levels, read once per launch and kept. */
    suspend fun modelOptions(): ModelCatalog

    /** How many hours apart [agentId]'s heartbeat runs, 0 when off. */
    suspend fun heartbeat(agentId: String): Int

    /** Sets [agentId]'s heartbeat interval, idempotent under [operationId]. Returns the value the Host kept. */
    suspend fun setHeartbeat(agentId: String, hours: Int, operationId: String): Int

    suspend fun create(request: CreateAgent): AgentProfile

    suspend fun edit(agentId: String, edit: EditProfile): AgentProfile

    suspend fun setAbility(agentId: String, abilityId: String, lit: Boolean): AbilitySwitch

    /** Whether Renoa has made any agent for the owner yet. */
    suspend fun hasAgents(): Boolean

    /** The owner's profile, which every agent that talks to them reads. */
    suspend fun ownerProfile(): OwnerProfile

    /**
     * Replaces the owner's profile from the revision it was read at, so a change made since is a
     * [Problem.Conflict]. Saving the same content again, as after a lost answer, succeeds.
     */
    suspend fun saveOwnerProfile(expectedRevision: String, content: String): OwnerProfile

    /** The newest notes the agents keep about the owner, read fresh each time. */
    suspend fun memory(): OwnerMemory

    /** The apps [agentId] can use, and those connected to Renoa it does not use now. */
    suspend fun apps(agentId: String): List<AgentApp>

    /** Gives [agentId] an app or takes it away, keeping its sign-in. Asking twice is asking once. Returns the apps after. */
    suspend fun setApp(agentId: String, connection: String, on: Boolean): List<AgentApp>

    /** Published static sites on the Host, at `/sites/<name>/`. */
    suspend fun hostSites(): List<HostSite>

    /** Supervised live apps on the Host, with their current running, stopped or failed state. */
    suspend fun hostApps(): List<HostLiveApp>

    /** Unpublishes the site named [name]; true when one was removed. */
    suspend fun unpublishSite(name: String): Boolean

    /** Stops the running app named [name] and returns the Host's updated record. */
    suspend fun stopLiveApp(name: String): HostLiveApp

    /** Metadata for every configured network secret on the Host. Secret values are never returned. */
    suspend fun networkSecrets(): List<NetworkSecret>

    /** Creates one network secret, idempotent under [CreateNetworkSecret.operationId]. */
    suspend fun createNetworkSecret(request: CreateNetworkSecret): NetworkSecret

    /** Removes one network secret by id; true when one existed. */
    suspend fun deleteNetworkSecret(id: String): Boolean

    /** What the agents do on a schedule, as Renoa last told it. */
    val routines: StateFlow<List<Routine>>

    /**
     * Turns a routine on or off. [operationId] is chosen once for the change and goes to Renoa with
     * it, which applies a repeat of the same operation once. A routine changed elsewhere since it was
     * read is a [Problem.Conflict].
     */
    suspend fun setRoutine(routineId: String, on: Boolean, operationId: String)

    /** Runs a routine now. A repeat of [operationId] runs it once; a run already under way counts as this one. */
    suspend fun runRoutine(routineId: String, operationId: String)

    /** Increments whenever an agent's live `library` tool call mutates a board over RCP. */
    val libraryVersion: StateFlow<Long>

    /** Reads one page of Library boards (`GET /v1/host/library` or `/after/{cursor}`). */
    suspend fun libraryList(cursor: String? = null): LibraryPage

    /** Reads one Library board with all of its structured blocks (`GET /v1/host/library/{slug}`). */
    suspend fun libraryBoard(slug: String): LibraryItem

    /** Applies an idempotent owner patch (`POST /v1/host/library/{slug}/patch`). */
    suspend fun patchLibrary(slug: String, patch: LibraryPatch): LibraryItem

    /** Deletes a Library board (`POST /v1/host/library/{slug}/delete`). */
    suspend fun deleteLibrary(slug: String, delete: LibraryDelete)

    /** Mints a short-lived live dictation session (`POST /v1/host/dictation/token`). */
    suspend fun dictationToken(): DictationToken
}
