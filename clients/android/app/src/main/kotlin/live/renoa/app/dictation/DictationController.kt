package live.renoa.app.dictation

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.Link
import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.wordsOr

/** Live UI state for voice dictation inside a chat composer. */
data class DictationUiState(
    val phase: DictatePhase = DictatePhase.Idle,
    val level: Float = 0f,
    val notice: String? = null,
) {
    val active: Boolean get() = phase != DictatePhase.Idle

    val statusHint: String?
        get() =
            when (phase) {
                DictatePhase.Idle -> null
                DictatePhase.Connecting -> "Starting dictation…"
                DictatePhase.Listening -> "Listening · tap mic to finish"
                DictatePhase.Finalizing -> "Finishing dictation…"
            }
}

/** Shared across chat screens so switching agents reuses the pre-warmed dictation session. */
internal val SHARED_DICTATION_CACHE = DictationTokenCache()

/**
 * Coordinates live streaming dictation for one chat: pre-warms Host-minted credentials, opens mic
 * capture immediately, applies `VERBATIM` interim/committed text into the composer, retries once
 * on stale cached auth, and cancels cleanly if the user edits text or leaves the chat.
 */
internal class DictationController(
    private val scope: CoroutineScope,
    private val repository: AgentRepository,
    private val runner: DictationRunner = VertexDictationRunner(),
    private val cache: DictationTokenCache = SHARED_DICTATION_CACHE,
    private val nowMs: () -> Long = System::currentTimeMillis,
    private val currentDraft: () -> String,
    private val setDraft: (String) -> Unit,
) {
    private val _state = MutableStateFlow(DictationUiState())
    val state: StateFlow<DictationUiState> = _state.asStateFlow()

    private var generation = 0L
    private var worker: Job? = null
    private var prewarmJob: Job? = null
    private var handle: DictationHandle? = null
    private var prefix = ""
    private var committed = ""
    private var interim = ""
    private var lastRendered: String? = null

    /** Silently pre-warms credentials while connected so tapping the mic starts in ~0 ms. */
    fun prewarmIfConnected() {
        if (repository.link.value != Link.Connected) return
        if (cache.fresh(nowMs()) != null || prewarmJob?.isActive == true) return
        prewarmJob =
            scope.launch {
                try {
                    val token = repository.dictationToken()
                    if (repository.link.value == Link.Connected) {
                        cache.store(token, nowMs())
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    // Silent pre-warm: errors only surface when the owner explicitly taps the mic.
                }
            }
    }

    fun toggle() {
        when (_state.value.phase) {
            DictatePhase.Idle -> start()
            DictatePhase.Listening -> stop()
            DictatePhase.Connecting, DictatePhase.Finalizing -> cancel()
        }
    }

    fun onPermissionDenied() {
        _state.update { it.copy(notice = "Microphone permission is needed to dictate.") }
    }

    /** Cancels active dictation if the owner typed or edited text manually. */
    fun onManualDraftChange(text: String) {
        if (_state.value.active && text != lastRendered) {
            cancel()
        } else if (_state.value.notice != null) {
            _state.update { it.copy(notice = null) }
        }
    }

    fun stop() {
        if (_state.value.phase != DictatePhase.Listening) {
            cancel()
            return
        }
        _state.update { it.copy(phase = DictatePhase.Finalizing, level = 0f) }
        handle?.stop()
    }

    fun cancel() {
        generation += 1L
        worker?.cancel()
        worker = null
        handle?.cancel()
        handle = null
        lastRendered = null
        if (_state.value.active || _state.value.level != 0f) {
            _state.update { it.copy(phase = DictatePhase.Idle, level = 0f) }
        }
    }

    fun clear() {
        prewarmJob?.cancel()
        cancel()
    }

    private fun start() {
        if (repository.link.value != Link.Connected) {
            _state.update { it.copy(notice = "Reconnect to Renoa to dictate.") }
            return
        }
        generation += 1L
        val gen = generation
        worker?.cancel()
        handle?.cancel()
        handle = null

        prefix = currentDraft()
        committed = ""
        interim = ""
        lastRendered = prefix
        _state.value = DictationUiState(phase = DictatePhase.Connecting, level = 0f, notice = null)

        worker =
            scope.launch {
                val cached = cache.fresh(nowMs())
                var token: DictationToken
                var usedCached: Boolean
                if (cached != null) {
                    token = cached
                    usedCached = true
                } else {
                    val fetched = fetchTokenOrFail(gen) ?: return@launch
                    token = fetched
                    usedCached = false
                }

                while (generation == gen) {
                    val events = Channel<DictationEvent>(capacity = 64)
                    handle = runner.start(scope, token, events)
                    var retryFresh = false

                    for (event in events) {
                        if (generation != gen) return@launch
                        when (event) {
                            DictationEvent.Listening -> _state.update { it.copy(phase = DictatePhase.Listening) }
                            is DictationEvent.Level ->
                                _state.update { cur ->
                                    if (cur.phase == DictatePhase.Listening) cur.copy(level = event.level.coerceIn(0f, 1f)) else cur
                                }
                            is DictationEvent.Interim -> {
                                interim = event.text
                                syncComposer()
                            }
                            is DictationEvent.Committed -> {
                                committed = VerbatimTranscript.appendCommitted(committed, event.text)
                                interim = ""
                                syncComposer()
                            }
                            is DictationEvent.AuthRejected -> {
                                cache.clear()
                                if (usedCached && _state.value.phase != DictatePhase.Finalizing) {
                                    retryFresh = true
                                    handle?.cancel()
                                    handle = null
                                    break
                                }
                                _state.update { it.copy(notice = event.message) }
                            }
                            is DictationEvent.Error -> _state.update { it.copy(notice = event.message) }
                            DictationEvent.Stopped -> {
                                if (!retryFresh) {
                                    finishSession(gen)
                                    return@launch
                                }
                            }
                        }
                    }

                    if (!retryFresh || generation != gen) {
                        finishSession(gen)
                        return@launch
                    }
                    _state.update { it.copy(phase = DictatePhase.Connecting, level = 0f) }
                    val fresh = fetchTokenOrFail(gen) ?: return@launch
                    token = fresh
                    usedCached = false
                }
            }
    }

    private suspend fun fetchTokenOrFail(gen: Long): DictationToken? =
        try {
            val minted = repository.dictationToken()
            if (generation != gen) return null
            if (repository.link.value == Link.Connected) cache.store(minted, nowMs())
            minted
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (refused: RepositoryException) {
            if (generation == gen) {
                val msg =
                    if (refused.problem == Problem.NotFound) {
                        "Dictation isn't ready on your Host yet."
                    } else {
                        refused.wordsOr("Couldn't start dictation. Try again.")
                    }
                finishSession(gen, msg)
            }
            null
        } catch (_: Exception) {
            if (generation == gen) finishSession(gen, "Couldn't start dictation. Try again.")
            null
        }

    private fun syncComposer() {
        val composed = VerbatimTranscript.composeText(prefix, committed, interim)
        lastRendered = composed
        setDraft(composed)
    }

    private fun finishSession(gen: Long, error: String? = null) {
        if (generation != gen) return
        handle = null
        lastRendered = null
        _state.update { cur -> cur.copy(phase = DictatePhase.Idle, level = 0f, notice = error ?: cur.notice) }
    }
}
