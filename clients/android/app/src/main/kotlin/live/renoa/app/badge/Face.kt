package live.renoa.app.badge

import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.vector.PathParser
import live.renoa.app.agents.AgentState
import live.renoa.app.agents.Cheeks
import live.renoa.app.agents.Eyes
import live.renoa.app.agents.HairBack
import live.renoa.app.agents.HairColour
import live.renoa.app.agents.HairFront
import live.renoa.app.agents.Look
import live.renoa.app.agents.Skin
import live.renoa.app.agents.Tile
import live.renoa.app.agents.Wear
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

private const val RING_STEPS = 60
private const val TAU = (PI * 2.0).toFloat()

internal class CompanionShapes {
    val star = PathParser().parsePathString(
        "M0,-6.8 L1.8,-2.0 L6.8,0 L1.8,2.0 L0,6.8 L-1.8,2.0 L-6.8,0 L-1.8,-2.0 Z",
    ).toPath()
    val bow = PathParser().parsePathString(
        "M0,0 L7,-4.2 L6.2,4.2 Z M0,0 L-7,-4.2 L-6.2,4.2 Z",
    ).toPath()
    val blobPath = Path()
    val midPath = Path()
    val corePath = Path()
    val auraPath = Path()
    val clipPath = Path()
}

private val RENOA_LOOK =
    Look(HairFront.Fringe, HairBack.None, HairColour.Ink, Skin.Fair, Eyes.Sparkle, Cheeks.Blush, Wear.None, Tile.Clay, tuft = false)

private val PLAIN_LOOK =
    Look(HairFront.Short, HairBack.None, HairColour.Grey, Skin.Light, Eyes.Round, Cheeks.None, Wear.None, Tile.Cobalt, tuft = false)

/**
 * Paints a bioluminescent liquid-glass companion inside a 100×100 unit rounded squircle canvas,
 * scaling detail gracefully between compact chat badges (20–24 dp) and full hero portraits.
 */
internal fun DrawScope.drawCompanionAvatar(
    shapes: CompanionShapes,
    look: Look?,
    primary: Boolean,
    state: AgentState,
    dangerColor: Color,
    attentionColor: Color,
    detailed: Boolean,
) {
    val worn = if (primary) RENOA_LOOK else look ?: PLAIN_LOOK
    val th = companionPalette(worn, primary)
    val asleep = state == AgentState.Asleep
    val working = state == AgentState.Working
    val wants = state == AgentState.Wants
    val stuck = state == AgentState.Stuck
    val phase = seedPhase(worn, primary)

    val squircle = RoundRect(Rect(0f, 0f, 100f, 100f), CornerRadius(24f, 24f))
    shapes.clipPath.reset()
    shapes.clipPath.addRoundRect(squircle)

    val cx = 50f
    val cy = if (detailed) 48.5f else 50.5f
    val baseR = if (detailed) 28.5f else 35.5f

    clipPath(shapes.clipPath) {
        drawRect(th.bg, Offset.Zero, Size(100f, 100f))
        drawRect(
            brush =
                Brush.radialGradient(
                    colorStops =
                        arrayOf(
                            0f to th.bgGlow2.copy(alpha = if (asleep) 0.16f else if (working) 0.44f else 0.34f),
                            0.48f to th.bgGlow.copy(alpha = if (asleep) 0.25f else 0.52f),
                            1f to Color.Transparent,
                        ),
                    center = Offset(cx, cy - 2f),
                    radius = 58f,
                ),
            topLeft = Offset.Zero,
            size = Size(100f, 100f),
        )

        if (detailed) {
            drawOval(
                brush =
                    Brush.radialGradient(
                        colors = listOf(Color.Black.copy(alpha = 0.52f), Color.Transparent),
                        center = Offset(cx, 86f),
                        radius = 26f,
                    ),
                topLeft = Offset(cx - 26f, 80.5f),
                size = Size(52f, 11f),
            )
            drawOval(
                color = th.shell.copy(alpha = if (asleep) 0.08f else 0.18f),
                topLeft = Offset(cx - 14f, 83.2f),
                size = Size(28f, 4.4f),
            )
            paintFireflies(th, phase, working = working, asleep = asleep)
        }

        if (detailed && !asleep) {
            traceOrganicBlob(shapes.auraPath, cx, cy, baseR + 3.2f, phase + 0.45f, amp = if (working) 2.2f else 1.5f)
            drawPath(shapes.auraPath, th.shell.copy(alpha = if (working) 0.26f else 0.18f))
        }

        if (detailed) paintWearBehind(worn.wear, th, cx, cy, baseR)

        val bodyAmp = if (working) 1.9f else 1.25f
        traceOrganicBlob(shapes.blobPath, cx, cy, baseR, phase, bodyAmp)
        drawPath(shapes.blobPath, th.bodyDeep)

        traceOrganicBlob(shapes.midPath, cx - 1.1f, cy - 1.4f, baseR * 0.89f, phase, bodyAmp * 0.85f)
        drawPath(shapes.midPath, th.bodyMid)

        traceOrganicBlob(shapes.corePath, cx - 2.3f, cy - 3.1f, baseR * 0.72f, phase, bodyAmp * 0.65f)
        drawPath(
            path = shapes.corePath,
            brush =
                Brush.radialGradient(
                    colors = listOf(th.bodyCore.copy(alpha = 0.96f), th.bodyMid.copy(alpha = 0.55f)),
                    center = Offset(cx - 6f, cy - 8f),
                    radius = baseR * 0.82f,
                ),
        )

        if (detailed) {
            withTransform({
                translate(cx + 2.5f, cy + baseR * 0.56f)
                rotate(-9f, Offset.Zero)
            }) {
                drawOval(
                    color = th.bounce.copy(alpha = if (asleep) 0.15f else 0.34f),
                    topLeft = Offset(-baseR * 0.48f, -baseR * 0.21f),
                    size = Size(baseR * 0.96f, baseR * 0.42f),
                )
            }
        }

        drawPath(
            path = shapes.blobPath,
            color = th.rimHi.copy(alpha = if (asleep) 0.28f else if (detailed) 0.58f else 0.48f),
            style = Stroke(width = if (detailed) 1.45f else 2.1f, join = StrokeJoin.Round),
        )

        withTransform({
            translate(cx - baseR * 0.36f, cy - baseR * 0.44f)
            rotate(-28f, Offset.Zero)
        }) {
            drawOval(
                color = th.rimHi.copy(alpha = if (asleep) 0.32f else 0.58f),
                topLeft = Offset(-baseR * 0.24f, -baseR * 0.10f),
                size = Size(baseR * 0.48f, baseR * 0.20f),
            )
        }
        if (detailed) {
            drawCircle(
                color = th.rimHi.copy(alpha = if (asleep) 0.25f else 0.52f),
                radius = 1.65f,
                center = Offset(cx - baseR * 0.56f, cy - baseR * 0.17f),
            )
            paintOrbitingBeads(th, cx, cy, baseR, phase, working = working, tuft = worn.tuft)
        }

        paintCompanionFace(th, worn.eyes, cx, cy, state, detailed)
        if (detailed) paintWearFront(shapes, worn.wear, th, cx, cy, baseR)

        if (primary) {
            withTransform({
                translate(cx + 25f, cy - 26f)
                rotate(10f, Offset.Zero)
            }) {
                drawCircle(th.shell.copy(alpha = 0.28f), radius = 9.5f, center = Offset.Zero)
                drawPath(shapes.star, Color(0xFFFFF8E6))
            }
        }
    }

    val borderColor =
        when {
            stuck -> dangerColor.copy(alpha = 0.92f)
            wants -> attentionColor.copy(alpha = 0.78f)
            primary -> th.shell.copy(alpha = 0.55f)
            else -> th.rimHi.copy(alpha = 0.22f)
        }
    val borderWidth = if (stuck) 3.4f else if (primary || wants) 2.2f else 1.5f
    drawRoundRect(
        color = borderColor,
        topLeft = Offset(borderWidth / 2f, borderWidth / 2f),
        size = Size(100f - borderWidth, 100f - borderWidth),
        cornerRadius = CornerRadius(24f - borderWidth / 2f, 24f - borderWidth / 2f),
        style = Stroke(width = borderWidth),
    )
}

private fun DrawScope.paintFireflies(th: CompanionPalette, phase: Float, working: Boolean, asleep: Boolean) {
    if (asleep) return
    val count = if (working) 6 else 4
    for (i in 0 until count) {
        val fi = i.toFloat()
        val x = ((fi * 23f + 12f + sin(phase + fi * 1.7f) * 8f) % 86f + 86f) % 86f + 7f
        val y = ((fi * 19f + 16f + cos(phase * 0.8f + fi * 2.1f) * 10f) % 74f + 74f) % 74f + 10f
        val alpha = if (working) 0.48f else 0.30f
        val color = if (i % 2 == 0) th.mote1 else th.mote2
        drawCircle(color.copy(alpha = alpha), radius = 1.0f + (i % 3) * 0.42f, center = Offset(x, y))
    }
}

private fun DrawScope.paintOrbitingBeads(
    th: CompanionPalette,
    cx: Float,
    cy: Float,
    baseR: Float,
    phase: Float,
    working: Boolean,
    tuft: Boolean,
) {
    val shift = if (working) 0.42f else 0f
    val specs =
        listOf(
            Triple(-2.32f + shift, baseR + 8.5f, 2.7f to th.bodyCore),
            Triple(0.42f - shift, baseR + 10.2f, 2.0f to th.bounce),
            Triple(2.48f + shift * 0.6f, baseR + 7.5f, 1.55f to th.shell),
        )
    for ((ang, dist, pair) in specs) {
        val (r, col) = pair
        val bx = cx + cos(ang + phase * 0.15f) * dist
        val by = cy + sin(ang + phase * 0.15f) * dist * 0.85f
        drawCircle(col.copy(alpha = 0.82f), radius = r, center = Offset(bx, by))
        drawCircle(th.rimHi.copy(alpha = 0.75f), radius = r * 0.34f, center = Offset(bx - r * 0.28f, by - r * 0.28f))
    }
    if (tuft) {
        val ty = cy - baseR - 5.5f
        drawCircle(th.bodyCore.copy(alpha = 0.90f), radius = 2.6f, center = Offset(cx + 2f, ty))
        drawCircle(th.rimHi.copy(alpha = 0.78f), radius = 0.95f, center = Offset(cx + 1.2f, ty - 0.8f))
    }
}

private fun DrawScope.paintWearBehind(wear: Wear, th: CompanionPalette, cx: Float, cy: Float, baseR: Float) {
    when (wear) {
        Wear.CatEars -> {
            for (side in listOf(-1f, 1f)) {
                val ear =
                    Path().apply {
                        moveTo(cx + side * baseR * 0.26f, cy - baseR * 0.82f)
                        lineTo(cx + side * baseR * 0.74f, cy - baseR * 1.24f)
                        lineTo(cx + side * baseR * 0.82f, cy - baseR * 0.46f)
                        close()
                    }
                drawPath(ear, th.bodyMid)
                drawPath(ear, th.rimHi.copy(alpha = 0.55f), style = Stroke(1.3f, join = StrokeJoin.Round))
                val inner =
                    Path().apply {
                        moveTo(cx + side * baseR * 0.40f, cy - baseR * 0.82f)
                        lineTo(cx + side * baseR * 0.68f, cy - baseR * 1.08f)
                        lineTo(cx + side * baseR * 0.72f, cy - baseR * 0.62f)
                        close()
                    }
                drawPath(inner, th.cheek.copy(alpha = 0.52f))
            }
        }
        Wear.Headphones -> {
            val arcR = baseR + 4.5f
            drawArc(
                color = th.rimHi.copy(alpha = 0.70f),
                startAngle = 192f,
                sweepAngle = 156f,
                useCenter = false,
                topLeft = Offset(cx - arcR, cy - arcR),
                size = Size(arcR * 2f, arcR * 2f),
                style = Stroke(width = 2.8f, cap = StrokeCap.Round),
            )
            for (side in listOf(-1f, 1f)) {
                val px = cx + side * (baseR + 2.2f)
                drawRoundRect(th.bodyDeep, Offset(px - 3.6f, cy - 6.5f), Size(7.2f, 13f), CornerRadius(3.4f, 3.4f))
                drawRoundRect(th.rimHi.copy(alpha = 0.78f), Offset(px - 3.6f, cy - 6.5f), Size(7.2f, 13f), CornerRadius(3.4f, 3.4f), style = Stroke(1.3f))
            }
        }
        else -> Unit
    }
}

private fun DrawScope.paintWearFront(shapes: CompanionShapes, wear: Wear, th: CompanionPalette, cx: Float, cy: Float, baseR: Float) {
    when (wear) {
        Wear.Glasses -> {
            val rim = th.rimHi.copy(alpha = 0.78f)
            val stroke = Stroke(1.45f, cap = StrokeCap.Round)
            for (side in listOf(-1f, 1f)) drawCircle(rim, radius = 7.4f, center = Offset(cx + side * 10.2f, cy - 0.5f), style = stroke)
            drawLine(rim, Offset(cx - 2.8f, cy - 0.5f), Offset(cx + 2.8f, cy - 0.5f), strokeWidth = 1.45f, cap = StrokeCap.Round)
        }
        Wear.Bow ->
            withTransform({
                translate(cx + baseR * 0.52f, cy - baseR * 0.74f)
                rotate(18f, Offset.Zero)
            }) {
                drawPath(shapes.bow, th.rimHi.copy(alpha = 0.88f))
                drawCircle(th.shell, radius = 2.1f, center = Offset.Zero)
            }
        Wear.Clip ->
            withTransform({
                translate(cx + baseR * 0.54f, cy - baseR * 0.62f)
                rotate(-24f, Offset.Zero)
            }) {
                drawRoundRect(th.rimHi.copy(alpha = 0.90f), Offset(-4.5f, -1.6f), Size(9f, 3.2f), CornerRadius(1.6f, 1.6f))
            }
        else -> Unit
    }
}

private fun DrawScope.paintCompanionFace(
    th: CompanionPalette,
    eyes: Eyes,
    cx: Float,
    cy: Float,
    state: AgentState,
    detailed: Boolean,
) {
    val white = Color(0xFFFCFBF7)
    val eyeY = cy - 0.5f + if (state == AgentState.Working) 1.5f else 0f
    val eyeDx = if (detailed) 10.0f else 11.4f

    if (detailed && state != AgentState.Asleep) {
        for (side in listOf(-1f, 1f)) {
            drawOval(th.cheek.copy(alpha = 0.24f), Offset(cx + side * 14.5f - 4.2f, cy + 6.5f - 2.2f), Size(8.4f, 4.4f))
        }
    }

    for (side in listOf(-1f, 1f)) {
        val ex = cx + side * eyeDx
        val ey = eyeY

        if (state == AgentState.Asleep) {
            val lid = Path().apply { moveTo(ex - 4.8f, ey + 0.5f); quadraticTo(ex, ey + 3.6f, ex + 4.8f, ey + 0.5f) }
            drawPath(lid, white.copy(alpha = 0.82f), style = Stroke(if (detailed) 2.2f else 2.8f, cap = StrokeCap.Round))
            continue
        }

        if (detailed) {
            drawOval(
                brush = Brush.radialGradient(listOf(th.eyeGlow.copy(alpha = 0.36f), Color.Transparent), Offset(ex, ey), 9.5f),
                topLeft = Offset(ex - 9.5f, ey - 10.5f),
                size = Size(19f, 21f),
            )
        }

        val (baseRx, baseRy) =
            when (eyes) {
                Eyes.Round -> 4.7f to 5.6f
                Eyes.Oval -> 4.3f to 6.1f
                Eyes.Lashes -> 4.7f to 5.7f
                Eyes.Sparkle -> 5.0f to 6.2f
                Eyes.Cat -> 5.1f to 4.9f
            }
        val scaleM = when (state) {
            AgentState.Wants -> 1.12f
            AgentState.Working -> 0.94f
            else -> 1f
        }
        val rx = baseRx * scaleM
        val ry = baseRy * scaleM

        drawOval(white, Offset(ex - rx, ey - ry), Size(rx * 2f, ry * 2f))
        if (detailed) {
            val px = ex + if (state == AgentState.Working) -1.2f else 0f
            val py = ey + if (state == AgentState.Working) 1.0f else 0f
            drawOval(th.iris, Offset(px - rx * 0.58f, py + 0.5f - ry * 0.56f), Size(rx * 1.16f, ry * 1.12f))
            val pupilRy = if (eyes == Eyes.Cat) ry * 0.54f else ry * 0.41f
            drawOval(th.pupil, Offset(px - rx * 0.38f, py - pupilRy), Size(rx * 0.76f, pupilRy * 2f))
            drawCircle(Color.White, radius = 1.25f, center = Offset(px + 1.3f, py - 1.4f))
            drawCircle(Color.White, radius = 0.60f, center = Offset(px - 1.0f, py + 1.25f))
            if (eyes == Eyes.Cat || eyes == Eyes.Lashes) {
                drawLine(white, Offset(ex + side * rx * 0.78f, ey - ry * 0.44f), Offset(ex + side * (rx + 2.1f), ey - ry * 0.80f), 1.55f, StrokeCap.Round)
            }
        }

        if (detailed && state == AgentState.Stuck) {
            drawLine(white.copy(alpha = 0.85f), Offset(ex - side * 4.5f, ey - ry - 2.2f), Offset(ex + side * 3.8f, ey - ry - 4.4f), 1.8f, StrokeCap.Round)
        } else if (detailed && state == AgentState.Wants) {
            val brow = Path().apply { moveTo(ex - 4.0f, ey - ry - 2.6f); quadraticTo(ex, ey - ry - 5.2f, ex + 4.0f, ey - ry - 2.6f) }
            drawPath(brow, white.copy(alpha = 0.82f), style = Stroke(1.65f, cap = StrokeCap.Round))
        }
    }
}

private fun traceOrganicBlob(path: Path, cx: Float, cy: Float, baseR: Float, phase: Float, amp: Float) {
    path.reset()
    for (i in 0..RING_STEPS) {
        val a = (i.toFloat() / RING_STEPS.toFloat()) * TAU - (PI * 0.5).toFloat()
        val r = (baseR + sin(a * 3f + phase) * amp + cos(a * 5f - phase * 0.7f) * (amp * 0.58f)).coerceAtLeast(6f)
        val x = cx + cos(a) * r
        val y = cy + sin(a) * r
        if (i == 0) path.moveTo(x, y) else path.lineTo(x, y)
    }
    path.close()
}
