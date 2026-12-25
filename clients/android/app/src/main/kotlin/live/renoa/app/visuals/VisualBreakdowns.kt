package live.renoa.app.visuals

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import live.renoa.design.Palette
import live.renoa.design.Type
import live.renoa.design.medium
import java.util.Locale
import live.renoa.design.monospacedDigit
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/** Native donut breakdown chart with crisp percentage legend. */
@Composable
internal fun PieChartView(
    items: List<LabeledDatum>,
    modifier: Modifier = Modifier,
) {
    if (items.isEmpty()) return
    val total = remember(items) { items.sumOf { it.value }.coerceAtLeast(1e-9) }
    val colors = items.mapIndexed { idx, item -> toneColor(item.color, idx) }

    Row(
        modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Canvas(Modifier.size(124.dp)) {
            val stroke = 20.dp.toPx()
            val inset = stroke / 2f + 2.dp.toPx()
            val arcSize = Size(size.width - inset * 2f, size.height - inset * 2f)
            var startAngle = -90f
            items.forEachIndexed { idx, item ->
                val sweep = ((item.value / total) * 360.0).toFloat()
                val gap = if (items.size > 1 && sweep > 4f) 2f else 0f
                drawArc(
                    color = colors[idx],
                    startAngle = startAngle + gap / 2f,
                    sweepAngle = (sweep - gap).coerceAtLeast(1f),
                    useCenter = false,
                    topLeft = Offset(inset, inset),
                    size = arcSize,
                    style = Stroke(width = stroke, cap = StrokeCap.Butt),
                )
                startAngle += sweep
            }
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            items.forEachIndexed { idx, item ->
                val pct = (item.value / total) * 100.0
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Box(Modifier.size(8.dp).clip(CircleShape).background(colors[idx]))
                    Text(
                        item.label,
                        Modifier.weight(1f),
                        style = Type.caption.medium,
                        color = Palette.text,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        String.format(Locale.US, "%.0f%%", pct),
                        style = Type.caption.monospacedDigit,
                        color = Palette.secondary,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

/** Native multi-axis radar profile chart rendered on Compose Canvas. */
@Composable
internal fun RadarChartView(
    axes: List<String>,
    series: List<SeriesSpec>,
    modifier: Modifier = Modifier,
) {
    if (axes.size < 3 || series.isEmpty()) return
    val colors = series.mapIndexed { idx, s -> toneColor(s.color, idx) }
    val gridColor = Palette.border
    val maxVal = remember(series) { series.flatMap { it.values }.maxOrNull()?.coerceAtLeast(1e-9) ?: 1.0 }

    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (series.size > 1) {
            SeriesLegend(series.mapIndexed { idx, s -> s.name to colors[idx] })
        }
        Canvas(Modifier.fillMaxWidth().height(176.dp)) {
            val cx = size.width / 2f
            val cy = size.height / 2f
            val radius = (minOf(size.width, size.height) * 0.42f).coerceAtLeast(24f)
            val count = axes.size

            fun pointAt(axisIdx: Int, fraction: Float): Offset {
                val angle = -PI / 2.0 + (2.0 * PI * axisIdx / count)
                return Offset(cx + (radius * fraction * cos(angle)).toFloat(), cy + (radius * fraction * sin(angle)).toFloat())
            }

            // Concentric guide rings and spokes
            for (ring in 1..3) {
                val frac = ring / 3f
                val ringPath = Path()
                for (i in 0 until count) {
                    val p = pointAt(i, frac)
                    if (i == 0) ringPath.moveTo(p.x, p.y) else ringPath.lineTo(p.x, p.y)
                }
                ringPath.close()
                drawPath(ringPath, gridColor, style = Stroke(width = 1.dp.toPx()))
            }
            for (i in 0 until count) {
                drawLine(gridColor, Offset(cx, cy), pointAt(i, 1f), strokeWidth = 1.dp.toPx())
            }

            series.forEachIndexed { sIdx, s ->
                val color = colors[sIdx]
                val poly = Path()
                for (i in 0 until count) {
                    val v = s.values.getOrNull(i) ?: 0.0
                    val p = pointAt(i, (v / maxVal).toFloat().coerceIn(0f, 1f))
                    if (i == 0) poly.moveTo(p.x, p.y) else poly.lineTo(p.x, p.y)
                }
                poly.close()
                drawPath(poly, color.copy(alpha = 0.22f))
                drawPath(poly, color, style = Stroke(width = 2.dp.toPx()))
            }
        }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
            for (axis in axes.take(6)) {
                Text(axis, style = Type.caption2, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

private data class SankeyNodeLayout(
    val name: String,
    val layer: Int,
    val total: Double,
)

/** Native layered Sankey flow diagram with smooth Bezier ribbons and concise flow summary. */
@Composable
internal fun SankeyChartView(
    flows: List<FlowDatum>,
    modifier: Modifier = Modifier,
) {
    if (flows.isEmpty()) return
    val layout = remember(flows) { computeSankeyLayers(flows) }
    val nodeColors = layout.nodes.mapIndexed { idx, _ -> toneColor(null, idx) }
    val flowColors = flows.mapIndexed { idx, f -> toneColor(f.color, idx) }

    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Canvas(Modifier.fillMaxWidth().height(164.dp)) {
            val layerCount = layout.layerCount.coerceAtLeast(2)
            val nodeW = 10.dp.toPx()
            val padX = 4.dp.toPx()
            val padY = 6.dp.toPx()
            val availW = (size.width - padX * 2f - nodeW).coerceAtLeast(1f)
            val availH = (size.height - padY * 2f).coerceAtLeast(1f)
            val gapY = 8.dp.toPx()

            val nodeRects = HashMap<String, Pair<Offset, Size>>()
            val outOffset = HashMap<String, Float>()
            val inOffset = HashMap<String, Float>()

            for (layer in 0 until layerCount) {
                val colNodes = layout.nodes.filter { it.layer == layer }
                if (colNodes.isEmpty()) continue
                val colTotal = colNodes.sumOf { it.total }.coerceAtLeast(1e-9)
                val usableH = (availH - gapY * (colNodes.size - 1)).coerceAtLeast(12f)
                val x = padX + availW * (layer.toFloat() / (layerCount - 1).coerceAtLeast(1))
                var y = padY
                for (node in colNodes) {
                    val h = ((node.total / colTotal) * usableH).toFloat().coerceAtLeast(8.dp.toPx())
                    nodeRects[node.name] = Offset(x, y) to Size(nodeW, h)
                    outOffset[node.name] = y
                    inOffset[node.name] = y
                    y += h + gapY
                }
            }

            // Draw smooth cubic Bezier ribbons
            flows.forEachIndexed { idx, flow ->
                val srcRect = nodeRects[flow.from.trim()] ?: return@forEachIndexed
                val dstRect = nodeRects[flow.to.trim()] ?: return@forEachIndexed
                val srcTotal = layout.nodeTotals[flow.from.trim()]?.coerceAtLeast(1e-9) ?: 1.0
                val dstTotal = layout.nodeTotals[flow.to.trim()]?.coerceAtLeast(1e-9) ?: 1.0
                val srcH = ((flow.value / srcTotal) * srcRect.second.height).toFloat().coerceAtLeast(2.dp.toPx())
                val dstH = ((flow.value / dstTotal) * dstRect.second.height).toFloat().coerceAtLeast(2.dp.toPx())
                val y0 = outOffset[flow.from.trim()] ?: srcRect.first.y
                val y1 = inOffset[flow.to.trim()] ?: dstRect.first.y
                outOffset[flow.from.trim()] = y0 + srcH
                inOffset[flow.to.trim()] = y1 + dstH

                val x0 = srcRect.first.x + nodeW
                val x1 = dstRect.first.x
                val midX = (x0 + x1) * 0.5f
                val ribbon = Path().apply {
                    moveTo(x0, y0)
                    cubicTo(midX, y0, midX, y1, x1, y1)
                    lineTo(x1, y1 + dstH)
                    cubicTo(midX, y1 + dstH, midX, y0 + srcH, x0, y0 + srcH)
                    close()
                }
                drawPath(ribbon, flowColors[idx].copy(alpha = 0.30f))
            }

            // Draw node pillars cleanly over ribbon ends
            val corner = CornerRadius(4.dp.toPx(), 4.dp.toPx())
            layout.nodes.forEachIndexed { idx, node ->
                val (pos, sz) = nodeRects[node.name] ?: return@forEachIndexed
                drawRoundRect(nodeColors[idx], pos, sz, corner)
            }
        }
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            flows.take(6).forEachIndexed { idx, flow ->
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Box(Modifier.size(7.dp).clip(CircleShape).background(flowColors[idx]))
                    Text(
                        "${flow.from} → ${flow.to}",
                        Modifier.weight(1f),
                        style = Type.caption,
                        color = Palette.text,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(formatCompactNumber(flow.value), style = Type.caption.monospacedDigit, color = Palette.secondary)
                }
            }
        }
    }
}

private data class SankeyGraph(
    val nodes: List<SankeyNodeLayout>,
    val nodeTotals: Map<String, Double>,
    val layerCount: Int,
)

private fun computeSankeyLayers(flows: List<FlowDatum>): SankeyGraph {
    val names = LinkedHashSet<String>()
    val outgoing = HashMap<String, Double>()
    val incoming = HashMap<String, Double>()
    val edges = HashMap<String, MutableList<String>>()
    for (f in flows) {
        val u = f.from.trim()
        val v = f.to.trim()
        names += u
        names += v
        outgoing[u] = (outgoing[u] ?: 0.0) + f.value
        incoming[v] = (incoming[v] ?: 0.0) + f.value
        edges.getOrPut(u) { mutableListOf() } += v
    }
    val layers = HashMap<String, Int>()
    for (name in names) layers[name] = 0
    repeat(names.size) {
        for ((u, targets) in edges) {
            val lu = layers[u] ?: 0
            for (v in targets) {
                if ((layers[v] ?: 0) < lu + 1) layers[v] = lu + 1
            }
        }
    }
    val totals = names.associateWith { n -> maxOf(outgoing[n] ?: 0.0, incoming[n] ?: 0.0) }
    val nodes = names.map { n -> SankeyNodeLayout(n, layers[n] ?: 0, totals[n] ?: 1.0) }
    val maxLayer = (nodes.maxOfOrNull { it.layer } ?: 0) + 1
    return SankeyGraph(nodes, totals, maxLayer)
}
