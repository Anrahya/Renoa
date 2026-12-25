package live.renoa.design

import android.graphics.LinearGradient
import android.graphics.Matrix
import android.graphics.Shader
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.ShaderBrush
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlin.math.sin

/**
 * Whisper-quiet sweeping highlight over live status text. Runs purely in the draw phase with a
 * reusable shader matrix (zero per-frame allocations and zero recompositions), and renders as
 * still secondary text when animations are disabled or frozen for screenshots.
 */
@Composable
fun ShimmerText(
    text: String,
    modifier: Modifier = Modifier,
    style: TextStyle = Type.footnote.medium,
    baseColor: Color = Palette.secondary,
    highlightColor: Color = Palette.text,
    active: Boolean = true,
) {
    val still = !active || LocalReducedMotion.current || LocalMotionClock.current != null
    if (still) {
        Text(
            text = text,
            modifier = modifier,
            style = style,
            color = baseColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        return
    }
    val clock = rememberFrameSeconds(active = true)
    val sweep = remember(baseColor, highlightColor) { ShimmerSweep(baseColor, highlightColor) }
    Text(
        text = text,
        modifier =
            modifier
                .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                .drawWithContent {
                    drawContent()
                    val phase = (clock.value / 2.1f) % 1f
                    drawRect(brush = sweep.at(phase, size.width), blendMode = BlendMode.SrcIn)
                },
        style = style,
        color = baseColor,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
    )
}

private class ShimmerSweep(base: Color, highlight: Color) {
    private val shader =
        LinearGradient(
            0f,
            0f,
            1f,
            0f,
            intArrayOf(base.toArgb(), highlight.toArgb(), base.toArgb()),
            floatArrayOf(0f, 0.5f, 1f),
            Shader.TileMode.CLAMP,
        )
    private val brush = ShaderBrush(shader)
    private val matrix = Matrix()

    fun at(phase: Float, width: Float): ShaderBrush {
        val band = (width * 0.45f).coerceAtLeast(1f)
        val center = (-0.5f + phase * 2.0f) * width
        matrix.setScale(band * 2f, 1f)
        matrix.postTranslate(center - band, 0f)
        shader.setLocalMatrix(matrix)
        return brush
    }
}

/**
 * Calm breathing status dot rendered purely in the draw phase (zero composition per frame).
 */
@Composable
fun BreathingDot(
    color: Color,
    modifier: Modifier = Modifier,
    size: Dp = 7.dp,
    active: Boolean = true,
) {
    val clock = rememberFrameSeconds(active)
    val reduced = LocalReducedMotion.current
    Canvas(modifier.size(size).clearAndSetSemantics {}) {
        val pulse =
            if (!active || reduced) {
                1f
            } else {
                0.5f + 0.5f * sin(clock.value * 3.1f)
            }
        val radius = (this.size.minDimension / 2f) * (0.82f + 0.18f * pulse)
        drawCircle(color = color.copy(alpha = 0.48f + 0.52f * pulse), radius = radius)
    }
}
