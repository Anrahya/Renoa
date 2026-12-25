package live.renoa.app.dictation

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import live.renoa.design.Motion
import live.renoa.design.Palette
import live.renoa.design.Type
import live.renoa.design.pressScale
import live.renoa.design.rememberFrameSeconds
import live.renoa.design.rememberPress
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.pow
import kotlin.math.sin

private val BAR_WEIGHTS = floatArrayOf(0.34f, 0.72f, 1.0f, 0.72f, 0.34f)
private val BAR_PHASES = floatArrayOf(0f, 1.15f, 2.3f, 3.45f, 4.6f)
private const val RIPPLE_PERIOD_SECS = 1.65f
private const val BREATH_PERIOD_SECS = 2.4f
private const val SHEEN_PERIOD_SECS = 3.2f
private const val TAU = (PI * 2.0).toFloat()

/**
 * Round 5-bar acoustic waveform voice button matching desktop `chats/composer/buttons.rs` &
 * `chats/dictate/halo.rs`: static modern waveform at rest, harmonic wave while connecting or
 * finalizing, and live 60 fps audio-reactive equalizer with dual ripples while listening.
 */
@Composable
internal fun VoiceDictateButton(
    phase: DictatePhase,
    level: Float,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val active = phase != DictatePhase.Idle
    val listening = phase == DictatePhase.Listening
    val elapsedState = rememberFrameSeconds(active = active)
    val smoothLevel by animateFloatAsState(if (listening) level.coerceIn(0f, 1f) else 0f, label = "VoiceLevel")
    val targetFill =
        when {
            listening -> Palette.clay
            active -> Palette.clay.copy(alpha = 0.72f)
            else -> Palette.bubbleAgent
        }
    val targetGlyph =
        when {
            active -> Color.White
            enabled -> Palette.text
            else -> Palette.tertiary
        }
    val fill by animateColorAsState(targetFill, Motion.morph(), label = "VoiceFill")
    val glyph by animateColorAsState(targetGlyph, Motion.morph(), label = "VoiceGlyph")
    val clay = Palette.clay
    val ochre = Palette.attention
    val (source, pressed) = rememberPress()
    val label =
        when (phase) {
            DictatePhase.Idle -> "Dictate"
            DictatePhase.Listening -> "Stop dictation"
            DictatePhase.Connecting, DictatePhase.Finalizing -> "Cancel dictation"
        }

    Box(
        modifier
            .minimumInteractiveComponentSize()
            .size(34.dp)
            .drawBehind {
                if (!listening) return@drawBehind
                val elapsed = elapsedState.value
                val cx = size.width / 2f
                val cy = size.height / 2f
                val baseR = size.minDimension * 0.48f
                val maxExpand = (4.5f + smoothLevel * 3.5f).dp.toPx()
                for (ring in 0..1) {
                    val p = ((elapsed / RIPPLE_PERIOD_SECS) + ring * 0.5f) % 1f
                    val eased = 1f - (1f - p).pow(2)
                    val radius = baseR + maxExpand * eased
                    val alpha = (1f - p).pow(2) * (0.24f + smoothLevel * 0.30f)
                    if (alpha > 0.015f) {
                        drawCircle(clay.copy(alpha = alpha), radius, Offset(cx, cy), style = Stroke((1.5f - 0.5f * p).dp.toPx()))
                    }
                }
            }
            .pressScale(pressed)
            .clip(Capsule())
            .background(fill)
            .then(
                if (listening) Modifier.border(1.dp, ochre.copy(alpha = 0.45f + smoothLevel * 0.35f), Capsule()) else Modifier,
            )
            .clickable(source, null, enabled = enabled || active, role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.size(17.dp)) {
            val elapsed = elapsedState.value
            val cx = size.width / 2f
            val cy = size.height / 2f
            val barW = 1.9.dp.toPx()
            val spacing = 3.25.dp.toPx()
            val maxHalf = (size.height * 0.44f).coerceAtLeast(barW * 0.5f)
            val minHalf = (barW * 0.35f).coerceAtMost(maxHalf)

            for (idx in 0 until 5) {
                val weight = BAR_WEIGHTS[idx]
                val offset = BAR_PHASES[idx]
                val ratio =
                    when (phase) {
                        DictatePhase.Idle -> weight
                        DictatePhase.Connecting, DictatePhase.Finalizing -> {
                            val wave = 0.5f + 0.5f * sin(elapsed * 5.2f - idx * 0.75f)
                            (0.24f + 0.52f * weight * (0.45f + 0.55f * wave)).coerceIn(0.18f, 0.95f)
                        }
                        DictatePhase.Listening -> {
                            val p1 = 0.5f + 0.5f * sin(elapsed * 9.5f + offset)
                            val p2 = 0.5f + 0.5f * sin(elapsed * 14.8f - offset * 1.4f)
                            val harmonic = 0.65f * p1 + 0.35f * p2
                            val breath = 0.22f + 0.20f * weight * (0.5f + 0.5f * sin(elapsed * 3.1f + offset))
                            val energy = smoothLevel * (0.38f + 0.68f * harmonic) * (0.55f + 0.55f * weight)
                            (breath + energy).coerceIn(0.18f, 1.0f)
                        }
                    }
                val half = minHalf + (maxHalf - minHalf) * ratio
                val x = cx + (idx - 2) * spacing
                drawLine(glyph, Offset(x, cy - half), Offset(x, cy + half), strokeWidth = barW, cap = StrokeCap.Round)
            }
        }
    }
}

/**
 * Soft multi-layered clay/ochre atmospheric halo and gliding silk sheen border painted behind the
 * composer while live dictation is active (zero work when [phase] is [DictatePhase.Idle]).
 */
@Composable
internal fun Modifier.dictationHalo(phase: DictatePhase, level: Float, cornerRadiusDp: Float): Modifier {
    if (phase == DictatePhase.Idle) return this
    val listening = phase == DictatePhase.Listening
    val elapsedState = rememberFrameSeconds(active = true)
    val smoothLevel by animateFloatAsState(if (listening) level.coerceIn(0f, 1f) else 0f, label = "HaloLevel")
    val clay = Palette.clay
    val ochre = Palette.attention
    return drawBehind {
        val elapsed = elapsedState.value
        val radius = CornerRadius(cornerRadiusDp.dp.toPx(), cornerRadiusDp.dp.toPx())
        val breath = 0.5f + 0.5f * sin(elapsed * TAU / BREATH_PERIOD_SECS)
        val scale = if (listening) 1f else 0.55f

        val layers =
            listOf(
                Triple((6.5f + smoothLevel * 2.8f).dp.toPx(), (0.04f + breath * 0.025f + smoothLevel * 0.04f) * scale, ochre),
                Triple((3.4f + smoothLevel * 1.2f).dp.toPx(), (0.08f + breath * 0.035f + smoothLevel * 0.07f) * scale, clay),
                Triple((1.5f + smoothLevel * 0.4f).dp.toPx(), (0.18f + breath * 0.06f + smoothLevel * 0.14f) * scale, clay),
            )
        for ((w, alpha, tint) in layers) {
            drawRoundRect(tint.copy(alpha = alpha), Offset.Zero, size, radius, style = Stroke(w))
        }

        // Gliding dual silk highlight sheen along the composer rim.
        val angle = (elapsed / SHEEN_PERIOD_SECS) * TAU
        val sx = size.width * (0.5f + 0.5f * cos(angle))
        val sy = size.height * (0.5f + 0.5f * sin(angle))
        val sheen =
            Brush.linearGradient(
                colors =
                    listOf(
                        Color.Transparent,
                        clay.copy(alpha = (0.38f + smoothLevel * 0.30f) * scale),
                        ochre.copy(alpha = (0.52f + smoothLevel * 0.32f) * scale),
                        Color.Transparent,
                    ),
                start = Offset(sx - size.width * 0.35f, sy - size.height * 0.6f),
                end = Offset(sx + size.width * 0.35f, sy + size.height * 0.6f),
            )
        drawRoundRect(brush = sheen, topLeft = Offset.Zero, size = size, cornerRadius = radius, style = Stroke(1.6.dp.toPx()))
    }
}

/** Subtle status line displayed above the composer while live dictation is running. */
@Composable
internal fun DictationStatusLine(state: DictationUiState, modifier: Modifier = Modifier) {
    val hint = state.statusHint ?: return
    Text(
        hint,
        modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 4.dp),
        style = Type.footnote,
        color = if (state.phase == DictatePhase.Listening) Palette.clay else Palette.secondary,
        textAlign = TextAlign.Start,
    )
}
