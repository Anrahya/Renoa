package live.renoa.design

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.graphics.vector.PathParser

/**
 * Unified precision vector icon painter drawn on a strict optical grid (default 24×24, 1.85 stroke
 * width, round caps and joins) matching the desktop Lucide + Renoa Rosette iconography.
 */
internal class VectorIcon(
    private val viewport: Float = 24f,
    private val strokeWidth: Float = 1.85f,
    private val fills: List<String> = emptyList(),
    private val strokes: List<String> = emptyList(),
    private val evenOddFills: List<String> = emptyList(),
) : Painter() {
    private var tint: ColorFilter? = null
    private val fillPaths by lazy { fills.map(::parsePath) }
    private val evenOddPaths by lazy {
        evenOddFills.map { d -> parsePath(d).apply { fillType = PathFillType.EvenOdd } }
    }
    private val strokePaths by lazy { strokes.map(::parsePath) }

    override val intrinsicSize = Size.Unspecified

    override fun applyColorFilter(colorFilter: ColorFilter?): Boolean {
        tint = colorFilter
        return true
    }

    override fun DrawScope.onDraw() {
        val unit = minOf(size.width, size.height) / viewport
        val dx = (size.width - viewport * unit) / 2f
        val dy = (size.height - viewport * unit) / 2f
        translate(dx, dy) {
            scale(unit, unit, Offset.Zero) {
                for (path in fillPaths) drawPath(path, Color.Black, colorFilter = tint)
                for (path in evenOddPaths) drawPath(path, Color.Black, colorFilter = tint)
                if (strokePaths.isNotEmpty()) {
                    val style = Stroke(width = strokeWidth, cap = StrokeCap.Round, join = StrokeJoin.Round)
                    for (path in strokePaths) drawPath(path, Color.Black, style = style, colorFilter = tint)
                }
            }
        }
    }

    /** Parses every path eagerly; used by tests to guarantee zero malformed icon definitions. */
    internal fun validate(): Boolean =
        (fillPaths + evenOddPaths + strokePaths).isNotEmpty()
}

private fun parsePath(d: String): Path = PathParser().parsePathString(d).toPath()

private fun stroke(vararg d: String, width: Float = 1.85f, viewport: Float = 24f): VectorIcon =
    VectorIcon(viewport = viewport, strokeWidth = width, strokes = d.toList())

private fun fill(vararg d: String, viewport: Float = 24f): VectorIcon =
    VectorIcon(viewport = viewport, fills = d.toList())

private fun evenOdd(vararg d: String, viewport: Float = 24f): VectorIcon =
    VectorIcon(viewport = viewport, evenOddFills = d.toList())

// Official 7-hex Renoa Rosette paths from design/system/assets/Logos/renoa-mark-ink.svg (32×32).
private const val ROSETTE_CORE =
    "M19.72,16.21Q19.95,16.60 19.72,16.99L17.80,20.32Q17.57,20.71 17.12,20.71L13.27,20.71Q12.82,20.71 12.60,20.32L10.67,16.99Q10.45,16.60 10.67,16.21L12.60,12.88Q12.82,12.49 13.27,12.49L17.12,12.49Q17.57,12.49 17.80,12.88Z"
private val ROSETTE_PETALS =
    listOf(
        "M19.07,6.77Q19.25,7.07 19.07,7.38L17.40,10.28Q17.23,10.58 16.88,10.58L13.53,10.58Q13.18,10.58 13.00,10.28L11.32,7.38Q11.15,7.07 11.32,6.77L13.00,3.87Q13.17,3.57 13.52,3.57L16.88,3.57Q17.23,3.57 17.40,3.87Z",
        "M28.94,10.60Q29.12,10.90 28.94,11.20L27.27,14.11Q27.09,14.41 26.74,14.41L23.39,14.41Q23.04,14.41 22.87,14.11L21.19,11.20Q21.02,10.90 21.19,10.60L22.87,7.70Q23.04,7.39 23.39,7.39L26.74,7.39Q27.09,7.39 27.27,7.70Z",
        "M27.32,21.06Q27.50,21.36 27.32,21.67L25.65,24.57Q25.48,24.87 25.12,24.87L21.78,24.87Q21.43,24.87 21.25,24.57L19.57,21.67Q19.40,21.36 19.57,21.06L21.25,18.16Q21.42,17.86 21.77,17.86L25.12,17.86Q25.48,17.86 25.65,18.16Z",
        "M19.07,25.82Q19.25,26.13 19.07,26.43L17.40,29.33Q17.23,29.63 16.88,29.63L13.53,29.63Q13.18,29.63 13.00,29.33L11.32,26.43Q11.15,26.13 11.32,25.82L13.00,22.92Q13.17,22.62 13.52,22.62L16.88,22.62Q17.23,22.62 17.40,22.92Z",
        "M10.82,21.06Q11.00,21.36 10.82,21.67L9.15,24.57Q8.97,24.87 8.62,24.87L5.28,24.87Q4.93,24.87 4.75,24.57L3.07,21.67Q2.90,21.36 3.07,21.06L4.75,18.16Q4.92,17.86 5.27,17.86L8.62,17.86Q8.97,17.86 9.15,18.16Z",
        "M10.82,11.53Q11.00,11.84 10.82,12.14L9.15,15.04Q8.97,15.34 8.62,15.34L5.28,15.34Q4.93,15.34 4.75,15.04L3.07,12.14Q2.90,11.84 3.07,11.53L4.75,8.63Q4.92,8.33 5.27,8.33L8.62,8.33Q8.97,8.33 9.15,8.63Z",
    )

/** Every primary Renoa UI icon on one consistent geometric system. */
internal val RENOA_ICONS: Map<String, VectorIcon> =
    mapOf(
        // Bottom tab bar (2-state outline & active filled)
        "agents.outline" to
            stroke(
                "M15.5,14.5H7.2L4,17.6V6.6C4,5.4 4.9,4.5 6.1,4.5H15.5C16.7,4.5 17.6,5.4 17.6,6.6V12.4C17.6,13.6 16.7,14.5 15.5,14.5Z",
                "M17.6,9.5H18.4C19.6,9.5 20.5,10.4 20.5,11.6V19.6L17.7,17H11.5C10.5,17 9.7,16.3 9.5,15.4",
            ),
        "books.vertical" to
            stroke(
                "M4.5,5V19",
                "M9.2,5V19",
                "M13.8,5.4L18.2,18.6",
                "M3.5,19H20.5",
                width = 1.9f,
            ),
        "books.vertical.fill" to
            VectorIcon(
                viewport = 24f,
                strokeWidth = 2.1f,
                fills =
                    listOf(
                        "M3.6,4.8H6.6A1,1 0,0 1,7.6 5.8V18.2A1,1 0,0 1,6.6 19.2H3.6A1,1 0,0 1,2.6 18.2V5.8A1,1 0,0 1,3.6 4.8Z",
                        "M9.0,4.8H12.0A1,1 0,0 1,13.0 5.8V18.2A1,1 0,0 1,12.0 19.2H9.0A1,1 0,0 1,8.0 18.2V5.8A1,1 0,0 1,9.0 4.8Z",
                        "M14.3,5.5L17.1,4.6A1,1 0,0 1,18.4 5.2L21.4,17.6A1,1 0,0 1,20.7 18.8L17.9,19.7A1,1 0,0 1,16.6 19.0L13.6,6.7A1,1 0,0 1,14.3 5.5Z",
                    ),
            ),
        "renoa.rosette" to
            VectorIcon(viewport = 32f, strokeWidth = 1.55f, strokes = ROSETTE_PETALS + ROSETTE_CORE),
        "hexagon.fill" to
            VectorIcon(viewport = 32f, strokeWidth = 1.65f, fills = listOf(ROSETTE_CORE), strokes = ROSETTE_PETALS),
        "gearshape" to
            stroke(
                "M12,15A3,3 0,1 0,12 9A3,3 0,1 0,12 15Z",
                "M19.4,15A1.65,1.65 0,0 0,19.73 16.82L19.79,16.88A2,2 0,1 1,16.96 19.71L16.9,19.65A1.65,1.65 0,0 0,15.08 19.32A1.65,1.65 0,0 0,14.08 20.83V21A2,2 0,1 1,10.08 21V20.91A1.65,1.65 0,0 0,9 19.4A1.65,1.65 0,0 0,7.18 19.73L7.12,19.79A2,2 0,1 1,4.29 16.96L4.35,16.9A1.65,1.65 0,0 0,4.68 15.08A1.65,1.65 0,0 0,3.17 14.08H3A2,2 0,1 1,3 10.08H3.09A1.65,1.65 0,0 0,4.6 9A1.65,1.65 0,0 0,4.27 7.18L4.21,7.12A2,2 0,1 1,7.04 4.29L7.1,4.35A1.65,1.65 0,0 0,8.92 4.68H9A1.65,1.65 0,0 0,10 3.17V3A2,2 0,1 1,14 3V3.09A1.65,1.65 0,0 0,15 4.6A1.65,1.65 0,0 0,16.82 4.27L16.88,4.21A2,2 0,1 1,19.71 7.04L19.65,7.1A1.65,1.65 0,0 0,19.32 8.92V9A1.65,1.65 0,0 0,20.83 10H21A2,2 0,1 1,21 14H20.91A1.65,1.65 0,0 0,19.4 15Z",
                width = 1.75f,
            ),
        "gearshape.fill" to
            evenOdd(
                "M19.4,15A1.65,1.65 0,0 0,19.73 16.82L19.79,16.88A2,2 0,1 1,16.96 19.71L16.9,19.65A1.65,1.65 0,0 0,15.08 19.32A1.65,1.65 0,0 0,14.08 20.83V21A2,2 0,1 1,10.08 21V20.91A1.65,1.65 0,0 0,9 19.4A1.65,1.65 0,0 0,7.18 19.73L7.12,19.79A2,2 0,1 1,4.29 16.96L4.35,16.9A1.65,1.65 0,0 0,4.68 15.08A1.65,1.65 0,0 0,3.17 14.08H3A2,2 0,1 1,3 10.08H3.09A1.65,1.65 0,0 0,4.6 9A1.65,1.65 0,0 0,4.27 7.18L4.21,7.12A2,2 0,1 1,7.04 4.29L7.1,4.35A1.65,1.65 0,0 0,8.92 4.68H9A1.65,1.65 0,0 0,10 3.17V3A2,2 0,1 1,14 3V3.09A1.65,1.65 0,0 0,15 4.6A1.65,1.65 0,0 0,16.82 4.27L16.88,4.21A2,2 0,1 1,19.71 7.04L19.65,7.1A1.65,1.65 0,0 0,19.32 8.92V9A1.65,1.65 0,0 0,20.83 10H21A2,2 0,1 1,21 14H20.91A1.65,1.65 0,0 0,19.4 15ZM12,15A3,3 0,1 0,12 9A3,3 0,1 0,12 15Z",
            ),

        // Navigation & basic directional controls
        "chevron.left" to stroke("M15,18L9,12L15,6", width = 2.1f),
        "chevron.right" to stroke("M9,18L15,12L9,6", width = 2.1f),
        "chevron.down" to stroke("M6,9L12,15L18,9", width = 2.1f),
        "plus" to stroke("M12,5V19", "M5,12H19", width = 2.1f),
        "xmark" to stroke("M18,6L6,18", "M6,6L18,18", width = 2.1f),
        "xmark.circle.fill" to
            evenOdd(
                "M12,2A10,10 0,1 0,12 22A10,10 0,1 0,12 2ZM15.5,9.9L13.4,12L15.5,14.1A1,1 0,0 1,14.1 15.5L12,13.4L9.9,15.5A1,1 0,0 1,8.5 14.1L10.6,12L8.5,9.9A1,1 0,0 1,9.9 8.5L12,10.6L14.1,8.5A1,1 0,0 1,15.5 9.9Z",
            ),
        "arrow.up" to stroke("M12,19V5", "M6,11L12,5L18,11", width = 2.1f),
        "arrow.down" to stroke("M12,5V19", "M6,13L12,19L18,13", width = 2.1f),
        "arrow.right" to stroke("M5,12H19", "M13,6L19,12L13,18", width = 2.1f),
        "arrow.clockwise" to stroke("M21,12A9,9 0,1 1,18.36 5.64L21,8", "M21,3V8H16", width = 1.95f),
        "magnifyingglass" to stroke("M11,19A8,8 0,1 0,11 3A8,8 0,1 0,11 19Z", "M21,21L16.65,16.65", width = 2.0f),

        // Board & visual actions
        "pin" to stroke("M12,17V22", "M5,17H19V15.5C19,14.3 18.2,13.3 17,13L16,12.7V6.5L17.5,5V3.5H6.5V5L8,6.5V12.7L7,13C5.8,13.3 5,14.3 5,15.5V17Z"),
        "pin.fill" to
            VectorIcon(
                viewport = 24f,
                strokeWidth = 2.1f,
                fills = listOf("M6.5,3.5H17.5V5L16,6.5V12.7L17.3,13.1C18.3,13.4 19,14.4 19,15.5V17H5V15.5C5,14.4 5.7,13.4 6.7,13.1L8,12.7V6.5L6.5,5V3.5Z"),
                strokes = listOf("M12,16.5V21.5"),
            ),
        "tray" to
            stroke(
                "M3,5.5H21V8.5H3Z",
                "M4.5,8.5V18.5C4.5,19.6 5.4,20.5 6.5,20.5H17.5C18.6,20.5 19.5,19.6 19.5,18.5V8.5",
                "M10,13H14",
            ),
        "trash" to
            stroke(
                "M3.5,6H20.5",
                "M8.5,6V4.2C8.5,3.5 9.1,3 9.8,3H14.2C14.9,3 15.5,3.5 15.5,4.2V6",
                "M6,6L6.8,19.2C6.9,20.2 7.7,21 8.7,21H15.3C16.3,21 17.1,20.2 17.2,19.2L18,6",
                "M10,10.5V16.5",
                "M14,10.5V16.5",
            ),
        "square.on.square" to
            stroke(
                "M9,9H19A2,2 0,0 1,21 11V19A2,2 0,0 1,19 21H11A2,2 0,0 1,9 19V11A2,2 0,0 1,11 9Z",
                "M5,15H4A2,2 0,0 1,2 13V4A2,2 0,0 1,4 2H13A2,2 0,0 1,15 4V5",
            ),
        "checkmark" to stroke("M5,12.5L9.8,17.3L19.5,7.5", width = 2.25f),
        "checkmark.circle.fill" to
            evenOdd(
                "M12,2A10,10 0,1 0,12 22A10,10 0,1 0,12 2ZM16.8,9.4L11.1,15.1A1,1 0,0 1,9.7 15.1L7.2,12.6A1,1 0,0 1,8.6 11.2L10.4,13L15.4,8A1,1 0,0 1,16.8 9.4Z",
            ),

        // Chat, status & media
        "stop.fill" to fill("M7.2,5.5H16.8A1.7,1.7 0,0 1,18.5 7.2V16.8A1.7,1.7 0,0 1,16.8 18.5H7.2A1.7,1.7 0,0 1,5.5 16.8V7.2A1.7,1.7 0,0 1,7.2 5.5Z"),
        "star.fill" to
            fill("M12,2.4L14.75,8.05L21,8.95L16.45,13.35L17.55,19.55L12,16.6L6.45,19.55L7.55,13.35L3,8.95L9.25,8.05Z"),
        "exclamationmark" to stroke("M12,5.5V13.5", "M12,17.8V18.2", width = 2.6f),
        "wifi.slash" to
            stroke(
                "M2,2L22,22",
                "M8.5,16.5A5,5 0,0 1,15.5 16.5",
                "M5,12.8A10,10 0,0 1,9.2 10.4",
                "M15.3,10.7A10,10 0,0 1,19 12.8",
                "M2,8.8A15,15 0,0 1,6.2 6.2",
                "M11.6,5A15,15 0,0 1,22 8.8",
                "M12,20H12.01",
            ),
        "lock.fill" to
            VectorIcon(
                viewport = 24f,
                strokeWidth = 2.0f,
                fills = listOf("M6,10.5H18A2,2 0,0 1,20 12.5V19A2,2 0,0 1,18 21H6A2,2 0,0 1,4 19V12.5A2,2 0,0 1,6 10.5Z"),
                strokes = listOf("M8,10.5V7.5A4,4 0,0 1,16 7.5V10.5"),
            ),
        "photo" to
            stroke(
                "M5,4H19A2,2 0,0 1,21 6V18A2,2 0,0 1,19 20H5A2,2 0,0 1,3 18V6A2,2 0,0 1,5 4Z",
                "M9,10A1.5,1.5 0,1 0,9 7A1.5,1.5 0,1 0,9 10Z",
                "M21,15.5L16.2,10.7L6.5,20",
            ),
        "doc" to
            stroke(
                "M14,3H7A2,2 0,0 0,5 5V19A2,2 0,0 0,7 21H17A2,2 0,0 0,19 19V8Z",
                "M14,3V8H19",
            ),
        "doc.text" to
            stroke(
                "M14,3H7A2,2 0,0 0,5 5V19A2,2 0,0 0,7 21H17A2,2 0,0 0,19 19V8Z",
                "M14,3V8H19",
                "M9,13H15",
                "M9,17H13",
            ),

        // Settings, devices & capabilities
        "person.fill" to
            fill(
                "M12,11A4,4 0,1 0,12 3A4,4 0,1 0,12 11Z",
                "M4.5,19.5C4.5,16 7.8,13.5 12,13.5C16.2,13.5 19.5,16 19.5,19.5C19.5,20.3 18.8,21 18,21H6C5.2,21 4.5,20.3 4.5,19.5Z",
            ),
        "laptopcomputer" to
            stroke(
                "M5,6H19A1.5,1.5 0,0 1,20.5 7.5V16H3.5V7.5A1.5,1.5 0,0 1,5 6Z",
                "M2,19H22",
            ),
        "rectangle.portrait.and.arrow.right" to
            stroke(
                "M9,21H5A2,2 0,0 1,3 19V5A2,2 0,0 1,5 3H9",
                "M16,17L21,12L16,7",
                "M21,12H9",
            ),
        "brain" to
            stroke(
                "M12,5A3,3 0,0 0,6.5 6.8A3,3 0,0 0,5 12A3,3 0,0 0,6.8 17.5A3,3 0,0 0,12 19V5Z",
                "M12,5A3,3 0,0 1,17.5 6.8A3,3 0,0 1,19 12A3,3 0,0 1,17.2 17.5A3,3 0,0 1,12 19",
                width = 1.75f,
            ),
        "clock" to stroke("M12,21A9,9 0,1 0,12 3A9,9 0,1 0,12 21Z", "M12,7V12L15.5,14"),
        "globe" to
            stroke(
                "M12,21A9,9 0,1 0,12 3A9,9 0,1 0,12 21Z",
                "M3.5,12H20.5",
                "M12,3C14.5,5.6 15.8,8.7 15.8,12C15.8,15.3 14.5,18.4 12,21C9.5,18.4 8.2,15.3 8.2,12C8.2,8.7 9.5,5.6 12,3Z",
            ),
        "terminal" to stroke("M4.5,17L10.5,11.5L4.5,6", "M12.5,18.5H19.5"),
        "calendar" to
            stroke(
                "M5,5H19A2,2 0,0 1,21 7V19A2,2 0,0 1,19 21H5A2,2 0,0 1,3 19V7A2,2 0,0 1,5 5Z",
                "M16,3V7",
                "M8,3V7",
                "M3,10H21",
            ),
        "envelope.fill" to
            stroke(
                "M4,6H20A2,2 0,0 1,22 8V16A2,2 0,0 1,20 18H4A2,2 0,0 1,2 16V8A2,2 0,0 1,4 6Z",
                "M21.5,7.5L12,13.5L2.5,7.5",
            ),
        "chart.bar" to stroke("M6,20V14", "M12,20V9", "M18,20V4", width = 2.3f),
        "wrench.and.screwdriver" to
            stroke(
                "M14.7,6.3A4.5,4.5 0,0 0,8.7 12.3L4.2,16.8A1.8,1.8 0,0 0,6.7 19.3L11.2,14.8A4.5,4.5 0,0 0,17.2 8.8L14.5,11.5L12,9L14.7,6.3Z",
            ),
    )

internal fun renoaIcon(name: String): Painter? = RENOA_ICONS[name]

/** Every icon key provided by Renoa's unified vector system (validated by UI tests). */
fun allRenoaIconNames(): Set<String> = RENOA_ICONS.keys
