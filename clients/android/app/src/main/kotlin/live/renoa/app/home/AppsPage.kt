package live.renoa.app.home

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import live.renoa.app.agents.AgentApp
import live.renoa.app.agents.AgentSummary
import live.renoa.app.badge.Badge
import live.renoa.app.connect.ServiceLogo
import live.renoa.app.connect.linkHost
import live.renoa.app.connect.resolveBrand
import live.renoa.app.connect.serviceMark
import live.renoa.design.CardSection
import live.renoa.design.Palette
import live.renoa.design.SecondaryButton
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.semibold

/**
 * What the app is called, in plain words: the service's own name when its address is one the app
 * knows (unless the connection names a specific Workspace product like Gmail or Drive), else its
 * plugin's name, else its connection's, without the word mcp and with spaces for dashes, such as
 * Exa for exa-mcp.
 */
internal val AgentApp.label: String
    get() {
        val brand = resolveBrand(name, connection)
        val mark = serviceMark(endpoint)
        if (mark != null && !(mark.name == "google" && brand != null)) return mark.title
        val words = (name ?: connection).split('-', '_', '.', ' ').filter { it.isNotEmpty() && !it.equals("mcp", ignoreCase = true) }
        return words.joinToString(" ").replaceFirstChar { it.titlecase() }.ifEmpty { connection }
    }

/** One connected app merged across every agent in the roster, sorted by plain display name. */
private data class ConnectedAppRow(
    val app: AgentApp,
    val agents: List<AgentSummary>,
)

/**
 * The apps connected to Renoa, matching desktop `sheets/apps.rs`: each connection shows its official
 * brand icon, host domain, which agents use it, and tactile per-agent chips to switch it on or off
 * for any agent. Connecting a new one happens in a chat, which [onAsk] opens.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun AppsPage(
    state: HomeUiState,
    onSwitch: (agentId: String, connection: String, on: Boolean) -> Unit,
    onAsk: (String) -> Unit,
    onRetry: () -> Unit,
) {
    val main = state.main
    if (HomePage.Apps in state.unread) return Unread("The apps could not be read.", onRetry)
    val byAgent = state.agentApps ?: state.apps?.let { main?.id?.let { id -> mapOf(id to it) } } ?: return LoadingPage("Checking which apps are connected…")
    val rows = mergedApps(state.roster, byAgent)
    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        if (rows.isEmpty()) {
            Empty("No apps connected yet", "Ask ${state.main?.name ?: "an agent"} to connect one, and switch it on for each agent here.")
        } else {
            CardSection(footer = "Each agent only gets the apps switched on for it. Turning one off keeps its sign-in.") {
                for (entry in rows) {
                    row {
                        AppConnectionRow(entry, state, onSwitch)
                    }
                }
            }
        }
        if (main != null) {
            Text("To connect another app, ask ${main.name}.", Modifier.padding(horizontal = 2.dp), style = Type.subheadline, color = Palette.secondary)
            SecondaryButton("Ask ${main.name}") { onAsk(main.id) }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AppConnectionRow(
    entry: ConnectedAppRow,
    state: HomeUiState,
    onSwitch: (String, String, Boolean) -> Unit,
) {
    val app = entry.app
    val activeNames = entry.agents.filter { state.isOn(it.id, app.connection) }.map { it.name }
    val host = linkHost(app.endpoint)?.removePrefix("www.")
    val usage =
        when {
            activeNames.isEmpty() -> "Off for every agent"
            activeNames.size == 1 -> activeNames.first()
            activeNames.size == 2 -> "${activeNames[0]} and ${activeNames[1]}"
            else -> "${activeNames[0]}, ${activeNames[1]} +${activeNames.size - 2}"
        }
    val subtitle = listOfNotNull(host, usage).joinToString(" · ")
    Column(Modifier.fillMaxWidth().padding(vertical = 2.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            ServiceLogo(app.endpoint, app.label, 36.dp, trustedKey = listOfNotNull(app.name, app.connection).joinToString(" "))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(app.label, style = Type.body.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(subtitle, style = Type.caption, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        FlowRow(
            Modifier.padding(start = 48.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            for (agent in entry.agents) {
                val on = state.isOn(agent.id, app.connection)
                val busy = (agent.id to app.connection) in state.agentAppSwitching
                AgentAppChip(
                    appLabel = app.label,
                    agent = agent,
                    roster = state.roster,
                    on = on,
                    busy = busy,
                ) { next -> onSwitch(agent.id, app.connection, next) }
            }
        }
    }
}

@Composable
private fun AgentAppChip(
    appLabel: String,
    agent: AgentSummary,
    roster: List<AgentSummary>,
    on: Boolean,
    busy: Boolean,
    onToggle: (Boolean) -> Unit,
) {
    val shape = Capsule()
    Row(
        Modifier
            .clip(shape)
            .background(if (on) Palette.bubbleUser else Palette.surface)
            .border(1.dp, if (on) Palette.text.copy(alpha = 0.28f) else Palette.border, shape)
            .graphicsLayer { alpha = if (busy) 0.5f else 1f }
            .toggleable(value = on, enabled = !busy, role = Role.Switch, onValueChange = onToggle)
            .semantics { contentDescription = "$appLabel for ${agent.name}" }
            .padding(start = 4.dp, end = 10.dp, top = 4.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Badge(agent, roster, 18.dp, label = "")
        Text(
            agent.name,
            style = if (on) Type.caption.medium else Type.caption,
            color = if (on) Palette.text else Palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (on) {
            Box(Modifier.size(5.dp).clip(CircleShape).background(Palette.text))
        }
    }
}

private fun mergedApps(roster: List<AgentSummary>, byAgent: Map<String, List<AgentApp>>): List<ConnectedAppRow> {
    val orderedRoster = roster.filter { it.id in byAgent }
    val byConnection = LinkedHashMap<String, Pair<AgentApp, MutableList<AgentSummary>>>()
    for (agent in orderedRoster) {
        for (app in byAgent[agent.id].orEmpty()) {
            val slot = byConnection.getOrPut(app.connection) { app to mutableListOf() }
            slot.second += agent
        }
    }
    return byConnection.values
        .map { (app, agents) -> ConnectedAppRow(app, agents) }
        .sortedBy { it.app.label.lowercase() }
}

/** A page whose last read failed: what failed, and a way to read it again. */
@Composable
internal fun Unread(words: String, onRetry: () -> Unit) {
    Column(Modifier.padding(horizontal = 8.dp, vertical = 24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(words, style = Type.body, color = Palette.secondary)
        SecondaryButton("Try again", action = onRetry)
    }
}
