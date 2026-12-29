package live.renoa.app.ui

import android.content.Context
import android.net.wifi.WifiManager
import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.res.painterResource
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.R
import live.renoa.design.Palette
import live.renoa.design.Symbol
import live.renoa.design.allRenoaIconNames
import androidx.compose.ui.test.click
import androidx.compose.ui.test.onRoot
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import live.renoa.app.chat.ChatViewModel
import live.renoa.app.editor.AgentEditorScreen
import live.renoa.app.editor.AgentEditorViewModel
import live.renoa.app.editor.EditorMode
import live.renoa.app.home.HomeScreen
import live.renoa.app.home.HomeViewModel
import live.renoa.app.home.computerProblem
import live.renoa.app.library.LibraryBoardScreen
import live.renoa.app.library.LibraryBoardViewModel
import live.renoa.app.library.LibraryToolEvent
import live.renoa.app.signin.SignInScreen
import live.renoa.app.signup.SignUpMemory
import live.renoa.app.signup.SignUpScreen
import live.renoa.app.signup.SignUpViewModel
import live.renoa.app.signin.SignInState
import live.renoa.app.theme.Appearance
import live.renoa.app.theme.Renoa
import live.renoa.app.theme.ThemeName
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.filter
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.isSelected
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performFirstLinkClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import com.mikepenz.markdown.model.State as MarkdownState
import live.renoa.app.agents.AgentProfile
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.AgentState
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.Cheeks
import live.renoa.app.agents.DEMO_LOOKS
import live.renoa.app.agents.Eyes
import live.renoa.app.agents.HairBack
import live.renoa.app.agents.HairColour
import live.renoa.app.agents.HairFront
import live.renoa.app.agents.Look
import live.renoa.app.agents.Skin
import live.renoa.app.agents.Tile
import live.renoa.app.agents.Wear
import live.renoa.app.agents.ChatMessage
import live.renoa.app.agents.Conversation
import live.renoa.app.agents.EditProfile
import live.renoa.app.agents.FakeAgentRepository
import live.renoa.app.agents.Feed
import live.renoa.app.agents.Link
import live.renoa.app.agents.Note
import live.renoa.app.agents.NoteKind
import live.renoa.app.agents.OutgoingFile
import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.Speaker
import live.renoa.app.agents.StreamingReply
import live.renoa.app.badge.Badge
import live.renoa.app.badge.companionPalette
import live.renoa.app.chat.ArrivingReply
import live.renoa.app.chat.ChatScreen
import live.renoa.app.chat.Reply
import live.renoa.app.dictation.DictationEvent
import live.renoa.app.dictation.DictationHandle
import live.renoa.app.dictation.DictationRunner
import live.renoa.app.dictation.DictationToken
import live.renoa.app.dictation.DictationTokenCache
import live.renoa.app.home.CHECKING_IN
import live.renoa.app.theme.RenoaType
import org.junit.After
import org.junit.Test
import kotlin.math.roundToInt
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.uuid.Uuid
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.update

class ScreensTest : ScreenTest() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
    private val repository by lazy { FakeAgentRepository(scope, now = { EVENING }) }

    @After
    fun tearDown() = scope.coroutineContext[kotlinx.coroutines.Job]!!.cancel()

    private fun badgesIn(theme: ThemeName) {
        show(theme, seconds = 3.97f) {
            Column(Modifier.background(Renoa.colors.background).padding(20.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    AgentState.entries.forEach { Badge("Tifa", it, 66.dp, primary = false, look = DEMO_LOOKS["Tifa"], label = "Tifa ${it.name}") }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    AgentState.entries.forEach { Badge("Renoa", it, 66.dp, primary = true, look = null, label = "Renoa ${it.name}") }
                }
            }
        }
        compose.onNodeWithContentDescription("Tifa Working, working").assertIsDisplayed()
        compose.onNodeWithContentDescription("Tifa Wants, needs you").assertIsDisplayed()
        snapshot("badges-${theme.name.lowercase()}")
    }

    @Test
    fun theMainAgentWearsPaperAndTheOthersTheLookTheHostPickedInGraphite() = facesIn(ThemeName.Graphite)

    @Test
    fun theMainAgentWearsPaperAndTheOthersTheLookTheHostPickedInPaper() = facesIn(ThemeName.Paper)

    /**
     * Each liquid-glass companion wears its own atmospheric palette: Renoa wears obsidian-gold,
     * while each teammate wears its tile's deep jewel-glass gradient and luminous backlit eyes.
     */
    private fun facesIn(theme: ThemeName) {
        val look = Look(HairFront.Short, HairBack.None, HairColour.Auburn, Skin.Medium, Eyes.Round, Cheeks.None, Wear.None, Tile.Clay, tuft = false)
        val roster = listOf(AgentSummary("renoa", "Renoa", "", AgentState.Resting, primary = true), AgentSummary("tifa", "Tifa", "", AgentState.Resting, look = look))
        show(theme) {
            Column(Modifier.background(Renoa.colors.background).padding(20.dp), verticalArrangement = Arrangement.spacedBy(40.dp)) {
                roster.forEach { Badge(it, roster, 140.dp) }
            }
        }
        val picture = picture()
        val dp = picture.density / 160f
        fun at(tile: Int, boardX: Float, boardY: Float): Int {
            val top = 20 * dp + tile * (140 + 40) * dp
            val scale = 140 * dp / 100f
            return picture.getPixel((20 * dp + boardX * scale).roundToInt(), (top + boardY * scale).roundToInt())
        }
        // Corner of each squircle backdrop reflects its distinct companion palette.
        assertEquals(companionPalette(null, primary = true).bg.toArgb(), at(0, 14f, 93f), "Renoa's obsidian backdrop")
        assertEquals(companionPalette(look, primary = false).bg.toArgb(), at(1, 14f, 93f), "Tifa's clay-obsidian backdrop")
        // Center of each backlit eye iris/sclera contrasts clearly against the dark obsidian backdrop.
        assertTrue(at(0, 40f, 48f) != at(0, 14f, 93f), "Renoa's backlit eye reads clearly")
        assertTrue(at(1, 40f, 48f) != at(1, 14f, 93f), "Tifa's backlit eye reads clearly")
        snapshot("badge-faces-${theme.name.lowercase()}")
    }

    @Test
    fun iconOverhaulShowcaseRendersLauncherIconsCompanionsAndAllVectorGlyphs() {
        val names = allRenoaIconNames().sorted()
        assertTrue(names.size >= 30, "expected full precision icon set, got ${names.size}")
        show(ThemeName.Paper) {
            Column(Modifier.background(Renoa.colors.background).padding(20.dp), verticalArrangement = Arrangement.spacedBy(18.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                    for (shape in listOf(RoundedRectangle(18.dp), CircleShape)) {
                        Box(Modifier.size(72.dp).clip(shape)) {
                            Image(painterResource(R.drawable.ic_launcher_background), null, Modifier.size(72.dp))
                            Image(painterResource(R.drawable.ic_launcher_foreground), null, Modifier.size(72.dp))
                        }
                    }
                    Box(Modifier.size(72.dp).clip(CircleShape).background(Color(0xFF2B2724))) {
                        Image(painterResource(R.drawable.ic_launcher_monochrome), null, Modifier.size(72.dp), colorFilter = ColorFilter.tint(Color(0xFFF3E5D0)))
                    }
                    Box(Modifier.size(44.dp).clip(CircleShape).background(Color(0xFF141312)), contentAlignment = androidx.compose.ui.Alignment.Center) {
                        Image(painterResource(R.drawable.ic_notification), null, Modifier.size(24.dp))
                    }
                }
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    names.chunked(7).forEach { row ->
                        Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                            row.forEach { name -> Symbol(name, size = 24.dp, tint = Palette.text) }
                        }
                    }
                }
            }
        }
        compose.waitForIdle()
        snapshot("icon-overhaul-showcase")
    }

    @Test
    fun meetingRenoaInGraphite() {
        val fresh = FakeAgentRepository(scope, seeds = emptyList())
        kotlinx.coroutines.runBlocking { fresh.saveOwnerProfile(fresh.ownerProfile().revision, "Name: Yash\nA usual day: Busy\n") }
        val model = SignUpViewModel(fresh, object : SignUpMemory { override var operationId: String? = null })
        // Reduced motion: she is there at once, not partway through dropping in.
        show(ThemeName.Graphite, reducedMotion = true) { SignUpScreen(model, onDone = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("I'm Renoa.").assertIsDisplayed()
        // Past the step's own fade-in, so the picture is of the screen at rest.
        compose.mainClock.advanceTimeBy(1_000)
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Renoa, quiet, your main agent").assertIsDisplayed()
        snapshot("sign-up-3-graphite")
    }

    /** Every choice of every part, worn on each tile, large and at the chat header's 22 dp, for a look at each. */
    @Test
    fun everyPartOnEveryTile() {
        val base = Look(HairFront.Short, HairBack.None, HairColour.Ink, Skin.Light, Eyes.Round, Cheeks.None, Wear.None, Tile.Clay, tuft = false)
        val looks =
            HairFront.entries.map { base.copy(hairFront = it) } + HairBack.entries.map { base.copy(hairBack = it) } +
                HairColour.entries.map { base.copy(hairColour = it, tile = Tile.Ochre) } + Skin.entries.map { base.copy(skin = it, tile = Tile.Cobalt) } +
                Eyes.entries.map { base.copy(eyes = it) } + Cheeks.entries.map { base.copy(cheeks = it) } +
                Wear.entries.map { base.copy(wear = it, tile = Tile.Cobalt) } + listOf(base.copy(tuft = true, wear = Wear.Beanie, hairBack = HairBack.Bun))
        show(ThemeName.Graphite) {
            Column(Modifier.background(Renoa.colors.background).padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                looks.chunked(8).forEach { row ->
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        row.forEach { look ->
                            Column {
                                Badge("", AgentState.Resting, 44.dp, primary = false, look = look, label = "")
                                Badge("", AgentState.Wants, 22.dp, primary = false, look = look, label = "")
                            }
                        }
                    }
                }
            }
        }
        snapshot("face-parts-graphite")
    }

    @Test
    fun theFiveBadgeStatesSideBySideInGraphite() = badgesIn(ThemeName.Graphite)

    @Test
    fun theFiveBadgeStatesSideBySideInPaper() = badgesIn(ThemeName.Paper)

    private fun home(
        theme: ThemeName = ThemeName.Graphite,
        seconds: Float = 0f,
        onOpenChat: (String) -> Unit = {},
        onNewAgent: () -> Unit = {},
        appearance: Appearance = Appearance.System,
        onAppearance: (Appearance) -> Unit = {},
    ) {
        val model = HomeViewModel(repository)
        show(theme, seconds) {
            HomeScreen(model, onOpenChat, onNewAgent, appearance = appearance, onAppearance = onAppearance, now = { EVENING })
        }
        compose.waitForIdle()
    }

    /** Opens the Renoa tab, on Routines. */
    private fun openPages() {
        compose.onNode(hasText("Renoa") and isSelectable()).performClick()
        compose.waitForIdle()
    }

    /** Scrolls Home's list to [matcher], clearing the floating tab bar when a row sits behind it. */
    private fun onList(matcher: SemanticsMatcher): SemanticsNodeInteraction {
        val list = compose.onAllNodes(hasScrollToNodeAction()).onFirst()
        list.performScrollToNode(matcher)
        val node = compose.onNode(matcher)
        val barTop = list.fetchSemanticsNode().boundsInRoot.bottom - with(compose.density) { 90.dp.toPx() }
        val overlap = node.fetchSemanticsNode().boundsInRoot.bottom - barTop
        if (overlap > 0f) {
            list.performTouchInput { swipe(center, center.copy(y = center.y - overlap - 24f)) }
            compose.waitForIdle()
        }
        return node
    }

    @Test
    fun homeShowsRenoaOnTopAndWhoeverHasSomethingToSay() {
        home(seconds = 3.97f)
        compose.onNode(hasText("Agents") and isHeading()).assertIsDisplayed()
        compose.onNodeWithText("Living Paper · Thursday evening").assertIsDisplayed()
        compose.onNodeWithContentDescription("Renoa, working, your main agent").assertIsDisplayed()
        compose.onNodeWithText("Tifa wants your dinner plan, and Optimus found three projects worth a look tonight.").assertIsDisplayed()
        compose.onNodeWithText("What's the plan for dinner? You were light on fibre at lunch.").assertIsDisplayed()
        onList(hasText("Three projects are trending on GitHub that fit what you build. I can walk you through them tonight.")).assertIsDisplayed()
        onList(hasText("\u201cPrices and groceries\u201d didn\u2019t finish")).assertIsDisplayed()
        compose.onNodeWithContentDescription("Meet someone new").assertIsDisplayed()
        compose.onAllNodes(hasScrollToNodeAction()).onFirst().performScrollToIndex(0)
        snapshot("home")
    }

    @Test
    fun aQuestionIsAnsweredInPlaceAndAFailedRoutineRunsAgain() {
        home()
        compose.onNodeWithText("Dal and a salad").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Dal and a salad").assertDoesNotExist()
        assertNull(repository.agents.value.first { it.id == "tifa" }.glance.ask)

        onList(hasText("Run again")).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("\u201cPrices and groceries\u201d didn\u2019t finish").assertDoesNotExist()
        assertTrue(repository.feed.value.notes.none { it.kind == NoteKind.Problem })
    }

    @Test
    fun tappingSomeoneOpensTheirChatAndPutsTheirNotesAway() {
        val opened = mutableListOf<String>()
        var made = 0
        home(onOpenChat = { opened += it }, onNewAgent = { made++ })
        compose.onNodeWithText("Tifa wants your dinner plan, and Optimus found three projects worth a look tonight.").performClick()
        compose.onNodeWithText("What's the plan for dinner? You were light on fibre at lunch.").performClick()
        onList(hasText("Three projects are trending on GitHub that fit what you build. I can walk you through them tonight.")).performClick()
        compose.waitForIdle()
        assertEquals(listOf("renoa", "tifa", "optimus"), opened)
        assertTrue(repository.feed.value.notes.none { it.id == "projects" }, "the note the owner opened is put away")
        onList(hasContentDescription("Echo, quiet")).performClick()
        assertEquals("echo", opened.last())

        compose.onNodeWithContentDescription("Meet someone new").performClick()
        assertEquals(1, made)
    }

    @Test
    fun theMainAgentsFailedRoutineRunsAgainFromItsCard() {
        val failed = Note("brief", "renoa", NoteKind.Problem, "\u201cMorning brief\u201d didn\u2019t finish", "Run it again.", EVENING.toInstant())
        val note = Note("gift", "renoa", NoteKind.Update, "Wants you to know", "The scarf is \u20b91,200 off tonight.", EVENING.toInstant())
        val repo = FakeAgentRepository(scope, now = { EVENING }, feed = Feed("1 thing needs you.", listOf(note, failed)))
        val model = HomeViewModel(repo)
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { EVENING }) }
        compose.waitForIdle()
        compose.onNodeWithText("The scarf is \u20b91,200 off tonight.").assertIsDisplayed()
        compose.onNodeWithText("\u201cMorning brief\u201d didn\u2019t finish").assertIsDisplayed()
        compose.onAllNodesWithText("Run again").onFirst().performClick()
        compose.waitForIdle()
        assertTrue(repo.feed.value.notes.none { it.id == "brief" })
    }

    @Test
    fun aRoutineIsTurnedOnFromItsPageAndBackLeavesIt() {
        home()
        openPages()
        val shown = listOf("Morning brief", "Lunch photo", "GitHub check", "Prices and groceries", "Posts worth a reply", "Evening check-in")
        val order = shown.sortedBy { compose.onNode(isToggleable() and hasText(it)).fetchSemanticsNode().boundsInRoot.top }
        assertEquals(listOf("Posts worth a reply", "Evening check-in", "Morning brief", "GitHub check", "Prices and groceries", "Lunch photo"), order, "soonest first, the paused one last")
        compose.onNodeWithText("Tifa \u00b7 Every day at 1 PM").assertIsDisplayed()
        compose.onNodeWithText("Paused").assertIsDisplayed()
        compose.onNode(isToggleable() and hasText("Lunch photo")).performClick()
        compose.waitForIdle()
        assertTrue(repository.routines.value.first { it.id == "lunch" }.on)
        compose.onNodeWithText("Next: tomorrow at 1 PM").assertIsDisplayed()
        snapshot("home-routines")

        compose.activity.onBackPressedDispatcher.onBackPressed()
        compose.waitForIdle()
        compose.onNodeWithText("Next: tomorrow at 1 PM").assertDoesNotExist()
        compose.onNode(hasText("Agents") and isSelected()).assertIsDisplayed()
    }

    @Test
    fun theMemoryPageShowsWhatAgentsKeepAndTheAppsPageSwitchesThemForRenoa() {
        val opened = mutableListOf<String>()
        home(onOpenChat = { opened += it })
        openPages()
        compose.onNode(hasText("Memory") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Buys oat milk, never dairy.").assertIsDisplayed()
        compose.onNodeWithText("Renoa \u00b7 29 Oct \u00b7 Reminds you 30 Oct, 1 PM").assertIsDisplayed()
        snapshot("home-memory")
        compose.onNode(hasText("Renoa") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Buys oat milk, never dairy.").assertIsDisplayed()

        compose.onNode(hasText("Apps") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("GitHub for Renoa").performClick()
        compose.waitForIdle()
        assertFalse(kotlinx.coroutines.runBlocking { repository.apps("renoa") }.first { it.connection == "github" }.on)
        snapshot("home-apps")
        compose.onNodeWithText("Ask Renoa").performClick()
        assertEquals(listOf("renoa"), opened)
    }

    @Test
    fun settingsShowsAccountAndPicksTheTheme() {
        val picked = mutableListOf<Appearance>()
        home(onAppearance = { picked += it })

        compose.onNode(hasText("Settings") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Connected to Renoa").assertIsDisplayed()
        snapshot("home-settings")
        compose.onNodeWithContentDescription("Theme: System").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Paper").performClick()
        compose.waitForIdle()
        assertEquals(listOf(Appearance.Paper), picked)
        compose.onNodeWithText("Sign out").performScrollTo().assertIsDisplayed()
    }

    @Test
    fun anyRoutineRunsNowFromTheRoutinesPage() {
        home()
        openPages()
        compose.onAllNodesWithText("Run now")[0].performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Started").assertIsDisplayed()
        snapshot("home-routines-run-now")
    }

    @Test
    fun anEmptyRoutinesPageSaysHowToMakeOne() {
        val model = HomeViewModel(FakeAgentRepository(scope, now = { EVENING }, routineSeeds = emptyList()))
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { EVENING }) }
        compose.waitForIdle()
        openPages()
        compose.onNodeWithText("No routines yet", substring = true).assertIsDisplayed()
    }

    @Test
    fun homeInPaper() {
        home(ThemeName.Paper, seconds = 3.97f)
        compose.onNodeWithText("What's the plan for dinner? You were light on fibre at lunch.").assertIsDisplayed()
        snapshot("home-paper")
        openPages()
        snapshot("home-routines-paper")
    }

    @Test
    fun settingsSignsInTheComputerShowingACodeAndSaysWhenNoneIs() {
        val sent = mutableListOf<String>()
        val approving =
            object : AgentRepository by FakeAgentRepository(scope, now = { EVENING }) {
                override suspend fun approveComputer(code: String): String {
                    sent += code
                    if (code != "7k3m-qx9d") throw RepositoryException(Problem.NotFound, "no computer shows that code")
                    return "MacBook"
                }
            }
        val model = HomeViewModel(approving)
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { EVENING }) }
        compose.waitForIdle()
        compose.onNode(hasText("Settings") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Sign in a computer").performScrollTo().performClick()
        compose.waitForIdle()

        val field = compose.onNodeWithContentDescription("Computer code")
        compose.onNodeWithText("Sign in").assertIsNotEnabled()
        field.performTextInput("ZZZZ ZZZ")
        compose.onNodeWithText("Sign in").assertIsNotEnabled()
        field.performTextInput("Z")
        compose.onNodeWithText("Sign in").assertIsEnabled().performClick()
        compose.waitForIdle()
        compose.onNodeWithText(computerProblem(Problem.NotFound)).assertIsDisplayed()

        field.performTextReplacement("7k3m-qx9d")
        compose.waitForIdle()
        compose.onNodeWithText(computerProblem(Problem.NotFound)).assertDoesNotExist()
        compose.onNodeWithText("Sign in").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("MacBook can sign in").assertIsDisplayed()
        snapshot("home-computer-signed-in")
        assertEquals(listOf("ZZZZ ZZZZ", "7k3m-qx9d"), sent)
        compose.onNodeWithText("Done").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("MacBook can sign in").assertDoesNotExist()

        // Opening it again starts afresh.
        compose.onNodeWithText("Sign in a computer").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Sign in").assertIsNotEnabled()
        compose.onNodeWithText("MacBook can sign in").assertDoesNotExist()
    }

    @Test
    fun beforeRenoaFirstAnswersHomeWaitsQuietlyRatherThanLookingEmpty() {
        val known = MutableStateFlow(false)
        val waiting =
            object : AgentRepository by FakeAgentRepository(scope, seeds = emptyList(), routineSeeds = emptyList()) {
                override val rosterKnown = known
                override val link = MutableStateFlow(Link.Connecting)

                override suspend fun hasAgents(): Boolean = awaitCancellation()
            }
        val model = HomeViewModel(waiting)
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { EVENING }) }
        compose.waitForIdle()
        compose.onNodeWithText(CHECKING_IN).assertIsDisplayed()
        compose.onNodeWithText("Make your first agent").assertDoesNotExist()
        compose.onNodeWithText("Nobody is here yet").assertDoesNotExist()
        compose.onNodeWithText("Routines").assertDoesNotExist()
        snapshot("home-connecting")

        // Once Renoa says no one is here, Home says so and offers to make someone.
        known.value = true
        compose.waitForIdle()
        compose.onNodeWithText("Make your first agent").assertIsDisplayed()
        compose.onNodeWithText(CHECKING_IN).assertDoesNotExist()
    }

    @Test
    fun chatShowsTheThinkingPillAndChangingEffortSendsTheReasoningCommand() {
        val sent = mutableListOf<String>()
        val inner = FakeAgentRepository(scope, now = { EVENING })
        val repo =
            object : AgentRepository by inner {
                override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
                    sent += text
                }
            }
        val model = ChatViewModel(repo, "nagisa")
        show(ThemeName.Paper) { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitUntil(5_000) { model.state.value.activeModel?.reasoning == "low" }
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Thinking: Sonnet 5.6 · Low").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Mind").assertIsDisplayed()
        compose.onNodeWithText("Effort").assertIsDisplayed()
        snapshot("chat-thinking-picker")
        compose.onNodeWithText("High").performClick()
        compose.waitForIdle()
        assertEquals(listOf("/reasoning high"), sent)
        assertEquals("high", model.state.value.activeModel?.reasoning)
    }

    @Test
    fun aWorkingAgentSaysWhatItIsDoingAndCanBeStopped() {
        val model = ChatViewModel(repository, "renoa")
        show(seconds = 3f) { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("Can you and Kai'Sa find me three posts I could reply to tonight?").assertIsDisplayed()
        compose.onNodeWithText("The first one is a thread about running AI on your own phone. Two more coming.").assertIsDisplayed()
        compose.onNodeWithText("Picking three posts worth your reply…").assertIsDisplayed()
        compose.onNodeWithContentDescription("Stop").assertIsEnabled()
        snapshot("chat-working")
        compose.onNodeWithText("Picking three posts worth your reply…").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Activity").assertIsDisplayed()
        compose.onNodeWithText("Scanned recent discussions").assertIsDisplayed()
        compose.onNodeWithText("Shortlisting replies in your voice").assertIsDisplayed()
        snapshot("chat-activity-sheet")
    }

    @Test
    fun settledReplyProvenanceOpensActivitySheetWithStepsAndFoldedNotesInPaper() {
        val settled =
            ChatMessage(
                id = "a1",
                speaker = Speaker.Agent,
                text = "## Morning Brief\n\nEverything is green. Three PRs are ready for review and your portfolio is up **1.2%**.",
                steps =
                    listOf(
                        live.renoa.app.agents.WorkStep("s1", "github", "GitHub", "Checked open pull requests", 1_000L, 1_900L),
                        live.renoa.app.agents.WorkStep("s2", "exa", "Exa", "Scanned morning headlines", 1_900L, 2_700L),
                    ),
                notes = listOf("Pulled open PRs first, checking headlines next."),
            )
        val hiddenMidRun =
            ChatMessage(
                id = "a0",
                speaker = Speaker.Agent,
                text = "Pulled open PRs first, checking headlines next.",
                intermediate = true,
            )
        val talk =
            MutableStateFlow(
                Conversation(
                    listOf(
                        ChatMessage("q1", Speaker.Owner, "Give me my morning brief."),
                        hiddenMidRun,
                        settled,
                    ),
                ),
            )
        val model = ChatViewModel(chatWith(talk), "optimus")
        show(ThemeName.Paper) { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("Morning Brief").assertIsDisplayed()
        compose.onNodeWithText("Pulled open PRs first, checking headlines next.").assertDoesNotExist()
        compose.onNodeWithText("GitHub, Exa · 1 update").assertIsDisplayed()
        snapshot("chat-settled-paper")

        compose.onNodeWithText("GitHub, Exa · 1 update").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Activity").assertIsDisplayed()
        compose.onNodeWithText("Checked open pull requests").assertIsDisplayed()
        compose.onNodeWithText("Pulled open PRs first, checking headlines next.").assertIsDisplayed()
        snapshot("chat-settled-activity-paper")
    }

    @Test
    fun whileAnAgentWorksExplicitSteerAndQueueChooseHowTheNextMessageSends() {
        val steers = mutableListOf<Boolean>()
        val recording =
            object : AgentRepository by repository {
                override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
                    steers += steer
                }
            }
        val model = ChatViewModel(recording, "renoa")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("Steer").assertIsDisplayed()
        compose.onNodeWithText("Queue").assertIsDisplayed()
        compose.onNodeWithText("Joins this turn").assertIsDisplayed()

        compose.runOnUiThread { model.onDraft("Make it two posts") }
        compose.waitForIdle()
        snapshot("chat-steer")
        compose.onNodeWithContentDescription("Send").performClick()
        compose.waitForIdle()

        compose.runOnUiThread { model.onDraft("And one about phones") }
        compose.waitForIdle()
        compose.onNodeWithText("Queue").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Waits for the next turn").assertIsDisplayed()
        snapshot("chat-queue")
        compose.onNodeWithContentDescription("Send").performClick()
        compose.waitForIdle()
        assertEquals(listOf(true, false), steers)
    }

    /** Optimus's chat as [talk] holds it. What the owner sends is listed in [sent]; it joins the chat only when the test adds it. */
    private fun chatWith(talk: MutableStateFlow<Conversation>, sent: MutableList<String> = mutableListOf()) =
        object : AgentRepository by repository {
            override fun conversation(agentId: String) = talk

            override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
                sent += text
            }
        }

    /** A conversation far longer than the screen, oldest first. */
    private fun longChat() =
        List(30) { i -> if (i % 2 == 0) ChatMessage("m$i", Speaker.Owner, "Question $i about the week ahead?") else ChatMessage("m$i", Speaker.Agent, "Answer $i. Here is what I found for you, in a few lines.") }

    private fun agentSays(talk: MutableStateFlow<Conversation>, id: String, text: String) =
        compose.runOnUiThread { talk.update { it.copy(messages = it.messages + ChatMessage(id, Speaker.Agent, text)) } }

    @Test
    fun anAgentsReplyShowsItsMarkdownAndOnlyItsWebLinksAreLinks() {
        val opened = mutableListOf<String>()
        val browser = object : UriHandler { override fun openUri(uri: String) { opened += uri } }
        val owner = "What's for dinner? **Something** quick."
        val talk = MutableStateFlow(Conversation(listOf(ChatMessage("q", Speaker.Owner, owner), ChatMessage("a", Speaker.Agent, MARKDOWN_REPLY))))
        val model = ChatViewModel(chatWith(talk), "optimus")
        show { CompositionLocalProvider(LocalUriHandler provides browser) { ChatScreen(model, onBack = {}, onOpenProfile = {}) } }
        compose.waitForIdle()

        // The owner's words stay as typed; the reply shows none of its markdown syntax.
        compose.onNodeWithText(owner).assertIsDisplayed()
        for (syntax in listOf("**", "##", "```", "](", "![")) compose.onAllNodes(hasText(syntax, substring = true)).filter(!hasText(owner)).assertCountEquals(0)
        compose.onNode(hasText("Dinner plan") and isHeading()).assertIsDisplayed()
        val intro = textOf("Here is what I found for tonight:")
        assertTrue(intro.spanStyles.any { it.item.fontWeight == FontWeight.Bold && intro.text.substring(it.start, it.end) == "what I found" }, "bold")
        compose.onAllNodes(hasText("•", substring = true)).assertCountEquals(2)
        val dal = textOf(compose.onNode(hasText("brown rice", substring = true)))
        val codeGround = live.renoa.design.Tones.Dark.codeBackground
        assertTrue(dal.spanStyles.any { it.item.background == codeGround && it.item.fontFamily == RenoaType.Code.fontFamily && dal.text.substring(it.start, it.end).trim() == "brown rice" }, "inline code")

        // A code block scrolls sideways rather than wrapping, and its language puts no bar over it.
        val code = "val cups = mapOf(\"rice\" to 1, \"dal\" to 2, \"salt\" to 0, \"water\" to 4, \"ghee\" to 1)"
        val scrolls = SemanticsMatcher.keyIsDefined(SemanticsProperties.HorizontalScrollAxisRange)
        compose.onNode(hasText(code) and (scrolls or hasAnyAncestor(scrolls))).assertIsDisplayed()
        for (bar in listOf("kotlin", "KOTLIN", "CODE", "Copy code")) {
            compose.onAllNodes(hasText(bar) or hasContentDescription(bar)).assertCountEquals(0)
        }
        compose.onAllNodes(hasText("Language", substring = true)).assertCountEquals(0)
        // An image is its description: a reply loads nothing.
        compose.onNodeWithText("A bowl of dal").assertIsDisplayed()

        val web = compose.onNode(hasText("Recipe at", substring = true))
        val links = textOf(web).getLinkAnnotations(0, textOf(web).length)
        assertEquals(listOf("https://example.com/dal", "HTTP://example.com/up", "www.example.com"), links.map { (it.item as LinkAnnotation.Url).url })
        assertTrue(links.all { it.item.styles?.style?.textDecoration == TextDecoration.Underline }, "links look like links")
        for (link in links) web.performFirstLinkClick { it == link }
        compose.waitForIdle()
        assertEquals(listOf("https://example.com/dal", "http://example.com/up", "https://www.example.com"), opened)

        // Anything else is its words alone: nothing that looks tappable, nothing that is.
        val other = textOf(compose.onNode(hasText("Not for here:", substring = true)))
        assertEquals("Not for here: call them, run, a file, an app, https://x.com or me@example.com.", other.text)
        assertEquals(emptyList(), other.getLinkAnnotations(0, other.length))
        assertTrue(other.spanStyles.none { it.item.textDecoration == TextDecoration.Underline }, "no link styling")
        snapshot("chat-markdown")
    }

    @Test
    fun aProgressNoteRendersLiterallyAsPlainTextWithoutMarkdownOrLinks() {
        val literal = "Checking **[click](https://evil.test)** now"
        val talk =
            MutableStateFlow(
                Conversation(
                    listOf(
                        ChatMessage("q", Speaker.Owner, "Check the docs?"),
                        ChatMessage("n", Speaker.Agent, literal, progressNote = true),
                        ChatMessage("a", Speaker.Agent, "Done."),
                    ),
                ),
            )
        val model = ChatViewModel(chatWith(talk), "optimus")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()

        val node = compose.onNode(hasText(literal, substring = true))
        node.assertIsDisplayed()
        val text = textOf(node)
        assertEquals(literal, text.text, "markdown and link syntax stays literal")
        assertEquals(emptyList(), text.getLinkAnnotations(0, text.length), "no clickable link")
        assertTrue(text.spanStyles.none { it.item.fontWeight == FontWeight.Bold || it.item.textDecoration == TextDecoration.Underline })
    }

    @Test
    fun aFileAnAgentSharedOpensOverTheChatWithAFreshLinkAndClosesBackToIt() {
        val opened = mutableListOf<String>()
        val browser = object : UriHandler { override fun openUri(uri: String) { opened += uri } }
        val share = Uuid.parse("0f0e0d0c-0b0a-4908-8706-050403020100")
        val asked = mutableListOf<Uuid>()
        val reply = "Here it is: [the plan](/s/$share). Not this: [old](/s/${share.toString().uppercase()}).\n\n[Site](https://example.com/site)"
        val talk = MutableStateFlow(Conversation(listOf(ChatMessage("a", Speaker.Agent, reply))))
        val repo =
            object : AgentRepository by chatWith(talk) {
                override suspend fun shareLink(shareId: Uuid): String {
                    asked += shareId
                    if (asked.size > 2) throw RepositoryException(Problem.NotFound, "gone")
                    return "/s/$shareId?ticket=${asked.size - 1}"
                }
            }
        val model = ChatViewModel(repo, "optimus")
        show { CompositionLocalProvider(LocalUriHandler provides browser) { ChatScreen(model, onBack = {}, onOpenProfile = {}) } }
        compose.waitForIdle()

        val line = compose.onNode(hasText("Here it is:", substring = true))
        val site = compose.onNode(hasText("Site")).fetchSemanticsNode().boundsInRoot
        assertEquals(listOf("/s/$share"), textOf(line).getLinkAnnotations(0, textOf(line).length).map { (it.item as LinkAnnotation.Url).url }, "only Renoa's own form is a link")
        line.performFirstLinkClick()
        compose.waitForIdle()
        assertEquals(listOf(share), asked)
        assertEquals(emptyList(), opened, "the file opens in the app, not the browser")
        fun View.all(): List<View> = listOf(this) + ((this as? ViewGroup)?.let { group -> (0 until group.childCount).flatMap { group.getChildAt(it).all() } } ?: emptyList())
        val view = compose.activity.window.decorView.all().filterIsInstance<WebView>().single()
        assertEquals("https://renoa.live/s/$share?ticket=0", shadowOf(view).lastLoadedUrl)
        compose.onNodeWithText("From Optimus").assertIsDisplayed()
        compose.onAllNodes(hasText("Here it is:", substring = true)).assertCountEquals(0)
        compose.onNodeWithContentDescription("Close").performClick()
        compose.waitForIdle()
        compose.onAllNodesWithContentDescription("Close").assertCountEquals(0)

        line.performFirstLinkClick()
        compose.waitForIdle()
        assertEquals(listOf(share, share), asked, "each opening asks for its own link")
        compose.runOnUiThread { compose.activity.onBackPressedDispatcher.onBackPressed() }
        compose.waitForIdle()
        compose.onAllNodesWithContentDescription("Close").assertCountEquals(0)
        compose.onNode(hasText("Here it is:", substring = true)).assertIsDisplayed()

        // A file that cannot be opened says so, over a chat nothing reaches.
        line.performFirstLinkClick()
        compose.onNodeWithText("This file could not be opened. Try again.").assertIsDisplayed()
        compose.onRoot().performTouchInput { click(Offset(site.left + 4f, site.center.y)) }
        compose.waitForIdle()
        assertEquals(emptyList(), opened, "a tap where the chat's web link lies lands on the file")
    }

    @Test
    fun aReplyStillArrivingDrawsEachKindOfBlockAsItArrivesAndNeverBlanks() {
        var text by mutableStateOf(UNFINISHED_REPLY.take(1))
        compose.mainClock.autoAdvance = false
        show { ArrivingReply(text, Modifier.testTag("reply")) }
        compose.mainClock.advanceTimeByFrame()
        val inReply = hasAnyAncestor(hasTestTag("reply"))
        // Its first frame already shows what has arrived, before the stream has parsed any of it.
        compose.onNode(hasText("H") and inReply, useUnmergedTree = true).assertExists()
        // Each block, by the source that completes it and the text it then shows.
        val blocks =
            listOf(
                "**Dal**" to hasText("Here is the plan. Dal", substring = true),
                "## Shopping\n" to (hasText("Shopping") and isHeading()),
                "1. Lentils\n" to hasText("Lentils"),
                "- Basmati\n" to hasText("Basmati"),
                "  - Jasmine\n" to hasText("Jasmine"),
                "| Quinoa | 1 |\n" to hasText("Quinoa", substring = true),
                "> Soak overnight.\n" to hasText("Soak overnight."),
                "listOf(\"dal\"" to hasText("val shopping = listOf(\"dal\"", substring = true),
            )
        for (end in 2..UNFINISHED_REPLY.length + 1) {
            if (end <= UNFINISHED_REPLY.length) compose.runOnUiThread { text = UNFINISHED_REPLY.take(end) }
            compose.mainClock.advanceTimeByFrame()
            // A piece shows by the frame after it arrives, and stays: nothing blanks while the rest is parsed.
            val shown = UNFINISHED_REPLY.take(end - 1)
            for ((source, block) in blocks) {
                if (source in shown) compose.onNode(block and inReply, useUnmergedTree = true).assertExists("$source, with ${shown.length} characters in")
            }
            compose.onNode(hasText("H", substring = true) and inReply, useUnmergedTree = true).assertExists()
        }
    }

    @Test
    fun anOpenChatKeepsWifiQuickAndLetsGoWhenItCloses() {
        val wifi = shadowOf(RuntimeEnvironment.getApplication().getSystemService(Context.WIFI_SERVICE) as WifiManager)
        val model = ChatViewModel(repository, "renoa")
        var open by mutableStateOf(true)
        show { if (open) ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        assertEquals(1, wifi.activeLockCount)
        open = false
        compose.waitForIdle()
        assertEquals(0, wifi.activeLockCount)
    }

    @Test
    fun aReplyTheAgentStartsAgainShowsInEveryFrameAndThenShowsTheNewText() {
        var text by mutableStateOf("abc")
        compose.mainClock.autoAdvance = false
        show { ArrivingReply(text, Modifier.testTag("reply")) }
        compose.mainClock.advanceTimeByFrame()
        val drawn = hasAnyAncestor(hasTestTag("reply")) and SemanticsMatcher.keyIsDefined(SemanticsProperties.Text)
        for (more in listOf("abc and", "abc and some", "abc and some more words")) {
            compose.runOnUiThread { text = more }
            compose.mainClock.advanceTimeByFrame()
        }
        // The agent starts again: the new text does not carry on from the old, with no empty text between.
        compose.runOnUiThread { text = "x" }
        repeat(4) {
            compose.mainClock.advanceTimeByFrame()
            assertTrue(compose.onAllNodes(drawn, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty(), "frame $it after the restart is blank")
        }
        compose.onNode(hasText("x") and hasAnyAncestor(hasTestTag("reply")), useUnmergedTree = true).assertExists()
        compose.onAllNodes(hasText("abc", substring = true), useUnmergedTree = true).assertCountEquals(0)
    }

    @Test
    fun aReplyTheParserCannotReadShowsAsItsPlainText() {
        show { Reply("**Still** here", MarkdownState.Error(StackOverflowError())) }
        compose.onNodeWithText("**Still** here").assertIsDisplayed()
    }

    @Test
    fun aReplyArrivingBecomesItsMessageWithNoBlankFrameAndNoSecondCopy() {
        val talk = MutableStateFlow(Conversation(listOf(ChatMessage("q", Speaker.Owner, "Plan dinner?"))))
        val model = ChatViewModel(chatWith(talk), "optimus")
        compose.mainClock.autoAdvance = false
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        repeat(3) {
            compose.waitForIdle()
            compose.mainClock.advanceTimeByFrame()
        }
        val whole = "Here is the plan: **dal** with rice, and a salad on the side."
        val words = whole.split(" ")
        val start = hasText("Here is", substring = true)
        fun frame(change: (Conversation) -> Conversation) {
            compose.runOnUiThread { talk.update(change) }
            compose.waitForIdle()
            compose.mainClock.advanceTimeByFrame()
        }
        for (n in 1..words.size) {
            frame { it.copy(streaming = StreamingReply("r1", words.take(n).joinToString(" "))) }
            if (n > 2) compose.onAllNodes(start, useUnmergedTree = true).assertCountEquals(1)
        }
        // The message arrives before the reply in progress is cleared, then the reply is cleared.
        frame { it.copy(messages = it.messages + ChatMessage("r1", Speaker.Agent, whole)) }
        compose.onAllNodes(start, useUnmergedTree = true).assertCountEquals(1)
        frame { it.copy(streaming = null) }
        repeat(3) {
            compose.onAllNodes(start, useUnmergedTree = true).assertCountEquals(1)
            compose.mainClock.advanceTimeByFrame()
        }
        compose.onNodeWithText("Here is the plan: dal with rice, and a salad on the side.").assertIsDisplayed()
    }

    /** Selectable replies would catch these drags: a SelectionContainer around a reply fails this test. */
    @Test
    fun aDragThatStartsOnAReplyScrollsTheChat() {
        val talk = MutableStateFlow(Conversation(longChat()))
        val model = ChatViewModel(chatWith(talk), "optimus")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("Question 0 about the week ahead?").assertDoesNotExist()
        // Each drag starts on an agent's reply, the text a long press would select.
        repeat(8) {
            compose.onAllNodes(hasText("Here is what I found for you", substring = true)).onFirst().performTouchInput { swipe(center, center + Offset(0f, 1200f)) }
            compose.waitForIdle()
        }
        compose.waitForIdle()
        compose.onNodeWithText("Question 0 about the week ahead?").assertIsDisplayed()
    }

    private fun textOf(text: String) = textOf(compose.onNodeWithText(text))

    private fun textOf(node: SemanticsNodeInteraction) = node.fetchSemanticsNode().config[SemanticsProperties.Text].single()

    @Test
    fun theKeyboardsSendSendsPutsTheKeyboardAwayAndBringsTheMessageIntoView() {
        val talk = MutableStateFlow(Conversation(longChat()))
        val sent = mutableListOf<String>()
        val model = ChatViewModel(chatWith(talk, sent), "optimus")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        val field = compose.onNodeWithContentDescription("Message Optimus")
        field.performImeAction()
        compose.waitForIdle()
        assertEquals(emptyList(), sent, "nothing typed, nothing sent")
        field.assertIsFocused()

        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(29)
        compose.onNodeWithText("Answer 29. Here is what I found for you, in a few lines.").assertDoesNotExist()
        field.performTextInput("Book the table for eight")
        field.assertIsFocused()
        field.performImeAction()
        compose.waitForIdle()
        assertEquals(listOf("Book the table for eight"), sent)
        field.assertIsNotFocused()
        // The message shows once the repository has it, a moment after the send, and the list goes to it.
        compose.runOnUiThread { talk.update { it.copy(messages = it.messages + ChatMessage("sent", Speaker.Owner, "Book the table for eight")) } }
        compose.waitForIdle()
        compose.onNodeWithText("Book the table for eight").assertIsDisplayed()

        // The newest message keeps a gap above the composer.
        val list = compose.onNode(hasScrollToIndexAction()).fetchSemanticsNode().boundsInRoot
        val newest = compose.onNodeWithText("Book the table for eight").fetchSemanticsNode().boundsInRoot
        assertTrue(list.bottom - newest.bottom >= with(compose.density) { 16.dp.toPx() } - 0.5f, "${list.bottom - newest.bottom} px under the newest message")
        snapshot("chat-sent")
    }

    @Test
    fun aReplyArrivingAtTheBottomIsFollowedAndOneArrivingWhileReadingWaitsBelow() {
        val talk = MutableStateFlow(Conversation(longChat()))
        val model = ChatViewModel(chatWith(talk), "optimus")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        agentSays(talk, "first", "Here is the first of them.")
        compose.waitForIdle()
        compose.onNodeWithText("Here is the first of them.").assertIsDisplayed()

        compose.onNode(hasScrollToIndexAction()).performScrollToIndex(30)
        compose.waitForIdle()
        agentSays(talk, "second", "And here is the second.")
        compose.waitForIdle()
        compose.onNodeWithText("And here is the second.").assertDoesNotExist()
        compose.onNodeWithText("Question 0 about the week ahead?").assertIsDisplayed()
    }

    @Test
    fun aQuestionWaitsAboveTheComposerAndAnsweringPutsItAway() {
        val model = ChatViewModel(repository, "tifa")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("What's the plan for dinner? You were light on fibre at lunch.").assertIsDisplayed()
        snapshot("chat-ask")
        compose.onNodeWithText("Not sure yet").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("What's the plan for dinner? You were light on fibre at lunch.").assertDoesNotExist()
        compose.onNodeWithText("Not sure yet").assertIsDisplayed()
    }

    @Test
    fun aMessageThatDidNotSendSaysSoAndCanBeSentAgainOrDeleted() {
        val retried = mutableListOf<String>()
        val deleted = mutableListOf<String>()
        val notSent =
            object : AgentRepository by repository {
                override fun conversation(agentId: String) =
                    flowOf(Conversation(listOf(ChatMessage("m1", Speaker.Owner, "Book the table for eight.", notSent = true))))

                override suspend fun retry(agentId: String, messageId: String) {
                    retried += messageId
                }

                override suspend fun discard(agentId: String, messageId: String) {
                    deleted += messageId
                }
            }
        val model = ChatViewModel(notSent, "tifa")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("Didn't send · Tap to retry").assertIsDisplayed()
        snapshot("chat-not-sent")
        compose.onNodeWithText("Book the table for eight.").performClick()
        compose.waitForIdle()
        assertEquals(listOf("m1"), retried)
        compose.onNodeWithText("Delete").performClick()
        compose.waitForIdle()
        assertEquals(listOf("m1"), deleted)
    }

    @Test
    fun aLongNameLeavesTheBackButtonClear() {
        val long = "Tifa Lockhart, keeper of the seventh heaven and every meal plan"
        val renamed = MutableStateFlow(repository.agents.value.map { if (it.id == "tifa") it.copy(name = long) else it })
        val model = ChatViewModel(object : AgentRepository by repository { override val agents = renamed }, "tifa")
        var back = 0
        show { ChatScreen(model, onBack = { back++ }, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Back").performClick()
        assertEquals(1, back)
    }

    @Test
    fun typingTurnsStopIntoSendAndAnIdleChatCannotSendNothing() {
        val model = ChatViewModel(repository, "tifa")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Send").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Message Tifa").performTextInput("hello")
        compose.onNodeWithContentDescription("Send").assertIsEnabled()
        snapshot("chat-idle-typing")
    }

    @Test
    fun thePlusSitsLevelWithSendAndOffersPhotosCameraAndFiles() {
        val model = ChatViewModel(repository, "tifa")
        show { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        val plus = compose.onNodeWithContentDescription("Add a photo or file").getUnclippedBoundsInRoot()
        val send = compose.onNodeWithContentDescription("Send").getUnclippedBoundsInRoot()
        assertEquals((send.top + send.bottom) / 2, (plus.top + plus.bottom) / 2, "the + and send sit level")
        compose.onNodeWithContentDescription("Add a photo or file").performClick()
        compose.waitForIdle()
        for (choice in listOf("Photos", "Camera", "Files")) compose.onNodeWithText(choice).assertIsDisplayed()
        snapshot("chat-attach-menu")
    }

    @Test
    fun editingShowsNameWhatItIsForAndTheSwitches() {
        val model = AgentEditorViewModel(repository, EditorMode.Editing("tifa"))
        show(seconds = 2f) { AgentEditorScreen(model, onClose = {}, onFinished = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("Tifa").assertIsDisplayed()
        compose.onNodeWithText("Tracks what you eat and keeps you training.").assertIsDisplayed()
        compose.onNodeWithText("What Tifa can do").assertIsDisplayed()
        compose.onNode(hasText("Calendar")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Name")).assertExists()
        compose.onNodeWithText("Tifa found and added Health itself").assertIsDisplayed()
        snapshot("edit-tifa")
        compose.onNodeWithText("Apps Tifa uses").performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("GitHub") and isToggleable()).performScrollTo().assertIsOn().performClick()
        compose.waitForIdle()
        compose.onNode(hasText("GitHub") and isToggleable()).assertIsOff()
        compose.onNodeWithText("Heartbeat").performScrollTo().assertIsDisplayed()
        snapshot("edit-tifa-apps")
    }

    @Test
    fun whereRenoaCannotChangeAnAgentFromTheAppTheEditorSaysSoAndShowsNoEmptySwitches() {
        val notYet =
            object : AgentRepository by repository {
                override suspend fun profile(agentId: String): AgentProfile = repository.profile(agentId).copy(abilities = emptyList())

                override suspend fun edit(agentId: String, edit: EditProfile): AgentProfile = throw RepositoryException(Problem.NotYet, "not on the Host yet")
            }
        val model = AgentEditorViewModel(notYet, EditorMode.Editing("tifa"))
        show { AgentEditorScreen(model, onClose = {}, onFinished = {}) }
        compose.waitForIdle()
        compose.onAllNodesWithText("What Tifa can do").assertCountEquals(0)
        compose.onNodeWithContentDescription("Name").performTextReplacement("Tifa Lockhart")
        compose.onNodeWithText("Done").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("That can't be changed from the app yet.").assertIsDisplayed()
    }

    @Test
    fun creatingNeedsANameBeforeBringingSomeoneToLife() {
        val model = AgentEditorViewModel(repository, EditorMode.Creating)
        show(seconds = 2f) { AgentEditorScreen(model, onClose = {}, onFinished = {}) }
        compose.waitForIdle()
        compose.onNodeWithText("Bring them to life").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Name").performTextInput("Mira")
        compose.waitForIdle()
        compose.onNodeWithText("Bring Mira to life").assertIsEnabled()
        snapshot("create-mira")
    }

    @Test
    fun signInTakesQrOrCodeAndShowsWhyItStopped() {
        var submitted = 0
        var scanned = 0
        var state: SignInState by mutableStateOf(SignInState.Ready)
        var code by mutableStateOf("")
        show { SignInScreen(state, code, { code = it }, onScanQr = { scanned++ }) { submitted++ } }
        compose.mainClock.advanceTimeBy(3_500)
        compose.waitForIdle()
        compose.onNodeWithText("Your agents,\nin your pocket.").assertIsDisplayed()
        compose.onNodeWithText("Get started").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Scan QR code").performClick()
        assertEquals(1, scanned)
        compose.onNodeWithText("Paste pairing link or passkey code").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Continue with passkey").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Sign-in code").performTextInput("ab12cd")
        compose.onNodeWithText("Continue with passkey").performClick()
        assertEquals(1, submitted)
        assertEquals("ab12cd", code)
        snapshot("sign-in")

        state = SignInState.Working
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Loading").assertIsDisplayed()
        snapshot("sign-in-linking")
        state = SignInState.Failed("That QR code expired or was already used. Generate a fresh QR code and scan again.")
        compose.waitForIdle()
        compose.onNodeWithText("That QR code expired or was already used. Generate a fresh QR code and scan again.").assertIsDisplayed()
        snapshot("sign-in-failed")
    }

    @Test
    fun signInShowsTheWelcomePitchInPaper() {
        show(ThemeName.Paper, seconds = 2f) { SignInScreen(SignInState.Ready, "", {}) {} }
        compose.mainClock.advanceTimeBy(3_500)
        compose.waitForIdle()
        compose.onNodeWithText("Your agents,\nin your pocket.").assertIsDisplayed()
        compose.onNodeWithText("Dal with brown rice, and a quick salad on the side.").assertIsDisplayed()
        compose.onNodeWithText("Get started").assertIsDisplayed()
        snapshot("sign-in-paper")
    }

    @Test
    fun homeLibraryTabListsBoardsAndBoardScreenRendersBlocks() {
        val opened = mutableListOf<String>()
        val homeVm = HomeViewModel(repository)
        show(ThemeName.Paper) {
            HomeScreen(homeVm, onOpenChat = {}, onNewAgent = {}, onOpenBoard = { opened += it })
        }
        compose.waitForIdle()
        compose.onNodeWithText("Library").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Portfolio Snapshot").assertIsDisplayed()
        compose.onNodeWithText("Dinner Ideas").assertIsDisplayed()
        snapshot("home-library")
        compose.onNodeWithText("Portfolio Snapshot").performClick()
        compose.waitForIdle()
        assertEquals(listOf("portfolio-snapshot"), opened)
    }

    @Test
    fun libraryBoardRendersMetricsChartChecklistAndTableInPaper() {
        val boardVm = LibraryBoardViewModel(repository, "portfolio-snapshot")
        show(ThemeName.Paper) {
            LibraryBoardScreen(boardVm, onBack = {}, onOpenBoard = {}, onOpenChat = {})
        }
        compose.waitForIdle()
        compose.onNodeWithText("Portfolio Snapshot").assertIsDisplayed()
        compose.onNodeWithText("₹8.42L").assertIsDisplayed()
        compose.onNodeWithText("Equity Curve").assertIsDisplayed()
        snapshot("library-board-paper")

        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("Check gold ETF allocation"))
        compose.onNodeWithText("Check gold ETF allocation").performClick()
        compose.waitForIdle()
        compose.onNode(hasScrollToNodeAction()).performScrollToNode(hasText("2/2"))
        compose.onNodeWithText("2/2").assertIsDisplayed()
    }

    @Test
    fun libraryBoardRendersInDarkTheme() {
        val darkVm = LibraryBoardViewModel(repository, "portfolio-snapshot")
        show(ThemeName.Graphite) {
            LibraryBoardScreen(darkVm, onBack = {}, onOpenBoard = {}, onOpenChat = {})
        }
        compose.waitForIdle()
        compose.onNodeWithText("Portfolio Snapshot").assertIsDisplayed()
        snapshot("library-board-dark")
    }

    @Test
    fun chatRendersInlineVisualCardsControlsAndClickableLibraryUpdate() {
        val openedBoards = mutableListOf<String>()
        val sentActions = mutableListOf<String>()
        val reply =
            ChatMessage(
                id = "vis-1",
                speaker = Speaker.Agent,
                text = VISUAL_REPLY,
                libraryUpdates =
                    listOf(
                        LibraryToolEvent(
                            action = "upsert",
                            slug = "portfolio-snapshot",
                            title = "Portfolio Snapshot",
                            blockCount = 4,
                        ),
                    ),
            )
        val talk = MutableStateFlow(Conversation(listOf(reply)))
        val repo =
            object : AgentRepository by chatWith(talk) {
                override suspend fun send(
                    agentId: String,
                    text: String,
                    files: List<OutgoingFile>,
                    steer: Boolean,
                ) {
                    sentActions += text
                }
            }
        val model = ChatViewModel(repo, "optimus")
        show(ThemeName.Paper) {
            ChatScreen(model, onBack = {}, onOpenProfile = {}, onOpenBoard = { openedBoards += it })
        }
        compose.waitForIdle()
        compose.onNodeWithText("Weekly Overview").assertIsDisplayed()
        compose.onNodeWithText("₹8.42L").assertIsDisplayed()
        compose.onNodeWithText("Equity Trend").assertIsDisplayed()
        snapshot("chat-visuals-paper")

        compose.onNodeWithText("Rebalance now").performClick()
        compose.waitForIdle()
        assertTrue(sentActions.isEmpty(), "an action pill previews before sending")
        compose.onNodeWithText("Rebalance my portfolio").assertIsDisplayed()
        compose.onNodeWithText("Send").performClick()
        compose.waitForIdle()
        assertEquals(listOf("Rebalance my portfolio"), sentActions)

        compose.onNodeWithText("Saved Portfolio Snapshot").performClick()
        compose.waitForIdle()
        assertEquals(listOf("portfolio-snapshot"), openedBoards)
    }

    @Test
    fun chatVisualsRenderInDarkTheme() {
        val reply =
            ChatMessage(
                id = "vis-dark-1",
                speaker = Speaker.Agent,
                text = VISUAL_REPLY,
                libraryUpdates =
                    listOf(
                        LibraryToolEvent(
                            action = "upsert",
                            slug = "portfolio-snapshot",
                            title = "Portfolio Snapshot",
                            blockCount = 4,
                        ),
                    ),
            )
        val talk = MutableStateFlow(Conversation(listOf(reply)))
        val model = ChatViewModel(chatWith(talk), "optimus")
        show(ThemeName.Graphite) {
            ChatScreen(model, onBack = {}, onOpenProfile = {}, onOpenBoard = {})
        }
        compose.waitForIdle()
        compose.onNodeWithText("Weekly Overview").assertIsDisplayed()
        snapshot("chat-visuals-dark")
    }

    @Test
    fun chatDictationListeningShowsAcousticWaveAndSilkHalo() {
        val app = RuntimeEnvironment.getApplication()
        shadowOf(app).grantPermissions(android.Manifest.permission.RECORD_AUDIO)
        val repo =
            object : AgentRepository by repository {
                override suspend fun dictationToken(): DictationToken =
                    DictationToken("ya29.ui", "proj", "eu", "gemini-transcribe-live-1", "wss://example.com/ws")
            }
        val runner =
            DictationRunner { _, _, events ->
                events.trySend(DictationEvent.Listening)
                events.trySend(DictationEvent.Level(0.72f))
                events.trySend(DictationEvent.Interim("Check my portfolio and update the Library board"))
                object : DictationHandle {
                    override fun stop() {
                        events.trySend(DictationEvent.Stopped)
                    }

                    override fun cancel() = Unit
                }
            }
        val model = ChatViewModel(repo, "tifa", dictationRunner = runner, dictationCache = DictationTokenCache())
        show(ThemeName.Paper) { ChatScreen(model, onBack = {}, onOpenProfile = {}) }
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Dictate").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Listening · tap mic to finish").assertIsDisplayed()
        compose.onNodeWithContentDescription("Stop dictation").assertIsDisplayed()
        snapshot("chat-dictation-paper")
    }
}

private val VISUAL_REPLY =
    """
    Here is your weekly check-in from [Portfolio Snapshot](renoa-library:portfolio-snapshot).

    ```renoa-visual
    {
      "kind": "metrics",
      "title": "Weekly Overview",
      "items": [
        { "label": "Net Value", "value": "₹8.42L", "delta": "+2.4%", "tone": "sage", "spark": [8.12, 8.20, 8.18, 8.31, 8.42] },
        { "label": "Cash Buffer", "value": "₹1.15L", "delta": "13.6%", "tone": "cobalt" }
      ]
    }
    ```

    ```renoa-visual
    {
      "kind": "area",
      "title": "Equity Trend",
      "x": ["Mon", "Tue", "Wed", "Thu", "Fri"],
      "series": [{ "name": "NAV", "values": [8.12, 8.20, 8.18, 8.31, 8.42], "color": "sage" }]
    }
    ```

    ```renoa-visual
    {
      "kind": "controls",
      "title": "Next action",
      "actions": [
        { "label": "Rebalance now", "send": "Rebalance my portfolio", "primary": true },
        { "label": "Hold", "send": "Hold positions this week" }
      ]
    }
    ```
    """.trimIndent()

/** Thursday 29 October 2026, 7:40 PM, when the demo evening is set. */
private val EVENING = java.time.ZonedDateTime.of(2026, 10, 29, 19, 40, 0, 0, java.time.ZoneId.of("Asia/Kolkata"))

/** A reply with each kind of markdown an agent is likely to send. */
private val MARKDOWN_REPLY =
    """
    ## Dinner plan

    Here is **what I found** for tonight:

    - Dal with `brown rice`
    - A side of salad

    ```kotlin
    val cups = mapOf("rice" to 1, "dal" to 2, "salt" to 0, "water" to 4, "ghee" to 1)
    ```

    ![A bowl of dal](https://example.com/dal.png)

    Recipe at [the blog](https://example.com/dal), [the shout](HTTP://example.com/up) or www.example.com.

    Not for here: [call them](tel:5551234), [run](javascript:alert(1)), [a file](content://media/1), [an app](intent://scan#Intent;end), [https://x.com](tel:1) or <me@example.com>.
    """.trimIndent()

/** A reply cut off mid-fence, so that streamed in it passes through every kind of unfinished markdown. */
private val UNFINISHED_REPLY =
    """
    Here is the plan. **Dal** with `brown rice` from [the blog](https://example.com/dal).

    ## Shopping

    1. Lentils
    - Basmati
      - Jasmine

    | Item | Cups |
    | --- | --- |
    | Quinoa | 1 |

    > Soak overnight.

    ```kotlin
    val shopping = listOf("dal", "rice"
    """.trimIndent()
