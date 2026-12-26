package live.renoa.app.library

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.hostAgentId
import live.renoa.app.badge.Badge
import live.renoa.app.chat.LocalLibraryLinks
import live.renoa.app.theme.RenoaShapes
import live.renoa.app.visuals.visualCobalt
import live.renoa.design.Hairline
import live.renoa.design.Palette
import live.renoa.design.PullToRefresh
import live.renoa.design.SecondaryButton
import live.renoa.design.Symbol
import live.renoa.design.ThinkingOrb
import live.renoa.design.ThinkingOrbState
import live.renoa.design.Type
import live.renoa.design.bold
import live.renoa.design.medium
import live.renoa.design.rememberPress
import live.renoa.design.semibold
import live.renoa.design.tonalSurface

/** Top-level Library tab listing durable living boards and research briefs. */
@Composable
fun LibraryTab(
    viewModel: LibraryListViewModel,
    onOpenBoard: (String) -> Unit,
) {
    val state by viewModel.state.collectAsState()
    val filtered =
        remember(state.items, state.query) {
            val q = state.query.trim().lowercase()
            val all = state.items.orEmpty()
            if (q.isEmpty()) all
            else all.filter { it.title.lowercase().contains(q) || it.subtitle.lowercase().contains(q) || it.slug.contains(q) }
        }
    val active = remember(filtered) { filtered.filterNot { it.archived } }
    val archived = remember(filtered) { filtered.filter { it.archived } }

    Column(Modifier.fillMaxSize().background(Palette.background).statusBarsPadding()) {
        Row(
            Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 4.dp).padding(horizontal = 16.dp).height(44.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Library", Modifier.weight(1f).semantics { heading() }, style = Type.title2.bold, color = Palette.text)
            if (active.isNotEmpty()) {
                Text("${active.size}", style = Type.footnote.medium, color = Palette.secondary)
            }
        }
        SearchBar(state.query, viewModel::onQuery, Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
        PullToRefresh({ viewModel.refresh() }, Modifier.weight(1f).fillMaxWidth(), indicatorTop = 8.dp) {
            LazyColumn(
                Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                when {
                    state.unread ->
                        item(key = "unread") {
                            Column(Modifier.padding(vertical = 24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                Text("Library couldn't be reached right now.", style = Type.body, color = Palette.secondary)
                                SecondaryButton("Try again", action = viewModel::refresh)
                            }
                        }
                    state.items == null ->
                        item(key = "loading") {
                            Row(
                                Modifier.fillMaxWidth().padding(vertical = 40.dp),
                                horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                ThinkingOrb(state = ThinkingOrbState.Connecting, size = 18.dp, color = Palette.secondary)
                                Text("Loading Library…", style = Type.subheadline, color = Palette.secondary)
                            }
                        }
                    active.isEmpty() && archived.isEmpty() ->
                        item(key = "empty") {
                            Text(
                                if (state.query.isBlank()) "No boards yet. Ask an agent to create a brief, checklist, or tracker and it will live here."
                                else "No boards match \"${state.query.trim()}\".",
                                Modifier.padding(vertical = 32.dp, horizontal = 4.dp),
                                style = Type.body,
                                color = Palette.secondary,
                            )
                        }
                    else -> {
                        items(active, key = { it.slug }) { summary ->
                            BoardSummaryCard(summary, state.roster) { onOpenBoard(summary.slug) }
                        }
                        if (archived.isNotEmpty()) {
                            item(key = "archived-toggle") {
                                Row(
                                    Modifier
                                        .fillMaxWidth()
                                        .clip(RoundedRectangle(10.dp))
                                        .clickable(role = Role.Button, onClick = viewModel::toggleArchived)
                                        .padding(vertical = 8.dp, horizontal = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Symbol(if (state.showArchived) "chevron.down" else "chevron.right", size = 12.dp, tint = Palette.secondary)
                                    Text("Archived (${archived.size})", style = Type.footnote.medium, color = Palette.secondary)
                                }
                            }
                            if (state.showArchived) {
                                items(archived, key = { "arch-${it.slug}" }) { summary ->
                                    BoardSummaryCard(summary, state.roster) { onOpenBoard(summary.slug) }
                                }
                            }
                        }
                        if (state.nextCursor != null) {
                            item(key = "more") {
                                Box(Modifier.fillMaxWidth().padding(top = 4.dp), contentAlignment = Alignment.Center) {
                                    SecondaryButton(if (state.loadingMore) "Loading…" else "Load more", enabled = !state.loadingMore, action = viewModel::loadMore)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SearchBar(query: String, onQuery: (String) -> Unit, modifier: Modifier = Modifier) {
    Row(
        modifier
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(12.dp), fill = Palette.surface, border = Palette.border)
            .padding(horizontal = 12.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Symbol("magnifyingglass", size = 15.dp, tint = Palette.tertiary)
        BasicTextField(
            value = query,
            onValueChange = onQuery,
            singleLine = true,
            textStyle = Type.subheadline.copy(color = Palette.text),
            cursorBrush = SolidColor(Palette.clay),
            modifier = Modifier.weight(1f),
            decorationBox = { inner ->
                Box {
                    if (query.isEmpty()) Text("Filter boards…", style = Type.subheadline, color = Palette.tertiary)
                    inner()
                }
            },
        )
        if (query.isNotEmpty()) {
            Symbol("xmark.circle.fill", Modifier.clickable { onQuery("") }, size = 15.dp, tint = Palette.tertiary)
        }
    }
}

@Composable
private fun BoardSummaryCard(summary: LibrarySummary, roster: List<AgentSummary>, onClick: () -> Unit) {
    val (source, pressed) = rememberPress()
    val author =
        remember(summary.agentId, roster) {
            summary.agentId?.let { id -> roster.firstOrNull { it.id == id || hostAgentId(it.id)?.toString() == id } }
        }
    Column(
        Modifier
            .fillMaxWidth()
            .tonalSurface(RoundedRectangle(16.dp), fill = Palette.surface, border = Palette.border, pressed = pressed)
            .clickable(source, null, role = Role.Button, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            if (summary.pinned) Symbol("pin.fill", size = 12.dp, tint = Palette.attention)
            Text(summary.title, Modifier.weight(1f), style = Type.body.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Box(Modifier.clip(Capsule()).background(Palette.bubbleAgent).padding(horizontal = 8.dp, vertical = 2.dp)) {
                Text(summary.kind.label, style = Type.caption2.medium, color = Palette.secondary)
            }
        }
        if (summary.subtitle.isNotBlank()) {
            Text(summary.subtitle, style = Type.subheadline, color = Palette.secondary, maxLines = 2, overflow = TextOverflow.Ellipsis)
        }
        val attribution =
            if (summary.updatedBy == UpdatedBy.Owner) {
                summary.updatedBy.label
            } else {
                author?.name?.let { "Updated by $it" } ?: summary.updatedBy.label
            }
        val meta =
            listOfNotNull(
                attribution,
                if (summary.blockCount == 1) "1 section" else if (summary.blockCount > 1) "${summary.blockCount} sections" else null,
            ).joinToString(" · ")
        Text(meta, style = Type.caption, color = Palette.tertiary, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** Full-screen pushed detail view for one Library board (`Route.LibraryBoard(slug)`). */
@Composable
fun LibraryBoardScreen(
    viewModel: LibraryBoardViewModel,
    onBack: () -> Unit,
    onOpenBoard: (String) -> Unit,
    onOpenChat: (String) -> Unit,
) {
    val state by viewModel.state.collectAsState()
    val listState = rememberLazyListState()
    val showCompactTitle by remember { derivedStateOf { listState.firstVisibleItemIndex > 0 } }
    LaunchedEffect(state.deleted) { if (state.deleted) onBack() }

    CompositionLocalProvider(LocalLibraryLinks provides onOpenBoard) {
        Column(Modifier.fillMaxSize().background(Palette.background).imePadding().navigationBarsPadding()) {
            BoardHeader(
                board = state.board,
                showTitle = showCompactTitle,
                confirmDelete = state.confirmDeleteRevision != null,
                onBack = onBack,
                onPin = { state.board?.let { viewModel.setPinned(!it.pinned) } },
                onArchive = { state.board?.let { viewModel.setArchived(!it.archived) } },
                onDelete = viewModel::requestDelete,
                onCancelDelete = viewModel::cancelDelete,
            )
            Hairline()
            Box(Modifier.weight(1f).fillMaxWidth()) {
                when {
                    state.loading && state.board == null ->
                        Row(
                            Modifier.fillMaxSize(),
                            horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            ThinkingOrb(state = ThinkingOrbState.Connecting, size = 18.dp, color = Palette.secondary)
                            Text("Opening board…", style = Type.subheadline, color = Palette.secondary)
                        }
                    state.board == null ->
                        Column(Modifier.padding(24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            Text(state.notice ?: "Couldn't load this board.", style = Type.body, color = Palette.secondary)
                            if (!state.missing) SecondaryButton("Try again", action = viewModel::load)
                        }
                    else -> {
                        val board = state.board!!
                        val byLine =
                            if (board.updatedBy == UpdatedBy.Owner) {
                                board.updatedBy.label
                            } else {
                                state.targetAgent?.name?.let { "Updated by $it" } ?: board.updatedBy.label
                            }
                        LazyColumn(
                            Modifier.fillMaxSize(),
                            state = listState,
                            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
                            verticalArrangement = Arrangement.spacedBy(14.dp),
                        ) {
                            item(key = "header-meta") {
                                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                    Text(board.title, style = Type.title2.bold, color = Palette.text)
                                    if (board.subtitle.isNotBlank()) {
                                        Text(board.subtitle, style = Type.subheadline, color = Palette.secondary)
                                    }
                                    Text("${board.kind.label} · $byLine", style = Type.caption, color = Palette.tertiary)
                                }
                            }
                            state.notice?.let { notice ->
                                item(key = "notice") {
                                    Text(notice, style = Type.footnote, color = Palette.attention)
                                }
                            }
                            items(board.blocks.withIndex().toList(), key = { (i, b) -> "${b.id}-$i" }) { (_, block) ->
                                LibraryBlockView(
                                    block = block,
                                    drafts = state.drafts,
                                    linked = state.link == live.renoa.app.agents.Link.Connected,
                                    onDraftChange = viewModel::onDraftChange,
                                    onToggleItem = viewModel::toggleItem,
                                    onAddItem = viewModel::addItem,
                                    onRemoveItem = viewModel::removeItem,
                                    onClearChecked = viewModel::clearChecked,
                                )
                            }
                        }
                    }
                }
            }
            val target = state.targetAgent
            if (state.board != null && target != null) {
                Hairline()
                BoardAskBar(
                    agent = target,
                    roster = state.roster,
                    draft = state.askDraft,
                    enabled = state.link == live.renoa.app.agents.Link.Connected && !state.sendingAsk,
                    onDraft = viewModel::onAskDraftChange,
                    onSend = { viewModel.sendFollowUp(onOpenChat) },
                )
            }
        }
    }
}

@Composable
private fun BoardHeader(
    board: LibraryItem?,
    showTitle: Boolean,
    confirmDelete: Boolean,
    onBack: () -> Unit,
    onPin: () -> Unit,
    onArchive: () -> Unit,
    onDelete: () -> Unit,
    onCancelDelete: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().background(Palette.background).statusBarsPadding().padding(horizontal = 12.dp, vertical = 6.dp).height(44.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        val (backSrc, backPressed) = rememberPress()
        Box(
            Modifier
                .minimumInteractiveComponentSize()
                .size(38.dp)
                .tonalSurface(Capsule(), fill = Palette.surface, border = Palette.border, pressed = backPressed)
                .clickable(backSrc, null, role = Role.Button, onClick = onBack)
                .semantics { contentDescription = "Back" },
            contentAlignment = Alignment.Center,
        ) { Symbol("chevron.left", size = 22.dp, tint = Palette.text) }
        Text(
            if (showTitle) board?.title.orEmpty() else "",
            Modifier.weight(1f).padding(horizontal = 6.dp),
            style = Type.subheadline.semibold,
            color = Palette.text,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (board != null) {
            if (confirmDelete) {
                Text("Cancel", Modifier.clip(Capsule()).clickable(onClick = onCancelDelete).padding(horizontal = 8.dp, vertical = 6.dp), style = Type.caption.medium, color = Palette.secondary)
                Text("Confirm delete", Modifier.clip(Capsule()).background(Palette.danger).clickable(onClick = onDelete).padding(horizontal = 10.dp, vertical = 6.dp), style = Type.caption.semibold, color = androidx.compose.ui.graphics.Color.White)
            } else {
                SmallActionIcon(if (board.pinned) "pin.fill" else "pin", if (board.pinned) "Unpin" else "Pin", if (board.pinned) Palette.attention else Palette.secondary, onPin)
                SmallActionIcon("tray", if (board.archived) "Restore" else "Archive", Palette.secondary, onArchive)
                SmallActionIcon("trash", "Delete board", Palette.secondary, onDelete)
            }
        }
    }
}

@Composable
private fun SmallActionIcon(symbol: String, label: String, tint: androidx.compose.ui.graphics.Color, onClick: () -> Unit) {
    Box(
        Modifier
            .size(34.dp)
            .clip(Capsule())
            .clickable(role = Role.Button, onClickLabel = label, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { Symbol(symbol, size = 16.dp, tint = tint) }
}

@Composable
private fun BoardAskBar(
    agent: AgentSummary,
    roster: List<AgentSummary>,
    draft: String,
    enabled: Boolean,
    onDraft: (String) -> Unit,
    onSend: () -> Unit,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = 14.dp, vertical = 10.dp)
            .tonalSurface(RoundedRectangle(RenoaShapes.Composer), fill = Palette.surface, border = Palette.border)
            .padding(start = 10.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Badge(agent, roster, 24.dp, label = "")
        BasicTextField(
            value = draft,
            onValueChange = onDraft,
            maxLines = 4,
            textStyle = Type.subheadline.copy(color = Palette.text),
            cursorBrush = SolidColor(Palette.clay),
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Send),
            keyboardActions = KeyboardActions(onSend = { if (enabled && draft.isNotBlank()) onSend() }),
            modifier = Modifier.weight(1f).padding(vertical = 6.dp),
            decorationBox = { inner ->
                Box {
                    if (draft.isEmpty()) Text("Ask ${agent.name} to update this board…", style = Type.subheadline, color = Palette.tertiary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    inner()
                }
            },
        )
        val canSend = enabled && draft.isNotBlank()
        Box(
            Modifier
                .size(32.dp)
                .clip(Capsule())
                .background(if (canSend) Palette.accentFill else Palette.accentDim)
                .clickable(enabled = canSend, role = Role.Button, onClickLabel = "Send", onClick = onSend),
            contentAlignment = Alignment.Center,
        ) { Symbol("arrow.up", size = 17.dp, tint = if (canSend) Palette.onAccent else Palette.tertiary) }
    }
}

/** Compact clickable inline Library card rendered under an agent reply in chat. */
@Composable
fun InlineLibraryCards(
    updates: List<LibraryToolEvent>,
    onOpenBoard: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (updates.isEmpty()) return
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        for (ev in updates) {
            val clickableMod =
                if (!ev.isDeleted) {
                    Modifier.clickable(role = Role.Button, onClickLabel = "Open ${ev.displayTitle}") { onOpenBoard(ev.slug) }
                } else {
                    Modifier
                }
            Row(
                Modifier
                    .fillMaxWidth()
                    .tonalSurface(RoundedRectangle(12.dp), fill = Palette.surface, border = Palette.border)
                    .then(clickableMod)
                    .padding(horizontal = 12.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(9.dp),
            ) {
                Symbol("books.vertical", size = 15.dp, tint = if (ev.isDeleted) Palette.secondary else visualCobalt())
                Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(ev.headline(), style = Type.footnote.medium, color = if (ev.isDeleted) Palette.secondary else Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    ev.detail()?.let { detail ->
                        Text("· $detail", style = Type.caption, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
                if (!ev.isDeleted) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                        Text("Open", style = Type.caption.medium, color = Palette.secondary)
                        Symbol("arrow.right", size = 12.dp, tint = Palette.secondary)
                    }
                }
            }
        }
    }
}
