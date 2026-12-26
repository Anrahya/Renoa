package live.renoa.app.library

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.Link
import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.hostAgentId
import live.renoa.app.agents.wordsOr
import live.renoa.app.badge.mainAgent
import java.util.UUID

data class LibraryListState(
    val items: List<LibrarySummary>? = null,
    val nextCursor: String? = null,
    val loadingMore: Boolean = false,
    val unread: Boolean = false,
    val query: String = "",
    val showArchived: Boolean = false,
    val notice: String? = null,
    val roster: List<AgentSummary> = emptyList(),
    val link: Link = Link.Connected,
)

/** Manages the Library board index tab with search, pagination, archive toggle, and live sync. */
class LibraryListViewModel(private val repository: AgentRepository) : ViewModel() {
    private val _state =
        MutableStateFlow(LibraryListState(roster = repository.agents.value, link = repository.link.value))
    val state: StateFlow<LibraryListState> = _state.asStateFlow()

    private var refreshJob: Job? = null

    init {
        viewModelScope.launch {
            repository.agents.collect { agents -> _state.update { it.copy(roster = agents) } }
        }
        viewModelScope.launch {
            repository.link.collect { link ->
                val reconnected = link == Link.Connected && _state.value.link != Link.Connected
                _state.update { it.copy(link = link) }
                if (reconnected) refresh()
            }
        }
        viewModelScope.launch {
            repository.libraryVersion.drop(1).collect { refresh() }
        }
        refresh()
    }

    fun onQuery(text: String) = _state.update { it.copy(query = text) }

    fun toggleArchived() = _state.update { it.copy(showArchived = !it.showArchived) }

    fun refresh() {
        refreshJob?.cancel()
        refreshJob =
            viewModelScope.launch {
                _state.update { it.copy(unread = false, notice = null) }
                try {
                    val page = repository.libraryList(cursor = null)
                    _state.update { it.copy(items = page.items, nextCursor = page.nextCursor, unread = false) }
                } catch (_: RepositoryException) {
                    _state.update { cur -> if (cur.items == null) cur.copy(unread = true) else cur }
                }
            }
    }

    fun loadMore() {
        val cursor = _state.value.nextCursor ?: return
        if (_state.value.loadingMore) return
        viewModelScope.launch {
            _state.update { it.copy(loadingMore = true, notice = null) }
            try {
                val more = repository.libraryList(cursor = cursor)
                _state.update { cur ->
                    val merged = cur.items.orEmpty().toMutableList()
                    for (item in more.items) {
                        if (merged.none { it.slug == item.slug }) merged += item
                    }
                    cur.copy(items = merged, nextCursor = more.nextCursor, loadingMore = false)
                }
            } catch (_: RepositoryException) {
                _state.update { it.copy(loadingMore = false, notice = "Couldn't load more boards just now.") }
            }
        }
    }
}

data class LibraryBoardState(
    val slug: String,
    val board: LibraryItem? = null,
    val loading: Boolean = true,
    val missing: Boolean = false,
    val unread: Boolean = false,
    val deleted: Boolean = false,
    val notice: String? = null,
    val confirmDeleteRevision: String? = null,
    val drafts: Map<String, String> = emptyMap(),
    val askDraft: String = "",
    val sendingAsk: Boolean = false,
    val roster: List<AgentSummary> = emptyList(),
    val link: Link = Link.Connected,
) {
    val targetAgent: AgentSummary?
        get() {
            val authorId = board?.agentId
            if (!authorId.isNullOrBlank()) {
                roster.firstOrNull { it.id == authorId || hostAgentId(it.id)?.toString() == authorId }?.let { return it }
            }
            return mainAgent(roster)
        }
}

private data class QueuedLibraryPatch(
    val opKey: String,
    val patch: LibraryPatch,
    val rollback: LibraryItem?,
    val restoreDraft: Pair<String, String>?,
)

/**
 * Manages one open Library board: serialized FIFO optimistic patch queue (matching desktop
 * `library/mutate.rs`), checklist drafts, two-step revision-checked delete, and board-scoped
 * "Ask Renoa" follow-ups.
 */
class LibraryBoardViewModel(
    private val repository: AgentRepository,
    val slug: String,
) : ViewModel() {
    private val _state =
        MutableStateFlow(LibraryBoardState(slug = slug, roster = repository.agents.value, link = repository.link.value))
    val state: StateFlow<LibraryBoardState> = _state.asStateFlow()

    private val pendingOps = HashMap<String, String>()
    private val queue = ArrayDeque<QueuedLibraryPatch>()
    private var patchInFlight = false

    init {
        viewModelScope.launch {
            repository.agents.collect { agents -> _state.update { it.copy(roster = agents) } }
        }
        viewModelScope.launch {
            repository.link.collect { link ->
                val reconnected = link == Link.Connected && _state.value.link != Link.Connected
                _state.update { it.copy(link = link) }
                if (reconnected) load()
            }
        }
        viewModelScope.launch {
            repository.libraryVersion.drop(1).collect {
                if (!patchInFlight && queue.isEmpty()) load()
            }
        }
        load()
    }

    fun load() {
        viewModelScope.launch {
            _state.update { it.copy(loading = it.board == null, unread = false, missing = false) }
            try {
                val loaded = repository.libraryBoard(slug)
                _state.update { it.copy(board = loaded, loading = false, unread = false, missing = false) }
            } catch (refused: RepositoryException) {
                if (refused.problem == Problem.NotFound) {
                    _state.update { it.copy(loading = false, missing = true, notice = "That board no longer exists.") }
                } else {
                    _state.update { cur -> cur.copy(loading = false, unread = cur.board == null) }
                }
            }
        }
    }

    fun onDraftChange(blockId: String, text: String) {
        _state.update { it.copy(drafts = it.drafts + (blockId to text)) }
    }

    fun onAskDraftChange(text: String) {
        _state.update { it.copy(askDraft = text) }
    }

    fun toggleItem(blockId: String, itemId: String, checked: Boolean) {
        val current = _state.value.board ?: return
        val optimistic = applyToggle(current, blockId, itemId, checked)
        _state.update { it.copy(board = optimistic, notice = null, confirmDeleteRevision = null) }
        val opKey = "toggle:$slug:$blockId:$itemId:$checked"
        enqueue(
            QueuedLibraryPatch(
                opKey = opKey,
                patch = LibraryPatch(operationId = opIdFor(opKey), toggleItem = ToggleChecklistItem(blockId, itemId, checked)),
                rollback = current,
                restoreDraft = null,
            ),
        )
    }

    fun addItem(blockId: String) {
        val label = _state.value.drafts[blockId]?.trim().orEmpty()
        if (label.isEmpty() || _state.value.board == null) return
        _state.update { it.copy(drafts = it.drafts + (blockId to ""), notice = null, confirmDeleteRevision = null) }
        val opKey = "add:$slug:$blockId:$label"
        enqueue(
            QueuedLibraryPatch(
                opKey = opKey,
                patch = LibraryPatch(operationId = opIdFor(opKey), addItem = AddChecklistItem(blockId, ChecklistItem(label = label))),
                rollback = null,
                restoreDraft = blockId to label,
            ),
        )
    }

    fun removeItem(blockId: String, itemId: String) {
        if (_state.value.board == null) return
        val opKey = "rem:$slug:$blockId:$itemId"
        enqueue(
            QueuedLibraryPatch(
                opKey = opKey,
                patch = LibraryPatch(operationId = opIdFor(opKey), removeItem = BlockItemRef(blockId, itemId)),
                rollback = null,
                restoreDraft = null,
            ),
        )
    }

    fun clearChecked(blockId: String) {
        val current = _state.value.board ?: return
        val opKey = "clear:$slug:$blockId:${current.revision}"
        enqueue(
            QueuedLibraryPatch(
                opKey = opKey,
                patch = LibraryPatch(operationId = opIdFor(opKey), clearChecked = blockId),
                rollback = null,
                restoreDraft = null,
            ),
        )
    }

    fun setPinned(pinned: Boolean) {
        if (_state.value.board == null) return
        val opKey = "pin:$slug:$pinned"
        enqueue(
            QueuedLibraryPatch(
                opKey = opKey,
                patch = LibraryPatch(operationId = opIdFor(opKey), pinned = pinned),
                rollback = null,
                restoreDraft = null,
            ),
        )
    }

    fun setArchived(archived: Boolean) {
        if (_state.value.board == null) return
        val opKey = "archive:$slug:$archived"
        enqueue(
            QueuedLibraryPatch(
                opKey = opKey,
                patch = LibraryPatch(operationId = opIdFor(opKey), archived = archived),
                rollback = null,
                restoreDraft = null,
            ),
        )
    }

    /** Two-step delete: first call arms confirmation with displayed revision; second call deletes. */
    fun requestDelete() {
        val current = _state.value.board ?: return
        val armed = _state.value.confirmDeleteRevision
        if (armed == null) {
            _state.update { it.copy(confirmDeleteRevision = current.revision, notice = null) }
            return
        }
        val opKey = "delete:$slug:$armed"
        val opId = opIdFor(opKey)
        _state.update { it.copy(confirmDeleteRevision = null, notice = null) }
        viewModelScope.launch {
            try {
                repository.deleteLibrary(slug, LibraryDelete(operationId = opId, expectedRevision = armed))
                pendingOps.remove(opKey)
                queue.clear()
                _state.update { it.copy(deleted = true) }
            } catch (refused: RepositoryException) {
                when (refused.problem) {
                    Problem.NotFound -> _state.update { it.copy(deleted = true) }
                    Problem.Conflict -> {
                        pendingOps.remove(opKey)
                        _state.update { it.copy(notice = "Board was updated elsewhere — reloaded. Tap Delete again to confirm.") }
                        load()
                    }
                    else -> _state.update { it.copy(notice = refused.wordsOr("Couldn't confirm that delete. Try again.")) }
                }
            }
        }
    }

    fun cancelDelete() = _state.update { it.copy(confirmDeleteRevision = null) }

    fun sendFollowUp(onOpenChat: (String) -> Unit) {
        val prompt = _state.value.askDraft.trim()
        val board = _state.value.board ?: return
        val target = _state.value.targetAgent ?: return
        if (prompt.isEmpty() || _state.value.sendingAsk) return
        _state.update { it.copy(sendingAsk = true, askDraft = "", notice = null) }
        viewModelScope.launch {
            try {
                repository.send(target.id, boardFollowUpMessage(board.title, board.slug, prompt), steer = true)
                _state.update { it.copy(sendingAsk = false) }
                onOpenChat(target.id)
            } catch (refused: RepositoryException) {
                _state.update { it.copy(sendingAsk = false, askDraft = prompt, notice = refused.wordsOr("Couldn't send that request.")) }
            }
        }
    }

    private fun opIdFor(key: String): String = pendingOps.getOrPut(key) { UUID.randomUUID().toString() }

    private fun enqueue(item: QueuedLibraryPatch) {
        queue.addLast(item)
        dispatchNext()
    }

    private fun dispatchNext() {
        if (patchInFlight || queue.isEmpty()) return
        val next = queue.removeFirst()
        val rev = _state.value.board?.revision
        val stamped = next.patch.copy(expectedRevision = rev)
        patchInFlight = true
        viewModelScope.launch {
            try {
                var updated = repository.patchLibrary(slug, stamped)
                pendingOps.remove(next.opKey)
                // Re-apply still-queued optimistic toggles so rapid taps never flicker.
                for (queued in queue) {
                    queued.patch.toggleItem?.let { t ->
                        updated = applyToggle(updated, t.blockId, t.itemId, t.checked)
                    }
                }
                _state.update { it.copy(board = updated) }
            } catch (refused: RepositoryException) {
                when (refused.problem) {
                    Problem.Conflict -> {
                        pendingOps.remove(next.opKey)
                        restoreDraft(next.restoreDraft)
                        dropQueued()
                        _state.update { it.copy(notice = "Updated elsewhere — reloaded the latest version.") }
                        load()
                    }
                    Problem.NotFound -> {
                        pendingOps.remove(next.opKey)
                        restoreDraft(next.restoreDraft)
                        dropQueued()
                        _state.update { it.copy(missing = true, notice = "That board no longer exists.") }
                    }
                    else -> {
                        restoreDraft(next.restoreDraft)
                        dropQueued()
                        _state.update { cur ->
                            cur.copy(
                                board = next.rollback ?: cur.board,
                                notice = refused.wordsOr("Couldn't save that change just now. Try again."),
                            )
                        }
                    }
                }
            } finally {
                patchInFlight = false
            }
            dispatchNext()
        }
    }

    private fun restoreDraft(draft: Pair<String, String>?) {
        if (draft == null) return
        _state.update { cur ->
            val current = cur.drafts[draft.first].orEmpty()
            if (current.isBlank()) cur.copy(drafts = cur.drafts + draft) else cur
        }
    }

    private fun dropQueued() {
        while (queue.isNotEmpty()) {
            val item = queue.removeFirst()
            pendingOps.remove(item.opKey)
            restoreDraft(item.restoreDraft)
        }
    }
}

private fun applyToggle(board: LibraryItem, blockId: String, itemId: String, checked: Boolean): LibraryItem =
    board.copy(
        blocks =
            board.blocks.map { block ->
                if (block is LibraryBlock.Checklist && block.id == blockId) {
                    block.copy(items = block.items.map { if (it.id == itemId) it.copy(checked = checked) else it })
                } else {
                    block
                }
            },
    )
