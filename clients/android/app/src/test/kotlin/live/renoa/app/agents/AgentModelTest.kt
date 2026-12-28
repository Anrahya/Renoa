package live.renoa.app.agents

import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue

class AgentModelTest {
    private val json = Json { ignoreUnknownKeys = true }

    @Test
    fun anAgentRecordKeepsItsOperationalModelAndReasoning() {
        val record =
            json.decodeFromString(
                AgentRecord.serializer(),
                """
                {
                  "id": "agent-1",
                  "name": "Kcal",
                  "created_at_ms": 1,
                  "operational": {
                    "instructions": "Help.",
                    "purpose": "Count my calories.",
                    "model": {
                      "provider": "anthropic",
                      "model": "claude-sonnet-5-6",
                      "reasoning": "medium"
                    }
                  }
                }
                """.trimIndent(),
            )
        assertEquals("Count my calories.", record.operational.purpose)
        assertEquals(AgentModelChoice("anthropic", "claude-sonnet-5-6", "medium"), record.operational.model)
        assertEquals("anthropic/claude-sonnet-5-6", record.operational.model?.selectionId)
    }

    @Test
    fun anAgentWithoutAModelLeavesItEmpty() {
        val record =
            json.decodeFromString(
                AgentRecord.serializer(),
                """{"id":"agent-1","name":"Kcal","operational":{"instructions":"Help."}}""",
            )
        assertNull(record.operational.model)
    }

    @Test
    fun theOptionsCatalogDecodesModelsReasoningLevelsAndDefault() {
        val catalog =
            json.decodeFromString(
                ModelCatalog.serializer(),
                """
                {
                  "native_tools": ["read_file"],
                  "models": [
                    {
                      "provider": "anthropic",
                      "model": "claude-sonnet-5-6",
                      "name": "Sonnet 5.6",
                      "reasoning_levels": ["low", "medium", "high"],
                      "default_reasoning": "medium"
                    },
                    {
                      "provider": "xai",
                      "model": "grok-4.7",
                      "name": "Grok 4.7",
                      "reasoning_levels": ["high"],
                      "default_reasoning": "high"
                    }
                  ],
                  "default_model": {
                    "provider": "anthropic",
                    "model": "claude-sonnet-5-6",
                    "reasoning": "medium"
                  }
                }
                """.trimIndent(),
            )
        assertEquals(listOf("anthropic/claude-sonnet-5-6", "xai/grok-4.7"), catalog.models.map { it.selectionId })
        assertEquals(listOf("low", "medium", "high"), catalog.models.first().reasoningLevels)
        assertEquals("Sonnet 5.6", catalog.labelFor(catalog.defaultModel))
        assertEquals(listOf("high"), catalog.reasoningLevelsFor(AgentModelChoice("xai", "grok-4.7", "high")))
        assertEquals(AgentModelChoice("anthropic", "claude-sonnet-5-6", "medium"), catalog.defaultChoice())
    }

    @Test
    fun modelAndReasoningCommandsMatchTheNodesExactSyntax() {
        assertEquals("/model anthropic/claude-sonnet-5-6", modelSwitchCommand("anthropic/claude-sonnet-5-6"))
        assertEquals("/model anthropic/claude-sonnet-5-6 medium", modelSwitchCommand("anthropic/claude-sonnet-5-6", " medium "))
        assertEquals("/model xai/grok-4.7 high", modelSwitchCommand(" xai/grok-4.7 ", "HIGH"))
        assertEquals("/reasoning low", reasoningSwitchCommand("Low"))
        assertEquals("/reasoning xhigh", reasoningSwitchCommand("XHIGH"))

        assertFailsWith<IllegalArgumentException> { modelSwitchCommand("") }
        assertFailsWith<IllegalArgumentException> { modelSwitchCommand("two words") }
        assertFailsWith<IllegalArgumentException> { reasoningSwitchCommand("  ") }
        assertFailsWith<IllegalArgumentException> { reasoningSwitchCommand("low high") }
    }

    @Test
    fun reasoningLevelsReadLikeTheHostsNames() {
        assertEquals("Off", reasoningLabel("off"))
        assertEquals("Extra high", reasoningLabel("xhigh"))
        assertEquals("Max", reasoningLabel("MAX"))
        assertEquals("Unknown", reasoningLabel("unknown"))
        assertNull(reasoningLabel(null))
    }

    @Test
    fun theCatalogIsReadOnceAndKept() = runTest {
        var reads = 0
        val cache =
            ModelCatalogCache {
                reads++
                ModelCatalog(models = listOf(ModelOption("xai", "grok-4.7", "Grok 4.7", listOf("high"), "high")))
            }
        val first = cache.get()
        val second = cache.get()
        assertEquals(first, second)
        assertEquals(1, reads)
    }

    @Test
    fun aFailedCatalogReadIsTriedAgainNextTime() = runTest {
        var reads = 0
        val cache =
            ModelCatalogCache {
                reads++
                if (reads == 1) throw RepositoryException(Problem.Unavailable, "not now")
                ModelCatalog(defaultModel = AgentModelChoice("xai", "grok-4.7", "high"))
            }
        assertFailsWith<RepositoryException> { cache.get() }
        assertTrue(cache.get().models.isEmpty())
        assertEquals(2, reads)
    }
}
