package live.renoa.app.chat

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import live.renoa.app.agents.AgentModelChoice
import live.renoa.app.agents.ModelCatalog
import live.renoa.app.agents.ModelOption
import live.renoa.app.agents.reasoningLabel
import live.renoa.design.CardSection
import live.renoa.design.ChoiceList
import live.renoa.design.DesignSheet
import live.renoa.design.ModalHeader
import live.renoa.design.Palette
import live.renoa.design.Spinner
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.rememberPress
import live.renoa.design.tonalSurface

/** Local state for the chat's model and reasoning picker until the owner picks another. */
data class ModelUiState(
    val catalog: ModelCatalog = ModelCatalog(),
    val active: AgentModelChoice? = null,
    val updating: Boolean = false,
)

/** Compact composer pill showing the active model and effort; opens the picker sheet. */
@Composable
internal fun ModelPill(
    state: ChatUiState,
    onChooseModel: (ModelOption) -> Unit,
    onChooseReasoning: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val catalog = state.modelCatalog
    val active = state.activeModel
    var open by rememberSaveable { mutableStateOf(false) }
    val name = catalog.labelFor(active) ?: return
    val effort = reasoningLabel(active?.reasoning)
    val label = listOfNotNull(name, effort).joinToString(" · ")
    val (source, pressed) = rememberPress()
    Row(
        modifier
            .tonalSurface(Capsule(), fill = Palette.surface, border = Palette.border, pressed = pressed)
            .clickable(source, null, role = Role.Button) { open = true }
            .semantics { contentDescription = "Thinking: $label" }
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Symbol("brain", size = 13.dp, tint = Palette.secondary)
        Text(label, style = Type.caption.medium, color = Palette.text, maxLines = 1)
        Symbol("chevron.down", size = 10.dp, tint = Palette.tertiary)
    }
    if (open) {
        DesignSheet(true, { open = false }, fitContent = true) {
            ModelSheet(catalog, active, state.modelUpdating, onChooseModel, onChooseReasoning) { open = false }
        }
    }
}

@Composable
private fun ModelSheet(
    catalog: ModelCatalog,
    active: AgentModelChoice?,
    updating: Boolean,
    onChooseModel: (ModelOption) -> Unit,
    onChooseReasoning: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    Column(Modifier.fillMaxWidth().background(Palette.background)) {
        ModalHeader("Thinking") {
            if (updating) Spinner(size = 14.dp)
        }
        Column(
            Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            if (catalog.models.isNotEmpty()) {
                CardSection(title = "Mind", footer = "Switches this conversation. Each agent keeps its own.") {
                    row {
                        ChoiceList(
                            selection = active?.selectionId ?: "",
                            options = catalog.models.map { Triple(it.selectionId, it.name, null) },
                            select = { id ->
                                if (!updating) catalog.models.firstOrNull { it.selectionId == id }?.let {
                                    onChooseModel(it)
                                    onDismiss()
                                }
                            },
                        )
                    }
                }
            }
            val levels = catalog.reasoningLevelsFor(active)
            if (levels.isNotEmpty()) {
                CardSection(title = "Effort", footer = "How much thinking it puts into each reply.") {
                    row {
                        ChoiceList(
                            selection = active?.reasoning ?: "",
                            options = levels.map { Triple(it, reasoningLabel(it) ?: it, null) },
                            select = { level ->
                                if (!updating) {
                                    onChooseReasoning(level)
                                    onDismiss()
                                }
                            },
                        )
                    }
                }
            }
            if (catalog.models.isEmpty() && levels.isEmpty()) {
                Text("No choices are available right now.", style = Type.subheadline, color = Palette.secondary)
            }
        }
    }
}
