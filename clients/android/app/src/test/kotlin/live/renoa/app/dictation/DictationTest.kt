package live.renoa.app.dictation

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeout
import live.renoa.app.MainDispatcherRule
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.FakeAgentRepository
import live.renoa.app.agents.FakeWorld
import live.renoa.app.chat.ChatViewModel
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.OkHttpClient
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.junit.Rule
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalCoroutinesApi::class)
class DictationTest {
    @get:Rule val main = MainDispatcherRule()

    @Test
    fun verbatimTranscriptAssemblesWordsPunctuationCjkAndPrefixDeduplication() {
        var committed = ""
        committed = VerbatimTranscript.appendCommitted(committed, "Hello")
        committed = VerbatimTranscript.appendCommitted(committed, "world")
        committed = VerbatimTranscript.appendCommitted(committed, "!")
        assertEquals("Hello world!", committed)

        // CJK joins without spurious ASCII space; opening brackets attach cleanly.
        assertEquals("你好世界", VerbatimTranscript.appendCommitted("你好", "世界"))
        assertEquals("Note (draft", VerbatimTranscript.composeText("Note (", "draft", ""))

        // Overlapping interim prefix does not duplicate committed words.
        assertEquals("Check Nifty 50 today", VerbatimTranscript.composeText("Check", "Nifty 50", "Nifty 50 today"))
        assertEquals("Check Nifty 50, please", VerbatimTranscript.composeText("Check", "Nifty 50", ", please"))
    }

    @Test
    fun tokenCacheRespectsExpiryFallbackTtlAndMaxClamp() {
        val cache = DictationTokenCache()
        val now = 1_700_000_000_000L
        fun sample(exp: Long?) =
            DictationToken("ya29.test", "renoa-vertex", "eu", "gemini-transcribe-live-1", "wss://example.com/ws", exp)

        // Already-expired timestamp is never stored.
        cache.store(sample(now - 1_000L), now)
        assertNull(cache.fresh(now))

        // Missing expires_at_ms falls back to 45 min TTL.
        cache.store(sample(null), now)
        assertNotNull(cache.fresh(now))
        assertNull(cache.fresh(now + DictationTokenCache.FALLBACK_TTL_MS))

        // Far-future timestamps clamp to 60 min max TTL.
        cache.store(sample(now + 24L * 60L * 60L * 1_000L), now)
        assertNotNull(cache.fresh(now))
        assertNull(cache.fresh(now + DictationTokenCache.MAX_CLIENT_TTL_MS - DictationTokenCache.REFRESH_MARGIN_MS))
    }

    @Test
    fun finalizeTrackerFlushesTrailingSpeechAndSkipsAlreadyFinalizedPauses() {
        val tracker = FinalizeTracker()
        // No audio sent -> no finalize wait needed.
        assertNull(tracker.finalizeTimeoutMs(stoppedBeforeSetup = false))

        // Quiet first-turn audio uses short probe wait.
        tracker.onAudioChunk(0.01f)
        assertEquals(1_000L, tracker.finalizeTimeoutMs(stoppedBeforeSetup = false))

        // Loud speech arms full 3s wait until committed + turnDone after quiet chunks.
        tracker.onAudioChunk(0.25f)
        assertEquals(3_000L, tracker.finalizeTimeoutMs(stoppedBeforeSetup = false))
        tracker.onFrame(FrameOutcome(voiceActivity = VoiceActivityKind.Start, interimActive = true))
        tracker.onFrame(FrameOutcome(committed = true))
        repeat(FinalizeTracker.MIN_QUIET_CHUNKS_FOR_TURN_DONE) { tracker.onAudioChunk(0.005f) }
        tracker.onFrame(FrameOutcome(turnDone = true))
        assertNull(tracker.finalizeTimeoutMs(stoppedBeforeSetup = false), "already finalized pause closes immediately")
    }

    @Test
    fun pcmLevelMeasuresSilenceAndSpeechLoudness() {
        assertEquals(0f, pcmLevel(ByteArray(3200)))
        val loud = ByteArray(3200)
        var i = 0
        while (i + 1 < loud.size) {
            val sample = 6000
            loud[i] = (sample and 0xFF).toByte()
            loud[i + 1] = ((sample ushr 8) and 0xFF).toByte()
            i += 2
        }
        assertTrue(pcmLevel(loud) > 0.5f)
    }

    @Test
    fun vertexSessionStreamsPrebufferedPcmOverMockWebSocketAndFlushesOnStop() = runBlocking {
        val server = MockWebServer()
        val seenHeaders = mutableMapOf<String, String?>()
        val receivedFrames = Channel<String>(Channel.UNLIMITED)
        server.enqueue(
            MockResponse.Builder()
                .webSocketUpgrade(
                    object : WebSocketListener() {
                        override fun onOpen(webSocket: WebSocket, response: Response) {
                            // Wait for client setup frame before emitting setupComplete.
                        }

                        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                            webSocket.close(1000, null)
                        }

                        override fun onMessage(webSocket: WebSocket, text: String) {
                            receivedFrames.trySend(text)
                            when {
                                text.contains("\"setup\"") -> webSocket.send("""{"setupComplete":{}}""")
                                text.contains("\"audio\"") ->
                                    webSocket.send("""{"serverContent":{"interimInputTranscription":{"text":"buy milk"}}}""")
                                text.contains("\"audioStreamEnd\"") -> {
                                    webSocket.send("""{"serverContent":{"inputTranscription":{"text":"Buy milk."},"turnComplete":true}}""")
                                }
                            }
                        }
                    },
                )
                .build(),
        )
        server.start()
        val http = OkHttpClient()
        try {
            val wsUrl =
                server.url("/ws/live")
                    .toString()
                    .replaceFirst("http://", "ws://")
                    .replaceFirst("://localhost:", "://127.0.0.1:")
            val pcmChannel = Channel<PcmChunk>(Channel.UNLIMITED)
            val audio =
                object : AudioSource {
                    override fun start(scope: CoroutineScope): ReceiveChannel<PcmChunk> = pcmChannel
                    override fun stop() {
                        pcmChannel.close()
                    }
                }
            val runner = VertexDictationRunner(http, audioFactory = { audio }, allowLoopbackWs = true)
            val token = DictationToken("ya29.secret", "my-project", "eu", "gemini-transcribe-live-1", wsUrl)
            val events = Channel<DictationEvent>(Channel.UNLIMITED)
            val handle = runner.start(this, token, events)

            // Millisecond-0 Listening arrives immediately while WS connects.
            assertEquals(DictationEvent.Listening, withTimeout(5_000) { events.receive() })

            // Push loud PCM chunk before/during setup so prebuffer flush is exercised.
            val chunk = ByteArray(3200).apply { this[0] = 0x00; this[1] = 0x20 }
            pcmChannel.send(PcmChunk(chunk, 0.4f))

            val setupMsg = withTimeout(5_000) { receivedFrames.receive() }
            assertTrue(setupMsg.contains("VERBATIM"))
            assertTrue(setupMsg.contains("projects/my-project/locations/eu/publishers/google/models/gemini-transcribe-live-1"))

            val audioMsg = withTimeout(5_000) { receivedFrames.receive() }
            assertTrue(audioMsg.contains("audio/pcm;rate=16000"))

            var sawInterim = false
            while (!sawInterim) {
                val ev = withTimeout(5_000) { events.receive() }
                if (ev is DictationEvent.Interim && ev.text == "buy milk") sawInterim = true
            }

            handle.stop()
            val endMsg = withTimeout(5_000) { receivedFrames.receive() }
            assertTrue(endMsg.contains("audioStreamEnd"))

            var sawCommitted = false
            var sawStopped = false
            while (!sawStopped) {
                when (val ev = withTimeout(5_000) { events.receive() }) {
                    is DictationEvent.Committed -> if (ev.text == "Buy milk.") sawCommitted = true
                    DictationEvent.Stopped -> sawStopped = true
                    else -> Unit
                }
            }
            assertTrue(sawCommitted)
            val recorded = server.takeRequest()
            seenHeaders["auth"] = recorded.headers["Authorization"]
            seenHeaders["project"] = recorded.headers["x-goog-user-project"]
            assertEquals("Bearer ya29.secret", seenHeaders["auth"])
            assertEquals("my-project", seenHeaders["project"])
        } finally {
            http.dispatcher.executorService.shutdown()
            http.connectionPool.evictAll()
            server.close()
        }
    }

    @Test
    fun chatViewModelDictationPrewarmsRetriesAuthStreamsAndCancelsOnManualEdit() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        var mintCount = 0
        val repo =
            object : AgentRepository by inner {
                override suspend fun dictationToken(): DictationToken {
                    mintCount += 1
                    return DictationToken("ya29.v$mintCount", "proj", "eu", "gemini-transcribe-live-1", "wss://example.com/ws")
                }
            }
        val cache = DictationTokenCache()
        val seenTokens = mutableListOf<String>()
        var activeEvents: Channel<DictationEvent>? = null
        var cancelledCount = 0
        val runner =
            DictationRunner { scope, token, events ->
                seenTokens += token.accessToken
                val ch = events as Channel<DictationEvent>
                activeEvents = ch
                if (seenTokens.size == 1) {
                    // First attempt simulates expired cached auth -> automatic 1x refresh retry!
                    scope.launch {
                        events.send(DictationEvent.AuthRejected("expired"))
                        events.send(DictationEvent.Stopped)
                    }
                }
                object : DictationHandle {
                    override fun stop() {
                        scope.launch { events.send(DictationEvent.Stopped) }
                    }

                    override fun cancel() {
                        cancelledCount += 1
                    }
                }
            }

        val vm = ChatViewModel(repo, "tifa", dictationRunner = runner, dictationCache = cache)
        val collector = backgroundScope.launch { vm.state.collect {} }
        runCurrent()
        assertEquals(1, mintCount, "connect silently pre-warms dictation token")

        vm.onDraft("Plan:")
        vm.toggleDictation()
        runCurrent()

        assertEquals(listOf("ya29.v1", "ya29.v2"), seenTokens, "stale cached token retries once with freshly minted token")

        val evChannel = assertNotNull(activeEvents)
        evChannel.send(DictationEvent.Listening)
        evChannel.send(DictationEvent.Interim("dal and"))
        runCurrent()
        assertEquals(DictatePhase.Listening, vm.state.value.dictation.phase)
        assertEquals("Plan: dal and", vm.state.value.draft)

        evChannel.send(DictationEvent.Committed("Dal and rice."))
        runCurrent()
        assertEquals("Plan: Dal and rice.", vm.state.value.draft)

        // Manual edit cancels live dictation cleanly without reverting user text.
        vm.onDraft("Plan: Dal and rice tonight")
        runCurrent()
        assertFalse(vm.state.value.dictation.active)
        assertEquals("Plan: Dal and rice tonight", vm.state.value.draft)
        assertTrue(cancelledCount >= 1)
        collector.cancel()
    }
}
