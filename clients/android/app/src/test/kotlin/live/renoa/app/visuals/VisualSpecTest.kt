package live.renoa.app.visuals

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class VisualSpecTest {
    @Test
    fun parsesAllTwelveDesktopVisualKinds() {
        val metrics =
            parseVisualJson(
                """
                {
                  "kind": "metrics",
                  "title": "Portfolio",
                  "items": [
                    { "label": "Net Value", "value": "₹8.42L", "delta": "+2.4%", "tone": "sage", "spark": [8.1, 8.2, 8.42] },
                    { "label": "Drawdown", "value": "-0.8%", "tone": "clay" }
                  ]
                }
                """,
            )
        val metricsSpec = assertIs<VisualSpec.Metrics>(assertNotNull(metrics).spec)
        assertEquals("Portfolio", metricsSpec.title)
        assertEquals(2, metricsSpec.items.size)
        assertEquals(VisualTone.Sage, metricsSpec.items[0].tone)
        assertEquals(VisualTone.Clay, metricsSpec.items[1].tone)
        assertEquals(listOf(8.1, 8.2, 8.42), metricsSpec.items[0].spark)

        val area =
            parseVisualJson(
                """
                {
                  "kind": "area",
                  "title": "Equity Curve",
                  "x": ["Mon", "Tue", "Wed"],
                  "series": [{ "name": "NAV", "values": [100, 104, 109], "color": "sage" }]
                }
                """,
            )
        assertIs<VisualSpec.Area>(assertNotNull(area).spec)

        val line =
            parseVisualJson(
                """
                {
                  "kind": "line",
                  "x": ["W1", "W2", "W3"],
                  "series": [
                    { "name": "Actual", "values": [10, 15, 22] },
                    { "name": "Target", "values": [12, 16, 20], "color": "cobalt" }
                  ]
                }
                """,
            )
        assertEquals(2, assertIs<VisualSpec.Line>(assertNotNull(line).spec).series.size)

        val bar =
            parseVisualJson(
                """
                {
                  "kind": "bar",
                  "items": [
                    { "label": "Nifty", "value": 42, "color": "cobalt" },
                    { "label": "Gold", "value": 14, "color": "ochre" }
                  ]
                }
                """,
            )
        assertEquals(2, assertIs<VisualSpec.Bar>(assertNotNull(bar).spec).items.size)

        val candles =
            parseVisualJson(
                """
                {
                  "kind": "candlestick",
                  "candles": [
                    { "label": "Mon", "open": 100, "high": 112, "low": 98, "close": 108 },
                    { "label": "Tue", "open": 108, "high": 115, "low": 102, "close": 104 }
                  ]
                }
                """,
            )
        assertEquals(2, assertIs<VisualSpec.Candlestick>(assertNotNull(candles).spec).candles.size)

        val pie =
            parseVisualJson(
                """
                {
                  "kind": "pie",
                  "items": [
                    { "label": "Equity", "value": 70 },
                    { "label": "Debt", "value": 30 }
                  ]
                }
                """,
            )
        assertEquals(2, assertIs<VisualSpec.Pie>(assertNotNull(pie).spec).items.size)

        val radar =
            parseVisualJson(
                """
                {
                  "kind": "radar",
                  "axes": ["Speed", "Safety", "Clarity", "Reach"],
                  "series": [{ "name": "v2", "values": [9, 8, 9, 7] }]
                }
                """,
            )
        assertEquals(4, assertIs<VisualSpec.Radar>(assertNotNull(radar).spec).axes.size)

        val sankey =
            parseVisualJson(
                """
                {
                  "kind": "sankey",
                  "flows": [
                    { "from": "Salary", "to": "SIP", "value": 45 },
                    { "from": "Salary", "to": "Living", "value": 55 },
                    { "from": "SIP", "to": "Index", "value": 30 }
                  ]
                }
                """,
            )
        assertEquals(3, assertIs<VisualSpec.Sankey>(assertNotNull(sankey).spec).flows.size)

        val diagram =
            parseVisualJson(
                """
                {
                  "kind": "diagram",
                  "title": "Sync Flow",
                  "source": "flowchart LR\n  A[Phone] --> B[Host]"
                }
                """,
            )
        assertTrue(assertIs<VisualSpec.Diagram>(assertNotNull(diagram).spec).source.contains("flowchart"))

        val controls =
            parseVisualJson(
                """
                {
                  "kind": "controls",
                  "title": "Next step",
                  "actions": [
                    { "label": "Rebalance now", "send": "Rebalance my portfolio", "primary": true },
                    { "label": "Skip", "send": "Skip rebalance this week" }
                  ]
                }
                """,
            )
        val controlsSpec = assertIs<VisualSpec.Controls>(assertNotNull(controls).spec)
        assertEquals(2, controlsSpec.actions.size)
        assertTrue(controlsSpec.actions[0].primary)

        val table =
            parseVisualJson(
                """
                {
                  "kind": "table",
                  "title": "Holdings",
                  "columns": ["Asset", "Weight"],
                  "rows": [["Equity", "70%"], ["Debt", "30%"]]
                }
                """,
            )
        val tableSpec = assertIs<VisualSpec.Table>(assertNotNull(table).spec)
        assertEquals(listOf("Asset", "Weight"), tableSpec.columns)
        assertEquals(2, tableSpec.rows.size)

        val checklist =
            parseVisualJson(
                """
                {
                  "kind": "checklist",
                  "title": "Weekly review",
                  "items": [
                    { "label": "Check balances", "checked": true, "meta": "Monday" },
                    { "label": "Rebalance", "checked": false }
                  ]
                }
                """,
            )
        val checklistSpec = assertIs<VisualSpec.Checklist>(assertNotNull(checklist).spec)
        assertEquals(2, checklistSpec.items.size)
        assertTrue(checklistSpec.items[0].checked)
        assertEquals("Monday", checklistSpec.items[0].meta)
        assertFalse(checklistSpec.items[1].checked)
    }

    @Test
    fun tableAndChecklistHandleEmptyRowsAndMissingPiecesCleanly() {
        val emptyTable = assertNotNull(parseVisualJson("""{ "kind": "table", "columns": ["Asset", "Weight"], "rows": [] }"""))
        assertTrue(assertIs<VisualSpec.Table>(emptyTable.spec).rows.isEmpty())
        assertNull(parseVisualJson("""{ "kind": "table", "rows": [["Equity"]] }"""), "missing columns")
        assertNull(parseVisualJson("""{ "kind": "table", "columns": [], "rows": [] }"""), "no columns to align to")
        assertNull(parseVisualJson("""{ "kind": "table", "columns": ["A", "B"], "rows": [["only one"]] }"""), "a row missing a column")
        assertNull(parseVisualJson("""{ "kind": "table", "columns": ["A", "B"], "rows": [["one", "two", "three"]] }"""), "a row with too many cells")
        assertNull(parseVisualJson("""{ "kind": "checklist", "items": [] }"""), "a checklist with nothing to check")
        assertNull(parseVisualJson("""{ "kind": "checklist", "items": [{ "label": "  " }] }"""), "a blank checklist item")
        val defaults = assertIs<VisualSpec.Checklist>(assertNotNull(parseVisualJson("""{ "kind": "checklist", "items": [{ "label": "One" }] }""")).spec)
        assertFalse(defaults.items.single().checked, "an item without checked is unchecked")
    }

    @Test
    fun rejectsInvalidGeometryCyclesAndMalformedSpecs() {
        assertNull(parseVisualJson(""))
        assertNull(parseVisualJson("{ not json }"))
        assertNull(parseVisualJson("""{ "kind": "unknown" }"""))
        // Area needs >= 2 x points and matching series lengths
        assertNull(parseVisualJson("""{ "kind": "area", "x": ["A"], "series": [{ "name": "S", "values": [1] }] }"""))
        assertNull(parseVisualJson("""{ "kind": "area", "x": ["A", "B"], "series": [{ "name": "S", "values": [1] }] }"""))
        // Bar rejects duplicate labels
        assertNull(parseVisualJson("""{ "kind": "bar", "items": [{ "label": "A", "value": 1 }, { "label": "A", "value": 2 }] }"""))
        // Candlestick rejects high < max(open, close) or low > min(open, close)
        assertNull(parseVisualJson("""{ "kind": "candlestick", "candles": [{ "label": "M", "open": 100, "high": 95, "low": 90, "close": 105 }] }"""))
        assertNull(parseVisualJson("""{ "kind": "candlestick", "candles": [{ "label": "M", "open": 100, "high": 110, "low": 102, "close": 105 }] }"""))
        // Pie rejects non-positive slice
        assertNull(parseVisualJson("""{ "kind": "pie", "items": [{ "label": "Zero", "value": 0 }] }"""))
        // Radar needs >= 3 axes and at least one positive value
        assertNull(parseVisualJson("""{ "kind": "radar", "axes": ["A", "B"], "series": [{ "name": "S", "values": [1, 2] }] }"""))
        assertNull(parseVisualJson("""{ "kind": "radar", "axes": ["A", "B", "C"], "series": [{ "name": "S", "values": [0, 0, 0] }] }"""))
        // Sankey rejects self-loops and cycles
        assertNull(parseVisualJson("""{ "kind": "sankey", "flows": [{ "from": "A", "to": "A", "value": 5 }] }"""))
        assertNull(
            parseVisualJson(
                """
                {
                  "kind": "sankey",
                  "flows": [
                    { "from": "A", "to": "B", "value": 10 },
                    { "from": "B", "to": "C", "value": 5 },
                    { "from": "C", "to": "A", "value": 2 }
                  ]
                }
                """,
            ),
        )
        // Diagram rejects blank source; controls reject blank label/send
        assertNull(parseVisualJson("""{ "kind": "diagram", "source": "   " }"""))
        assertNull(parseVisualJson("""{ "kind": "controls", "actions": [{ "label": "Go", "send": "  " }] }"""))
    }

    @Test
    fun classifiesVisualAndDiagramFenceLanguages() {
        assertTrue(isVisualJsonFence("renoa-visual"))
        assertTrue(isVisualJsonFence("RENOA-VISUAL"))
        assertTrue(isVisualJsonFence("visual"))
        assertFalse(isVisualJsonFence("mermaid"))
        assertFalse(isVisualJsonFence("kotlin"))
        assertFalse(isVisualJsonFence(null))

        assertTrue(isDiagramFence("mermaid"))
        assertTrue(isDiagramFence("diagram"))
        assertTrue(isDiagramFence("pele"))
        assertTrue(isDiagramFence("MERMAID"))
        assertFalse(isDiagramFence("renoa-visual"))
        assertFalse(isDiagramFence("rust"))
    }
}
