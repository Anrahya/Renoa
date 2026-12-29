// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// Adapted from Codync apps/android `MainTabs.kt` and `BotListView.kt`
// at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.app.home

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import kotlinx.coroutines.delay
import live.renoa.app.agents.AgentState
import live.renoa.app.badge.Badge
import live.renoa.app.library.LibraryListViewModel
import live.renoa.app.library.LibraryTab
import live.renoa.app.theme.Appearance
import live.renoa.app.ui.LinkLine
import live.renoa.design.DockedTabBar
import live.renoa.design.Hairline
import live.renoa.design.Palette
import live.renoa.design.PrimaryButton
import live.renoa.design.PullToRefresh
import live.renoa.design.Symbol
import live.renoa.design.TabItem
import live.renoa.design.ThinkingOrb
import live.renoa.design.ThinkingOrbState
import live.renoa.design.Type
import live.renoa.design.bold
import live.renoa.design.medium
import live.renoa.design.rememberPress
import live.renoa.design.semibold
import live.renoa.design.tonalSurface
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import live.renoa.app.agents.Routine
import live.renoa.app.chat.ArtifactPreviewSheet
import live.renoa.app.chat.PreviewArtifact
import live.renoa.app.signin.LocalServerOrigin
import java.time.ZonedDateTime

/** Home's four tabs: the agents, the Library, Renoa's own pages, and this phone's settings. */
private enum class HomeTab { Agents, Library, Renoa, Settings }

/**
 * Home is the owner's agents command board, the Library of agent-maintained boards, Renoa's own
 * pages (`Routines · Memory · Apps`), and Settings, anchored over a single-pass docked hairline
 * rail. Only the active tab is composed, with scroll state kept via [rememberSaveableStateHolder].
 */
@Composable
fun HomeScreen(
    viewModel: HomeViewModel,
    onOpenChat: (String) -> Unit,
    onNewAgent: () -> Unit,
    libraryViewModel: LibraryListViewModel? = null,
    onOpenBoard: (String) -> Unit = {},
    appearance: Appearance = Appearance.System,
    onAppearance: (Appearance) -> Unit = {},
    now: () -> ZonedDateTime = { ZonedDateTime.now() },
    onSignUp: () -> Unit = {},
    onSignOut: () -> Unit = {},
    onEditAgent: (String) -> Unit = {},
    onRefresh: () -> Unit = {},
    onNotificationsChanged: () -> Unit = {},
) {
    val state by viewModel.state.collectAsState()
    val origin = LocalServerOrigin.current
    var previewArtifact by remember { mutableStateOf<PreviewArtifact?>(null) }
    val currentPreview =
        previewArtifact?.let { shown ->
            when (shown) {
                is PreviewArtifact.LiveApp -> state.artifacts?.apps?.firstOrNull { it.name == shown.app.name }?.let { PreviewArtifact.LiveApp(it) } ?: shown
                is PreviewArtifact.Site -> state.artifacts?.sites?.firstOrNull { it.name == shown.site.name }?.let { PreviewArtifact.Site(it) } ?: shown
                is PreviewArtifact.Shared -> shown
            }
        }
    val libraryVm = libraryViewModel ?: remember(viewModel) { LibraryListViewModel(viewModel.repository) }
    LaunchedEffect(state.artifacts, previewArtifact) {
        val shown = previewArtifact
        val snapshot = state.artifacts
        if (shown is PreviewArtifact.Site && snapshot != null && snapshot.loaded && snapshot.sites.none { it.name == shown.site.name }) {
            previewArtifact = null
        }
    }
    LaunchedEffect(state.signUp) { if (state.signUp) onSignUp() }
    val time by produceState(now()) {
        while (true) {
            delay(60_000L - value.second * 1_000L)
            value = now()
        }
    }
    var libraryOpen by rememberSaveable { mutableStateOf(false) }
    var settingsOpen by rememberSaveable { mutableStateOf(false) }
    var secretsOpen by remember { mutableStateOf(false) }
    LaunchedEffect(state.page) {
        if (state.page != null) {
            libraryOpen = false
            settingsOpen = false
        }
    }
    val tab =
        when {
            settingsOpen -> HomeTab.Settings
            libraryOpen -> HomeTab.Library
            state.page != null -> HomeTab.Renoa
            else -> HomeTab.Agents
        }
    val act =
        remember(viewModel, onOpenChat, onEditAgent) {
            TalkActions(
                open = { talk ->
                    talk.note?.let { viewModel.seen(it.id) }
                    onOpenChat(talk.agent.id)
                },
                answer = viewModel::answer,
                runAgain = viewModel::runAgain,
                edit = onEditAgent,
                markRead = viewModel::markRead,
            )
        }
    val tabs =
        remember {
            listOf(
                TabItem(HomeTab.Agents, "Agents", "agents.outline", activeImage = "bubble.left.and.bubble.right.fill"),
                TabItem(HomeTab.Library, "Library", "books.vertical", activeImage = "books.vertical.fill"),
                TabItem(HomeTab.Renoa, "Renoa", "renoa.rosette", iconSize = 22.dp, activeImage = "hexagon.fill"),
                TabItem(HomeTab.Settings, "Settings", "gearshape", activeImage = "gearshape.fill"),
            )
        }
    BackHandler(enabled = tab != HomeTab.Agents) {
        libraryOpen = false
        settingsOpen = false
        viewModel.close()
    }

    val stateHolder = rememberSaveableStateHolder()
    Column(Modifier.fillMaxSize().background(Palette.background).navigationBarsPadding()) {
        Box(Modifier.weight(1f).fillMaxWidth()) {
            stateHolder.SaveableStateProvider(tab) {
                when (tab) {
                    HomeTab.Agents ->
                        AgentsBoard(
                            state,
                            time,
                            act,
                            onNewAgent,
                            onRefresh,
                            onAllRoutines = {
                                libraryOpen = false
                                settingsOpen = false
                                viewModel.open(HomePage.Routines)
                            },
                        )
                    HomeTab.Library -> LibraryTab(libraryVm, onOpenBoard)
                    HomeTab.Renoa -> {
                        val renoa =
                            remember(viewModel, onOpenChat) {
                                RenoaActions(
                                    viewModel::open, viewModel::read, viewModel::switch, viewModel::run, viewModel::switchAgentApp, onOpenChat,
                                    preview = { previewArtifact = it },
                                    stopApp = viewModel::stopArtifactApp,
                                    unpublishSite = viewModel::unpublishArtifactSite,
                                )
                            }
                        RenoaTab(state, time, state.page ?: HomePage.Routines, renoa, bottom = 16.dp)
                    }
                    HomeTab.Settings ->
                        SettingsPage(
                            state, appearance, onAppearance, onSignOut, onNotificationsChanged, viewModel::approveComputer,
                            bottomInset = 16.dp,
                            onOpenSecrets = { secretsOpen = true },
                        )
                }
            }
        }
        state.notice?.let {
            Text(it, Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp), style = Type.footnote, color = Palette.danger, textAlign = TextAlign.Center)
        }
        currentPreview?.let { artifact ->
            ArtifactPreviewSheet(
                artifact = artifact,
                origin = origin,
                from = state.main?.name.orEmpty(),
                linkTo = viewModel::linkTo,
                onClose = { previewArtifact = null },
                onStopApp = viewModel::stopArtifactApp,
                onUnpublishSite = viewModel::unpublishArtifactSite,
            )
        }
        NetworkSecretsSheet(
            open = secretsOpen,
            onDismiss = { secretsOpen = false },
            repository = viewModel.repository,
        )
        if (state.known) {
            DockedTabBar(
                tab,
                tabs,
                { picked ->
                    when (picked) {
                        HomeTab.Agents -> {
                            libraryOpen = false
                            settingsOpen = false
                            viewModel.close()
                        }
                        HomeTab.Library -> {
                            settingsOpen = false
                            viewModel.close()
                            libraryOpen = true
                        }
                        HomeTab.Renoa -> {
                            libraryOpen = false
                            settingsOpen = false
                            if (state.page == null) viewModel.open(HomePage.Routines)
                        }
                        HomeTab.Settings -> {
                            libraryOpen = false
                            viewModel.close()
                            settingsOpen = true
                        }
                    }
                },
            )
        }
    }
}

/** The Agents command board: crisp header over a calm hairline roster where only decisions lift as cards. */
@Composable
private fun AgentsBoard(
    state: HomeUiState,
    now: ZonedDateTime,
    act: TalkActions,
    onNewAgent: () -> Unit,
    onRefresh: () -> Unit,
    onAllRoutines: () -> Unit,
) {
    Column(Modifier.fillMaxSize().background(Palette.background).statusBarsPadding()) {
        AgentsTopBar(state, now, onNewAgent)
        PullToRefresh({ onRefresh() }, Modifier.weight(1f).fillMaxWidth(), indicatorTop = 8.dp) {
            val talks = state.talks
            val ordered = remember(talks) { listOfNotNull(talks.main) + talks.talking + talks.quiet }
            val upcoming = remember(state.routines, state.switching) { soonestFirst(state.routines).filter { state.isOn(it) }.take(3) }
            LazyColumn(
                Modifier.fillMaxSize(),
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 20.dp),
            ) {
                when {
                    state.known && talks.main == null ->
                        item(key = "empty") { EmptyRoster(onNewAgent) }
                    talks.main == null ->
                        item(key = "checking") {
                            Row(
                                Modifier.fillMaxWidth().padding(vertical = 48.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
                            ) {
                                ThinkingOrb(state = ThinkingOrbState.Connecting, size = 20.dp, color = Palette.secondary)
                                Text(CHECKING_IN, style = Type.body, color = Palette.secondary)
                            }
                        }
                    else -> {
                        itemsIndexed(ordered, key = { _, talk -> talk.agent.id }) { index, talk ->
                            val isCard = talk.attentionCard
                            val prevCard = index > 0 && ordered[index - 1].attentionCard
                            if (index > 0 && !isCard && !prevCard) {
                                Hairline(Modifier.padding(start = 58.dp))
                            }
                            AgentRow(
                                talk = talk,
                                roster = state.roster,
                                now = now,
                                act = act,
                                modifier = Modifier.padding(vertical = if (isCard) 8.dp else 2.dp),
                            )
                        }
                        if (upcoming.isNotEmpty()) {
                            item(key = "up-next") {
                                UpNextSection(state, upcoming, now, onAllRoutines)
                            }
                        }
                    }
                }
            }
        }
    }
}

/** Calm editorial schedule peek matching desktop Home's "Up next" routines list. */
@Composable
private fun UpNextSection(
    state: HomeUiState,
    upcoming: List<Routine>,
    now: ZonedDateTime,
    onAllRoutines: () -> Unit,
) {
    Column(Modifier.fillMaxWidth().padding(top = 18.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
            Text("Up next", style = Type.caption.semibold, color = Palette.secondary)
            Text(
                "All routines",
                Modifier
                    .clip(Capsule())
                    .clickable(role = Role.Button, onClick = onAllRoutines)
                    .padding(horizontal = 8.dp, vertical = 3.dp),
                style = Type.caption.medium,
                color = Palette.secondary,
            )
        }
        Hairline()
        upcoming.forEachIndexed { idx, routine ->
            if (idx > 0) Hairline(Modifier.padding(start = 30.dp))
            Row(
                Modifier
                    .fillMaxWidth()
                    .clickable(role = Role.Button, onClick = onAllRoutines)
                    .padding(vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                state.agent(routine.agentId)?.let { owner ->
                    Badge(owner, state.roster, 20.dp, label = "")
                }
                Text(
                    routine.name,
                    Modifier.weight(1f),
                    style = Type.footnote.medium,
                    color = Palette.text,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    routineStatus(routine, now),
                    style = Type.caption,
                    color = Palette.tertiary,
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun AgentsTopBar(state: HomeUiState, now: ZonedDateTime, onNewAgent: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 4.dp).padding(horizontal = 16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                "Agents",
                Modifier.semantics { heading() },
                style = Type.title2.bold,
                color = Palette.text,
                maxLines = 1,
            )
            Text(
                livingPaperEdition(now),
                style = Type.caption,
                color = Palette.secondary,
                maxLines = 1,
            )
        }
        Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
            LinkLine(state.link)
        }
        val (plus, plusPressed) = rememberPress()
        Box(
            Modifier
                .minimumInteractiveComponentSize()
                .size(40.dp)
                .tonalSurface(Capsule(), fill = Palette.surface, border = Palette.border, pressed = plusPressed)
                .clickable(plus, null, role = Role.Button, onClick = onNewAgent)
                .semantics { contentDescription = "Meet someone new" },
            contentAlignment = Alignment.Center,
        ) { Symbol("plus", size = 22.dp, tint = Palette.text) }
    }
}

@Composable
private fun EmptyRoster(onNewAgent: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().padding(vertical = 48.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Badge("Renoa", AgentState.Resting, 72.dp, primary = true, look = null, label = "")
        Text("Nobody is here yet", style = Type.title3.semibold, color = Palette.text)
        Text(
            "Make your first agent, and they will start helping.",
            style = Type.subheadline,
            color = Palette.secondary,
            textAlign = TextAlign.Center,
        )
        PrimaryButton("Make your first agent", action = onNewAgent)
    }
}
