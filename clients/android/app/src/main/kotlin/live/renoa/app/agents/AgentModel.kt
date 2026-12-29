package live.renoa.app.agents

import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

/** One provider-qualified model and reasoning choice, as the Host stores and reports it. */
@Serializable
data class AgentModelChoice(
    val provider: String,
    val model: String,
    val reasoning: String? = null,
) {
    val selectionId: String get() = "$provider/$model"
}

/** One selectable model in the Host's options catalog (`GET /v1/host/agents/options`). */
@Serializable
data class ModelOption(
    val provider: String,
    val model: String,
    val name: String = model,
    @SerialName("reasoning_levels") val reasoningLevels: List<String> = emptyList(),
    @SerialName("default_reasoning") val defaultReasoning: String? = null,
) {
    val selectionId: String get() = "$provider/$model"

    fun choice(reasoning: String? = defaultReasoning): AgentModelChoice = AgentModelChoice(provider, model, reasoning)
}

/** The Host's selectable model catalog and the default a new agent starts from. */
@Serializable
data class ModelCatalog(
    val models: List<ModelOption> = emptyList(),
    @SerialName("default_model") val defaultModel: AgentModelChoice? = null,
) {
    fun optionFor(choice: AgentModelChoice?): ModelOption? =
        choice?.let { wanted -> models.firstOrNull { it.provider == wanted.provider && it.model == wanted.model } }

    fun labelFor(choice: AgentModelChoice?): String? =
        optionFor(choice)?.name?.takeIf { it.isNotBlank() } ?: choice?.model?.takeIf { it.isNotBlank() }

    fun reasoningLevelsFor(choice: AgentModelChoice?): List<String> =
        optionFor(choice)?.reasoningLevels ?: emptyList()

    fun defaultChoice(): AgentModelChoice? = defaultModel ?: models.firstOrNull()?.choice()
}

/**
 * Inputs the owner's `/model` and `/reasoning` controls accept, exactly as the node parses them:
 * `/model <provider/model> [reasoning]` and `/reasoning <level>`.
 */
fun modelSwitchCommand(selectionId: String, reasoning: String? = null): String {
    val id = selectionId.trim()
    require(id.isNotEmpty() && id.none(Char::isWhitespace)) { "A selection name is one non-empty word." }
    val level = reasoning?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }
    return if (level == null) "/model $id" else "/model $id $level"
}

fun reasoningSwitchCommand(level: String): String {
    val clean = level.trim().lowercase()
    require(clean.isNotEmpty() && clean.none(Char::isWhitespace)) { "A reasoning level is one non-empty word." }
    return "/reasoning $clean"
}

/** A reasoning level as the owner reads it, matching the Host's names. */
fun reasoningLabel(level: String?): String? =
    when (level?.trim()?.lowercase()) {
        null -> null
        "off" -> "Off"
        "minimal" -> "Minimal"
        "low" -> "Low"
        "medium" -> "Medium"
        "high" -> "High"
        "xhigh" -> "Extra high"
        "max" -> "Max"
        else -> level.trim().replaceFirstChar { it.uppercase() }
    }

/** Reads the Host's options catalog once per launch; a failed read is tried again next time. */
internal class ModelCatalogCache(private val fetch: suspend () -> ModelCatalog) {
    private val lock = Mutex()
    private var cached: ModelCatalog? = null

    suspend fun get(): ModelCatalog =
        lock.withLock {
            cached ?: fetch().also { cached = it }
        }
}
