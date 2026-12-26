package live.renoa.app.chat

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.WorkStep
import live.renoa.app.agents.compactWorkMarks
import live.renoa.app.badge.Badge
import live.renoa.app.connect.BrandInline
import live.renoa.app.connect.BrandTile
import live.renoa.app.connect.SERVICE_MARKS
import live.renoa.app.connect.ServiceGlyph
import live.renoa.app.connect.resolveBrand
import live.renoa.design.BreathingDot
import live.renoa.design.DesignSheet
import live.renoa.design.Hairline
import live.renoa.design.ModalHeader
import live.renoa.design.Motion
import live.renoa.design.Palette
import live.renoa.design.ShimmerText
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.monospacedDigit
import live.renoa.design.semibold
import live.renoa.design.tonalSurface

/**
 * Clean side-by-side brand and capability icons (up to 4) representing the apps, capabilities, or
 * teammates an agent is touching — matching the desktop provenance strip (`trace.rs::icon_row`).
 * Recognized services render their authentic full-color brand mark; built-in tools render quiet
 * monochrome glyphs without heavy circular boxes.
 */
@Composable
internal fun BrandMarksRow(
    steps: List<WorkStep>,
    roster: List<AgentSummary>,
    modifier: Modifier = Modifier,
    markSize: Dp = 17.dp,
) {
    val marks = compactWorkMarks(steps, limit = 4)
    if (marks.isEmpty()) return
    Row(
        modifier.clearAndSetSemantics {},
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        for (step in marks) {
            WorkMark(step, roster, markSize, tile = false)
        }
    }
}

@Composable
internal fun WorkMark(
    step: WorkStep,
    roster: List<AgentSummary>,
    size: Dp = 17.dp,
    tile: Boolean = false,
) {
    val teammate =
        if (step.isAgent) {
            val key = step.service.removePrefix("agent:")
            roster.firstOrNull { it.id == key || it.name.equals(step.title, ignoreCase = true) }
        } else {
            null
        }
    if (teammate != null) {
        Badge(teammate, roster, size, label = "")
        return
    }
    val brand = resolveBrand(step.service, step.title, step.summary)
    if (brand != null) {
        if (tile) {
            BrandTile(
                brand = brand,
                size = size,
                borderColor = if (step.failed) Palette.attention else Palette.border,
            )
        } else {
            BrandInline(brand = brand, size = size, failed = step.failed)
        }
        return
    }
    val tint = if (step.failed) Palette.attention else Palette.secondary
    val service = SERVICE_MARKS.firstOrNull { it.name == step.service }
    val symbol = capabilitySymbol(step.service, step.title, step.isAgent)
    if (!tile) {
        Box(Modifier.size(size), contentAlignment = Alignment.Center) {
            when {
                service != null -> ServiceGlyph(service.path, tint, size = size * 0.88f)
                symbol != null -> Symbol(symbol, size = size * 0.88f, tint = tint)
                else ->
                    Text(
                        step.title.firstOrNull()?.uppercase() ?: "•",
                        style = Type.system(size.value * 0.62f, FontWeight.SemiBold),
                        color = tint,
                        maxLines = 1,
                    )
            }
        }
        return
    }
    val shape = RoundedRectangle((size.value * 0.24f).coerceIn(5f, 11f).dp)
    val fill = if (step.failed) Palette.attention.copy(alpha = 0.14f) else Palette.bubbleAgent
    val border = if (step.failed) Palette.attention.copy(alpha = 0.55f) else Palette.border
    Box(
        Modifier
            .size(size)
            .clip(shape)
            .background(fill)
            .border(0.75.dp, border, shape),
        contentAlignment = Alignment.Center,
    ) {
        when {
            service != null -> ServiceGlyph(service.path, if (step.failed) Palette.attention else Palette.text, size = size * 0.56f)
            symbol != null -> Symbol(symbol, size = size * 0.56f, tint = if (step.failed) Palette.attention else Palette.text)
            else ->
                Text(
                    step.title.firstOrNull()?.uppercase() ?: "•",
                    style = Type.system(size.value * 0.44f, FontWeight.SemiBold),
                    color = if (step.failed) Palette.attention else Palette.text,
                    maxLines = 1,
                )
        }
    }
}

/**
 * Borderless single-line kinetic live breath on the open page: overlapping monochrome brand marks
 * (or a quiet breathing dot) paired with a morphing shimmer status line. Zero boxes, zero timers.
 */
@Composable
internal fun LiveBreath(
    doing: String?,
    steps: List<WorkStep>,
    roster: List<AgentSummary>,
    modifier: Modifier = Modifier,
    style: TextStyle = Type.subheadline,
    onOpenActivity: (() -> Unit)? = null,
) {
    val label = liveStatusWords(doing, steps)
    val interactive = onOpenActivity != null && steps.isNotEmpty()
    Row(
        modifier
            .then(
                if (interactive) {
                    Modifier.clickable(role = Role.Button, onClickLabel = "Show activity") { onOpenActivity() }
                } else {
                    Modifier
                },
            ),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (steps.isNotEmpty()) {
            BrandMarksRow(steps, roster, markSize = 17.dp)
        } else {
            BreathingDot(Palette.clay, size = 7.dp, active = true)
        }
        AnimatedContent(
            targetState = label,
            modifier = Modifier.weight(1f, fill = false),
            transitionSpec = { fadeIn(Motion.morph()) togetherWith fadeOut(Motion.fade()) },
            label = "Live status",
        ) { current ->
            ShimmerText(
                text = current,
                style = style,
                baseColor = Palette.secondary,
                highlightColor = Palette.text,
                active = true,
            )
        }
        if (interactive) {
            Symbol("chevron.right", size = 11.dp, tint = Palette.tertiary)
        }
    }
}

/**
 * Quiet provenance line rendered above a settled agent reply when it touched apps, capabilities,
 * teammates, or emitted folded mid-run notes. Tapping opens [ActivitySheet].
 */
@Composable
internal fun ProvenanceLine(
    steps: List<WorkStep>,
    notesCount: Int,
    roster: List<AgentSummary>,
    onOpenActivity: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val caption = provenanceCaption(steps, notesCount)
    Row(
        modifier
            .clip(Capsule())
            .clickable(role = Role.Button, onClickLabel = "Show activity") { onOpenActivity() }
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        if (steps.isNotEmpty()) {
            BrandMarksRow(steps, roster, markSize = 16.dp)
        }
        Text(
            caption,
            style = Type.caption.medium,
            color = Palette.secondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Symbol("chevron.right", size = 10.dp, tint = Palette.tertiary)
    }
}

/**
 * Compact floating live island shown at the top of Agent Space when the user scrolls up to read
 * earlier history while the agent is still working. Tapping glides cleanly back to live work.
 */
@Composable
internal fun AdaptiveIsland(
    visible: Boolean,
    doing: String?,
    steps: List<WorkStep>,
    roster: List<AgentSummary>,
    onJump: () -> Unit,
    modifier: Modifier = Modifier,
) {
    AnimatedVisibility(
        visible = visible,
        modifier = modifier,
        enter = fadeIn(Motion.fade()) + slideInVertically(Motion.layout()) { -it / 2 },
        exit = fadeOut(Motion.fade()) + slideOutVertically(Motion.fade()) { -it / 2 },
    ) {
        val label = liveStatusWords(doing, steps)
        Row(
            Modifier
                .tonalSurface(shape = Capsule(), fill = Palette.surface, border = Palette.border, elevation = 6.dp)
                .clickable(role = Role.Button, onClickLabel = "Jump to live work", onClick = onJump)
                .padding(start = 10.dp, end = 12.dp, top = 7.dp, bottom = 7.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (steps.isNotEmpty()) {
                BrandMarksRow(steps, roster, markSize = 16.dp)
            } else {
                BreathingDot(Palette.clay, size = 7.dp, active = true)
            }
            ShimmerText(
                text = label,
                modifier = Modifier.weight(1f, fill = false),
                style = Type.footnote.medium,
                baseColor = Palette.secondary,
                highlightColor = Palette.text,
                active = true,
            )
            Symbol("arrow.down", size = 13.dp, tint = Palette.text)
        }
    }
}

/**
 * On-demand mercury bottom sheet revealing every source/teammate touched, concise descriptions,
 * step timings, snags, and any mid-run check-ins folded when the final reply settled.
 */
@Composable
internal fun ActivitySheet(
    open: Boolean,
    steps: List<WorkStep>,
    notes: List<String>,
    roster: List<AgentSummary>,
    onDismiss: () -> Unit,
) {
    DesignSheet(open, onDismiss, fitContent = true) {
        Column(Modifier.fillMaxWidth().background(Palette.background)) {
            ModalHeader("Activity")
            Column(
                Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp)
                    .padding(bottom = 28.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                if (steps.isNotEmpty()) {
                    Column(
                        Modifier
                            .fillMaxWidth()
                            .tonalSurface(
                                shape = com.kyant.shapes.RoundedRectangle(16.dp),
                                fill = Palette.surface,
                                border = Palette.border,
                            ),
                    ) {
                        steps.forEachIndexed { index, step ->
                            if (index > 0) Hairline(Modifier.padding(horizontal = 16.dp))
                            Row(
                                Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 16.dp, vertical = 13.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp),
                            ) {
                                WorkMark(step, roster, size = 30.dp, tile = true)
                                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                    Text(step.title, style = Type.subheadline.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Text(step.summary, style = Type.footnote, color = if (step.failed) Palette.attention else Palette.secondary, maxLines = 2, overflow = TextOverflow.Ellipsis)
                                }
                                Text(
                                    stepTiming(step),
                                    style = Type.caption.monospacedDigit,
                                    color = if (step.failed) Palette.attention else if (step.active) Palette.running else Palette.tertiary,
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                }
                if (notes.isNotEmpty()) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("Updates along the way", style = Type.caption.semibold, color = Palette.secondary, modifier = Modifier.padding(start = 2.dp))
                        Column(
                            Modifier
                                .fillMaxWidth()
                                .tonalSurface(
                                    shape = com.kyant.shapes.RoundedRectangle(16.dp),
                                    fill = Palette.surface,
                                    border = Palette.border,
                                ),
                        ) {
                            notes.forEachIndexed { index, note ->
                                if (index > 0) Hairline(Modifier.padding(horizontal = 16.dp))
                                Text(
                                    note,
                                    Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                                    style = Type.subheadline,
                                    color = Palette.textSoft,
                                )
                            }
                        }
                    }
                }
                if (steps.isEmpty() && notes.isEmpty()) {
                    Spacer(Modifier.size(8.dp))
                    Text("No steps recorded for this turn.", style = Type.subheadline, color = Palette.secondary)
                }
            }
        }
    }
}

internal fun liveStatusWords(doing: String?, steps: List<WorkStep>): String {
    val clean = doing?.trim()?.trimEnd('.', '…')?.takeIf { it.isNotEmpty() }
    if (clean != null) return "$clean…"
    val active = steps.lastOrNull { it.active } ?: steps.lastOrNull()
    val fallback = active?.summary?.trim()?.trimEnd('.', '…')?.takeIf { it.isNotEmpty() }
    return if (fallback != null) "$fallback…" else "Working…"
}

private fun provenanceCaption(steps: List<WorkStep>, notesCount: Int): String {
    val names = compactWorkMarks(steps, limit = 3).map { it.title }
    val sourcePart =
        when {
            names.isEmpty() -> null
            steps.size <= 3 -> names.joinToString(", ")
            else -> "${names.take(2).joinToString(", ")} +${steps.size - 2}"
        }
    val notePart =
        when (notesCount) {
            0 -> null
            1 -> "1 update"
            else -> "$notesCount updates"
        }
    return listOfNotNull(sourcePart, notePart).joinToString(" · ").ifEmpty { "Activity" }
}

private fun stepTiming(step: WorkStep): String {
    if (step.failed) return "Snag"
    val end = step.finishedAtMs ?: return "Now"
    val delta = (end - step.startedAtMs).coerceAtLeast(0L)
    return when {
        delta == 0L -> "Done"
        delta < 1_000L -> "${delta}ms"
        else -> "%.1fs".format(delta / 1_000f)
    }
}

private fun capabilitySymbol(service: String, title: String, isAgent: Boolean): String? {
    if (isAgent) return "hexagon.fill"
    val lower = "$service $title".lowercase()
    return when {
        service == "memory" || lower.contains("memory") || lower.contains("recall") -> "brain"
        service == "script" || lower.contains("shell") || lower.contains("bash") || lower.contains("command") -> "terminal"
        service == "web" || lower.contains("browse") || lower.contains("search") || lower.contains("fetch") -> "globe"
        service == "mail" || lower.contains("mail") || lower.contains("inbox") -> "envelope.fill"
        service == "calendar" || lower.contains("calendar") -> "calendar"
        service == "files" || lower.contains("file") || lower.contains("document") || lower.contains("note") -> "doc.text"
        service == "routine" || lower.contains("schedule") || lower.contains("follow") || lower.contains("timer") -> "clock"
        lower.contains("stock") || lower.contains("trade") || lower.contains("market") || lower.contains("portfolio") -> "chart.bar"
        lower.contains("library") || lower.contains("board") -> "books.vertical"
        lower.contains("notify") || lower.contains("alert") || lower.contains("remind") -> "bell"
        else -> "bolt"
    }
}
