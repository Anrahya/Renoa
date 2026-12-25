package live.renoa.app.badge

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import live.renoa.app.agents.AgentState
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.Look
import live.renoa.app.theme.LocalReducedMotion
import live.renoa.app.theme.RenoaEasing
import live.renoa.design.Palette

/**
 * The main agent: the one marked [AgentSummary.primary], as the Host names it. While none is marked,
 * before the Host has named one or while the one it names is not on this roster, the first on the
 * roster stands in.
 */
fun mainAgent(roster: List<AgentSummary>): AgentSummary? = roster.firstOrNull { it.primary } ?: roster.firstOrNull()

/** [agent] as a bioluminescent liquid-glass companion avatar on every screen. */
@Composable
fun Badge(
    agent: AgentSummary,
    roster: List<AgentSummary>,
    size: Dp,
    modifier: Modifier = Modifier,
    label: String = agent.name,
    arriveAfterMillis: Int? = null,
) = Badge(agent.name, agent.state, size, mainAgent(roster)?.id == agent.id, agent.look, modifier, label, arriveAfterMillis)

/**
 * An agent rendered as a crisp rounded-squircle bioluminescent liquid-glass companion, matching
 * the desktop client (`clients/mac/src/face/blob.rs`). Stays calm and grounded at rest with zero
 * looping icon jank; optional [arriveAfterMillis] settles the tile cleanly on onboarding.
 */
@Composable
fun Badge(
    name: String,
    state: AgentState,
    size: Dp,
    primary: Boolean,
    look: Look?,
    modifier: Modifier = Modifier,
    label: String = name,
    arriveAfterMillis: Int? = null,
) {
    val reduced = LocalReducedMotion.current
    val shapes = remember { CompanionShapes() }
    val danger = Palette.danger
    val attention = Palette.attention
    val arrival = remember { Animatable(if (arriveAfterMillis != null && !reduced) 0f else 1f) }
    LaunchedEffect(Unit) {
        if (arrival.value < 1f) {
            delay(arriveAfterMillis?.toLong() ?: 0L)
            arrival.animateTo(1f, tween(520, easing = RenoaEasing.Ease))
        }
    }
    val words = state.describe() + if (primary) ", your main agent" else ""
    val detailed = size >= 34.dp
    val restAlpha = if (state == AgentState.Asleep) 0.62f else 1f

    Canvas(
        modifier
            .size(size)
            .graphicsLayer {
                val p = arrival.value
                alpha = restAlpha * p
                val s = 0.88f + 0.12f * p
                scaleX = s
                scaleY = s
            }
            .semantics { if (label.isNotEmpty()) contentDescription = "$label, $words" },
    ) {
        val unit = this.size.minDimension / 100f
        val dx = (this.size.width - 100f * unit) / 2f
        val dy = (this.size.height - 100f * unit) / 2f
        withTransform({
            translate(dx, dy)
            scale(unit, unit, Offset.Zero)
        }) {
            drawCompanionAvatar(
                shapes = shapes,
                look = look,
                primary = primary,
                state = state,
                dangerColor = danger,
                attentionColor = attention,
                detailed = detailed,
            )
        }
    }
}

internal fun AgentState.describe(): String =
    when (this) {
        AgentState.Resting -> "resting"
        AgentState.Working -> "working"
        AgentState.Wants -> "wants you"
        AgentState.Stuck -> "stuck"
        AgentState.Asleep -> "asleep"
    }
