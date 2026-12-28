package live.renoa.app.badge

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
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
import live.renoa.design.rememberFrameSeconds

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
    val running = Palette.running
    // Working and wants-you loop only while visible; the main agent's rim light sweeps unless it is asleep.
    val clock = rememberFrameSeconds(active = BadgeMotion.animates(state, reduced) || (primary && state != AgentState.Asleep && !reduced))
    val arrival = remember { Animatable(if (arriveAfterMillis != null && !reduced) 0f else 1f) }
    LaunchedEffect(Unit) {
        if (arrival.value < 1f) {
            delay(arriveAfterMillis?.toLong() ?: 0L)
            arrival.animateTo(1f, tween(520, easing = RenoaEasing.Ease))
        }
    }
    val words = state.describe() + if (primary) ", your main agent" else ""
    val detailed = size >= 34.dp

    Canvas(
        modifier
            .size(size)
            .graphicsLayer {
                val p = arrival.value
                val frame = BadgeMotion.frame(state, clock.value, reduced)
                alpha = frame.alpha * p
                val s = 0.88f + 0.12f * p
                scaleX = s
                scaleY = s
            }
            .semantics { if (label.isNotEmpty()) contentDescription = "$label, $words" },
    ) {
        val seconds = clock.value
        val frame = BadgeMotion.frame(state, seconds, reduced)
        val unit = this.size.minDimension / 100f
        val dx = (this.size.width - 100f * unit) / 2f
        val dy = (this.size.height - 100f * unit) / 2f
        withTransform({
            translate(dx, dy - frame.lift * BadgeFrame.LIFT)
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
            if (primary && state != AgentState.Asleep) primarySweep(seconds, reduced)?.let { drawPrimarySweep(it, attention) }
            frame.ring?.let { drawActivityRing(it, running) }
            if (frame.failed) drawFailedEdge(danger)
            frame.bubble?.let { drawQuestionBubble(it, attention) }
        }
    }
}

private fun DrawScope.drawActivityRing(progress: Float, color: Color) {
    val inset = 2f + progress * 10f
    val alpha = (1f - progress).coerceIn(0f, 1f) * 0.62f
    drawRoundRect(
        color = color.copy(alpha = alpha),
        topLeft = Offset(inset, inset),
        size = Size(100f - inset * 2f, 100f - inset * 2f),
        cornerRadius = CornerRadius(24f - inset * 0.5f, 24f - inset * 0.5f),
        style = Stroke(width = 2.4f - progress * 1.2f),
    )
}

private fun DrawScope.drawFailedEdge(color: Color) {
    drawRoundRect(
        color = color.copy(alpha = 0.92f),
        topLeft = Offset(1.4f, 1.4f),
        size = Size(97.2f, 97.2f),
        cornerRadius = CornerRadius(23f, 23f),
        style = Stroke(width = 2.6f),
    )
}

private fun DrawScope.drawPrimarySweep(progress: Float, color: Color) {
    drawArc(
        color = color.copy(alpha = 0.78f),
        startAngle = -90f + progress * 360f,
        sweepAngle = 52f,
        useCenter = false,
        topLeft = Offset(2f, 2f),
        size = Size(96f, 96f),
        style = Stroke(width = 2.6f, cap = StrokeCap.Round),
    )
}

private fun DrawScope.drawQuestionBubble(scale: Float, color: Color) {
    val cx = 80f
    val cy = 15f
    val radius = 10.5f * scale
    drawCircle(color, radius = radius, center = Offset(cx, cy))
    val tail =
        Path().apply {
            moveTo(cx - 5f, cy + radius * 0.62f)
            lineTo(cx - 10.5f, cy + radius * 1.18f)
            lineTo(cx + 2f, cy + radius * 0.9f)
            close()
        }
    drawPath(tail, color)
    val ink = Color.White
    val stroke = Stroke(width = 2.5f, cap = StrokeCap.Round, join = StrokeJoin.Round)
    val question =
        Path().apply {
            moveTo(cx - 3.8f, cy - 3.2f)
            cubicTo(cx - 3.8f, cy - 8.2f, cx + 3.8f, cy - 8.2f, cx + 3.8f, cy - 3.2f)
            cubicTo(cx + 3.8f, cy - 0.4f, cx, cy + 0.6f, cx, cy + 2.8f)
        }
    drawPath(question, ink, style = stroke)
    drawCircle(ink, radius = 1.65f, center = Offset(cx, cy + 6.4f))
}

internal fun AgentState.describe(): String =
    when (this) {
        AgentState.Resting -> "quiet"
        AgentState.Working -> "working"
        AgentState.Wants -> "needs you"
        AgentState.Stuck -> "failed"
        AgentState.Asleep -> "quiet"
    }
