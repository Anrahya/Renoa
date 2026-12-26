package live.renoa.app.dictation

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.channels.SendChannel
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString

/** Handle controlling one active live dictation session. */
interface DictationHandle {
    /** Stops mic capture and flushes any final verbatim words before closing. */
    fun stop()
    /** Aborts immediately without waiting for finalization. */
    fun cancel()
}

/** Launches a live streaming dictation session pushing [DictationEvent] into [events]. */
fun interface DictationRunner {
    fun start(scope: CoroutineScope, token: DictationToken, events: SendChannel<DictationEvent>): DictationHandle
}

/**
 * Live streaming dictation over Vertex AI (`gemini-transcribe-live-1` in `VERBATIM` mode):
 * opens microphone capture immediately on millisecond 0 and buffers PCM chunks while TLS + setup
 * complete in parallel, flushing every captured syllable once `setupComplete` arrives.
 */
internal class VertexDictationRunner(
    private val http: OkHttpClient = DEFAULT_HTTP,
    private val audioFactory: () -> AudioSource = ::AndroidMicSource,
    private val allowLoopbackWs: Boolean = false,
) : DictationRunner {
    override fun start(scope: CoroutineScope, token: DictationToken, events: SendChannel<DictationEvent>): DictationHandle {
        val stopSignal = CompletableDeferred<Unit>()
        val job =
            scope.launch(Dispatchers.IO) {
                try {
                    runSession(this, token, stopSignal, events)
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (auth: AuthRejectedException) {
                    events.send(DictationEvent.AuthRejected(auth.message ?: "Dictation sign-in expired."))
                } catch (err: Exception) {
                    events.send(DictationEvent.Error(err.message ?: "Dictation stopped unexpectedly."))
                } finally {
                    withContext(NonCancellable) {
                        events.trySend(DictationEvent.Stopped)
                        events.close()
                    }
                }
            }
        return object : DictationHandle {
            override fun stop() {
                stopSignal.complete(Unit)
            }

            override fun cancel() {
                job.cancel()
            }
        }
    }

    private sealed interface WsFrame {
        data object Open : WsFrame
        data class Text(val text: String) : WsFrame
        data class Closed(val code: Int, val reason: String) : WsFrame
        data class Failed(val statusCode: Int?, val message: String) : WsFrame
    }

    private class AuthRejectedException(message: String) : Exception(message)

    private suspend fun runSession(
        scope: CoroutineScope,
        token: DictationToken,
        stopSignal: CompletableDeferred<Unit>,
        events: SendChannel<DictationEvent>,
    ) {
        val schemeOk =
            token.wsUrl.startsWith("wss://") ||
                (allowLoopbackWs && token.wsUrl.startsWith("ws://127.0.0.1:"))
        if (!schemeOk) throw IllegalArgumentException("Dictation address is not secure.")

        val setupPayload = encodeSetupMessage(token)
        val audio = audioFactory()
        val micChannel = audio.start(scope)

        // Enter Listening at once so speech is captured on millisecond 0 while Vertex connects.
        events.send(DictationEvent.Listening)

        val wsFrames = Channel<WsFrame>(Channel.UNLIMITED)
        val request =
            Request.Builder()
                .url(token.wsUrl)
                .header("Authorization", "Bearer ${token.accessToken}")
                .header("x-goog-user-project", token.projectId)
                .build()
        val socket =
            http.newWebSocket(
                request,
                object : WebSocketListener() {
                    override fun onOpen(webSocket: WebSocket, response: Response) {
                        wsFrames.trySend(WsFrame.Open)
                    }

                    override fun onMessage(webSocket: WebSocket, text: String) {
                        wsFrames.trySend(WsFrame.Text(text))
                    }

                    override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                        wsFrames.trySend(WsFrame.Text(bytes.utf8()))
                    }

                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                        wsFrames.trySend(WsFrame.Closed(code, reason))
                        webSocket.close(1000, null)
                    }

                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                        wsFrames.trySend(WsFrame.Closed(code, reason))
                    }

                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        wsFrames.trySend(WsFrame.Failed(response?.code, t.message ?: "Connection failed"))
                    }
                },
            )

        var micStopped = false
        fun stopMic() {
            if (!micStopped) {
                micStopped = true
                audio.stop()
            }
        }

        try {
            // Phase 1: buffer mic PCM while connecting and completing setup in parallel.
            val prebuffer = ArrayDeque<PcmChunk>(32)
            var setupSent = false
            var setupReady = false
            val setupDeadline = System.currentTimeMillis() + SETUP_TIMEOUT_MS
            while (!setupReady) {
                val remaining = setupDeadline - System.currentTimeMillis()
                if (remaining <= 0L) throw IllegalStateException("Timed out starting dictation.")
                val step =
                    withTimeoutOrNull(remaining) {
                        select<Int> {
                            if (!micStopped) {
                                stopSignal.onAwait { 1 }
                                micChannel.onReceiveCatching { res ->
                                    val chunk = res.getOrNull()
                                    if (chunk != null) {
                                        events.trySend(DictationEvent.Level(chunk.level))
                                        if (prebuffer.size >= MAX_PREBUFFER_CHUNKS) prebuffer.removeFirst()
                                        prebuffer.addLast(chunk)
                                        0
                                    } else {
                                        val cause = res.exceptionOrNull()
                                        if (cause != null) throw cause
                                        2
                                    }
                                }
                            }
                            wsFrames.onReceive { frame ->
                                when (frame) {
                                    WsFrame.Open -> {
                                        if (!setupSent) {
                                            setupSent = true
                                            if (!socket.send(setupPayload)) {
                                                throw IllegalStateException("Couldn't configure live dictation.")
                                            }
                                        }
                                        0
                                    }
                                    is WsFrame.Text -> {
                                        if (isSetupCompleteFrame(frame.text)) 3 else 0
                                    }
                                    is WsFrame.Closed -> throw mapSetupClose(frame.code, frame.reason)
                                    is WsFrame.Failed -> throw mapFailure(frame.statusCode)
                                }
                            }
                        }
                    } ?: throw IllegalStateException("Timed out starting dictation.")
                when (step) {
                    1, 2 -> {
                        stopMic()
                        if (prebuffer.isEmpty()) return
                    }
                    3 -> setupReady = true
                }
            }

            val stoppedBeforeSetup = micStopped
            val tracker = FinalizeTracker()
            while (prebuffer.isNotEmpty()) {
                val chunk = prebuffer.removeFirst()
                tracker.onAudioChunk(chunk.level)
                if (!socket.send(encodeAudioFrame(chunk.bytes))) {
                    throw IllegalStateException("Dictation connection lost.")
                }
            }

            // Phase 2: live streaming loop.
            if (!micStopped) {
                var liveDone = false
                while (!liveDone) {
                    val action =
                        select<Int> {
                            stopSignal.onAwait { 1 }
                            micChannel.onReceiveCatching { res ->
                                val chunk = res.getOrNull()
                                if (chunk != null) {
                                    tracker.onAudioChunk(chunk.level)
                                    events.trySend(DictationEvent.Level(chunk.level))
                                    if (!socket.send(encodeAudioFrame(chunk.bytes))) {
                                        throw IllegalStateException("Dictation connection lost.")
                                    }
                                    0
                                } else {
                                    val cause = res.exceptionOrNull()
                                    if (cause != null) throw cause
                                    1
                                }
                            }
                            wsFrames.onReceive { frame ->
                                val outcome = handleLiveFrame(frame, events)
                                tracker.onFrame(outcome)
                                if (outcome.closed) 2 else 0
                            }
                        }
                    if (action == 1) {
                        stopMic()
                        liveDone = true
                    } else if (action == 2) {
                        stopMic()
                        return
                    }
                }
                // Drain already-buffered frames before deciding whether finalization is needed.
                repeat(MAX_STOP_DRAIN_FRAMES) {
                    val frame = wsFrames.tryReceive().getOrNull() ?: return@repeat
                    val outcome = handleLiveFrame(frame, events)
                    tracker.onFrame(outcome)
                    if (outcome.closed) return
                }
            }

            // Phase 3: graceful audioStreamEnd flush so trailing words finish verbatim.
            val waitMs = tracker.finalizeTimeoutMs(stoppedBeforeSetup)
            if (waitMs != null) {
                socket.send(encodeAudioEnd())
                val deadline = System.currentTimeMillis() + waitMs
                while (true) {
                    val remaining = deadline - System.currentTimeMillis()
                    if (remaining <= 0L) break
                    val frame = withTimeoutOrNull(remaining) { wsFrames.receive() } ?: break
                    val outcome = handleLiveFrame(frame, events)
                    if (tracker.onFinalizeFrame(outcome)) break
                }
            }
        } finally {
            stopMic()
            socket.close(1000, null)
            wsFrames.close()
        }
    }

    private suspend fun handleLiveFrame(frame: WsFrame, events: SendChannel<DictationEvent>): FrameOutcome =
        when (frame) {
            WsFrame.Open -> FrameOutcome()
            is WsFrame.Text -> {
                val parsed = parseLiveReply(frame.text)
                parsed.interimText?.let { events.send(DictationEvent.Interim(it)) }
                parsed.committedText?.let { events.send(DictationEvent.Committed(it)) }
                parsed
            }
            is WsFrame.Closed -> {
                if (frame.code != 1000 && frame.code != 1001) {
                    throw IllegalStateException("Dictation ended unexpectedly.")
                }
                FrameOutcome(closed = true)
            }
            is WsFrame.Failed -> throw IllegalStateException("Dictation connection lost.")
        }

    private fun mapSetupClose(code: Int, reason: String): Exception {
        val lower = reason.lowercase()
        val isAuth =
            code == 1008 ||
                lower.contains("unauthenticated") ||
                lower.contains("unauthorized") ||
                lower.contains("invalid_grant")
        return if (isAuth) AuthRejectedException("Dictation session expired.") else IllegalStateException("Couldn't start live dictation.")
    }

    private fun mapFailure(statusCode: Int?): Exception =
        if (statusCode == 401 || statusCode == 403) {
            AuthRejectedException("Dictation session expired.")
        } else {
            IllegalStateException("Couldn't reach live dictation.")
        }

    companion object {
        private val DEFAULT_HTTP = OkHttpClient()
        private const val SETUP_TIMEOUT_MS = 12_000L
        private const val MAX_PREBUFFER_CHUNKS = 100
        private const val MAX_STOP_DRAIN_FRAMES = 64
    }
}
