package live.renoa.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import live.renoa.app.theme.ThemeName
import live.renoa.app.visuals.LocalVisualActions
import live.renoa.app.visuals.VisualActions
import live.renoa.app.visuals.VisualBlockView
import live.renoa.app.visuals.parseVisualJson
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class VisualControlsTest : ScreenTest() {
    private val controls =
        """
        {
          "kind": "controls",
          "title": "Next action",
          "actions": [
            { "label": "Rebalance now", "send": "Rebalance my portfolio", "primary": true }
          ]
        }
        """.trimIndent()

    @Test
    fun firstTapPreviewsAndConfirmSendsTheExactPayload() {
        val sent = mutableListOf<String>()
        val edits = mutableListOf<String>()
        val block = checkNotNull(parseVisualJson(controls))
        show(ThemeName.Paper) {
            CompositionLocalProvider(
                LocalVisualActions provides VisualActions(
                    send = { sent += it },
                    edit = { edits += it },
                ),
            ) {
                VisualBlockView(block)
            }
        }
        compose.onNodeWithText("Rebalance now").performClick()
        compose.waitForIdle()
        assertTrue(sent.isEmpty(), "the first tap stages the action, never sends it")
        compose.onNodeWithText("Rebalance my portfolio").assertIsDisplayed()

        compose.onNodeWithText("Edit in composer").performClick()
        compose.waitForIdle()
        assertEquals(listOf("Rebalance my portfolio"), edits)
        assertTrue(sent.isEmpty())

        compose.onNodeWithText("Rebalance now").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Cancel").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Rebalance my portfolio").assertDoesNotExist()
        assertTrue(sent.isEmpty(), "cancelling sends nothing")

        compose.onNodeWithText("Rebalance now").performClick()
        compose.waitForIdle()
        compose.onNodeWithText("Send").performClick()
        compose.waitForIdle()
        assertEquals(listOf("Rebalance my portfolio"), sent)
    }

    @Test
    fun tableAndChecklistCardsRenderTheirContentAndEmptyHint() {
        val table = checkNotNull(parseVisualJson("""{"kind":"table","title":"Holdings","columns":["Asset","Weight"],"rows":[["Equity","70%"],["Debt","30%"]]}"""))
        val empty = checkNotNull(parseVisualJson("""{"kind":"table","title":"Drafts","columns":["Name"],"rows":[]}"""))
        val checklist = checkNotNull(parseVisualJson("""{"kind":"checklist","title":"Review","items":[{"label":"Check balances","checked":true},{"label":"Rebalance"}]}"""))
        show(ThemeName.Paper) {
            Column {
                VisualBlockView(table)
                VisualBlockView(empty)
                VisualBlockView(checklist)
            }
        }
        compose.onNodeWithText("Holdings").assertIsDisplayed()
        compose.onNodeWithText("Equity").assertIsDisplayed()
        compose.onNodeWithText("30%").assertIsDisplayed()
        compose.onNodeWithText("No rows yet.").assertIsDisplayed()
        compose.onNodeWithText("Check balances").assertIsDisplayed()
        compose.onNodeWithText("1/2").assertIsDisplayed()
    }
}
