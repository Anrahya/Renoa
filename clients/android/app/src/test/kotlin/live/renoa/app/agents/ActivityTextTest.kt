package live.renoa.app.agents

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class ActivityTextTest {
    @Test
    fun fourByteEmojiStaysWithinThe120ByteBoundaryWithoutSplittingSurrogates() {
        val exact = "a".repeat(MAX_ACTIVITY_BYTES - 4) + "🚀"
        assertEquals(120, exact.encodeToByteArray().size)
        assertEquals(exact, normalizeNoteLine(exact))
        assertEquals(exact, boundUtf8(exact))

        val crossing = "a".repeat(MAX_ACTIVITY_BYTES - 3) + "🚀"
        assertEquals(121, crossing.encodeToByteArray().size)
        val normalized = normalizeNoteLine(crossing) ?: error("bounded note")
        val bounded = boundUtf8(crossing)
        val expected = "a".repeat(MAX_ACTIVITY_BYTES - 3)
        assertEquals(expected, normalized)
        assertEquals(expected, bounded)
        assertTrue(normalized.encodeToByteArray().size <= MAX_ACTIVITY_BYTES)
        assertTrue(bounded.encodeToByteArray().size <= MAX_ACTIVITY_BYTES)
        assertEquals(bounded, bounded.encodeToByteArray().decodeToString(), "still valid UTF-8")
    }
}
