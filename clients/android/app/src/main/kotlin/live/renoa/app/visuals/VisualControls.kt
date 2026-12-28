package live.renoa.app.visuals

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.design.LinkButton
import live.renoa.design.Palette
import live.renoa.design.PrimaryButton
import live.renoa.design.SecondaryButton
import live.renoa.design.Type
import live.renoa.design.rememberPress
import live.renoa.design.semibold
import live.renoa.design.tonalSurface

/** What a chat reply's inline visual actions can do: stage in the composer, or send after confirmation. */
data class VisualActions(
    val send: (String) -> Unit,
    val edit: (String) -> Unit,
)

/** Connects inline A2UI `controls` chips to the chat's composer and send path. */
val LocalVisualActions = staticCompositionLocalOf<VisualActions?> { null }

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ControlsView(actions: List<ActionItem>, modifier: Modifier = Modifier) {
    val visualActions = LocalVisualActions.current
    var pending by remember { mutableStateOf<ActionItem?>(null) }
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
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
                        .clickable(source, null, enabled = visualActions != null, role = Role.Button) {
                            pending = action
                        }
                        .padding(horizontal = 14.dp, vertical = 9.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(action.label, style = Type.footnote.semibold, color = ink, maxLines = 1)
                }
            }
        }
        pending?.let { action ->
            PendingAction(
                action = action,
                onSend = {
                    pending = null
                    visualActions?.send?.invoke(action.send)
                },
                onEdit = {
                    pending = null
                    visualActions?.edit?.invoke(action.send)
                },
                onCancel = { pending = null },
            )
        }
    }
}

@Composable
private fun PendingAction(
    action: ActionItem,
    onSend: () -> Unit,
    onEdit: () -> Unit,
    onCancel: () -> Unit,
) {
    Column(
        Modifier
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(14.dp), fill = Palette.bubbleAgent, border = Palette.border)
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text("Send this message?", style = Type.caption.semibold, color = Palette.secondary)
        Text(action.send, style = Type.subheadline, color = Palette.text)
        if (action.send != action.label) {
            Text("From “${action.label}”", style = Type.caption, color = Palette.tertiary)
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            PrimaryButton("Send", action = onSend)
            SecondaryButton("Edit in composer", action = onEdit)
            LinkButton("Cancel", color = Palette.secondary, action = onCancel)
        }
    }
}
