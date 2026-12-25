package live.renoa.design

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.isSpecified
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule

/**
 * Single-pass tonal surface with a crisp 1px hairline border and optional subtle elevation.
 * Replaces offscreen backdrop-blur shaders so scrolling stays locked at 120 Hz on every phone.
 */
@Composable
fun Modifier.tonalSurface(
    shape: Shape = Capsule(),
    fill: Color = Color.Unspecified,
    border: Color = Color.Unspecified,
    elevation: Dp = 0.dp,
    pressed: Boolean = false,
): Modifier {
    val dark = LocalDark.current
    val surface = if (fill.isSpecified) fill else Palette.surface
    val edge = if (border.isSpecified) border else Palette.border
    val scale by animateFloatAsState(if (pressed) Motion.PRESS_SCALE else 1f, Motion.press(), label = "Surface press")
    val lifted =
        if (elevation > 0.dp) {
            Modifier.shadow(
                elevation = elevation,
                shape = shape,
                ambientColor = Color.Black.copy(alpha = if (dark) 0.45f else 0.08f),
                spotColor = Color.Black.copy(alpha = if (dark) 0.55f else 0.10f),
            )
        } else {
            Modifier
        }
    return graphicsLayer {
        scaleX = scale
        scaleY = scale
    }.then(lifted)
        .clip(shape)
        .background(surface)
        .border(1.dp, edge, shape)
}

/** Tracks a press for tactile scale feedback. */
@Composable
fun rememberPress(): Pair<MutableInteractionSource, Boolean> {
    val source = remember { MutableInteractionSource() }
    val pressed by source.collectIsPressedAsState()
    return source to pressed
}
