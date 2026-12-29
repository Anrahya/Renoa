// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// The header, conversation list, jump button and composer are adapted from Codync
// apps/android `ChatScreen.kt`, `ConversationList.kt` and `MessageComposer.kt`
// at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.app.chat

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import kotlinx.coroutines.launch
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.ChatMessage
import live.renoa.app.agents.Link
import live.renoa.app.agents.Speaker
import live.renoa.app.agents.normalizeNoteLine
import live.renoa.app.agents.StreamingReply
import live.renoa.app.agents.WorkStep
import live.renoa.app.badge.Badge
import live.renoa.app.badge.describe
import live.renoa.app.dictation.DictationStatusLine
import live.renoa.app.signin.LocalServerOrigin
import live.renoa.app.theme.LocalReducedMotion
import live.renoa.app.ui.AskCard
import live.renoa.app.ui.LinkLine
import live.renoa.app.visuals.LocalVisualActions
import live.renoa.app.visuals.VisualActions
import live.renoa.design.Hairline
import live.renoa.design.IconButton
import live.renoa.design.Motion
import live.renoa.design.Palette
import live.renoa.design.PullToRefresh
import live.renoa.design.Spinner
import live.renoa.design.Symbol
import live.renoa.design.ThinkingOrb
import live.renoa.design.ThinkingOrbState
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.plainButton
import live.renoa.design.rememberPress
import live.renoa.design.semibold
import live.renoa.design.tonalSurface
import kotlin.uuid.Uuid

/** Which turn's activity is open in the on-demand [ActivitySheet], if any. */
private sealed interface ActivityView {
    data object Live : ActivityView

    data class Settled(val steps: List<WorkStep>, val notes: List<String>) : ActivityView
}

@Composable
fun ChatScreen(
    viewModel: ChatViewModel,
    onBack: () -> Unit,
    onOpenProfile: (String) -> Unit,
    onRefresh: () -> Unit = {},
    onOpenBoard: (String) -> Unit = {},
) {
    val state by viewModel.state.collectAsState()
    val agent = state.agent
    val list = rememberLazyListState()
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val send = { steer: Boolean, hideKeyboard: Boolean ->
        if (state.action == ComposerAction.Send) {
            viewModel.send(steer)
            if (hideKeyboard) {
                keyboard?.hide()
                focus.clearFocus()
            }
        }
    }
    // Messages already here when the chat first loads show whole; only later ones rise, and only once.
    val old = remember(state.loaded) { if (state.loaded) (state.messages.map { it.id } + listOfNotNull(state.streaming?.id)).toHashSet() else emptySet() }
    val risen = remember { mutableSetOf<String>() }
    val parses = remember { ParsedReplies() }
    LaunchedEffect(state.messages.size) { viewModel.seen() }
    QuickWifi()

    val serverOrigin = LocalServerOrigin.current
    var preview by remember { mutableStateOf<PreviewArtifact?>(null) }
    val currentPreview =
        preview?.let { shown ->
            when (shown) {
                is PreviewArtifact.LiveApp -> state.hostApps.firstOrNull { it.name == shown.app.name }?.let { PreviewArtifact.LiveApp(it) } ?: shown
                is PreviewArtifact.Site -> state.hostSites.firstOrNull { it.name == shown.site.name }?.let { PreviewArtifact.Site(it) } ?: shown
                is PreviewArtifact.Shared -> shown
            }
        }
    val openFile = remember { { share: Uuid -> preview = PreviewArtifact.Shared(share) } }
    val artifactLinks = remember(state.hostSites, state.hostApps) {
        ArtifactLinks(state.hostSites, state.hostApps, open = { preview = it })
    }
    var activityView by remember { mutableStateOf<ActivityView?>(null) }
    LaunchedEffect(state.loaded, state.link, state.messages.size) {
        if (state.link == Link.Connected) viewModel.refreshHostArtifacts()
    }
    LaunchedEffect(state.hostSites, preview) {
        val shown = preview
        if (shown is PreviewArtifact.Site && state.hostSites.none { it.name == shown.site.name }) {
            preview = null
        }
    }

    val visualActions =
        remember(viewModel) {
            VisualActions(send = viewModel::sendAction, edit = viewModel::composeAction)
        }

    Box(Modifier.fillMaxSize().background(Palette.background)) {
        CompositionLocalProvider(
            LocalSharedFiles provides openFile,
            LocalLibraryLinks provides onOpenBoard,
            LocalArtifacts provides artifactLinks,
            LocalVisualActions provides visualActions,
        ) {
            Column(
                Modifier
                    .fillMaxSize()
                    .background(Palette.background)
                    .imePadding()
                    .navigationBarsPadding()
                    .then(if (preview != null) Modifier.clearAndSetSemantics {} else Modifier),
            ) {
                Header(agent, state.main, state.link, state.working, state.streaming != null, onBack, onOpenProfile)
                Hairline()
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    when {
                        !state.loaded ->
                            Row(
                                Modifier.fillMaxSize(),
                                horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                ThinkingOrb(state = ThinkingOrbState.Connecting, size = 18.dp, color = Palette.secondary)
                                Text(OPENING, style = Type.subheadline, color = Palette.secondary)
                            }
                        state.empty ->
                            Box(Modifier.fillMaxSize().verticalScroll(rememberScrollState()), contentAlignment = Alignment.Center) {
                                ChatStart(state, onStarter = viewModel::onDraft, Modifier.padding(vertical = 24.dp))
                            }
                        else ->
                            Messages(
                                agent = agent,
                                roster = state.roster,
                                messages = state.messages,
                                streaming = state.streaming,
                                liveSteps = state.liveSteps,
                                stableKeys = state.stableKeys,
                                working = state.working,
                                list = list,
                                old = old,
                                risen = risen,
                                parses = parses,
                                onRetry = viewModel::retry,
                                onDiscard = viewModel::discard,
                                onRefresh = onRefresh,
                                onOpenLiveActivity = { activityView = ActivityView.Live },
                                onOpenMessageActivity = { msg -> activityView = ActivityView.Settled(msg.steps, msg.notes) },
                                onOpenBoard = onOpenBoard,
                            )
                    }
                }
                Column(Modifier.fillMaxWidth().background(Palette.background)) {
                    LinkLine(state.link, Modifier.padding(start = 20.dp, top = 6.dp, bottom = 4.dp))
                    state.notice?.let {
                        Text(it, Modifier.padding(start = 20.dp, end = 20.dp, top = 4.dp, bottom = 4.dp), style = Type.footnote, color = Palette.danger)
                    }
                    state.ask?.let { AskCard(it, onAnswer = viewModel::answer, Modifier.padding(horizontal = 16.dp, vertical = 6.dp)) }
                    if (state.dictation.active && state.notice == null) {
                        DictationStatusLine(state.dictation)
                    }
                    Composer(state, agent?.name.orEmpty(), viewModel, send)
                }
            }
        }
        val activeSteps =
            when (val view = activityView) {
                ActivityView.Live -> state.liveSteps
                is ActivityView.Settled -> view.steps
                null -> emptyList()
            }
        val activeNotes = (activityView as? ActivityView.Settled)?.notes.orEmpty()
        ActivitySheet(
            open = activityView != null,
            steps = activeSteps,
            notes = activeNotes,
            roster = state.roster,
            onDismiss = { activityView = null },
        )
        currentPreview?.let { artifact ->
            BackHandler { preview = null }
            ArtifactPreviewSheet(
                artifact = artifact,
                origin = serverOrigin,
                from = agent?.name ?: "your agent",
                linkTo = viewModel::linkTo,
                onClose = { preview = null },
                onStopApp = viewModel::stopLiveApp,
                onUnpublishSite = viewModel::unpublishSite,
            )
        }
    }
}

/** Tactile top bar: clean back button, centered agent identity (opens profile), and quiet status line. */
@Composable
private fun Header(
    agent: AgentSummary?,
    main: Boolean,
    link: Link,
    working: Boolean,
    speaking: Boolean,
    onBack: () -> Unit,
    onOpenProfile: (String) -> Unit,
) {
    Box(Modifier.fillMaxWidth().background(Palette.background).statusBarsPadding().padding(horizontal = 12.dp, vertical = 4.dp).height(48.dp)) {
        val (source, pressed) = rememberPress()
        Box(
            Modifier
                .align(Alignment.CenterStart)
                .minimumInteractiveComponentSize()
                .size(40.dp)
                .tonalSurface(Capsule(), fill = Palette.surface, border = Palette.border, pressed = pressed)
                .clickable(source, null, role = Role.Button, onClick = onBack)
                .semantics { contentDescription = "Back" },
            contentAlignment = Alignment.Center,
        ) { Symbol("chevron.left", size = 24.dp, tint = Palette.text) }
        if (agent != null) {
            Column(
                Modifier.align(Alignment.Center).padding(horizontal = 56.dp).plainButton { onOpenProfile(agent.id) },
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Badge(agent.name, agent.state, 22.dp, primary = main, look = agent.look, label = "")
                    Text(agent.name, style = Type.subheadline.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (main) Symbol("star.fill", size = 11.dp, tint = Palette.attention)
                }
                HeaderSubtitle(agent, link, working, speaking)
            }
        }
    }
}

@Composable
private fun HeaderSubtitle(agent: AgentSummary, link: Link, working: Boolean, speaking: Boolean) {
    when (link) {
        Link.Connecting ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                Box(Modifier.width(10.dp), contentAlignment = Alignment.Center) { Spinner(size = 8.dp) }
                Text("Connecting", style = Type.system(10f).medium, color = Palette.secondary, maxLines = 1)
            }
        Link.Lost ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                Symbol("wifi.slash", size = 11.dp, tint = Palette.secondary)
                Text("Reconnecting", style = Type.system(10f).medium, color = Palette.secondary, maxLines = 1)
            }
        Link.Connected, Link.SignedOut ->
            Text(
                when {
                    speaking -> "Speaking"
                    working -> "Working"
                    else -> agent.state.describe().replaceFirstChar { it.uppercase() }
                },
                style = Type.system(10f).medium,
                color = if (speaking) Palette.clay else if (working) Palette.running else Palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
    }
}

/** The newest item, at the bottom: an animated scroll there, or a jump with reduced motion. */
private suspend fun LazyListState.toNewest(reduced: Boolean) = if (reduced) scrollToItem(0) else animateScrollToItem(0)

/** What the chat says until it has been read, as while Renoa cannot be reached. */
internal const val OPENING = "Connecting to Renoa…"

/** The key of the live breath row while the agent works. */
private const val WORKING = "working"

/**
 * The Living Page: newest at the bottom, full-bleed editorial replies, borderless [LiveBreath]
 * inline while watching at the bottom, gliding smoothly into [AdaptiveIsland] at top when the
 * user scrolls up to read history.
 */
@Composable
private fun Messages(
    agent: AgentSummary?,
    roster: List<AgentSummary>,
    messages: List<ChatMessage>,
    streaming: StreamingReply?,
    liveSteps: List<WorkStep>,
    stableKeys: Map<String, String>,
    working: Boolean,
    list: LazyListState,
    old: Set<String>,
    risen: MutableSet<String>,
    parses: ParsedReplies,
    onRetry: (String) -> Unit,
    onDiscard: (String) -> Unit,
    onRefresh: () -> Unit,
    onOpenLiveActivity: () -> Unit,
    onOpenMessageActivity: (ChatMessage) -> Unit,
    onOpenBoard: (String) -> Unit,
) {
    val reduced = LocalReducedMotion.current
    val scope = rememberCoroutineScope()
    val focus = LocalFocusManager.current
    val showsWorking = agent != null && working && streaming == null
    val visibleMessages = remember(messages) { messages.filterNot { it.intermediate } }
    val arriving = streaming?.takeIf { reply -> visibleMessages.none { it.id == reply.id } }?.let { ChatMessage(it.id, Speaker.Agent, it.text) }
    val shown = remember(visibleMessages, arriving) { if (arriving != null) visibleMessages + arriving else visibleMessages }
    val shownReversed = remember(shown) { shown.asReversed() }
    val liveDoing = liveDoingForChat(agent?.glance?.doing, shown.lastOrNull())
    val newest = if (showsWorking) WORKING else shown.lastOrNull()?.id
    val atBottom by remember { derivedStateOf { list.firstVisibleItemIndex == 0 && list.firstVisibleItemScrollOffset == 0 } }
    val follow = atBottom || shown.lastOrNull()?.let { it.speaker == Speaker.Owner && it.id !in old } == true
    LaunchedEffect(newest, shown.lastOrNull()?.id) {
        if (follow && (list.firstVisibleItemIndex != 0 || list.firstVisibleItemScrollOffset != 0)) {
            list.toNewest(reduced)
        }
    }

    Box(
        Modifier.fillMaxSize().pointerInput(focus) {
            detectTapGestures { focus.clearFocus() }
        },
    ) {
        PullToRefresh({ onRefresh() }, Modifier.fillMaxSize(), indicatorTop = 8.dp) {
            LazyColumn(
                Modifier.fillMaxSize(),
                state = list,
                contentPadding = PaddingValues(top = 12.dp, bottom = 18.dp),
                reverseLayout = true,
                verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.Top),
            ) {
                if (showsWorking) {
                    item(key = WORKING) {
                        LiveBreath(
                            doing = liveDoing,
                            steps = liveSteps,
                            roster = roster,
                            modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 4.dp),
                            onOpenActivity = if (liveSteps.isNotEmpty()) onOpenLiveActivity else null,
                        )
                    }
                }
                items(shownReversed, key = { stableKeys[it.id] ?: it.id }) { message ->
                    val stableId = stableKeys[message.id] ?: message.id
                    val fresh = message.id !in old && stableId !in old && stableId !in risen
                    SideEffect {
                        risen += message.id
                        risen += stableId
                    }
                    Rise(fresh) {
                        MessageRow(
                            message = message,
                            agentName = agent?.name.orEmpty(),
                            roster = roster,
                            streaming = message.id == arriving?.id,
                            parses = parses,
                            onRetry = onRetry,
                            onDiscard = onDiscard,
                            onOpenActivity = onOpenMessageActivity,
                            onOpenBoard = onOpenBoard,
                        )
                    }
                }
            }
        }
        AdaptiveIsland(
            visible = working && !atBottom,
            doing = agent?.glance?.doing,
            steps = liveSteps,
            roster = roster,
            onJump = { scope.launch { list.toNewest(reduced) } },
            modifier = Modifier.align(Alignment.TopCenter).padding(horizontal = 20.dp, vertical = 10.dp),
        )
        JumpToLatest(
            visible = !atBottom && shown.isNotEmpty() && !working,
            modifier = Modifier.align(Alignment.BottomEnd).padding(end = 16.dp, bottom = 12.dp),
        ) {
            scope.launch { list.toNewest(reduced) }
        }
    }
}

/** The open chat omits the live status sentence when it would repeat the newest progress note verbatim. */
internal fun liveDoingForChat(doing: String?, newest: ChatMessage?): String? {
    if (doing == null) return null
    val repeated = newest != null && newest.progressNote && normalizeNoteLine(newest.text) == doing
    return if (repeated) null else doing
}

@Composable
private fun JumpToLatest(visible: Boolean, modifier: Modifier, action: () -> Unit) {
    AnimatedVisibility(
        visible,
        modifier,
        enter = fadeIn(Motion.layout()) + scaleIn(Motion.layout(), initialScale = 0.85f),
        exit = fadeOut(Motion.layout()) + scaleOut(Motion.layout(), targetScale = 0.85f),
    ) {
        Box(Modifier.tonalSurface(CircleShape, fill = Palette.surface, border = Palette.border, elevation = 6.dp)) {
            IconButton("Jump to latest", "arrow.down", action = action)
        }
    }
}
