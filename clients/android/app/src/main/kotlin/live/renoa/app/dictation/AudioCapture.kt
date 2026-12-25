package live.renoa.app.dictation

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlin.math.sqrt

/** One 100 ms chunk of 16 kHz mono signed 16-bit little-endian PCM paired with its normalized loudness. */
class PcmChunk(val bytes: ByteArray, val level: Float)

/** Source of 16 kHz mono PCM16 microphone audio; swapped for a test channel in unit tests. */
interface AudioSource {
    fun start(scope: CoroutineScope): ReceiveChannel<PcmChunk>
    fun stop()
}

/** Normalized RMS loudness (`RMS * 4.5f`, clamped `0..1`), matching desktop `dictation/audio.rs`. */
internal fun pcmLevel(bytes: ByteArray, count: Int = bytes.size): Float {
    val samples = count / 2
    if (samples <= 0) return 0f
    var sumSq = 0.0
    var i = 0
    while (i + 1 < count) {
        val lo = bytes[i].toInt() and 0xFF
        val hi = bytes[i + 1].toInt() shl 8
        val sample = (hi or lo).toShort().toDouble() / 32768.0
        sumSq += sample * sample
        i += 2
    }
    val rms = sqrt(sumSq / samples.toDouble()).toFloat()
    return (rms * 4.5f).coerceIn(0f, 1f)
}

/**
 * Opens Android's `AudioRecord` at 16 kHz mono PCM16 immediately on start and streams 100 ms chunks
 * (`3,200` bytes) until stopped or cancelled.
 */
internal class AndroidMicSource : AudioSource {
    @Volatile private var stopped = false
    private var job: Job? = null

    @SuppressLint("MissingPermission")
    override fun start(scope: CoroutineScope): ReceiveChannel<PcmChunk> {
        stopped = false
        val channel = Channel<PcmChunk>(capacity = 32)
        val minBuf = AudioRecord.getMinBufferSize(SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        if (minBuf <= 0) {
            channel.close(IllegalStateException("Couldn't open the microphone on this phone."))
            return channel
        }
        val bufBytes = maxOf(minBuf, CHUNK_BYTES * 2)
        val recorder =
            try {
                AudioRecord(
                    MediaRecorder.AudioSource.VOICE_RECOGNITION,
                    SAMPLE_RATE,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    bufBytes,
                )
            } catch (_: SecurityException) {
                channel.close(IllegalStateException("Microphone permission is needed to dictate."))
                return channel
            } catch (_: IllegalArgumentException) {
                channel.close(IllegalStateException("Couldn't open the microphone on this phone."))
                return channel
            }
        if (recorder.state != AudioRecord.STATE_INITIALIZED) {
            recorder.release()
            channel.close(IllegalStateException("Couldn't open the microphone on this phone."))
            return channel
        }
        try {
            recorder.startRecording()
        } catch (_: IllegalStateException) {
            recorder.release()
            channel.close(IllegalStateException("Couldn't start microphone recording."))
            return channel
        }

        job =
            scope.launch(Dispatchers.IO) {
                val scratch = ByteArray(CHUNK_BYTES)
                try {
                    while (isActive && !stopped) {
                        var offset = 0
                        while (offset < CHUNK_BYTES && isActive && !stopped) {
                            val read = recorder.read(scratch, offset, CHUNK_BYTES - offset)
                            if (read < 0) {
                                channel.close(IllegalStateException("Microphone capture interrupted."))
                                return@launch
                            }
                            if (read == 0) break
                            offset += read
                        }
                        if (offset > 0) {
                            val copy = scratch.copyOf(offset)
                            channel.trySend(PcmChunk(copy, pcmLevel(copy, offset)))
                        }
                    }
                    channel.close()
                } finally {
                    runCatching { recorder.stop() }
                    runCatching { recorder.release() }
                }
            }
        return channel
    }

    override fun stop() {
        stopped = true
        job?.cancel()
        job = null
    }

    companion object {
        const val SAMPLE_RATE = 16_000
        const val CHUNK_BYTES = 3_200
    }
}
