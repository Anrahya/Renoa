package live.renoa.app.library

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class LibraryModelTest {
    @Test
    fun decodesFullHostBoardWithAllSixBlockTypes() {
        val raw =
            """
            {
              "slug": "portfolio-snapshot",
              "title": "Portfolio Snapshot",
              "subtitle": "Weekly holdings",
              "kind": "living",
              "pinned": true,
              "archived": false,
              "revision": "rev-42",
              "agent_id": "renoa",
              "updated_by": "agent",
              "created_at_ms": 1760000000000,
              "updated_at_ms": 1760000100000,
              "blocks": [
                {
                  "type": "checklist",
                  "id": "b1",
                  "title": "Actions",
                  "currency": "INR",
                  "items": [
                    { "id": "i1", "label": "Buy Nifty", "meta": "Upstox", "amount": 15000, "checked": true }
                  ]
                },
                {
                  "type": "entries",
                  "id": "b2",
                  "title": "Notes",
                  "items": [
                    {
                      "id": "e1",
                      "title": "SIP executed",
                      "subtitle": "On time",
                      "status": "success",
                      "status_label": "Done",
                      "fields": [{ "label": "NAV", "value": "241.5" }],
                      "body": "Settled via **UPI**",
                      "date": "2026-10-29"
                    }
                  ]
                },
                {
                  "type": "metrics",
                  "id": "b3",
                  "items": [{ "label": "XIRR", "value": "14.2%", "note": "+0.4%", "status": "success" }]
                },
                {
                  "type": "table",
                  "id": "b4",
                  "columns": ["Asset", "Weight"],
                  "rows": [["Equity", "72%"]]
                },
                {
                  "type": "chart",
                  "id": "b5",
                  "chart_type": "candlestick",
                  "candles": [{ "label": "Mon", "open": 100, "high": 110, "low": 98, "close": 106 }]
                },
                {
                  "type": "markdown",
                  "id": "b6",
                  "body": "See [Dinner Ideas](renoa-library:dinner-ideas)"
                }
              ]
            }
            """.trimIndent()

        val board = libraryJson.decodeFromString(LibraryItem.serializer(), raw)
        assertEquals("portfolio-snapshot", board.slug)
        assertEquals(BoardKind.Living, board.kind)
        assertEquals(UpdatedBy.Agent, board.updatedBy)
        assertEquals(6, board.blocks.size)

        val checklist = assertIs<LibraryBlock.Checklist>(board.blocks[0])
        assertEquals("INR", checklist.currency)
        assertEquals(15000.0, checklist.items.single().amount)

        val entries = assertIs<LibraryBlock.Entries>(board.blocks[1])
        assertEquals(LibraryTone.Success, entries.items.single().status)
        assertEquals("Done", entries.items.single().statusLabel)

        val metrics = assertIs<LibraryBlock.Metrics>(board.blocks[2])
        assertEquals("14.2%", metrics.items.single().value)

        val table = assertIs<LibraryBlock.Table>(board.blocks[3])
        assertEquals(listOf("Asset", "Weight"), table.columns)

        val chart = assertIs<LibraryBlock.Chart>(board.blocks[4])
        assertEquals(LibraryChartType.Candlestick, chart.chartType)
        assertEquals(1, chart.candles.size)

        val md = assertIs<LibraryBlock.Markdown>(board.blocks[5])
        assertTrue(md.body.contains("renoa-library:dinner-ideas"))
    }

    @Test
    fun encodesLibraryPatchWithoutNullOptionals() {
        val patch =
            LibraryPatch(
                operationId = "op-1",
                expectedRevision = "rev-1",
                toggleItem = ToggleChecklistItem("chk1", "i2", true),
            )
        val encoded = libraryJson.encodeToString(LibraryPatch.serializer(), patch)
        assertTrue(encoded.contains("\"operation_id\":\"op-1\""))
        assertTrue(encoded.contains("\"expected_revision\":\"rev-1\""))
        assertTrue(encoded.contains("\"toggle_item\""))
        assertFalse(encoded.contains("add_item"))
        assertFalse(encoded.contains("remove_item"))
        assertFalse(encoded.contains("pinned"))
    }

    @Test
    fun parsesMutatingLibraryToolOutputsAndRejectsReadOnlyOrInvalidSlugs() {
        val saved =
            parseLibraryToolOutput(
                """{"action":"upsert","slug":"portfolio-snapshot","title":"Portfolio Snapshot","block_count":4}""",
            )
        assertNotNull(saved)
        assertEquals("Saved Portfolio Snapshot", saved.headline())
        assertEquals("4 sections", saved.detail())
        assertFalse(saved.isDeleted)

        val appended =
            parseLibraryToolOutput(
                """{"action":"append","slug":"dinner-ideas","title":"Dinner Ideas","item_label":"Paneer tikka"}""",
            )
        assertNotNull(appended)
        assertEquals("Updated Dinner Ideas", appended.headline())
        assertEquals("Added Paneer tikka", appended.detail())

        val deleted =
            parseLibraryToolOutput(
                """{"action":"delete","slug":"old-board","title":"Old Board","deleted":true}""",
            )
        assertNotNull(deleted)
        assertTrue(deleted.isDeleted)
        assertEquals("Removed Old Board", deleted.headline())

        // Read-only actions, unconfirmed deletes, and bad slugs are ignored.
        assertNull(parseLibraryToolOutput("""{"action":"get","slug":"portfolio-snapshot"}"""))
        assertNull(parseLibraryToolOutput("""{"action":"list","slug":"portfolio-snapshot"}"""))
        assertNull(parseLibraryToolOutput("""{"action":"delete","slug":"old-board","deleted":false}"""))
        assertNull(parseLibraryToolOutput("""{"action":"upsert","slug":"../escape"}"""))
        assertNull(parseLibraryToolOutput("""{"action":"upsert","slug":"BadSlug"}"""))
        assertNull(parseLibraryToolOutput("not json"))
    }

    @Test
    fun validatesLibrarySlugsFormatsAmountsAndBuildsFollowUpHeader() {
        assertEquals("portfolio-snapshot", librarySlug("renoa-library:portfolio-snapshot"))
        assertNull(librarySlug("renoa-library:BAD/slug"))
        assertNull(librarySlug("https://example.com"))

        assertEquals("₹15000", formatAmount(15000.0, "INR"))
        assertEquals("$12.50", formatAmount(12.5, "USD"))
        assertEquals("€99", formatAmount(99.0, "EUR"))
        assertEquals("£4.25", formatAmount(4.25, "GBP"))
        assertEquals("JPY 500", formatAmount(500.0, "JPY"))

        assertEquals(
            "(About Library board \"Portfolio Snapshot\", slug `portfolio-snapshot`)\n\nRefresh Nifty weights",
            boardFollowUpMessage("Portfolio Snapshot", "portfolio-snapshot", "Refresh Nifty weights"),
        )
    }
}
