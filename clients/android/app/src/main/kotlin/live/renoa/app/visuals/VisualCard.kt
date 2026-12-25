package live.renoa.app.visuals

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.chat.Diagram
import live.renoa.design.Hairline
import live.renoa.design.Palette
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.monospacedDigit
import live.renoa.design.rememberPress
import live.renoa.design.semibold
import live.renoa.design.tonalSurface

/** Sends a prompt when the owner taps an inline A2UI `controls` action chip inside a chat reply. */
val LocalVisualActions = staticCompositionLocalOf<((String) -> Unit)?> { null }

/** Tactile card shell and dispatcher rendering any validated [VisualBlock] natively in Compose. */
@Composable
fun VisualBlockView(
    block: VisualBlock,
    modifier: Modifier = Modifier,
    fallback: @Composable () -> Unit = {},
) {
    val accent =
        when (block.spec) {
            is VisualSpec.Metrics, is VisualSpec.Candlestick -> visualSage()
            is VisualSpec.Area, is VisualSpec.Bar, is VisualSpec.Sankey, is VisualSpec.Controls -> Palette.clay
            is VisualSpec.Line, is VisualSpec.Radar -> visualCobalt()
            is VisualSpec.Pie, is VisualSpec.Diagram -> visualOchre()
        }
    val defaultTitle =
        when (block.spec) {
            is VisualSpec.Metrics -> "Metrics"
            is VisualSpec.Area -> "Trend"
            is VisualSpec.Line -> "Series"
            is VisualSpec.Bar -> "Comparison"
            is VisualSpec.Candlestick -> "Price Action"
            is VisualSpec.Pie -> "Breakdown"
            is VisualSpec.Radar -> "Profile"
            is VisualSpec.Sankey -> "Flow"
            is VisualSpec.Diagram -> "Diagram"
            is VisualSpec.Controls -> "Actions"
        }
    VisualCardShell(
        accent = accent,
        title = block.spec.title?.takeIf { it.isNotBlank() } ?: defaultTitle,
        subtitle = block.spec.subtitle?.takeIf { it.isNotBlank() },
        source = block.source,
        modifier = modifier.padding(vertical = 6.dp),
    ) {
        when (val spec = block.spec) {
            is VisualSpec.Metrics -> MetricsGridView(spec.items)
            is VisualSpec.Area -> SeriesChartView(spec.x, spec.series, filled = true)
            is VisualSpec.Line -> SeriesChartView(spec.x, spec.series, filled = false)
            is VisualSpec.Bar -> BarChartView(spec)
            is VisualSpec.Candlestick -> CandlestickChartView(spec.candles)
            is VisualSpec.Pie -> PieChartView(spec.items)
            is VisualSpec.Radar -> RadarChartView(spec.axes, spec.series)
            is VisualSpec.Sankey -> SankeyChartView(spec.flows)
            is VisualSpec.Diagram -> Diagram(spec.source, fallback = fallback)
            is VisualSpec.Controls -> ControlsView(spec.actions)
        }
    }
}

/** Quiet pill shown while a `renoa-visual` fence is still streaming in. */
@Composable
fun StreamingVisualPill(label: String, modifier: Modifier = Modifier) {
    Row(
        modifier
            .padding(vertical = 6.dp)
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(14.dp), fill = Palette.surface, border = Palette.border)
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Box(Modifier.size(7.dp).clip(CircleShape).background(Palette.clay))
        Text(label, style = Type.footnote, color = Palette.secondary, maxLines = 1)
    }
}

@Composable
private fun VisualCardShell(
    accent: Color,
    title: String,
    subtitle: String?,
    source: String,
    modifier: Modifier = Modifier,
    body: @Composable () -> Unit,
) {
    val context = LocalContext.current
    Column(
        modifier
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(16.dp), fill = Palette.surface, border = Palette.border, elevation = 1.dp),
    ) {
        Row(
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(
                Modifier.size(12.dp).clip(CircleShape).background(accent.copy(alpha = 0.2f)),
                contentAlignment = Alignment.Center,
            ) {
                Box(Modifier.size(6.dp).clip(CircleShape).background(accent))
            }
            Row(
                Modifier.weight(1f),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(title, style = Type.footnote.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (subtitle != null) {
                    Text("· $subtitle", style = Type.caption, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            Box(
                Modifier
                    .size(28.dp)
                    .clip(Capsule())
                    .clickable(role = Role.Button, onClickLabel = "Copy source") {
                        val cm = context.getSystemService(ClipboardManager::class.java)
                        cm?.setPrimaryClip(ClipData.newPlainText("visual", source))
                    }
                    .semantics { contentDescription = "Copy source" },
                contentAlignment = Alignment.Center,
            ) {
                Symbol("square.on.square", size = 14.dp, tint = Palette.secondary)
            }
        }
        Hairline()
        Box(Modifier.fillMaxWidth().padding(14.dp)) { body() }
    }
}

/** Responsive KPI metric strip with delta pills and native vector sparklines (shared with Library). */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun MetricsGridView(
    items: List<MetricItem>,
    modifier: Modifier = Modifier,
) {
    FlowRow(
        modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
        maxItemsInEachRow = 2,
    ) {
        items.forEachIndexed { idx, item ->
            MetricTile(
                item = item,
                accent = toneColor(item.tone, idx),
                modifier = Modifier.weight(1f).widthIn(min = 136.dp),
            )
        }
    }
}

@Composable
private fun MetricTile(
    item: MetricItem,
    accent: Color,
    modifier: Modifier = Modifier,
) {
    val shape = RoundedRectangle(13.dp)
    Column(
        modifier
            .clip(shape)
            .background(Palette.bubbleAgent)
            .border(0.75.dp, Palette.border, shape)
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                item.label,
                Modifier.weight(1f),
                style = Type.caption,
                color = Palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            item.delta?.takeIf { it.isNotBlank() }?.let { delta ->
                Box(
                    Modifier
                        .clip(Capsule())
                        .background(accent.copy(alpha = 0.14f))
                        .padding(horizontal = 6.dp, vertical = 2.dp),
                ) {
                    Text(delta, style = Type.caption2.semibold, color = accent, maxLines = 1)
                }
            }
        }
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                item.value,
                style = Type.title3.semibold.monospacedDigit,
                color = Palette.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (item.spark.size >= 2) {
                SparklineCanvas(item.spark, accent, Modifier.width(48.dp).height(22.dp))
            }
        }
        item.note?.takeIf { it.isNotBlank() }?.let { note ->
            Text(note, style = Type.caption2, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

@Composable
private fun SparklineCanvas(values: List<Double>, color: Color, modifier: Modifier = Modifier) {
    Canvas(modifier) {
        val minV = values.min()
        val maxV = values.max()
        val span = (maxV - minV).takeIf { it > 1e-9 } ?: 1.0
        val dx = size.width / (values.size - 1).coerceAtLeast(1)
        val path = Path()
        values.forEachIndexed { idx, v ->
            val x = dx * idx
            val norm = ((v - minV) / span).toFloat().coerceIn(0f, 1f)
            val y = size.height * (1f - norm) * 0.84f + size.height * 0.08f
            if (idx == 0) path.moveTo(x, y) else path.lineTo(x, y)
        }
        drawPath(path, color, style = Stroke(width = 1.8.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round))
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ControlsView(actions: List<ActionItem>) {
    val sendAction = LocalVisualActions.current
    FlowRow(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        for (action in actions) {
            val (source, pressed) = rememberPress()
            val fill = if (action.primary) Palette.clay else Palette.bubbleUser
            val ink = if (action.primary) Color.White else Palette.text
            val border = if (action.primary) Palette.clay else Palette.border
            Box(
                Modifier
                    .tonalSurface(Capsule(), fill = fill, border = border, pressed = pressed)
                    .clickable(source, null, enabled = sendAction != null, role = Role.Button) {
                        sendAction?.invoke(action.send)
                    }
                    .padding(horizontal = 14.dp, vertical = 9.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(action.label, style = Type.footnote.semibold, color = ink, maxLines = 1)
            }
        }
    }
}
