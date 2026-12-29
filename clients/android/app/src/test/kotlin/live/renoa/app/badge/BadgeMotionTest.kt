package live.renoa.app.badge

import live.renoa.app.agents.AgentState
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

class BadgeMotionTest {
    private fun frames(state: AgentState, reduced: Boolean = false) = (0..400).map { BadgeMotion.frame(state, it * 0.02f, reduced) }

    @Test
    fun onlyWorkingAndWantsYouMoveSoOnlyTheyNeedAClock() {
        for (state in AgentState.entries) {
            val moves = frames(state).toSet().size > 1
            assertEquals(moves, BadgeMotion.animates(state, reducedMotion = false), "$state")
            assertTrue(!BadgeMotion.animates(state, reducedMotion = true))
        }
    }

    @Test
    fun withReducedMotionNothingLoopsAndTheFiveStatesStillLookDifferent() {
        for (state in AgentState.entries) assertEquals(1, frames(state, reduced = true).toSet().size, "$state")
        assertEquals(AgentState.entries.size, AgentState.entries.map { BadgeMotion.frame(it, 0f, true) }.toSet().size)
    }

    @Test
    fun workingSendsOutARing() {
        val rings = frames(AgentState.Working).map { it.ring!! }
        assertTrue(rings.all { it in 0f..1f })
        assertTrue(rings.min() < 0.1f && rings.max() > 0.9f, "a ring leaves the tile and fades out")
        assertTrue(frames(AgentState.Working).all { it.lift == 0f && it.bubble == null })
    }

    @Test
    fun wantsYouLiftsOffItsSocketHoldingUpAQuestion() {
        val wants = frames(AgentState.Wants)
        assertTrue(wants.all { it.lift in 0.6f..1f && it.bubble!! >= 1f })
        assertEquals(1f, BadgeMotion.frame(AgentState.Wants, 0f, reducedMotion = true).bubble, "held still, it still holds up its question")
        assertNull(frames(AgentState.Wants).first().ring)
    }

    @Test
    fun primarySweepLoopsOnlyWhenMotionIsAllowed() {
        assertNull(primarySweep(0f, reducedMotion = true))
        assertTrue(primarySweep(0f, false) == 0f)
        val values = (0..10).mapNotNull { primarySweep(it * 0.5f, false) }
        assertTrue(values.any { it > 0f } && values.any { it < 1f })
        assertNull(primarySweep(1f, true))
    }

    @Test
    fun stateWordsUseCalmConsistentCopy() {
        assertEquals("quiet", AgentState.Resting.describe())
        assertEquals("working", AgentState.Working.describe())
        assertEquals("needs you", AgentState.Wants.describe())
        assertEquals("failed", AgentState.Stuck.describe())
        assertEquals("quiet", AgentState.Asleep.describe())
    }

    @Test
    fun stuckTurnsItsEdgeRedAndAsleepRetires() {
        val stuck = BadgeMotion.frame(AgentState.Stuck, 0f, false)
        assertTrue(stuck.failed && stuck.bubble == null)
        val asleep = BadgeMotion.frame(AgentState.Asleep, 0f, false)
        assertTrue(asleep.retiring && asleep.bubble == null && asleep.alpha < 1f)
        assertEquals(BadgeFrame(), BadgeMotion.frame(AgentState.Resting, 3f, false), "resting sits still on its socket")
    }
}
