package live.renoa.app.library

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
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
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import com.mikepenz.markdown.model.parseMarkdown
import live.renoa.app.chat.Reply
import live.renoa.app.visuals.BarChartView
import live.renoa.app.visuals.CandleDatum
import live.renoa.app.visuals.CandlestickChartView
import live.renoa.app.visuals.LabeledDatum
import live.renoa.app.visuals.MetricItem
import live.renoa.app.visuals.MetricsGridView
import live.renoa.app.visuals.PieChartView
import live.renoa.app.visuals.SeriesChartView
import live.renoa.app.visuals.SeriesSpec
import live.renoa.app.visuals.VisualSpec
import live.renoa.app.visuals.VisualTone
import live.renoa.app.visuals.visualCobalt
import live.renoa.app.visuals.visualOchre
import live.renoa.app.visuals.visualSage
import live.renoa.design.Hairline
import live.renoa.design.Palette
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.monospacedDigit
import live.renoa.design.semibold
import live.renoa.design.tonalSurface

/** Renders one structured block inside an open Library board. */
@Composable
internal fun LibraryBlockView(
    block: LibraryBlock,
    drafts: Map<String, String>,
    linked: Boolean,
    onDraftChange: (blockId: String, text: String) -> Unit,
    onToggleItem: (blockId: String, itemId: String, checked: Boolean) -> Unit,
    onAddItem: (blockId: String) -> Unit,
    onRemoveItem: (blockId: String, itemId: String) -> Unit,
    onClearChecked: (blockId: String) -> Unit,
) {
    when (block) {
        is LibraryBlock.Checklist ->
            ChecklistBlockView(
                block = block,
                draft = drafts[block.id].orEmpty(),
                linked = linked,
                onDraft = { onDraftChange(block.id, it) },
                onToggle = { itemId, checked -> onToggleItem(block.id, itemId, checked) },
                onAdd = { onAddItem(block.id) },
                onRemove = { itemId -> onRemoveItem(block.id, itemId) },
                onClearChecked = { onClearChecked(block.id) },
            )
        is LibraryBlock.Entries -> EntriesBlockView(block)
        is LibraryBlock.Metrics -> MetricsBlockView(block)
        is LibraryBlock.Table -> TableBlockView(block)
        is LibraryBlock.Chart -> ChartBlockView(block)
        is LibraryBlock.Markdown -> MarkdownBlockView(block)
    }
}

@Composable
private fun SectionHeading(title: String) {
    Text(title, style = Type.footnote.semibold, color = Palette.secondary, modifier = Modifier.padding(start = 2.dp))
}

@Composable
private fun TonePill(tone: LibraryTone, label: String) {
    val color =
        when (tone) {
            LibraryTone.Neutral -> Palette.secondary
            LibraryTone.Success -> visualSage()
            LibraryTone.Warning -> visualOchre()
            LibraryTone.Danger -> Palette.danger
            LibraryTone.Info -> visualCobalt()
        }
    Box(
        Modifier
            .clip(Capsule())
            .background(color.copy(alpha = 0.14f))
            .padding(horizontal = 8.dp, vertical = 3.dp),
    ) {
        Text(label, style = Type.caption2.semibold, color = color, maxLines = 1)
    }
}

@Composable
private fun ChecklistBlockView(
    block: LibraryBlock.Checklist,
    draft: String,
    linked: Boolean,
    onDraft: (String) -> Unit,
    onToggle: (String, Boolean) -> Unit,
    onAdd: () -> Unit,
    onRemove: (String) -> Unit,
    onClearChecked: () -> Unit,
) {
    val total = block.items.size
    val done = block.items.count { it.checked }
    val amountSum = block.items.mapNotNull { it.amount }.takeIf { it.isNotEmpty() }?.sum()
    val fraction = if (total > 0) done.toFloat() / total.toFloat() else 0f

    Column(
        Modifier
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(16.dp), fill = Palette.surface, border = Palette.border)
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
            Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(block.title ?: "Checklist", style = Type.subheadline.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (total > 0) Text("$done/$total", style = Type.caption.monospacedDigit, color = Palette.secondary)
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                if (amountSum != null) {
                    Text(formatAmount(amountSum, block.currency), style = Type.caption.medium.monospacedDigit, color = Palette.textSoft)
                }
                if (done > 0 && linked) {
                    Text(
                        "Clear checked",
                        Modifier
                            .clip(Capsule())
                            .clickable(role = Role.Button, onClick = onClearChecked)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                        style = Type.caption.medium,
                        color = Palette.secondary,
                    )
                }
            }
        }
        if (total > 0) {
            Box(Modifier.fillMaxWidth().height(4.dp).clip(Capsule()).background(Palette.bubbleAgent)) {
                Box(Modifier.fillMaxWidth(fraction).height(4.dp).clip(Capsule()).background(visualSage()))
            }
        }
        for (item in block.items) {
            ChecklistRow(
                item = item,
                currency = block.currency,
                linked = linked,
                onToggle = { onToggle(item.id, !item.checked) },
                onRemove = { onRemove(item.id) },
            )
        }
        Hairline()
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            BasicTextField(
                value = draft,
                onValueChange = onDraft,
                singleLine = true,
                textStyle = Type.subheadline.copy(color = Palette.text),
                cursorBrush = SolidColor(Palette.clay),
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { if (linked && draft.isNotBlank()) onAdd() }),
                modifier = Modifier.weight(1f).padding(vertical = 6.dp),
                decorationBox = { inner ->
                    Box {
                        if (draft.isEmpty()) Text("Add an item…", style = Type.subheadline, color = Palette.tertiary)
                        inner()
                    }
                },
            )
            val canAdd = linked && draft.isNotBlank()
            Box(
                Modifier
                    .clip(Capsule())
                    .background(if (canAdd) Palette.text else Palette.bubbleAgent)
                    .clickable(enabled = canAdd, role = Role.Button, onClick = onAdd)
                    .padding(horizontal = 12.dp, vertical = 6.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text("Add", style = Type.caption.semibold, color = if (canAdd) Palette.background else Palette.tertiary)
            }
        }
    }
}

@Composable
private fun ChecklistRow(
    item: ChecklistItem,
    currency: String?,
    linked: Boolean,
    onToggle: () -> Unit,
    onRemove: () -> Unit,
) {
    val boxShape = RoundedRectangle(6.dp)
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedRectangle(8.dp))
            .clickable(enabled = linked, role = Role.Checkbox, onClickLabel = item.label, onClick = onToggle)
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(
            Modifier
                .size(20.dp)
                .clip(boxShape)
                .background(if (item.checked) visualSage() else Color.Transparent)
                .border(1.5.dp, if (item.checked) visualSage() else Palette.tertiary, boxShape),
            contentAlignment = Alignment.Center,
        ) {
            if (item.checked) Symbol("checkmark", size = 12.dp, tint = Color.White)
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
            Text(
                item.label,
                style = Type.subheadline.copy(textDecoration = if (item.checked) TextDecoration.LineThrough else TextDecoration.None),
                color = if (item.checked) Palette.secondary else Palette.text,
            )
            item.meta?.trim()?.takeIf { it.isNotEmpty() }?.let { meta ->
                Text(meta, style = Type.caption, color = Palette.secondary)
            }
        }
        item.amount?.let { amount ->
            Text(formatAmount(amount, currency), style = Type.caption.monospacedDigit, color = Palette.secondary)
        }
        if (linked) {
            Box(
                Modifier
                    .size(28.dp)
                    .clip(Capsule())
                    .clickable(role = Role.Button, onClickLabel = "Remove ${item.label}", onClick = onRemove)
                    .semantics { contentDescription = "Remove ${item.label}" },
                contentAlignment = Alignment.Center,
            ) {
                Symbol("xmark", size = 12.dp, tint = Palette.tertiary)
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun EntriesBlockView(block: LibraryBlock.Entries) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        block.title?.takeIf { it.isNotBlank() }?.let { SectionHeading(it) }
        if (block.items.isEmpty()) {
            Box(Modifier.fillMaxWidth().tonalSurface(RoundedRectangle(14.dp), fill = Palette.surface, border = Palette.border).padding(14.dp)) {
                Text("No entries yet.", style = Type.subheadline, color = Palette.secondary)
            }
            return
        }
        for (entry in block.items) {
            Column(
                Modifier
                    .fillMaxWidth()
                    .tonalSurface(RoundedRectangle(14.dp), fill = Palette.surface, border = Palette.border)
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(entry.title, style = Type.subheadline.semibold, color = Palette.text)
                        entry.subtitle?.takeIf { it.isNotBlank() }?.let {
                            Text(it, style = Type.caption, color = Palette.secondary)
                        }
                    }
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        entry.statusLabel?.takeIf { it.isNotBlank() }?.let { TonePill(entry.status, it) }
                        entry.date?.takeIf { it.isNotBlank() }?.let { Text(it, style = Type.caption, color = Palette.secondary) }
                    }
                }
                if (entry.fields.isNotEmpty()) {
                    Hairline()
                    FlowRow(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(16.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        for (field in entry.fields) {
                            Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                                Text(field.label, style = Type.caption2, color = Palette.secondary)
                                Text(field.value, style = Type.footnote.medium, color = Palette.textSoft)
                            }
                        }
                    }
                }
                entry.body?.takeIf { it.isNotBlank() }?.let { body ->
                    val parsed = remember(body) { parseMarkdown(body) }
                    Reply(body, parsed, Modifier.fillMaxWidth())
                }
            }
        }
    }
}

@Composable
private fun MetricsBlockView(block: LibraryBlock.Metrics) {
    val items =
        remember(block.items) {
            block.items.map { m ->
                MetricItem(
                    label = m.label,
                    value = m.value,
                    note = m.note,
                    tone =
                        when (m.status) {
                            LibraryTone.Neutral -> null
                            LibraryTone.Success -> VisualTone.Sage
                            LibraryTone.Info -> VisualTone.Cobalt
                            LibraryTone.Warning -> VisualTone.Ochre
                            LibraryTone.Danger -> VisualTone.Clay
                        },
                )
            }
        }
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        block.title?.takeIf { it.isNotBlank() }?.let { SectionHeading(it) }
        MetricsGridView(items)
    }
}

@Composable
private fun TableBlockView(block: LibraryBlock.Table) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        block.title?.takeIf { it.isNotBlank() }?.let { SectionHeading(it) }
        val scroll = rememberScrollState()
        Column(
            Modifier
                .fillMaxWidth()
                .tonalSurface(RoundedRectangle(14.dp), fill = Palette.surface, border = Palette.border)
                .horizontalScroll(scroll),
        ) {
            if (block.columns.isNotEmpty()) {
                Row(
                    Modifier.background(Palette.bubbleAgent).padding(horizontal = 12.dp, vertical = 9.dp),
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    for (col in block.columns) {
                        Text(col, Modifier.widthIn(min = 84.dp), style = Type.caption.semibold, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
                Hairline()
            }
            block.rows.forEachIndexed { idx, row ->
                if (idx > 0) Hairline()
                Row(
                    Modifier.padding(horizontal = 12.dp, vertical = 9.dp),
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    for (cell in row) {
                        Text(cell, Modifier.widthIn(min = 84.dp), style = Type.footnote, color = Palette.textSoft)
                    }
                }
            }
        }
    }
}

@Composable
private fun ChartBlockView(block: LibraryBlock.Chart) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        block.title?.takeIf { it.isNotBlank() }?.let { SectionHeading(it) }
        Box(
            Modifier
                .fillMaxWidth()
                .tonalSurface(RoundedRectangle(16.dp), fill = Palette.surface, border = Palette.border)
                .padding(14.dp),
        ) {
            when (block.chartType) {
                LibraryChartType.Area ->
                    SeriesChartView(block.x, block.series.map { SeriesSpec(it.name, values = it.values) }, filled = true)
                LibraryChartType.Line ->
                    SeriesChartView(block.x, block.series.map { SeriesSpec(it.name, values = it.values) }, filled = false)
                LibraryChartType.Bar ->
                    BarChartView(
                        VisualSpec.Bar(
                            items = block.items.map { LabeledDatum(it.label, it.value) },
                            x = block.x,
                            series = block.series.map { SeriesSpec(it.name, values = it.values) },
                        ),
                    )
                LibraryChartType.Candlestick ->
                    CandlestickChartView(block.candles.map { CandleDatum(it.label, it.open, it.high, it.low, it.close) })
                LibraryChartType.Pie ->
                    PieChartView(block.items.map { LabeledDatum(it.label, it.value) })
            }
        }
    }
}

@Composable
private fun MarkdownBlockView(block: LibraryBlock.Markdown) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        block.title?.takeIf { it.isNotBlank() }?.let { SectionHeading(it) }
        Box(
            Modifier
                .fillMaxWidth()
                .tonalSurface(RoundedRectangle(14.dp), fill = Palette.surface, border = Palette.border)
                .padding(14.dp),
        ) {
            val parsed = remember(block.body) { parseMarkdown(block.body) }
            Reply(block.body, parsed, Modifier.fillMaxWidth())
        }
    }
}
