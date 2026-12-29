// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// Adapted from Codync apps/android `StateScreen.kt` at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.app.home

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.agents.Routine
import live.renoa.app.badge.Badge
import live.renoa.app.chat.PreviewArtifact
import live.renoa.design.CardSection
import live.renoa.design.DesignSwitch
import live.renoa.design.Motion
import live.renoa.design.Palette
import live.renoa.design.ScreenHeader
import live.renoa.design.SegmentedChoice
import live.renoa.design.ThinkingOrb
import live.renoa.design.ThinkingOrbState
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.rememberPress
import live.renoa.design.semibold
import live.renoa.design.tonalSurface
import java.time.ZonedDateTime

/** The Renoa tab: header and segmented choice over its pages, [page] showing, each fading in for the last. */
@Composable
internal fun RenoaTab(state: HomeUiState, now: ZonedDateTime, page: HomePage, act: RenoaActions, bottom: Dp) {
    Column(Modifier.fillMaxSize().background(Palette.background).statusBarsPadding()) {
        ScreenHeader(title = { Text("Renoa", style = Type.body.semibold, color = Palette.text) })
        SegmentedChoice(
            page,
            HomePage.entries.map { it to it.title },
            act.open,
            Modifier.padding(horizontal = 16.dp).padding(bottom = 4.dp),
        )
        AnimatedContent(
            page,
            Modifier.weight(1f),
            transitionSpec = { fadeIn(Motion.fade()) togetherWith fadeOut(Motion.fade()) },
            label = "Renoa page",
        ) { shown ->
            LazyColumn(
                Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 18.dp, end = 18.dp, top = 8.dp, bottom = bottom),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                item(key = shown.name) {
                    when (shown) {
                        HomePage.Routines -> Routines(state, now, act.switchRoutine, act.runRoutine)
                        HomePage.Memory -> MemoryPage(state) { act.retry(HomePage.Memory) }
                        HomePage.Apps -> AppsPage(state, act.switchApp, act.ask) { act.retry(HomePage.Apps) }
                        HomePage.Artifacts -> HomeArtifactsPage(state, act)
                    }
                }
            }
        }
    }
}

/**
 * What the Renoa tab does with the owner's taps: turn to a page, read one again, switch or run a
 * routine, switch an app, or open a chat to ask for one.
 */
internal class RenoaActions(
    val open: (HomePage) -> Unit,
    val retry: (HomePage) -> Unit,
    val switchRoutine: (String, Boolean) -> Unit,
    val runRoutine: (String) -> Unit,
    val switchApp: (String, String, Boolean) -> Unit,
    val ask: (String) -> Unit,
    val preview: (PreviewArtifact) -> Unit = {},
    val stopApp: suspend (String) -> Unit = {},
    val unpublishSite: suspend (String) -> Unit = {},
)

/** Every routine, soonest first, with what it does next, a button to run it now and a switch to turn it on or off. */
@Composable
private fun Routines(state: HomeUiState, now: ZonedDateTime, onSwitch: (String, Boolean) -> Unit, onRun: (String) -> Unit) {
    if (state.routines.isEmpty()) return Empty("No routines yet", "Ask an agent to check on something every day, and it shows here.")
    CardSection {
        for (routine in soonestFirst(state.routines)) {
            row {
                val on = state.isOn(routine)
                DesignSwitch(on, { onSwitch(routine.id, it) }, enabled = routine.id !in state.switching) {
                    RoutineBadge(state, routine, 34.dp)
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(routine.name, style = Type.subheadline.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(
                            listOfNotNull(state.agent(routine.agentId)?.name, "Built-in".takeIf { routine.builtIn }, routine.schedule).joinToString(" · "),
                            style = Type.caption,
                            color = Palette.secondary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Text(
                            routineStatus(routine.copy(on = on, next = routine.next.takeIf { on }), now),
                            style = Type.caption,
                            color = Palette.tertiary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    val started = routine.id in state.started
                    CompactRunButton(if (started) "Started" else "Run now", enabled = !started) { onRun(routine.id) }
                }
            }
        }
    }
}

@Composable
private fun CompactRunButton(label: String, enabled: Boolean, onClick: () -> Unit) {
    val (source, pressed) = rememberPress()
    Box(
        Modifier
            .minimumInteractiveComponentSize()
            .tonalSurface(Capsule(), fill = Palette.bubbleUser, border = Palette.border, pressed = pressed)
            .graphicsLayer { alpha = if (enabled) 1f else 0.45f }
            .clickable(source, null, enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 11.dp, vertical = 6.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, style = Type.caption.medium, color = Palette.text, maxLines = 1)
    }
}

/** The tile of the agent that runs [routine], or an empty outline while that agent is not on the roster. */
@Composable
private fun RoutineBadge(state: HomeUiState, routine: Routine, size: Dp) {
    val agent = state.agent(routine.agentId)
    if (agent == null) EmptyBadgeOutline(size) else Badge(agent, state.roster, size, label = "")
}

@Composable
private fun EmptyBadgeOutline(size: Dp) {
    val border = Palette.border
    Canvas(Modifier.size(size)) {
        val stroke = 1.5.dp.toPx()
        val r = this.size.minDimension * 0.24f
        drawRoundRect(
            color = border,
            topLeft = Offset(stroke / 2f, stroke / 2f),
            size = Size(this.size.width - stroke, this.size.height - stroke),
            cornerRadius = CornerRadius(r, r),
            style = Stroke(stroke),
        )
    }
}

@Composable
internal fun LoadingPage(words: String) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 24.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        ThinkingOrb(state = ThinkingOrbState.Connecting, size = 18.dp, color = Palette.secondary)
        Text(words, style = Type.body, color = Palette.secondary)
    }
}

@Composable
internal fun Empty(title: String, hint: String? = null) {
    Column(
        Modifier
            .fillMaxWidth()
            .padding(vertical = 12.dp)
            .tonalSurface(RoundedRectangle(16.dp), fill = Palette.surface, border = Palette.border)
            .padding(horizontal = 18.dp, vertical = 20.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text(title, style = Type.subheadline.semibold, color = Palette.text)
        if (hint != null) Text(hint, style = Type.subheadline, color = Palette.secondary)
    }
}
