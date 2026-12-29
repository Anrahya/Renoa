package live.renoa.app.chat

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.onStart
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import live.renoa.app.agents.AgentModelChoice
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.AgentState
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.Ask
import live.renoa.app.agents.ChatMessage
import live.renoa.app.agents.Conversation
import live.renoa.app.agents.HostArtifactsSnapshot
import live.renoa.app.agents.HostLiveApp
import live.renoa.app.agents.HostSite
import live.renoa.app.agents.Link
import live.renoa.app.agents.ModelCatalog
import live.renoa.app.agents.ModelOption
import live.renoa.app.agents.OutgoingFile
import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.StreamingReply
import live.renoa.app.agents.WorkStep
import live.renoa.app.agents.modelSwitchCommand
import live.renoa.app.agents.reasoningSwitchCommand
import live.renoa.app.agents.wordsOr
import live.renoa.app.badge.mainAgent
import live.renoa.app.dictation.DictationController
import live.renoa.app.dictation.DictationRunner
import live.renoa.app.dictation.DictationTokenCache
import live.renoa.app.dictation.DictationUiState
import live.renoa.app.dictation.SHARED_DICTATION_CACHE
import live.renoa.app.dictation.VertexDictationRunner
import live.renoa.rcp.Attachment
import kotlin.uuid.Uuid

/** Whether a message sent while the agent works joins this turn or waits for the next one. */
enum class SendMode {
    Steer,
    Queue,
}

/** What the composer's round button does right now. */
enum class ComposerAction {
    Send,

    /** The agent is working and nothing is typed: the button stops it. */
    Stop,

    /** Nothing typed and nothing to stop. */
    Idle,
}

data class ChatUiState(
    val agent: AgentSummary? = null,
    val roster: List<AgentSummary> = emptyList(),
    val messages: List<ChatMessage> = emptyList(),
    /** A reply still arriving. Never stored; its whole message takes the same id. */
    val streaming: StreamingReply? = null,
    /** Live work steps for the currently running turn. */
    val liveSteps: List<WorkStep> = emptyList(),
    /** Stable UI keys mapping promoted command ids back to their initial optimistic local key. */
    val stableKeys: Map<String, String> = emptyMap(),
    val draft: String = "",
    val notice: String? = null,
    /**
     * False until the chat has been read once, as while Renoa has not been reached; a screen opening
     * on it waits for this to tell old messages from new.
     */
    val loaded: Boolean = false,
    /** Whether the agent is the owner's main agent, who wears Renoa's own look. */
    val main: Boolean = false,
    val link: Link = Link.Connected,
    /** A send the owner started has not finished yet. */
    val sending: Boolean = false,
    /** Photos and files waiting in the composer to go with the next message. */
    val files: List<OutgoingFile> = emptyList(),
    /** Published static sites and live apps known for opening their links in the preview sheet. */
    val hostSites: List<HostSite> = emptyList(),
    val hostApps: List<HostLiveApp> = emptyList(),
    /** Live streaming voice dictation state inside this chat's composer. */
    val dictation: DictationUiState = DictationUiState(),
    /** The explicit steer/queue choice while the agent works. */
    val sendMode: SendMode = SendMode.Steer,
    /** The Host's selectable models and reasoning levels, once read. */
    val modelCatalog: ModelCatalog = ModelCatalog(),
    /** The model and effort the picker shows as active. */
    val activeModel: AgentModelChoice? = null,
    val modelUpdating: Boolean = false,
) {
    val working: Boolean get() = agent?.state == AgentState.Working

    /** Nothing has been said here and nothing is on its way, so the chat opens on its start. */
    val empty: Boolean get() = loaded && messages.isEmpty() && streaming == null && !working && !sending

    /** A question waiting for the owner, if the agent asked one. */
    val ask: Ask? get() = agent?.glance?.ask

    val action: ComposerAction
        get() =
            when {
                draft.isNotBlank() || files.isNotEmpty() -> ComposerAction.Send
                working -> ComposerAction.Stop
                else -> ComposerAction.Idle
            }

    /** Whether the composer offers Steer and Queue right now: the agent is working and words would go to it. */
    val canChooseSendMode: Boolean get() = working && (ask == null || files.isNotEmpty())

    /**
     * Sending now asks to join the agent's running turn, so the composer also offers to wait for it to
     * end. Words alone answer an open question instead, which never steers.
     */
    val steers: Boolean get() = working && action == ComposerAction.Send && (ask == null || files.isNotEmpty()) && sendMode == SendMode.Steer

    /** What the Send button asks of the running turn right now. */
    val sendSteers: Boolean get() = if (canChooseSendMode) sendMode == SendMode.Steer else true
}

class ChatViewModel(
    private val repository: AgentRepository,
    private val agentId: String,
    dictationRunner: DictationRunner = VertexDictationRunner(),
    dictationCache: DictationTokenCache = SHARED_DICTATION_CACHE,
) : ViewModel() {
    private val draft = MutableStateFlow("")
    private val files = MutableStateFlow<List<OutgoingFile>>(emptyList())
    private val notice = MutableStateFlow<String?>(null)
    private val sendMode = MutableStateFlow(SendMode.Steer)
    private val modelState = MutableStateFlow(ModelUiState())
    private val hostArtifacts = MutableStateFlow(HostArtifactsSnapshot())
    private var hostArtifactsGeneration = 0L

    /** Sends the repository has not finished with yet. */
    private val inFlight = MutableStateFlow(0)

    private val dictationController =
        DictationController(
            scope = viewModelScope,
            repository = repository,
            runner = dictationRunner,
            cache = dictationCache,
            currentDraft = { draft.value },
            setDraft = { draft.value = it },
        )

    init {
        viewModelScope.launch {
            repository.link.collect { link ->
                if (link == Link.Connected) dictationController.prewarmIfConnected()
            }
        }
        viewModelScope.launch { readModelChoices() }
        viewModelScope.launch { refreshHostArtifacts() }
    }

    private data class ChatStatus(val notice: String?, val inFlight: Int, val model: ModelUiState, val sendMode: SendMode)

    private val rawConversation: Flow<Conversation>? =
        try {
            repository.conversation(agentId)
        } catch (_: RepositoryException) {
            null
        }

    private val initialConversation: Conversation? = (rawConversation as? StateFlow<Conversation>)?.value

    private val initialState: ChatUiState =
        run {
            val agents = repository.agents.value
            val activeAgent = agents.firstOrNull { it.id == agentId }
            val conv = initialConversation
            val live = conv?.liveSteps?.takeIf { it.isNotEmpty() } ?: activeAgent?.glance?.steps.orEmpty()
            ChatUiState(
                agent = activeAgent,
                roster = agents,
                messages = conv?.messages.orEmpty(),
                streaming = conv?.streaming,
                liveSteps = live,
                stableKeys = conv?.stableKeys.orEmpty(),
                loaded = conv != null,
                main = mainAgent(agents)?.id == agentId,
                link = repository.link.value,
                hostSites = hostArtifacts.value.sites,
                hostApps = hostArtifacts.value.apps,
            )
        }

    val state: StateFlow<ChatUiState> =
        combine(
            repository.agents,
            conversation(),
            combine(draft, files, dictationController.state, ::Triple),
            combine(notice, inFlight, modelState, sendMode) { notice, inFlight, model, mode -> ChatStatus(notice, inFlight, model, mode) },
            combine(repository.link, hostArtifacts, ::Pair),
        ) { agents, conversation, (draft, files, dictation), status, (link, artifacts) ->
            val activeAgent = agents.firstOrNull { it.id == agentId }
            val live = conversation?.liveSteps?.takeIf { it.isNotEmpty() } ?: activeAgent?.glance?.steps.orEmpty()
            ChatUiState(
                agent = activeAgent,
                roster = agents,
                messages = conversation?.messages.orEmpty(),
                streaming = conversation?.streaming,
                liveSteps = live,
                stableKeys = conversation?.stableKeys.orEmpty(),
                draft = draft,
                notice = status.notice ?: dictation.notice,
                loaded = conversation != null,
                main = mainAgent(agents)?.id == agentId,
                link = link,
                sending = status.inFlight > 0,
                files = files,
                hostSites = artifacts.sites,
                hostApps = artifacts.apps,
                dictation = dictation,
                sendMode = status.sendMode,
                modelCatalog = status.model.catalog,
                activeModel = status.model.active,
                modelUpdating = status.model.updating,
            )
        }.stateIn(viewModelScope, SharingStarted.WhileSubscribed(5_000), initialState)

    /**
     * The chat, or null until it is read, so the screen shows the agent and the composer at once.
     * An agent that is gone has an empty chat rather than a crash. When the repository already
     * holds a [StateFlow] for this room, it seeds Frame 0 synchronously with zero loading flash.
     */
    private fun conversation(): Flow<Conversation?> {
        val raw = rawConversation ?: return flowOf(Conversation())
        if (raw is StateFlow<Conversation>) return raw
        return raw.catch<Conversation?> { if (it is RepositoryException) emit(Conversation()) else throw it }.onStart { emit(null) }
    }

    /** The owner is looking at the chat, so whatever the agent said has been read. */
    fun seen() {
        viewModelScope.launch { runCatching { repository.markSeen(agentId) } }
    }

    /** An answer on its way, so a second tap while it goes sends nothing. */
    private var answering = false

    fun answer(choice: String) {
        if (answering) return
        answering = true
        notice.value = null
        viewModelScope.launch {
            try {
                repository.answer(agentId, choice)
            } catch (refused: RepositoryException) {
                notice.value = refused.wordsOr("That answer did not go through. Try again.")
            } finally {
                answering = false
            }
        }
    }

    fun onDraft(text: String) {
        dictationController.onManualDraftChange(text)
        draft.value = text
        notice.value = null
    }

    /** Toggles live streaming voice dictation inside this chat's composer. */
    fun toggleDictation() {
        notice.value = null
        dictationController.toggle()
    }

    fun onMicPermissionDenied() = dictationController.onPermissionDenied()

    override fun onCleared() {
        dictationController.clear()
        super.onCleared()
    }

    /** Sends an inline A2UI `controls` action prompt without touching the composer's draft. */
    fun sendAction(text: String) {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) return
        notice.value = null
        inFlight.update { it + 1 }
        viewModelScope.launch {
            try {
                repository.send(agentId, trimmed, steer = true)
            } catch (refused: RepositoryException) {
                notice.value = refused.wordsOr("That message could not be sent.")
            } finally {
                inFlight.update { it - 1 }
            }
        }
    }

    /** Stages an inline visual action in the composer so the owner can inspect or edit it before sending. */
    fun composeAction(text: String) {
        val trimmed = text.trim()
        if (trimmed.isEmpty()) return
        notice.value = null
        draft.value = trimmed
    }

    fun chooseSendMode(mode: SendMode) {
        sendMode.value = mode
    }

    fun chooseModel(option: ModelOption) {
        val current = modelState.value
        val reasoning = current.active?.reasoning?.takeIf { it in option.reasoningLevels } ?: option.defaultReasoning ?: option.reasoningLevels.firstOrNull()
        val choice = AgentModelChoice(option.provider, option.model, reasoning)
        if (choice == current.active) return
        sendModelChoice(modelSwitchCommand(option.selectionId, reasoning), choice)
    }

    fun chooseReasoning(level: String) {
        val active = modelState.value.active ?: return
        val clean = level.trim().lowercase()
        if (clean == active.reasoning) return
        sendModelChoice(reasoningSwitchCommand(clean), active.copy(reasoning = clean))
    }

    private fun sendModelChoice(command: String, choice: AgentModelChoice) {
        if (modelState.value.updating) return
        notice.value = null
        modelState.update { it.copy(updating = true) }
        viewModelScope.launch {
            try {
                repository.send(agentId, command, steer = true)
                modelState.update { it.copy(active = choice) }
            } catch (refused: RepositoryException) {
                notice.value = refused.wordsOr("That could not be changed. Try again.")
            } finally {
                modelState.update { it.copy(updating = false) }
            }
        }
    }

    private suspend fun readModelChoices() {
        val catalog =
            try {
                repository.modelOptions()
            } catch (missing: RepositoryException) {
                null
            }
        val profile =
            try {
                repository.profile(agentId)
            } catch (missing: RepositoryException) {
                null
            }
        if (catalog == null && profile?.model == null) return
        modelState.update { current ->
            val options = catalog ?: current.catalog
            current.copy(catalog = options, active = profile?.model ?: options.defaultChoice() ?: current.active)
        }
    }

    /** Adds photos or files to go with the next message, up to [Attachment.MAX_PER_COMMAND]. */
    fun attach(picked: List<OutgoingFile>) {
        notice.value = null
        files.update { (it + picked).take(Attachment.MAX_PER_COMMAND) }
    }

    fun unattach(index: Int) {
        files.update { it.filterIndexed { at, _ -> at != index } }
    }

    /** A picked file could not be read, so it is not attached. */
    fun problem(words: String) {
        notice.value = words
    }

    /**
     * Sends the draft and its files. They leave the composer at once; if they are not kept, they
     * come back. While the agent waits on a question, words alone are the answer. With [steer] they
     * ask to join the turn the agent is running; without, they wait for a turn of their own.
     */
    fun send(steer: Boolean = true) {
        dictationController.cancel()
        val text = draft.value.trim()
        val sent = files.value
        if (text.isEmpty() && sent.isEmpty()) return
        draft.value = ""
        files.value = emptyList()
        notice.value = null
        sendMode.value = SendMode.Steer
        inFlight.update { it + 1 }
        viewModelScope.launch {
            try {
                if (state.value.ask == null || sent.isNotEmpty()) repository.send(agentId, text, sent, steer) else repository.answer(agentId, text)
            } catch (refused: RepositoryException) {
                draft.update { if (it.isEmpty()) text else it }
                files.update { (sent + it).take(Attachment.MAX_PER_COMMAND) }
                notice.value = refused.wordsOr("That did not go through. Try again.")
            } finally {
                inFlight.update { it - 1 }
            }
        }
    }

    /** Sends again a message that did not go ([ChatMessage.notSent]). */
    fun retry(messageId: String) {
        notice.value = null
        viewModelScope.launch {
            try {
                repository.retry(agentId, messageId)
            } catch (refused: RepositoryException) {
                notice.value = refused.wordsOr("That did not go through. Try again.")
            }
        }
    }

    /** Deletes a message that did not go. */
    fun discard(messageId: String) {
        viewModelScope.launch { runCatching { repository.discard(agentId, messageId) } }
    }

    /** A one-time link to the file an agent shared as [share]; see [AgentRepository.shareLink]. */
    suspend fun linkTo(share: Uuid): String = repository.shareLink(share)

    /** Reads the Host's published sites and live apps again; an older slower read never overwrites a newer one. */
    suspend fun refreshHostArtifacts() {
        val generation = ++hostArtifactsGeneration
        try {
            val sites = repository.hostSites()
            val apps = repository.hostApps()
            if (generation == hostArtifactsGeneration) {
                hostArtifacts.value = HostArtifactsSnapshot(sites, apps, loaded = true)
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (_: RepositoryException) {
            // Keep the last lists; a later refresh will try again.
        }
    }

    suspend fun stopLiveApp(name: String) {
        hostArtifactsGeneration++
        repository.stopLiveApp(name)
        refreshHostArtifacts()
    }

    suspend fun unpublishSite(name: String) {
        hostArtifactsGeneration++
        repository.unpublishSite(name)
        refreshHostArtifacts()
    }

    fun stop() {
        viewModelScope.launch {
            try {
                repository.stop(agentId)
            } catch (refused: RepositoryException) {
                // Not reaching Renoa leaves the stop unknown; asking again is safe.
                notice.value = if (refused.problem == Problem.Unavailable) "It may not have stopped. Try again." else "Could not stop. Try again."
            }
        }
    }
}
