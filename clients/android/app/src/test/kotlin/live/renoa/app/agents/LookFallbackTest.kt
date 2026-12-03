package live.renoa.app.agents

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LookFallbackTest {
    @Test
    fun geminiAndClaudeCliTargetsReceiveThemedChibiLooks() {
        val gemini = requireNotNull(fallbackLookForTarget("cli:gemini-analyst"))
        assertEquals(Tile.Cobalt, gemini.tile)
        assertEquals(Eyes.Sparkle, gemini.eyes)

        val claude = requireNotNull(fallbackLookForTarget("cli:claude-analyst"))
        assertEquals(Tile.Clay, claude.tile)
        assertEquals(HairColour.Auburn, claude.hairColour)

        assertNull(fallbackLookForTarget("agent:gemini"))
        assertNull(fallbackLookForTarget("cli:other"))
    }
}
