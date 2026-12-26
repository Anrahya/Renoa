package live.renoa.app.library

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import java.util.Locale
import kotlin.math.abs
import kotlin.math.round

@OptIn(ExperimentalSerializationApi::class)
internal val libraryJson =
    Json {
        ignoreUnknownKeys = true
        encodeDefaults = false
        explicitNulls = false
    }

@Serializable
enum class BoardKind {
    @SerialName("living") Living,
    @SerialName("brief") Brief,
    ;

    val label: String
        get() =
            when (this) {
                Living -> "Living"
                Brief -> "Brief"
            }
}

@Serializable
enum class UpdatedBy {
    @SerialName("owner") Owner,
    @SerialName("agent") Agent,
    ;

    val label: String
        get() =
            when (this) {
                Owner -> "Edited by you"
                Agent -> "Updated by Renoa"
            }
}

@Serializable
enum class LibraryTone {
    @SerialName("neutral") Neutral,
    @SerialName("success") Success,
    @SerialName("warning") Warning,
    @SerialName("danger") Danger,
    @SerialName("info") Info,
}

@Serializable
enum class LibraryChartType {
    @SerialName("area") Area,
    @SerialName("line") Line,
    @SerialName("bar") Bar,
    @SerialName("candlestick") Candlestick,
    @SerialName("pie") Pie,
}

/** One structured section on a Library board, matching `/v1/host/library` (`clients/mac/src/library/model.rs`). */
@Serializable
sealed interface LibraryBlock {
    val id: String
    val title: String?

    @Serializable
    @SerialName("checklist")
    data class Checklist(
        override val id: String = "",
        override val title: String? = null,
        val currency: String? = null,
        val items: List<ChecklistItem> = emptyList(),
    ) : LibraryBlock

    @Serializable
    @SerialName("entries")
    data class Entries(
        override val id: String = "",
        override val title: String? = null,
        val items: List<LedgerEntry> = emptyList(),
    ) : LibraryBlock

    @Serializable
    @SerialName("metrics")
    data class Metrics(
        override val id: String = "",
        override val title: String? = null,
        val items: List<MetricCard> = emptyList(),
    ) : LibraryBlock

    @Serializable
    @SerialName("table")
    data class Table(
        override val id: String = "",
        override val title: String? = null,
        val columns: List<String> = emptyList(),
        val rows: List<List<String>> = emptyList(),
    ) : LibraryBlock

    @Serializable
    @SerialName("chart")
    data class Chart(
        override val id: String = "",
        override val title: String? = null,
        @SerialName("chart_type") val chartType: LibraryChartType,
        val x: List<String> = emptyList(),
        val series: List<ChartSeries> = emptyList(),
        val items: List<LabeledValue> = emptyList(),
        val candles: List<CandlePoint> = emptyList(),
    ) : LibraryBlock

    @Serializable
    @SerialName("markdown")
    data class Markdown(
        override val id: String = "",
        override val title: String? = null,
        val body: String = "",
    ) : LibraryBlock
}

@Serializable
data class ChecklistItem(
    val id: String = "",
    val label: String,
    val meta: String? = null,
    val amount: Double? = null,
    val checked: Boolean = false,
)

@Serializable
data class LedgerEntry(
    val id: String = "",
    val title: String,
    val subtitle: String? = null,
    val status: LibraryTone = LibraryTone.Neutral,
    @SerialName("status_label") val statusLabel: String? = null,
    val fields: List<FieldPair> = emptyList(),
    val body: String? = null,
    val date: String? = null,
)

@Serializable
data class FieldPair(val label: String, val value: String)

@Serializable
data class MetricCard(
    val label: String,
    val value: String,
    val note: String? = null,
    val status: LibraryTone = LibraryTone.Neutral,
)

@Serializable
data class ChartSeries(val name: String, val values: List<Double> = emptyList())

@Serializable
data class LabeledValue(val label: String, val value: Double)

@Serializable
data class CandlePoint(
    val label: String,
    val open: Double,
    val high: Double,
    val low: Double,
    val close: Double,
)

@Serializable
data class LibrarySummary(
    val slug: String,
    val title: String,
    val subtitle: String = "",
    val kind: BoardKind = BoardKind.Living,
    val pinned: Boolean = false,
    val archived: Boolean = false,
    val revision: String,
    @SerialName("agent_id") val agentId: String? = null,
    @SerialName("updated_by") val updatedBy: UpdatedBy = UpdatedBy.Agent,
    @SerialName("block_count") val blockCount: Int = 0,
    @SerialName("created_at_ms") val createdAtMs: Long = 0L,
    @SerialName("updated_at_ms") val updatedAtMs: Long = 0L,
)

@Serializable
data class LibraryPage(
    val items: List<LibrarySummary> = emptyList(),
    @SerialName("next_cursor") val nextCursor: String? = null,
)

@Serializable
data class LibraryItem(
    val slug: String,
    val title: String,
    val subtitle: String = "",
    val kind: BoardKind = BoardKind.Living,
    val pinned: Boolean = false,
    val archived: Boolean = false,
    val revision: String,
    @SerialName("agent_id") val agentId: String? = null,
    @SerialName("updated_by") val updatedBy: UpdatedBy = UpdatedBy.Agent,
    val blocks: List<LibraryBlock> = emptyList(),
    @SerialName("created_at_ms") val createdAtMs: Long = 0L,
    @SerialName("updated_at_ms") val updatedAtMs: Long = 0L,
) {
    fun toSummary(): LibrarySummary =
        LibrarySummary(
            slug = slug,
            title = title,
            subtitle = subtitle,
            kind = kind,
            pinned = pinned,
            archived = archived,
            revision = revision,
            agentId = agentId,
            updatedBy = updatedBy,
            blockCount = blocks.size,
            createdAtMs = createdAtMs,
            updatedAtMs = updatedAtMs,
        )
}

@Serializable
data class LibraryPatch(
    @SerialName("operation_id") val operationId: String,
    @SerialName("expected_revision") val expectedRevision: String? = null,
    val pinned: Boolean? = null,
    val archived: Boolean? = null,
    @SerialName("toggle_item") val toggleItem: ToggleChecklistItem? = null,
    @SerialName("add_item") val addItem: AddChecklistItem? = null,
    @SerialName("remove_item") val removeItem: BlockItemRef? = null,
    @SerialName("clear_checked") val clearChecked: String? = null,
)

@Serializable
data class ToggleChecklistItem(
    @SerialName("block_id") val blockId: String,
    @SerialName("item_id") val itemId: String,
    val checked: Boolean,
)

@Serializable
data class AddChecklistItem(
    @SerialName("block_id") val blockId: String,
    val item: ChecklistItem,
)

@Serializable
data class BlockItemRef(
    @SerialName("block_id") val blockId: String,
    @SerialName("item_id") val itemId: String,
)

@Serializable
data class LibraryDelete(
    @SerialName("operation_id") val operationId: String,
    @SerialName("expected_revision") val expectedRevision: String? = null,
)

/** Structured summary parsed from a successful `library` tool call's JSON output. */
@Serializable
data class LibraryToolEvent(
    val action: String,
    val slug: String,
    val title: String? = null,
    val kind: BoardKind? = null,
    val revision: String? = null,
    @SerialName("block_count") val blockCount: Int? = null,
    @SerialName("item_label") val itemLabel: String? = null,
    val deleted: Boolean? = null,
) {
    val isDeleted: Boolean get() = action == "delete"

    val displayTitle: String get() = title?.trim()?.takeIf { it.isNotEmpty() } ?: slug

    fun headline(): String =
        when (action) {
            "upsert" -> "Saved $displayTitle"
            "append", "patch" -> "Updated $displayTitle"
            "delete" -> "Removed $displayTitle"
            else -> displayTitle
        }

    fun detail(): String? {
        itemLabel?.trim()?.takeIf { it.isNotEmpty() }?.let { return "Added $it" }
        return when {
            action == "delete" -> "Deleted from Library"
            blockCount == 1 -> "1 section"
            blockCount != null && blockCount > 1 -> "$blockCount sections"
            else -> null
        }
    }
}

/** Parses a mutating `library` tool output (`upsert`, `append`, `patch`, `delete`). */
fun parseLibraryToolOutput(raw: String): LibraryToolEvent? {
    val trimmed = raw.trim()
    if (trimmed.isEmpty() || !trimmed.startsWith("{")) return null
    val parsed = runCatching { libraryJson.decodeFromString(LibraryToolEvent.serializer(), trimmed) }.getOrNull() ?: return null
    if (!isValidLibrarySlug(parsed.slug)) return null
    return when (parsed.action) {
        "upsert", "append", "patch" -> parsed
        "delete" -> if (parsed.deleted == true) parsed else null
        else -> null
    }
}

/** Validates a canonical Library board slug: 1..63 chars of `[a-z0-9-]`, starting/ending `[a-z0-9]`. */
fun isValidLibrarySlug(raw: String): Boolean {
    if (raw.isEmpty() || raw.length > 63) return false
    fun edge(c: Char): Boolean = c in 'a'..'z' || c in '0'..'9'
    fun body(c: Char): Boolean = edge(c) || c == '-'
    return edge(raw.first()) && edge(raw.last()) && raw.all(::body)
}

/** Extracts the Library board slug when [uri] is strictly `renoa-library:<slug>`. */
fun librarySlug(uri: String): String? {
    val trimmed = uri.trim()
    if (!trimmed.startsWith("renoa-library:")) return null
    val rest = trimmed.removePrefix("renoa-library:")
    return if (isValidLibrarySlug(rest)) rest else null
}

/** Formats an optional numeric amount with a currency symbol or code. */
fun formatAmount(amount: Double, currency: String?): String {
    val formatted =
        if (abs(amount - round(amount)) < 1e-6) {
            String.format(Locale.US, "%.0f", round(amount))
        } else {
            String.format(Locale.US, "%.2f", amount)
        }
    return when (currency?.trim()?.takeIf { it.isNotEmpty() }) {
        "INR", "₹" -> "₹$formatted"
        "USD", "$" -> "$$formatted"
        "EUR", "€" -> "€$formatted"
        "GBP", "£" -> "£$formatted"
        null -> formatted
        else -> "${currency.trim()} $formatted"
    }
}

/** Builds the board-scoped follow-up header matching desktop `chats/library.rs`. */
fun boardFollowUpMessage(boardTitle: String, slug: String, message: String): String =
    "(About Library board \"$boardTitle\", slug `$slug`)\n\n$message"
