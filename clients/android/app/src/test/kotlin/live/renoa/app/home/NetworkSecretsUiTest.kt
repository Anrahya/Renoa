package live.renoa.app.home

import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.filter
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.CreateNetworkSecret
import live.renoa.app.agents.FakeAgentRepository
import live.renoa.app.agents.NetworkSecret
import live.renoa.app.agents.NetworkSecretAuthFormat
import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import live.renoa.app.ui.ScreenTest
import java.time.ZonedDateTime
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals

class NetworkSecretsUiTest : ScreenTest() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
    private val evening = ZonedDateTime.parse("2026-10-29T18:10:00+01:00[Europe/London]")

    @AfterTest
    fun tearDown() = scope.coroutineContext[Job]!!.cancel()

    @Test
    fun settingsOpensNetworkSecretsAndConfirmsRemoval() {
        val seeded =
            listOf(
                NetworkSecret(
                    "00000000-0000-4000-8000-000000000100", "Payments", listOf("api.example.com"),
                    NetworkSecretAuthFormat.Header("x-api-key"), "MY_SERVICE_KEY", 10, 10,
                ),
            )
        val repository = FakeAgentRepository(scope, now = { evening }, secretSeeds = seeded)
        val model = HomeViewModel(repository)
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { evening }) }
        compose.waitForIdle()
        compose.onNode(hasText("Settings") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Network secrets").performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Payments").assertIsDisplayed()
        compose.onNodeWithText("MY_SERVICE_KEY").assertIsDisplayed()
        compose.onNodeWithText("Header: x-api-key").assertIsDisplayed()
        compose.onNodeWithText("Allowed hosts: api.example.com").assertIsDisplayed()

        compose.onNodeWithText("Add secret").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Add network secret").assertIsDisplayed()
        compose.onNodeWithText("Paste .env").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Apply").assertIsDisplayed()
        compose.onNodeWithText("Cancel").performClick()
        compose.waitForIdle()

        compose.onNodeWithText("Remove").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Remove Payments?").assertIsDisplayed()
        compose.onAllNodesWithText("Remove")
            .filter(hasAnyAncestor(SemanticsMatcher.expectValue(SemanticsProperties.PaneTitle, "Remove Payments?")))
            .onFirst().performClick()
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(1_000)
        compose.waitForIdle()
        compose.onNodeWithText("No network secrets yet").assertIsDisplayed()
    }

    @Test
    fun envPasteFillsTheFormAndRetryReusesTheOperationId() {
        val inner = FakeAgentRepository(scope, now = { evening })
        val operationIds = mutableListOf<String>()
        var failOnce = true
        val repository =
            object : AgentRepository by inner {
                override suspend fun createNetworkSecret(request: CreateNetworkSecret): NetworkSecret {
                    operationIds += request.operationId
                    if (failOnce) {
                        failOnce = false
                        throw RepositoryException(Problem.Unavailable, "offline")
                    }
                    return inner.createNetworkSecret(request)
                }
            }
        val model = HomeViewModel(repository)
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { evening }) }
        compose.waitForIdle()
        compose.onNode(hasText("Settings") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Network secrets").performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Add secret").performClick()
        compose.waitForIdle()

        compose.onNodeWithText("Paste .env").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Pasted line").performTextInput("# comment\nSERVICE_KEY=sk-abc=123")
        compose.onNodeWithText("Apply").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Secret name").assertTextContains("Service Key")
        compose.onNodeWithContentDescription("Allowed hosts").performScrollTo().performTextInput("service.example.com")
        compose.onNodeWithText("Save secret").performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Could not reach Renoa. Check your connection and try again.").assertIsDisplayed()
        compose.onNodeWithText("Save secret").performScrollTo().performClick()
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(500)
        compose.waitForIdle()
        assertEquals(1, operationIds.toSet().size, "retrying unchanged input must reuse one operation id")
        assertEquals(2, operationIds.size)
        compose.onNodeWithText("Service Key").assertIsDisplayed()
        compose.onNodeWithText("SERVICE_KEY").assertIsDisplayed()
    }

    @Test
    fun closeIsIgnoredWhileSavingAndRetryReusesTheOperationId() {
        val inner = FakeAgentRepository(scope, now = { evening })
        val release = CompletableDeferred<Unit>()
        val operationIds = mutableListOf<String>()
        var first = true
        val repository =
            object : AgentRepository by inner {
                override suspend fun createNetworkSecret(request: CreateNetworkSecret): NetworkSecret {
                    operationIds += request.operationId
                    if (first) {
                        first = false
                        release.await()
                        throw RepositoryException(Problem.Unavailable, "offline")
                    }
                    return inner.createNetworkSecret(request)
                }
            }
        val model = HomeViewModel(repository)
        show { HomeScreen(model, onOpenChat = {}, onNewAgent = {}, now = { evening }) }
        compose.waitForIdle()
        compose.onNode(hasText("Settings") and isSelectable()).performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Network secrets").performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Add secret").performClick()
        compose.waitForIdle()
        compose.onNodeWithContentDescription("Secret name").performTextInput("Payments")
        compose.onNodeWithContentDescription("Secret value").performTextInput("sk-real-secret")
        compose.onNodeWithContentDescription("Allowed hosts").performScrollTo().performTextInput("api.example.com")
        compose.onNodeWithContentDescription("Placeholder name").performScrollTo().performTextInput("MY_SERVICE_KEY")
        compose.onNodeWithText("Save secret").performScrollTo().performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Saving…").assertIsDisplayed()

        compose.onNodeWithContentDescription("Close").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Add network secret").assertIsDisplayed()
        assertEquals(1, operationIds.size)

        release.complete(Unit)
        compose.waitForIdle()
        compose.onNodeWithText("Could not reach Renoa. Check your connection and try again.").assertIsDisplayed()
        compose.onNodeWithText("Save secret").performScrollTo().performClick()
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(500)
        compose.waitForIdle()
        assertEquals(2, operationIds.size)
        assertEquals(1, operationIds.toSet().size, "closing while busy must not discard the operation id")
        compose.onNodeWithText("Payments").assertIsDisplayed()
        compose.onNodeWithText("MY_SERVICE_KEY").assertIsDisplayed()
    }
}
