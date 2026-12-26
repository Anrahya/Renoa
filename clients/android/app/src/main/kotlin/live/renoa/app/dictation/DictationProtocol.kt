package live.renoa.app.dictation

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import java.util.Base64

internal val dictationJson = Json { ignoreUnknownKeys = true }

/** Short-lived Vertex live dictation session parameters returned by `POST /v1/host/dictation/token`. */
@Serializable
data class DictationToken(
    @SerialName("access_token") val accessToken: String,
    @SerialName("project_id") val projectId: String,
    val location: String,
    @SerialName("model") val modelName: String,
    @SerialName("ws_url") val wsUrl: String,
    @SerialName("expires_at_ms") val expiresAtMs: Long? = null,
)

/** Progress and live transcript updates pushed to the composer while dictating. */
sealed interface DictationEvent {
    data object Listening : DictationEvent
    data class Level(val level: Float) : DictationEvent
    data class Interim(val text: String) : DictationEvent
    data class Committed(val text: String) : DictationEvent
    data class AuthRejected(val message: String) : DictationEvent
    data class Error(val message: String) : DictationEvent
    data object Stopped : DictationEvent
}

enum class DictatePhase { Idle, Connecting, Listening, Finalizing }

/**
 * Client-side cache for Host-minted live dictation sessions so tapping the voice button starts
 * recording immediately without waiting on a Host round-trip.
 */
class DictationTokenCache {
    private val lock = Any()
    private var cached: DictationToken? = null
    private var expiresAtMs: Long = 0L

    fun fresh(nowMs: Long): DictationToken? =
        synchronized(lock) {
            val current = cached ?: return null
            if (nowMs + REFRESH_MARGIN_MS < expiresAtMs) current else null
        }

    fun store(token: DictationToken, nowMs: Long) {
        synchronized(lock) {
            val exp = token.expiresAtMs
            val effective =
                when {
                    exp != null && exp <= nowMs -> {
                        cached = null
                        expiresAtMs = 0L
                        return
                    }
                    exp != null -> minOf(exp, nowMs + MAX_CLIENT_TTL_MS)
                    else -> nowMs + FALLBACK_TTL_MS
                }
            cached = token
            expiresAtMs = effective
        }
    }

    fun clear() {
        synchronized(lock) {
            cached = null
            expiresAtMs = 0L
        }
    }

    companion object {
        const val REFRESH_MARGIN_MS: Long = 5L * 60L * 1_000L
        const val FALLBACK_TTL_MS: Long = 45L * 60L * 1_000L
        const val MAX_CLIENT_TTL_MS: Long = 60L * 60L * 1_000L
    }
}

/** Pure `VERBATIM` transcript assembly matching desktop `clients/mac/src/dictation/transcript.rs`. */
object VerbatimTranscript {
    fun appendCommitted(committed: String, segment: String): String {
        val trimmed = segment.trim()
        if (trimmed.isEmpty()) return committed
        if (committed.isEmpty()) return trimmed
        return if (needsSpaceBetween(committed, trimmed)) "$committed $trimmed" else "$committed$trimmed"
    }

    fun composeText(prefix: String, committed: String, interim: String): String {
        val dictated = mergeDictated(committed.trim(), interim.trim())
        return when {
            prefix.isEmpty() && dictated.isEmpty() -> ""
            dictated.isEmpty() -> prefix
            prefix.isEmpty() -> dictated
            needsSpaceBetween(prefix, dictated) -> "$prefix $dictated"
            else -> "$prefix$dictated"
        }
    }

    private fun mergeDictated(committed: String, interim: String): String =
        when {
            committed.isEmpty() && interim.isEmpty() -> ""
            interim.isEmpty() -> committed
            committed.isEmpty() -> interim
            interim.startsWith(committed) -> {
                val rest = interim.removePrefix(committed)
                if (rest.isEmpty() || rest.first().isWhitespace() || startsWithAttachingPunctuation(rest)) {
                    interim
                } else if (needsSpaceBetween(committed, interim)) {
                    "$committed $interim"
                } else {
                    "$committed$interim"
                }
            }
            needsSpaceBetween(committed, interim) -> "$committed $interim"
            else -> "$committed$interim"
        }

    private fun needsSpaceBetween(left: String, right: String): Boolean {
        val prev = left.lastOrNull() ?: return false
        val next = right.firstOrNull() ?: return false
        if (prev.isWhitespace() || next.isWhitespace()) return false
        if (prev in OPENING_BRACKETS || startsWithAttachingPunctuation(right)) return false
        return !(isCjk(prev) && isCjk(next))
    }

    private fun startsWithAttachingPunctuation(text: String): Boolean =
        text.firstOrNull()?.let { it in ATTACHING_PUNCTUATION } == true

    private fun isCjk(ch: Char): Boolean {
        val cp = ch.code
        return cp in 0x3000..0x30FF ||
            cp in 0x3400..0x4DBF ||
            cp in 0x4E00..0x9FFF ||
            cp in 0xAC00..0xD7AF ||
            cp in 0xFF00..0xFFEF
    }

    private val OPENING_BRACKETS = setOf('(', '[', '{', '“', '‘')
    private val ATTACHING_PUNCTUATION = setOf(',', '.', '!', '?', ';', ':', ')', ']', '}', '"', '”', '\'', '’')
}

internal enum class VoiceActivityKind { Start, End, Other }

internal data class FrameOutcome(
    val closed: Boolean = false,
    val voiceActivity: VoiceActivityKind? = null,
    val interimActive: Boolean? = null,
    val committed: Boolean = false,
    val turnDone: Boolean = false,
    val interimText: String? = null,
    val committedText: String? = null,
)

/**
 * Tracks unfinalized speech across voice-activity and turn boundaries so stopping dictation closes
 * promptly after an already-finalized pause without dropping trailing whispered words.
 */
internal class FinalizeTracker {
    private sealed interface TurnPhase {
        data object Idle : TurnPhase
        data class Active(var pendingInterim: Boolean) : TurnPhase
        data class Ending(var quietChunks: Int) : TurnPhase
        data object AwaitingTurnDone : TurnPhase
    }

    private sealed interface LoudLatch {
        data object Quiet : LoudLatch
        data class Recent(var quietChunks: Int) : LoudLatch
    }

    private var sawAudio = false
    private var sawAnyCommit = false
    private var completedAnyTurn = false
    private var turn: TurnPhase = TurnPhase.Idle
    private var loud: LoudLatch = LoudLatch.Quiet

    fun onAudioChunk(level: Float) {
        sawAudio = true
        if (level >= SPEECH_ACTIVITY_LEVEL) {
            loud = LoudLatch.Recent(0)
            if (turn is TurnPhase.AwaitingTurnDone) turn = TurnPhase.Idle
            return
        }
        val t = turn
        if (t is TurnPhase.Ending) {
            t.quietChunks += 1
            if (t.quietChunks >= UNCONFIRMED_LOUD_DECAY_CHUNKS) turn = TurnPhase.Idle
        }
        val l = loud
        if (l is LoudLatch.Recent) {
            l.quietChunks += 1
            if (l.quietChunks >= UNCONFIRMED_LOUD_DECAY_CHUNKS && turn is TurnPhase.Idle) {
                loud = LoudLatch.Quiet
            }
        }
    }

    private fun applyPreTurnDone(frame: FrameOutcome) {
        when (frame.interimActive) {
            true -> turn = TurnPhase.Active(pendingInterim = true)
            false -> (turn as? TurnPhase.Active)?.let { it.pendingInterim = false }
            null -> Unit
        }
        if (frame.committed) {
            sawAnyCommit = true
            turn = TurnPhase.AwaitingTurnDone
        }
        when (frame.voiceActivity) {
            VoiceActivityKind.Start -> {
                val pending = (turn as? TurnPhase.Active)?.pendingInterim == true
                turn = TurnPhase.Active(pendingInterim = pending)
            }
            VoiceActivityKind.End -> {
                if ((turn as? TurnPhase.Active)?.pendingInterim == false) {
                    turn = TurnPhase.Ending(0)
                }
            }
            VoiceActivityKind.Other, null -> Unit
        }
    }

    fun onFrame(frame: FrameOutcome) {
        applyPreTurnDone(frame)
        if (frame.turnDone) {
            val matchedCommit = turn is TurnPhase.AwaitingTurnDone
            if (matchedCommit) turn = TurnPhase.Idle
            val quietEnough =
                when (val l = loud) {
                    LoudLatch.Quiet -> true
                    is LoudLatch.Recent -> l.quietChunks >= MIN_QUIET_CHUNKS_FOR_TURN_DONE
                }
            if (matchedCommit && frame.voiceActivity != VoiceActivityKind.Start && quietEnough) {
                completedAnyTurn = true
                loud = LoudLatch.Quiet
            }
        }
    }

    fun onFinalizeFrame(frame: FrameOutcome): Boolean {
        if (frame.closed) return true
        applyPreTurnDone(frame)
        if (frame.turnDone) {
            val matchedCommit = turn is TurnPhase.AwaitingTurnDone
            if (matchedCommit) turn = TurnPhase.Idle
            val openInterim = (turn as? TurnPhase.Active)?.pendingInterim == true
            return frame.voiceActivity != VoiceActivityKind.Start && !openInterim && (matchedCommit || !sawAnyCommit)
        }
        return false
    }

    fun finalizeTimeoutMs(stoppedBeforeSetup: Boolean, fullMs: Long = 3_000L, probeMs: Long = 1_000L): Long? {
        if (!sawAudio) return null
        if (stoppedBeforeSetup || turn !is TurnPhase.Idle || loud !is LoudLatch.Quiet) return fullMs
        return if (!completedAnyTurn) probeMs else null
    }

    companion object {
        const val SPEECH_ACTIVITY_LEVEL = 0.04f
        const val MIN_QUIET_CHUNKS_FOR_TURN_DONE = 3
        const val UNCONFIRMED_LOUD_DECAY_CHUNKS = 15
    }
}

internal fun encodeSetupMessage(token: DictationToken): String {
    val body =
        buildJsonObject {
            put(
                "setup",
                buildJsonObject {
                    put("model", "projects/${token.projectId}/locations/${token.location}/publishers/google/models/${token.modelName}")
                    put("generationConfig", buildJsonObject { put("responseModalities", JsonArray(listOf(JsonPrimitive("TEXT")))) })
                    put(
                        "inputAudioTranscription",
                        buildJsonObject {
                            put("mode", "VERBATIM")
                            put("languageCodes", JsonArray(emptyList()))
                        },
                    )
                },
            )
        }
    return body.toString()
}

internal fun encodeAudioFrame(pcmBytes: ByteArray): String {
    val encoded = Base64.getEncoder().encodeToString(pcmBytes)
    return buildJsonObject {
        put(
            "realtimeInput",
            buildJsonObject {
                put(
                    "audio",
                    buildJsonObject {
                        put("data", encoded)
                        put("mimeType", "audio/pcm;rate=16000")
                    },
                )
            },
        )
    }.toString()
}

internal fun encodeAudioEnd(): String =
    buildJsonObject {
        put("realtimeInput", buildJsonObject { put("audioStreamEnd", true) })
    }.toString()

internal fun isSetupCompleteFrame(raw: String): Boolean {
    val obj = runCatching { dictationJson.parseToJsonElement(raw).jsonObject }.getOrNull() ?: return false
    return obj.containsKey("setupComplete")
}

internal fun parseLiveReply(raw: String): FrameOutcome {
    val obj = runCatching { dictationJson.parseToJsonElement(raw).jsonObject }.getOrNull() ?: return FrameOutcome()
    val va =
        (obj["voiceActivity"] as? JsonObject)?.get("type")?.jsonPrimitive?.contentOrNull?.let { kind ->
            when (kind) {
                "ACTIVITY_START" -> VoiceActivityKind.Start
                "ACTIVITY_END" -> VoiceActivityKind.End
                else -> VoiceActivityKind.Other
            }
        }
    val content = obj["serverContent"] as? JsonObject ?: return FrameOutcome(voiceActivity = va)
    val interimText = (content["interimInputTranscription"] as? JsonObject)?.get("text")?.jsonPrimitive?.contentOrNull
    val committedText = (content["inputTranscription"] as? JsonObject)?.get("text")?.jsonPrimitive?.contentOrNull
    val genDone = content["generationComplete"]?.jsonPrimitive?.booleanOrNull == true
    val turnDone = content["turnComplete"]?.jsonPrimitive?.booleanOrNull == true
    return FrameOutcome(
        voiceActivity = va,
        interimActive = interimText?.let { it.trim().isNotEmpty() },
        committed = committedText != null,
        turnDone = genDone || turnDone,
        interimText = interimText,
        committedText = committedText,
    )
}
