package live.renoa.app.ui

import android.view.View
import android.view.ViewGroup
import android.webkit.WebView
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performFirstLinkClick
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.ChatMessage
import live.renoa.app.agents.Conversation
import live.renoa.app.agents.FakeAgentRepository
import live.renoa.app.agents.HostAppState
import live.renoa.app.agents.HostLiveApp
import live.renoa.app.agents.HostSite
import live.renoa.app.agents.Speaker
import live.renoa.app.chat.ChatScreen
import live.renoa.app.chat.ChatViewModel
import live.renoa.app.home.HomeScreen
import live.renoa.app.home.HomeViewModel
import org.junit.After
import org.junit.Test
import org.robolectric.Shadows.shadowOf
import java.time.ZoneId
import java.time.ZonedDateTime
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class ArtifactUiTest : ScreenTest() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
    private val evening = ZonedDateTime.of(2026, 10, 29, 19, 40, 0, 0, ZoneId.of("Asia/Kolkata"))

    @After
    fun tearDown() {
        scope.cancel()
    }

    private fun site() = HostSite("demo", "agent", "dist", 2, 12, 1, "/sites/demo/", "https://sites.example.com/sites/demo/")
    private fun app() = HostLiveApp("preview", "agent", "app", "python3 server.py", 20001, HostAppState.Running, null, 1, 1, "/apps/preview/", "https://sites.example.com/apps/preview/")

    @Test
    fun aKnownLiveAppLinkOpensTheSandboxedSheetWithTakeoverOpenInBrowserAndStop() {
        val browser = object : UriHandler {
            val opened = mutableListOf<String>()
            override fun openUri(uri: String) { opened += uri }
        }
        val repo = FakeAgentRepository(scope, siteSeeds = listOf(site()), liveAppSeeds = listOf(app()))
        val talk = MutableStateFlow(Conversation(listOf(ChatMessage("a", Speaker.Agent, "See [the app](https://sites.example.com/apps/preview/) and [elsewhere](https://example.com/x)."))))
        val chatRepo = object : AgentRepository by repo { override fun conversation(agentId: String) = talk }
        val model = ChatViewModel(chatRepo, "optimus")
        show { CompositionLocalProvider(LocalUriHandler provides browser) { ChatScreen(model, onBack = {}, onOpenProfile = {}) } }
        compose.waitForIdle()
        compose.onNode(hasText("See", substring = true)).performFirstLinkClick()
        compose.waitForIdle()
        assertEquals(emptyList(), browser.opened, "a known app link stays in the app")
        compose.onNodeWithText("preview").assertIsDisplayed()
        compose.onNodeWithText("Running").assertIsDisplayed()
        compose.onNodeWithText("Open in browser").assertIsDisplayed()
        compose.onNodeWithText("Stop").assertIsDisplayed()
        compose.onNodeWithContentDescription("Close").assertIsDisplayed()
        val view = compose.activity.window.decorView.all().filterIsInstance<WebView>().single()
        assertEquals("https://sites.example.com/apps/preview/", shadowOf(view).lastLoadedUrl)

        compose.onNodeWithText("Stop").performClick()
        compose.waitForIdle()
        assertEquals(HostAppState.Stopped, runBlocking { repo.hostApps().single().state })
        compose.onNodeWithText("Stopped preview.").assertIsDisplayed()
        compose.onNodeWithText("Stopped").assertIsDisplayed()
        compose.onAllNodesWithText("Stop").fetchSemanticsNodes().let { nodes -> assertTrue(nodes.size <= 1) }

        compose.onNodeWithContentDescription("Expand").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Back to sheet").assertIsDisplayed()
        compose.onNodeWithContentDescription("Close").performClick()
        compose.waitForIdle()
        assertEquals(0, compose.onAllNodesWithText("preview").fetchSemanticsNodes().size)
    }

    @Test
    fun theRenoaTabListsArtifactsAndUnpublishesWithConfirmation() {
        val repo = FakeAgentRepository(scope, now = { evening })
        val model = HomeViewModel(repo)
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { evening }) }
        compose.waitForIdle()
        compose.onNode(hasText("Renoa") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNode(hasText("Artifacts") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Published sites").assertIsDisplayed()
        compose.onNodeWithText("Live apps").assertIsDisplayed()
        compose.onNodeWithText("demo").assertIsDisplayed()
        compose.onNodeWithText("preview").assertIsDisplayed()
        compose.onAllNodesWithText("Preview")[0].performClick()
        compose.waitForIdle()
        compose.onNodeWithText("demo").assertIsDisplayed()
        compose.onNodeWithText("site isn't ready to preview yet", substring = true).assertIsDisplayed()
        compose.onNodeWithContentDescription("Close").performClick()
        compose.waitForIdle()

        compose.onAllNodesWithText("Unpublish")[0].performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Unpublish demo?").assertIsDisplayed()
        compose.onNodeWithText("Confirm").performClick()
        compose.waitForIdle()
        assertEquals(emptyList(), runBlocking { repo.hostSites() })
        // HomeViewModel test can observe the refreshed list; the UI no longer shows demo.
        assertEquals(0, compose.onAllNodesWithText("demo").fetchSemanticsNodes().size)
    }
    @Test
    fun aRefreshedSiteUrlUpdatesThePreviewWebViewAndUnpublishingClosesTheSheet() {
        val browser = object : UriHandler { override fun openUri(uri: String) = Unit }
        val inner = FakeAgentRepository(scope, siteSeeds = listOf(site()), liveAppSeeds = emptyList())
        var currentSite = site()
        var sitePublished = true
        val repo = object : AgentRepository by inner {
            override suspend fun hostSites(): List<HostSite> = if (sitePublished) listOf(currentSite) else emptyList()

            override suspend fun unpublishSite(name: String): Boolean =
                inner.unpublishSite(name).also { if (it) sitePublished = false }
        }
        val talk = MutableStateFlow(Conversation(listOf(ChatMessage("a", Speaker.Agent, "Open [the site](https://sites.example.com/sites/demo/)."))))
        val chatRepo = object : AgentRepository by repo { override fun conversation(agentId: String) = talk }
        val model = ChatViewModel(chatRepo, "optimus")
        show { CompositionLocalProvider(LocalUriHandler provides browser) { ChatScreen(model, onBack = {}, onOpenProfile = {}) } }
        compose.waitForIdle()
        compose.onNode(hasText("Open", substring = true)).performFirstLinkClick()
        compose.waitForIdle()
        fun loadedUrls(): List<String?> = compose.activity.window.decorView.all().filterIsInstance<WebView>().map { shadowOf(it).lastLoadedUrl }
        assertEquals(listOf("https://sites.example.com/sites/demo/"), loadedUrls())

        currentSite = site().copy(url = "https://sites2.example.com/sites/demo/")
        compose.runOnUiThread { scope.launch { model.refreshHostArtifacts() } }
        compose.waitForIdle()
        assertEquals(listOf("https://sites2.example.com/sites/demo/"), loadedUrls(), "a refreshed site url reloads the view")

        compose.onNodeWithText("Unpublish").performClick()
        compose.waitForIdle()
        assertEquals(emptyList(), runBlocking { inner.hostSites() })
        assertTrue(compose.onAllNodesWithContentDescription("Close").fetchSemanticsNodes().isEmpty(), "removing the site closes its preview sheet")
    }

}

private fun View.all(): List<View> = listOf(this) + ((this as? ViewGroup)?.let { group -> (0 until group.childCount).flatMap { group.getChildAt(it).all() } } ?: emptyList())
