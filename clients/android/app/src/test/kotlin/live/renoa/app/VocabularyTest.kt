package live.renoa.app

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/**
 * Nothing the app says uses plumbing words: no tool names, URLs, model names or context. The
 * app's words live in string literals and resources, so this reads every one.
 */
class VocabularyTest {
    private val banned =
        Regex(
            "\\b(rcp|mcp|https?|wss?|tools?|models?|prompts?|tokens?|json|websocket|api|endpoint|sockets?|context|bearer|credentials?|plugins?|extensions?|repos?|repositor(?:y|ies))\\b|://",
            RegexOption.IGNORE_CASE,
        )
    private val literal = Regex("\"((?:[^\"\\\\\\n]|\\\\.)*)\"")

    /** Literals the app uses but never shows, each with where it lives. */
    private val unshown = setOf(
        // The address a bare www. link in a reply opens.
        "ReplyLinks.kt" to "https://\$uri",
        // Endpoints only find a service's mark; "mcp" is a word taken out of an app's name.
        "FakeWorld.kt" to "https://mcp.agentmail.to/mcp",
        "FakeWorld.kt" to "https://api.github.com/mcp",
        "FakeWorld.kt" to "https://mcp.exa.ai/mcp",
        "AppsPage.kt" to "mcp",
        // Dictation wire-protocol keys, route, and headers — never shown to the owner.
        "HostDictation.kt" to "/v1/host/dictation/token",
        "DictationProtocol.kt" to "model",
        "DictationProtocol.kt" to "projects/\${token.projectId}/locations/\${token.location}/publishers/google/models/\${token.modelName}",
        "DictationSession.kt" to "wss://",
        "DictationSession.kt" to "ws://127.0.0.1:",
        "DictationSession.kt" to "Bearer \${token.accessToken}",
        // Network secret wire tag for standard auth; never shown to the owner.
        "HostSecrets.kt" to "bearer",
        // Owner slash-command syntax sent to the node; never shown to the owner.
        "AgentModel.kt" to "/model \$id",
        "AgentModel.kt" to "/model \$id \$level",
        "AgentModel.kt" to "\$provider/\$model",
    )

    private fun sources(): List<File> =
        File("src/main/kotlin").walkTopDown().filter { it.extension == "kt" }.toList()

    @Test
    fun theScanFindsTheAppsWords() {
        val literals = sources().flatMap { file -> literal.findAll(file.readText()).map { it.groupValues[1] }.toList() }
        assertTrue(sources().size > 20, "expected to find the app's sources, found ${sources().size}")
        assertTrue("Continue with passkey" in literals && "Meet someone new" in literals, "the scan is not reading string literals")
    }

    @Test
    fun noStringTheAppCanShowUsesPlumbingVocabulary() {
        val offences = mutableListOf<String>()
        val found = mutableSetOf<Pair<String, String>>()
        for (file in sources()) {
            for (match in literal.findAll(file.readText())) {
                val text = match.groupValues[1]
                if (file.name to text in unshown) found += file.name to text else if (banned.containsMatchIn(text)) offences += "${file.name}: \"$text\""
            }
        }
        assertEquals(emptyList(), offences)
        assertEquals(unshown, found, "an exemption that matches nothing should go")
    }

    @Test
    fun theResourceStringsAreFreeOfPlumbingVocabularyToo() {
        val strings = File("src/main/res/values/strings.xml").readText()
        assertEquals(emptyList(), banned.findAll(strings.replace(Regex("<[^>]*>"), " ")).map { it.value }.toList())
    }
}
