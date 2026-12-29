package live.renoa.app.visuals

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.design.Hairline
import live.renoa.design.Palette
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.monospacedDigit
import live.renoa.design.semibold
import live.renoa.design.tonalSurface

/** A scrollable table surface shared by chat visuals and Library boards. */
@Composable
internal fun VisualTableView(
    columns: List<String>,
    rows: List<List<String>>,
    modifier: Modifier = Modifier,
) {
    val scroll = rememberScrollState()
    Column(
        modifier
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(14.dp), fill = Palette.surface, border = Palette.border)
            .horizontalScroll(scroll),
    ) {
        if (columns.isNotEmpty()) {
            Row(
                Modifier.background(Palette.bubbleAgent).padding(horizontal = 12.dp, vertical = 9.dp),
                horizontalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                for (column in columns) {
                    Text(
                        column,
                        Modifier.widthIn(min = 84.dp),
                        style = Type.caption.semibold,
                        color = Palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            Hairline()
        }
        if (rows.isEmpty()) {
            Text(
                "No rows yet.",
                Modifier.padding(horizontal = 12.dp, vertical = 12.dp),
                style = Type.footnote,
                color = Palette.secondary,
            )
        } else {
            rows.forEachIndexed { index, row ->
                if (index > 0) Hairline()
                Row(
                    Modifier.padding(horizontal = 12.dp, vertical = 9.dp),
                    horizontalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    for (cell in row) {
                        Text(
                            cell,
                            Modifier.widthIn(min = 84.dp),
                            style = Type.footnote,
                            color = Palette.textSoft,
                        )
                    }
                }
            }
        }
    }
}

/** A read-only checklist surface for chat visuals, using the same checkbox language as Library boards. */
@Composable
internal fun VisualChecklistView(
    items: List<ChecklistEntry>,
    modifier: Modifier = Modifier,
) {
    val total = items.size
    val done = items.count { it.checked }
    val fraction = if (total > 0) done.toFloat() / total.toFloat() else 0f
    Column(
        modifier
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(16.dp), fill = Palette.surface, border = Palette.border)
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
            Text(if (done == total && total > 0) "All done" else "$done of $total done", style = Type.caption.medium, color = Palette.secondary)
            if (total > 0) Text("$done/$total", style = Type.caption.monospacedDigit, color = Palette.secondary)
        }
        if (total > 0) {
            Box(Modifier.fillMaxWidth().height(4.dp).clip(Capsule()).background(Palette.bubbleAgent)) {
                Box(Modifier.fillMaxWidth(fraction).height(4.dp).clip(Capsule()).background(visualSage()))
            }
        }
        for (item in items) {
            Row(
                Modifier.fillMaxWidth().padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                ChecklistCheckbox(item.checked)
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
            }
        }
    }
}

/** The shared tactile checkbox mark used by read-only visual checklists and editable Library checklists. */
@Composable
internal fun ChecklistCheckbox(checked: Boolean, modifier: Modifier = Modifier) {
    val shape = RoundedRectangle(6.dp)
    Box(
        modifier
            .size(20.dp)
            .clip(shape)
            .background(if (checked) visualSage() else Color.Transparent)
            .border(1.5.dp, if (checked) visualSage() else Palette.tertiary, shape),
        contentAlignment = Alignment.Center,
    ) {
        if (checked) Symbol("checkmark", size = 12.dp, tint = Color.White)
    }
}
