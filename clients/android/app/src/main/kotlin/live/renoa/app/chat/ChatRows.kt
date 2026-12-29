// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// Adapted from Codync apps/android `ChatRows.kt` at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.app.chat

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.ChatMessage
import live.renoa.app.agents.ExchangeKind
import live.renoa.app.agents.Speaker
import live.renoa.app.agents.exchangeLabel
import live.renoa.app.library.InlineLibraryCards
import live.renoa.app.theme.LocalReducedMotion
import live.renoa.app.theme.RenoaShapes
import live.renoa.design.MenuItem
import live.renoa.design.Motion
import live.renoa.design.Palette
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.bold
import live.renoa.design.contextActions
import live.renoa.design.medium

@Composable
internal fun Rise(animate: Boolean, content: @Composable () -> Unit) {
    val reduced = LocalReducedMotion.current
    val progress = remember { Animatable(if (animate && !reduced) 0f else 1f) }
    LaunchedEffect(Unit) { if (progress.value < 1f) progress.animateTo(1f, Motion.conversation()) }
    Box(Modifier.graphicsLayer { alpha = progress.value; translationY = (1f - progress.value) * 12.dp.toPx() }) { content() }
}

@Composable
internal fun MessageRow(
    message: ChatMessage,
    agentName: String,
    roster: List<AgentSummary>,
    streaming: Boolean,
    parses: ParsedReplies,
    onRetry: (String) -> Unit,
    onDiscard: (String) -> Unit,
    onOpenActivity: (ChatMessage) -> Unit = {},
    onOpenBoard: (String) -> Unit = {},
) {
    val app = LocalContext.current
    val focus = LocalFocusManager.current
    when (message.speaker) {
        Speaker.Owner ->
            Column(
                Modifier.fillMaxWidth().padding(start = 52.dp, end = 16.dp),
                horizontalAlignment = Alignment.End,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                if (message.notSent) {
                    Column(
                        Modifier.clickable(role = Role.Button, onClickLabel = "Retry") { onRetry(message.id) },
                        horizontalAlignment = Alignment.End,
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        if (message.attachments.isNotEmpty()) SentFiles(message.attachments)
                        if (message.text.isNotBlank()) OwnerPillText(message.text)
                        Text("Didn't send · Tap to retry", style = Type.caption2.bold, color = Palette.danger)
                    }
                    Box(
                        Modifier.heightIn(min = 48.dp).clickable(role = Role.Button) { onDiscard(message.id) }.padding(horizontal = 4.dp),
                        contentAlignment = Alignment.Center,
                    ) { Text("Delete", style = Type.footnote, color = Palette.secondary) }
                } else {
                    if (message.attachments.isNotEmpty()) SentFiles(message.attachments)
                    if (message.text.isNotBlank()) {
                        Box(
                            Modifier
                                .clip(RoundedRectangle(RenoaShapes.Bubble))
                                .contextActions(
                                    mergeSemantics = false,
                                    onClick = { focus.clearFocus() },
                                    preview = { SelectionContainer { OwnerPillText(message.text) } },
                                ) {
                                    listOf(
                                        MenuItem("Copy", icon = "square.on.square") {
                                            copyMessage(app.getSystemService(ClipboardManager::class.java), message.text)
                                        },
                                    )
                                },
                        ) { OwnerPillText(message.text) }
                    }
                }
            }
        Speaker.Event ->
            Text(
                message.text,
                Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 2.dp),
                style = Type.footnote,
                color = Palette.tertiary,
                textAlign = TextAlign.Center,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        Speaker.OtherAgent ->
            AgentExchangeRow(message, agentName, parses)
        // Full-bleed editorial prose directly on the warm Paper / Graphite canvas — zero chatbot boxes.
        Speaker.Agent -> {
            if (message.progressNote) {
                Text(
                    message.text,
                    Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 2.dp),
                    style = Type.footnote,
                    color = Palette.secondary,
                )
                return
            }
            val diagrams = remember { ReplyDiagrams() }
            val hasProvenance = !streaming && (message.steps.isNotEmpty() || message.notes.isNotEmpty())
            val prosePadding = Modifier.fillMaxWidth().padding(horizontal = 20.dp)
            Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                if (hasProvenance) {
                    ProvenanceLine(
                        steps = message.steps,
                        notesCount = message.notes.size,
                        roster = roster,
                        onOpenActivity = { onOpenActivity(message) },
                        modifier = Modifier.padding(horizontal = 20.dp),
                    )
                }
                if (streaming) {
                    ArrivingReply(message.text, prosePadding, diagrams)
                } else {
                    val parsed = parses.of(message.id, message.text)
                    Box(
                        Modifier
                            .fillMaxWidth()
                            .contextActions(
                                mergeSemantics = false,
                                onClick = { focus.clearFocus() },
                                preview = {
                                    SelectionContainer {
                                        Box(Modifier.background(Palette.background).padding(vertical = 8.dp)) {
                                            Reply(message.text, parsed, prosePadding, diagrams)
                                        }
                                    }
                                },
                            ) {
                                listOfNotNull(
                                    MenuItem("Copy", icon = "square.on.square") {
                                        copyMessage(app.getSystemService(ClipboardManager::class.java), message.text)
                                    },
                                    if (hasProvenance) {
                                        MenuItem("Show activity", icon = "list.bullet") { onOpenActivity(message) }
                                    } else {
                                        null
                                    },
                                )
                            },
                    ) {
                        Reply(message.text, parsed, prosePadding, diagrams)
                    }
                    if (message.libraryUpdates.isNotEmpty()) {
                        InlineLibraryCards(
                            updates = message.libraryUpdates,
                            onOpenBoard = onOpenBoard,
                            modifier = Modifier.padding(horizontal = 20.dp, vertical = 4.dp),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun OwnerPillText(text: String) {
    val shape = RoundedRectangle(RenoaShapes.Bubble)
    Text(
        text,
        Modifier
            .widthIn(max = 304.dp)
            .clip(shape)
            .background(Palette.bubbleUser)
            .border(1.dp, Palette.border, shape)
            .padding(horizontal = 15.dp, vertical = 10.dp),
        style = Type.body,
        color = Palette.text,
    )
}

@Composable
private fun AgentExchangeRow(message: ChatMessage, agentName: String, parses: ParsedReplies) {
    val exchange = message.exchange
    val label = exchange?.let { exchangeLabel(it, agentName) } ?: message.from.orEmpty()
    val hasThread = message.text.isNotBlank() || exchange?.replies?.isNotEmpty() == true
    val failed = exchange?.kind == ExchangeKind.Failed
    var expanded by rememberSaveable(message.id) { mutableStateOf(false) }
    val tint = if (failed) Palette.danger else Palette.secondary
    val pillModifier =
        Modifier
            .clip(Capsule())
            .background(Palette.surface)
            .border(1.dp, if (failed) Palette.danger.copy(alpha = 0.35f) else Palette.border, Capsule())
            .then(
                if (hasThread) {
                    Modifier.clickable(role = Role.Button, onClickLabel = if (expanded) "Collapse" else "Expand") {
                        expanded = !expanded
                    }
                } else {
                    Modifier
                },
            )
            .padding(horizontal = 12.dp, vertical = 6.dp)
    val cleanSelf = agentName.trim().ifEmpty { "Agent" }
    val openingSender =
        when (exchange?.kind) {
            ExchangeKind.Sent -> cleanSelf
            ExchangeKind.Received, ExchangeKind.Replied, ExchangeKind.Failed -> exchange.peer
            null -> message.from.orEmpty()
        }

    Column(
        Modifier.fillMaxWidth().padding(horizontal = 20.dp).animateContentSize(),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            pillModifier,
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text(
                label,
                style = Type.footnote.medium,
                color = tint,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (hasThread) {
                Symbol(if (expanded) "chevron.down" else "chevron.right", size = 11.dp, tint = Palette.tertiary)
            }
        }
        if (expanded && hasThread) {
            Column(
                Modifier
                    .fillMaxWidth()
                    .clip(RoundedRectangle(14.dp))
                    .background(Palette.surface)
                    .border(1.dp, Palette.border, RoundedRectangle(14.dp))
                    .padding(horizontal = 14.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (message.text.isNotBlank()) {
                    ExchangeTurnBlock(
                        id = "${message.id}-open",
                        sender = openingSender,
                        text = message.text,
                        failed = failed,
                        parses = parses,
                    )
                }
                exchange?.replies?.forEachIndexed { index, turn ->
                    ExchangeTurnBlock(
                        id = "${message.id}-reply-$index",
                        sender = cleanSelf,
                        text = turn.text,
                        failed = turn.failed,
                        parses = parses,
                    )
                }
            }
        }
    }
}

@Composable
private fun ExchangeTurnBlock(
    id: String,
    sender: String,
    text: String,
    failed: Boolean,
    parses: ParsedReplies,
) {
    Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
        Text(
            sender,
            style = Type.caption2.bold,
            color = if (failed) Palette.danger else Palette.secondary,
        )
        if (failed) {
            Text(text, style = Type.subheadline, color = Palette.danger)
        } else {
            SelectionContainer {
                Reply(text, parses.of(id, text), Modifier.fillMaxWidth())
            }
        }
    }
}

private fun copyMessage(clipboard: ClipboardManager?, text: String) {
    clipboard?.setPrimaryClip(ClipData.newPlainText("Message", text))
}
