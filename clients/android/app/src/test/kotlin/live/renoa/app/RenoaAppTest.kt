package live.renoa.app

import android.provider.Settings
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextClearance
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.junit4.StateRestorationTester
import android.graphics.drawable.ColorDrawable
import androidx.compose.ui.graphics.toArgb
import androidx.core.view.WindowCompat
import live.renoa.app.ui.hasClickLabel
import live.renoa.app.theme.ThemeName
import androidx.lifecycle.ViewModelProvider
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import live.renoa.app.agents.FakeAgentRepository
import live.renoa.app.agents.Link
import live.renoa.app.ui.LOST_AFTER_MILLIS
import live.renoa.app.ui.LOST_WORDS
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.onAllNodesWithText
import live.renoa.app.nav.EntryStores
import live.renoa.app.ui.ScreenTest
import live.renoa.app.signin.SignInCode
import live.renoa.rcp.PairingLink
import live.renoa.rcp.SignInRefused
import org.junit.After
import org.junit.Test
import kotlin.test.assertEquals

/** The whole app on a real activity: the screens, the back stack, and what each screen keeps between visits. */
class RenoaAppTest : ScreenTest() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
    private val repository by lazy { FakeAgentRepository(scope) }

    @After
    fun tearDown() = scope.coroutineContext[Job]!!.cancel()

    private fun start(with: FakeAgentRepository = repository) {
        // The phone's animation scale is off, so no badge loops and the screen can settle.
        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        compose.setContent { RenoaApp({ with }, signedIn = true, signingIn = { _, _ -> }) }
        compose.waitForIdle()
    }

    @Test
    fun aPhoneRenoaNoLongerAcceptsGoesBackToSignInAndSaysWhy() {
        var forgotten = 0
        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        compose.setContent { RenoaApp({ repository }, signedIn = true, signingIn = { _, _ -> }, signedOut = { forgotten++ }) }
        compose.waitForIdle()
        onHome("Tifa, wants you").assertIsDisplayed()

        repository.setLink(Link.Lost)
        compose.waitForIdle()
        compose.onAllNodesWithText(LOST_WORDS).assertCountEquals(0)
        compose.mainClock.advanceTimeBy(LOST_AFTER_MILLIS / 2)
        compose.onAllNodesWithText(LOST_WORDS).assertCountEquals(0)
        compose.mainClock.advanceTimeBy(LOST_AFTER_MILLIS)
        compose.waitForIdle()
        compose.onNodeWithText(LOST_WORDS).assertIsDisplayed()
        onHome("Tifa, wants you").performClick()
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(LOST_AFTER_MILLIS + 500)
        compose.waitForIdle()
        compose.onNodeWithText(LOST_WORDS).assertIsDisplayed()
        repository.setLink(Link.Connected)
        compose.waitForIdle()
        compose.onAllNodesWithText(LOST_WORDS).assertCountEquals(0)

        // Signed out from a chat: Home below it lets go of its view models too.
        repository.setLink(Link.SignedOut)
        compose.waitForIdle()
        assertEquals(1, forgotten, "the sign-in is forgotten once")
        compose.onNodeWithText(SIGNED_OUT).assertIsDisplayed()
        assertEquals(1, ViewModelProvider(compose.activity)[EntryStores::class.java].held, "sign-in alone, so back leaves the app")
    }

    @Test
    fun signingOutTellsRenoaFirstAndStaysSignedInWhenItCannot() {
        var reachable = false
        var revoked = 0
        var forgotten = 0
        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        compose.setContent {
            RenoaApp(
                { repository }, signedIn = true, signingIn = { _, _ -> }, signedOut = { forgotten++ },
                revoke = { check(reachable) { "offline" }; revoked++ },
            )
        }
        compose.onNodeWithText("Settings").performClick()
        compose.waitForIdle()
        fun signOut() {
            compose.onNodeWithText("Sign out").performScrollTo().performClick()
            compose.waitForIdle()
            compose.onAllNodesWithText("Sign out").onLast().performClick()
            compose.waitForIdle()
        }

        signOut()
        assertEquals(0 to 0, revoked to forgotten, "nothing is forgotten while Renoa cannot be told")
        compose.onNodeWithText("Renoa couldn't be reached, so this phone is still signed in. Try again when you're online.").assertIsDisplayed()

        reachable = true
        signOut()
        assertEquals(1 to 1, revoked to forgotten, "Renoa is told, then the phone forgets")
        compose.onAllNodesWithText(SIGNED_OUT).assertCountEquals(0)
        assertEquals(1, ViewModelProvider(compose.activity)[EntryStores::class.java].held, "sign-in alone, so back leaves the app")
    }

    @Test
    fun aNewOwnerSignsUpMeetsRenoaAndLandsOnHomeWithHer() {
        val fresh = FakeAgentRepository(scope, seeds = emptyList())
        start(fresh)
        compose.onNodeWithText("Hi. What should I call you?").assertIsDisplayed()
        compose.onNodeWithText("Continue").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Your name").performTextInput("Yash")
        snapshot("sign-up-1")
        compose.onNodeWithText("Continue").performClick()
        compose.waitForIdle()

        compose.onNodeWithText("How does a usual day go for you, Yash?").assertIsDisplayed()
        compose.onNodeWithText("I work out").performClick()
        compose.waitForIdle()
        snapshot("sign-up-2")
        compose.onNodeWithText("Continue").performClick()
        compose.waitForIdle()

        compose.onNodeWithText("I'm Renoa.").assertIsDisplayed()
        compose.onNodeWithContentDescription("Renoa, resting, your main agent").assertIsDisplayed()
        snapshot("sign-up-3")
        compose.onNodeWithText("Go to Home").assertIsEnabled().performClick()
        compose.waitForIdle()

        assertEquals(listOf("Renoa"), fresh.agents.value.map { it.name })
        compose.onNode(hasContentDescription("your main agent", substring = true)).assertIsDisplayed()
        assertEquals(1, ViewModelProvider(compose.activity)[EntryStores::class.java].held, "only Home is on the stack, so back leaves the app, not sign-up")

        // Her chat is empty, so it offers a start; a starter fills the composer and does not send.
        compose.onNode(hasClickLabel("Open Renoa")).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Say hello to Renoa").assertIsDisplayed()
        snapshot("chat-start")
        compose.onNodeWithText("Plan my meals for this week").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Message Renoa").assert(hasText("Plan my meals for this week"))
        compose.onNodeWithText("Say hello to Renoa").assertIsDisplayed()
        compose.onNodeWithText("What can you help me with?").assertDoesNotExist()
        // The starters wait while the owner types, so a tap never replaces their words.
        compose.onNodeWithContentDescription("Message Renoa").performTextClearance()
        compose.waitForIdle()
        compose.onNodeWithText("What can you help me with?").assertIsDisplayed()
    }

    private fun back() {
        compose.activity.onBackPressedDispatcher.onBackPressed()
        compose.waitForIdle()
    }

    private fun onHome(description: String): SemanticsNodeInteraction = compose.onNodeWithContentDescription(description)

    /** Everyone is on Home; [description] may need scrolling to. */
    private fun inChats(description: String): SemanticsNodeInteraction {
        compose.onAllNodes(hasScrollToNodeAction()).onFirst().performScrollToNode(hasContentDescription(description))
        return compose.onNodeWithContentDescription(description)
    }

    private fun meetSomeoneNew() {
        compose.onNodeWithContentDescription("Meet someone new").performClick()
    }

    private fun makeAnAgent(name: String) {
        meetSomeoneNew()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Name").performTextInput(name)
        compose.onNodeWithText("Bring $name to life").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Message $name").assertIsDisplayed()
    }

    @Test
    fun aSecondAgentCanBeMadeAfterTheFirstFromAnEmptyForm() {
        start()
        makeAnAgent("Mira")
        back()
        inChats("Mira, resting").assertIsDisplayed()

        meetSomeoneNew()
        compose.waitForIdle()
        compose.onNodeWithText("Bring them to life").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Name").performTextInput("Kira")
        compose.onNodeWithText("Bring Kira to life").performClick()
        compose.waitForIdle()

        compose.onNodeWithContentDescription("Message Kira").assertIsDisplayed()
        back()
        inChats("Mira, resting").assertIsDisplayed()
        inChats("Kira, resting").assertIsDisplayed()
    }

    @Test
    fun aProfileCanBeOpenedAndKeptMoreThanOnce() {
        start()
        onHome("Tifa, wants you").performClick()
        compose.waitForIdle()

        compose.onNodeWithText("Tifa").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Name").performTextReplacement("Tifa B")
        compose.onNodeWithText("Done").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Message Tifa B").assertIsDisplayed()

        compose.onNodeWithText("Tifa B").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Tifa B").assertIsDisplayed()
        compose.onNodeWithContentDescription("Name").performTextReplacement("Tifa C")
        compose.onNodeWithText("Done").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Message Tifa C").assertIsDisplayed()
    }

    @Test
    fun signingInWithACodeOpensHomeAndAFailureSaysWhatToDo() {
        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        val codes = mutableListOf<SignInCode>()
        var refuse = true
        compose.setContent {
            RenoaApp({ repository }, signedIn = false, signingIn = { code, _ ->
                codes += code
                if (refuse) throw SignInRefused(401, "authentication_failed", "authentication failed")
            })
        }
        compose.waitForIdle()
        compose.onNodeWithText("Get started").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Paste pairing link or passkey code").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Continue with passkey").assertIsNotEnabled()
        compose.onNodeWithContentDescription("Sign-in code").performTextInput("ab12cd")
        compose.onNodeWithText("Continue with passkey").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("That code didn't work. A setup code works once, for 30 minutes.").assertIsDisplayed()

        refuse = false
        compose.onNodeWithText("Continue with passkey").performClick()
        compose.waitForIdle()
        assertEquals(listOf<SignInCode>(SignInCode.Setup("ab12cd"), SignInCode.Setup("ab12cd")), codes)
        compose.onNodeWithContentDescription("Meet someone new").assertIsDisplayed()
    }

    @Test
    fun confirmingAnExternalQrLinkPairsAndOpensHome() {
        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        val link = PairingLink("https://my.renoa.box", "ab".repeat(32))
        val received = mutableListOf<SignInCode>()
        var pending by mutableStateOf<PairingLink?>(link)
        var changed = 0
        compose.setContent {
            RenoaApp(
                repository = { repository },
                signedIn = false,
                signingIn = { code, _ -> received += code },
                pendingPair = pending,
                onPendingPairHandled = { pending = null },
                onSignInChanged = { changed++ },
            )
        }
        compose.waitForIdle()
        compose.onNodeWithText("Connect to my.renoa.box?").assertIsDisplayed()
        compose.onNodeWithText("Connect").performClick()
        compose.waitForIdle()
        assertEquals(listOf<SignInCode>(SignInCode.Pair(link)), received)
        assertEquals(1, changed)
        compose.onNodeWithContentDescription("Meet someone new").assertIsDisplayed()
    }

    @Test
    fun confirmingAnExternalQrLinkWhileSignedInSignsOutAndPairsNewServer() {
        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        val link = PairingLink("https://other.renoa.box", "cd".repeat(32))
        val events = mutableListOf<String>()
        var pending by mutableStateOf<PairingLink?>(link)
        compose.setContent {
            RenoaApp(
                repository = { repository },
                signedIn = true,
                signingIn = { code, _ -> events += "pair:${(code as SignInCode.Pair).link.origin}" },
                signedOut = { events += "signedOut" },
                revoke = { events += "revoke" },
                pendingPair = pending,
                onPendingPairHandled = { pending = null },
                onSignInChanged = { events += "originChanged" },
            )
        }
        compose.waitForIdle()
        compose.onNodeWithText("Connect to other.renoa.box?").assertIsDisplayed()
        compose.onNodeWithText("Connect").performClick()
        compose.waitForIdle()
        assertEquals(
            listOf("revoke", "signedOut", "originChanged", "pair:https://other.renoa.box", "originChanged"),
            events,
        )
        compose.onNodeWithContentDescription("Meet someone new").assertIsDisplayed()
    }

    @Test
    fun aRotationKeepsTheFormAndLeavingTheScreenDoesNot() {
        val restoration = StateRestorationTester(compose)
        Settings.Global.putFloat(compose.activity.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        restoration.setContent { RenoaApp({ repository }, signedIn = true, signingIn = { _, _ -> }) }
        compose.waitForIdle()
        meetSomeoneNew()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Name").performTextInput("Mira")

        restoration.emulateSavedInstanceStateRestore()
        compose.waitForIdle()
        compose.onNodeWithText("Bring Mira to life").assertIsEnabled()

        back()
        meetSomeoneNew()
        compose.waitForIdle()
        compose.onNodeWithText("Bring them to life").assertIsNotEnabled()
    }

    @Test
    fun aScreenThatHasLeftHoldsNothing() {
        start()
        val stores = ViewModelProvider(compose.activity)[EntryStores::class.java]
        assertEquals(1, stores.held, "only Home is on the stack; the sign-in screen is gone")

        makeAnAgent("Mira")
        assertEquals(2, stores.held, "Home and the new agent's chat; the create screen was replaced")

        back()
        assertEquals(1, stores.held)
    }

    @Test
    fun theWindowAndBarsFollowThePhoneUntilSettingsPicksTheOtherTheme() {
        start()
        val window = compose.activity.window
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        fun lightBars() = controller.isAppearanceLightStatusBars to controller.isAppearanceLightNavigationBars
        fun ground() = (window.decorView.background as ColorDrawable).color
        assertEquals(true to true, lightBars(), "a phone in light mode opens on Paper, with dark icons")
        assertEquals(ThemeName.Paper.colors.background.toArgb(), ground())
        compose.onNode(hasText("Settings") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Theme: System").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Graphite").performClick()
        compose.waitForIdle()
        assertEquals(false to false, lightBars(), "Settings picks Graphite, with light icons")
        assertEquals(ThemeName.Graphite.colors.background.toArgb(), ground(), "and the window under every screen")
    }
}
