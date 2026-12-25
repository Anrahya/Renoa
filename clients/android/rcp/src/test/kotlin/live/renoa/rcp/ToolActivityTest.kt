package live.renoa.rcp

import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class ToolActivityTest {
    @Test
    fun unwrapsToolExecuteMcpAndHostReferencesIntoCleanHumanActivity() {
        val github =
            classifyExecutionTool(
                name = "tool_execute",
                arguments = buildJsonObject { put("tool_name", "mcp:github-mcp:9af12c:list_issues") },
            )
        assertEquals("github", github.service)
        assertEquals("GitHub", github.title)
        assertEquals("Checking GitHub", github.summary)
        assertFalse(github.isAgent)

        val exa =
            classifyExecutionTool(
                name = "tool_execute",
                arguments = buildJsonObject { put("reference", "mcp:exa-mcp:deadbeef:search_web") },
                activity = "Searching recent threads",
            )
        assertEquals("exa", exa.service)
        assertEquals("Exa", exa.title)
        assertEquals("Searching recent threads", exa.summary)

        val memory =
            classifyExecutionTool(
                name = "host:renoa.memory:1:recall",
                arguments = JsonObject(emptyMap()),
            )
        assertEquals("memory", memory.service)
        assertEquals("Memory", memory.title)
    }

    @Test
    fun classifiesTeammateDelegationAndBuiltInCapabilities() {
        val peer =
            classifyExecutionTool(
                name = "message_agent",
                arguments = buildJsonObject { put("to", "Kai'Sa"); put("text", "Find three posts") },
            )
        assertTrue(peer.isAgent)
        assertEquals("agent:Kai'Sa", peer.service)
        assertEquals("Kai'Sa", peer.title)
        assertEquals("Working with Kai'Sa", peer.summary)

        val script = classifyExecutionTool("code_mode", JsonObject(emptyMap()))
        assertEquals("script", script.service)
        assertEquals("Script", script.title)

        val unknown = classifyExecutionTool("mcp:upstox_api:1234:get_holdings", JsonObject(mapOf("x" to JsonPrimitive(1))))
        assertEquals("upstox", unknown.service)
        assertEquals("Upstox", unknown.title)
        assertEquals("Checking Upstox", unknown.summary)
    }

    @Test
    fun distinguishesOfficialDesktopBrandsAndDoubleUnderscoreMcpTools() {
        val gmail = classifyExecutionTool("mcp__gmail__list_messages", JsonObject(emptyMap()))
        assertEquals("gmail", gmail.service)
        assertEquals("Gmail", gmail.title)

        val drive = classifyExecutionTool("mcp:google-drive-mcp:abc:search_files", JsonObject(emptyMap()))
        assertEquals("google-drive", drive.service)
        assertEquals("Google Drive", drive.title)

        val cal = classifyExecutionTool("mcp:gcal:abc:list_events", JsonObject(emptyMap()))
        assertEquals("google-calendar", cal.service)
        assertEquals("Google Calendar", cal.title)

        val browseExa =
            classifyExecutionTool(
                name = "tool_execute",
                arguments = buildJsonObject { put("reference", "mcp:browse:4f8fae7c:exa_search") },
            )
        assertEquals("exa", browseExa.service)
        assertEquals("Exa", browseExa.title)

        val groww = classifyExecutionTool("mcp:groww-mcp:123:get_portfolio", JsonObject(emptyMap()))
        assertEquals("groww", groww.service)
        assertEquals("Groww", groww.title)

        val colab = classifyExecutionTool("mcp:colab:123:run_cell", JsonObject(emptyMap()))
        assertEquals("colab", colab.service)
        assertEquals("Colab", colab.title)

        val agentMail = classifyExecutionTool("mcp:agentmail:123:send_email", JsonObject(emptyMap()))
        assertEquals("agentmail", agentMail.service)
        assertEquals("AgentMail", agentMail.title)

        val x = classifyExecutionTool("mcp:x-mcp:123:search_posts", JsonObject(emptyMap()))
        assertEquals("x", x.service)
        assertEquals("X", x.title)
    }
}
