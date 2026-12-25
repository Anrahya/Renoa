package live.renoa.app.visuals

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.style.TextOverflow
import java.util.Locale
import androidx.compose.ui.unit.dp
import live.renoa.design.LocalDark
import live.renoa.design.Palette
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.monospacedDigit
import kotlin.math.abs

/** Curated Renoa visual pigments matching desktop `visuals/metrics.rs`. */
@Composable
internal fun visualSage(): Color = if (LocalDark.current) Color(0xFF62D49B) else Color(0xFF248A57)

@Composable
internal fun visualCobalt(): Color = if (LocalDark.current) Color(0xFF72A4F8) else Color(0xFF2C65C9)

@Composable
internal fun visualOchre(): Color = if (LocalDark.current) Color(0xFFE9AE56) else Color(0xFFB57718)

@Composable
internal fun toneColor(tone: VisualTone?, index: Int): Color {
    val clay = Palette.clay
    val cobalt = visualCobalt()
    val ochre = visualOchre()
    val sage = visualSage()
    return when (tone) {
        VisualTone.Clay -> clay
        VisualTone.Cobalt -> cobalt
        VisualTone.Ochre -> ochre
        VisualTone.Sage -> sage
        null ->
            when (index % 4) {
                0 -> clay
                1 -> cobalt
                2 -> ochre
                else -> sage
            }
    }
}

/** Native Skia Canvas renderer for both `area` (filled) and `line` (unfilled) multi-series charts. */
@Composable
internal fun SeriesChartView(
    x: List<String>,
    series: List<SeriesSpec>,
    filled: Boolean,
    modifier: Modifier = Modifier,
) {
    val colors = series.mapIndexed { idx, s -> toneColor(s.color, idx) }
    val gridColor = Palette.border
    val (minVal, maxVal) = remember(series) { valueBounds(series.flatMap { it.values }, includeZero = false) }
    val span = (maxVal - minVal).takeIf { it > 1e-9 } ?: 1.0

    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (series.size > 1) {
            SeriesLegend(series.mapIndexed { idx, s -> s.name to colors[idx] })
        }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
            YAxisLabels(maxVal, (minVal + maxVal) / 2.0, minVal)
            Canvas(Modifier.weight(1f).height(152.dp)) {
                val padTop = 8.dp.toPx()
                val padBottom = 8.dp.toPx()
                val chartH = (size.height - padTop - padBottom).coerceAtLeast(1f)
                val chartW = size.width.coerceAtLeast(1f)
                for (g in 0..2) {
                    val y = padTop + chartH * (g / 2f)
                    drawLine(gridColor, Offset(0f, y), Offset(chartW, y), strokeWidth = 1.dp.toPx())
                }
                val n = x.size
                if (n < 2) return@Canvas
                val dx = chartW / (n - 1).toFloat()
                series.forEachIndexed { sIdx, s ->
                    val lineColor = colors[sIdx]
                    val linePath = Path()
                    val pts =
                        s.values.mapIndexed { i, v ->
                            val px = dx * i
                            val norm = ((v - minVal) / span).toFloat().coerceIn(0f, 1f)
                            val py = padTop + chartH * (1f - norm)
                            Offset(px, py)
                        }
                    pts.forEachIndexed { i, p ->
                        if (i == 0) {
                            linePath.moveTo(p.x, p.y)
                        } else {
                            val prev = pts[i - 1]
                            val midX = (prev.x + p.x) * 0.5f
                            linePath.cubicTo(midX, prev.y, midX, p.y, p.x, p.y)
                        }
                    }
                    if (filled && pts.isNotEmpty()) {
                        val fillPath = Path().apply {
                            addPath(linePath)
                            lineTo(pts.last().x, padTop + chartH)
                            lineTo(pts.first().x, padTop + chartH)
                            close()
                        }
                        drawPath(
                            fillPath,
                            Brush.verticalGradient(
                                listOf(lineColor.copy(alpha = 0.28f), lineColor.copy(alpha = 0.02f)),
                                startY = padTop,
                                endY = padTop + chartH,
                            ),
                        )
                    }
                    drawPath(
                        linePath,
                        lineColor,
                        style = Stroke(width = 2.2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
                    )
                    if (n <= 18) {
                        for (p in pts) {
                            drawCircle(lineColor, radius = 2.6.dp.toPx(), center = p)
                        }
                    }
                }
            }
        }
        XAxisLabels(x)
    }
}

/** Native vertical bar chart supporting both `items` and single-series `x` + `series`. */
@Composable
internal fun BarChartView(
    spec: VisualSpec.Bar,
    modifier: Modifier = Modifier,
) {
    val bars =
        remember(spec) {
            if (spec.items.isNotEmpty()) {
                spec.items
            } else {
                val first = spec.series.firstOrNull()
                spec.x.mapIndexed { idx, label ->
                    LabeledDatum(label, first?.values?.getOrNull(idx) ?: 0.0, first?.color)
                }
            }
        }
    if (bars.isEmpty()) return
    val colors = bars.mapIndexed { idx, b -> toneColor(b.color, idx) }
    val gridColor = Palette.border
    val (minVal, maxVal) = remember(bars) { valueBounds(bars.map { it.value }, includeZero = true) }
    val span = (maxVal - minVal).takeIf { it > 1e-9 } ?: 1.0

    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
            YAxisLabels(maxVal, (minVal + maxVal) / 2.0, minVal)
            Canvas(Modifier.weight(1f).height(152.dp)) {
                val padTop = 8.dp.toPx()
                val padBottom = 6.dp.toPx()
                val chartH = (size.height - padTop - padBottom).coerceAtLeast(1f)
                val chartW = size.width.coerceAtLeast(1f)
                for (g in 0..2) {
                    val y = padTop + chartH * (g / 2f)
                    drawLine(gridColor, Offset(0f, y), Offset(chartW, y), strokeWidth = 1.dp.toPx())
                }
                val zeroNorm = ((0.0 - minVal) / span).toFloat().coerceIn(0f, 1f)
                val zeroY = padTop + chartH * (1f - zeroNorm)
                val slotW = chartW / bars.size.toFloat()
                val barW = (slotW * 0.62f).coerceIn(4.dp.toPx(), 36.dp.toPx())
                val radius = CornerRadius(5.dp.toPx(), 5.dp.toPx())
                bars.forEachIndexed { idx, datum ->
                    val valNorm = ((datum.value - minVal) / span).toFloat().coerceIn(0f, 1f)
                    val valY = padTop + chartH * (1f - valNorm)
                    val top = minOf(zeroY, valY)
                    val h = maxOf(abs(zeroY - valY), 2.dp.toPx())
                    val left = slotW * idx + (slotW - barW) / 2f
                    drawRoundRect(
                        color = colors[idx],
                        topLeft = Offset(left, top),
                        size = Size(barW, h),
                        cornerRadius = radius,
                    )
                }
            }
        }
        XAxisLabels(bars.map { it.label })
    }
}

/** Native OHLC candlestick chart (sage up candles, clay down candles). */
@Composable
internal fun CandlestickChartView(
    candles: List<CandleDatum>,
    modifier: Modifier = Modifier,
) {
    if (candles.isEmpty()) return
    val upColor = visualSage()
    val downColor = Palette.clay
    val gridColor = Palette.border
    val (minVal, maxVal) = remember(candles) {
        valueBounds(candles.flatMap { listOf(it.low, it.high) }, includeZero = false)
    }
    val span = (maxVal - minVal).takeIf { it > 1e-9 } ?: 1.0

    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
            YAxisLabels(maxVal, (minVal + maxVal) / 2.0, minVal)
            Canvas(Modifier.weight(1f).height(160.dp)) {
                val padTop = 8.dp.toPx()
                val padBottom = 8.dp.toPx()
                val chartH = (size.height - padTop - padBottom).coerceAtLeast(1f)
                val chartW = size.width.coerceAtLeast(1f)
                for (g in 0..2) {
                    val y = padTop + chartH * (g / 2f)
                    drawLine(gridColor, Offset(0f, y), Offset(chartW, y), strokeWidth = 1.dp.toPx())
                }
                fun yOf(v: Double): Float {
                    val norm = ((v - minVal) / span).toFloat().coerceIn(0f, 1f)
                    return padTop + chartH * (1f - norm)
                }
                val slotW = chartW / candles.size.toFloat()
                val bodyW = (slotW * 0.58f).coerceIn(3.dp.toPx(), 18.dp.toPx())
                val wickW = 1.4.dp.toPx()
                val corner = CornerRadius(2.dp.toPx(), 2.dp.toPx())
                candles.forEachIndexed { idx, c ->
                    val up = c.close >= c.open
                    val color = if (up) upColor else downColor
                    val cx = slotW * idx + slotW / 2f
                    drawLine(color, Offset(cx, yOf(c.high)), Offset(cx, yOf(c.low)), strokeWidth = wickW, cap = StrokeCap.Round)
                    val topY = yOf(maxOf(c.open, c.close))
                    val botY = yOf(minOf(c.open, c.close))
                    val h = maxOf(botY - topY, 2.dp.toPx())
                    drawRoundRect(color, Offset(cx - bodyW / 2f, topY), Size(bodyW, h), corner)
                }
            }
        }
        XAxisLabels(candles.map { it.label })
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SeriesLegend(entries: List<Pair<String, Color>>) {
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        for ((name, color) in entries) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(color))
                Text(name, style = Type.caption.medium, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
private fun YAxisLabels(top: Double, mid: Double, bottom: Double) {
    Column(
        Modifier.height(152.dp),
        verticalArrangement = Arrangement.SpaceBetween,
        horizontalAlignment = Alignment.End,
    ) {
        Text(formatCompactNumber(top), style = Type.caption2.monospacedDigit, color = Palette.tertiary, maxLines = 1)
        Text(formatCompactNumber(mid), style = Type.caption2.monospacedDigit, color = Palette.tertiary, maxLines = 1)
        Text(formatCompactNumber(bottom), style = Type.caption2.monospacedDigit, color = Palette.tertiary, maxLines = 1)
    }
}

@Composable
private fun XAxisLabels(labels: List<String>) {
    if (labels.isEmpty()) return
    val shown =
        when {
            labels.size <= 5 -> labels
            else -> listOf(labels.first(), labels[labels.size / 2], labels.last())
        }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        for (label in shown) {
            Text(
                label,
                style = Type.caption2,
                color = Palette.tertiary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

private fun valueBounds(values: List<Double>, includeZero: Boolean): Pair<Double, Double> {
    if (values.isEmpty()) return 0.0 to 1.0
    var minV = values.min()
    var maxV = values.max()
    if (includeZero) {
        minV = minOf(minV, 0.0)
        maxV = maxOf(maxV, 0.0)
    }
    if (abs(maxV - minV) < 1e-9) {
        val pad = if (abs(maxV) < 1e-9) 1.0 else abs(maxV) * 0.1
        return (minV - pad) to (maxV + pad)
    }
    if (!includeZero) {
        val pad = (maxV - minV) * 0.12
        return (minV - pad) to (maxV + pad)
    }
    return minV to maxV
}

internal fun formatCompactNumber(value: Double): String {
    val absV = abs(value)
    return when {
        absV >= 1_000_000_000.0 -> String.format(Locale.US, "%.1fB", value / 1_000_000_000.0)
        absV >= 1_000_000.0 -> String.format(Locale.US, "%.1fM", value / 1_000_000.0)
        absV >= 10_000.0 -> String.format(Locale.US, "%.1fK", value / 1_000.0)
        abs(value - kotlin.math.round(value)) < 1e-6 -> String.format(Locale.US, "%.0f", value)
        absV >= 100.0 -> String.format(Locale.US, "%.1f", value)
        else -> String.format(Locale.US, "%.2f", value)
    }
}
