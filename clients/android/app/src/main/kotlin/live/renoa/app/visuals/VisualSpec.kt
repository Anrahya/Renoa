package live.renoa.app.visuals

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

private const val MAX_METRICS = 8
private const val MAX_SERIES = 6
private const val MAX_POINTS = 128
private const val MAX_FLOWS = 48
private const val MAX_ACTIONS = 8
private const val MAX_SPARK_POINTS = 64
private const val MAX_DIAGRAM_BYTES = 32 * 1024
private const val MAX_TABLE_COLUMNS = 10

private val visualJson =
    Json {
        ignoreUnknownKeys = true
        classDiscriminator = "kind"
    }

/** Curated Renoa pigment accents matching desktop `visuals/spec.rs`. */
@Serializable
enum class VisualTone {
    @SerialName("clay") Clay,
    @SerialName("cobalt") Cobalt,
    @SerialName("ochre") Ochre,
    @SerialName("sage") Sage,
}

/** Closed catalog of native inline visuals rendered inside chat replies and Library boards. */
@Serializable
sealed interface VisualSpec {
    val title: String?
    val subtitle: String?

    @Serializable
    @SerialName("metrics")
    data class Metrics(
        override val title: String? = null,
        override val subtitle: String? = null,
        val items: List<MetricItem> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("area")
    data class Area(
        override val title: String? = null,
        override val subtitle: String? = null,
        val x: List<String> = emptyList(),
        val series: List<SeriesSpec> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("line")
    data class Line(
        override val title: String? = null,
        override val subtitle: String? = null,
        val x: List<String> = emptyList(),
        val series: List<SeriesSpec> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("bar")
    data class Bar(
        override val title: String? = null,
        override val subtitle: String? = null,
        val items: List<LabeledDatum> = emptyList(),
        val x: List<String> = emptyList(),
        val series: List<SeriesSpec> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("candlestick")
    data class Candlestick(
        override val title: String? = null,
        override val subtitle: String? = null,
        val candles: List<CandleDatum> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("pie")
    data class Pie(
        override val title: String? = null,
        override val subtitle: String? = null,
        val items: List<LabeledDatum> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("radar")
    data class Radar(
        override val title: String? = null,
        override val subtitle: String? = null,
        val axes: List<String> = emptyList(),
        val series: List<SeriesSpec> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("sankey")
    data class Sankey(
        override val title: String? = null,
        override val subtitle: String? = null,
        val flows: List<FlowDatum> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("diagram")
    data class Diagram(
        override val title: String? = null,
        override val subtitle: String? = null,
        val source: String = "",
    ) : VisualSpec

    @Serializable
    @SerialName("controls")
    data class Controls(
        override val title: String? = null,
        override val subtitle: String? = null,
        val actions: List<ActionItem> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("table")
    data class Table(
        override val title: String? = null,
        override val subtitle: String? = null,
        val columns: List<String> = emptyList(),
        val rows: List<List<String>> = emptyList(),
    ) : VisualSpec

    @Serializable
    @SerialName("checklist")
    data class Checklist(
        override val title: String? = null,
        override val subtitle: String? = null,
        val items: List<ChecklistEntry> = emptyList(),
    ) : VisualSpec
}

@Serializable
data class MetricItem(
    val label: String,
    val value: String,
    val delta: String? = null,
    val note: String? = null,
    val tone: VisualTone? = null,
    val spark: List<Double> = emptyList(),
)

@Serializable
data class SeriesSpec(
    val name: String,
    val color: VisualTone? = null,
    val values: List<Double> = emptyList(),
)

@Serializable
data class LabeledDatum(
    val label: String,
    val value: Double,
    val color: VisualTone? = null,
)

@Serializable
data class CandleDatum(
    val label: String,
    val open: Double,
    val high: Double,
    val low: Double,
    val close: Double,
)

@Serializable
data class FlowDatum(
    val from: String,
    val to: String,
    val value: Double,
    val color: VisualTone? = null,
)

@Serializable
data class ActionItem(
    val label: String,
    val send: String,
    val primary: Boolean = false,
)

@Serializable
data class ChecklistEntry(
    val label: String,
    val checked: Boolean = false,
    val meta: String? = null,
)

/** One validated visual spec paired with its original source for copy/fallback. */
data class VisualBlock(val spec: VisualSpec, val source: String)

/** Returns true when a fenced code block language names a JSON visual card. */
fun isVisualJsonFence(language: String?): Boolean =
    language != null && (language.equals("renoa-visual", ignoreCase = true) || language.equals("visual", ignoreCase = true))

/** Returns true when a fenced code block language names a Pele/Mermaid diagram. */
fun isDiagramFence(language: String?): Boolean =
    language != null &&
        (language.equals("mermaid", ignoreCase = true) ||
            language.equals("diagram", ignoreCase = true) ||
            language.equals("pele", ignoreCase = true))

/** Parses and validates a `renoa-visual` / `visual` JSON block; returns null on malformed or invalid specs. */
fun parseVisualJson(body: String): VisualBlock? {
    val trimmed = body.trim()
    if (trimmed.isEmpty()) return null
    val spec = runCatching { visualJson.decodeFromString(VisualSpec.serializer(), trimmed) }.getOrNull() ?: return null
    return if (spec.isValid()) VisualBlock(spec, trimmed) else null
}

fun VisualSpec.isValid(): Boolean =
    when (this) {
        is VisualSpec.Metrics ->
            items.isNotEmpty() &&
                items.size <= MAX_METRICS &&
                items.all {
                    it.label.isNotBlank() &&
                        it.value.isNotBlank() &&
                        it.spark.size <= MAX_SPARK_POINTS &&
                        it.spark.all(Double::isFinite)
                }
        is VisualSpec.Area -> validSeries(x, series, minPoints = 2)
        is VisualSpec.Line -> validSeries(x, series, minPoints = 2)
        is VisualSpec.Bar ->
            if (items.isNotEmpty()) {
                items.size <= MAX_POINTS &&
                    items.all { it.label.isNotBlank() && it.value.isFinite() } &&
                    uniqueLabels(items.map { it.label.trim() })
            } else {
                series.size == 1 &&
                    validSeries(x, series, minPoints = 1) &&
                    uniqueLabels(x.map { it.trim() })
            }
        is VisualSpec.Candlestick ->
            candles.isNotEmpty() &&
                candles.size <= MAX_POINTS &&
                candles.all { c ->
                    c.label.isNotBlank() &&
                        c.open.isFinite() &&
                        c.high.isFinite() &&
                        c.low.isFinite() &&
                        c.close.isFinite() &&
                        c.low <= minOf(c.open, c.close) &&
                        c.high >= maxOf(c.open, c.close)
                } &&
                uniqueLabels(candles.map { it.label.trim() })
        is VisualSpec.Pie ->
            items.isNotEmpty() &&
                items.size <= MAX_POINTS &&
                items.all { it.label.isNotBlank() && it.value.isFinite() && it.value > 0.0 }
        is VisualSpec.Radar ->
            validSeries(axes, series, minPoints = 3) &&
                series.all { s -> s.values.all { it >= 0.0 } } &&
                series.any { s -> s.values.any { it > 0.0 } }
        is VisualSpec.Sankey ->
            flows.isNotEmpty() &&
                flows.size <= MAX_FLOWS &&
                flows.all { f ->
                    f.from.isNotBlank() &&
                        f.to.isNotBlank() &&
                        f.from.trim() != f.to.trim() &&
                        f.value.isFinite() &&
                        f.value > 0.0
                } &&
                sankeyIsAcyclic(flows)
        is VisualSpec.Diagram -> {
            val trimmed = source.trim()
            trimmed.isNotEmpty() && trimmed.toByteArray(Charsets.UTF_8).size <= MAX_DIAGRAM_BYTES
        }
        is VisualSpec.Controls ->
            actions.isNotEmpty() &&
                actions.size <= MAX_ACTIONS &&
                actions.all { it.label.isNotBlank() && it.send.isNotBlank() }
        is VisualSpec.Table ->
            columns.isNotEmpty() &&
                columns.size <= MAX_TABLE_COLUMNS &&
                columns.all { it.isNotBlank() } &&
                rows.size <= MAX_POINTS &&
                rows.all { row -> row.size == columns.size }
        is VisualSpec.Checklist ->
            items.isNotEmpty() &&
                items.size <= MAX_POINTS &&
                items.all { it.label.isNotBlank() }
    }

private fun uniqueLabels(labels: List<String>): Boolean {
    val seen = HashSet<String>(labels.size)
    return labels.all { it.isNotEmpty() && seen.add(it) }
}

private fun validSeries(axis: List<String>, series: List<SeriesSpec>, minPoints: Int): Boolean =
    axis.size >= minPoints &&
        axis.size <= MAX_POINTS &&
        series.isNotEmpty() &&
        series.size <= MAX_SERIES &&
        series.all { s -> s.name.isNotBlank() && s.values.size == axis.size && s.values.all(Double::isFinite) }

/** Kahn's topological check ensuring Sankey flows form a DAG (no cycles). */
private fun sankeyIsAcyclic(flows: List<FlowDatum>): Boolean {
    val ids = LinkedHashMap<String, Int>()
    val edges = ArrayList<Pair<Int, Int>>(flows.size)
    for (flow in flows) {
        val src = ids.getOrPut(flow.from.trim()) { ids.size }
        val dst = ids.getOrPut(flow.to.trim()) { ids.size }
        edges += src to dst
    }
    val count = ids.size
    val indegree = IntArray(count)
    val adj = Array(count) { mutableListOf<Int>() }
    for ((u, v) in edges) {
        adj[u] += v
        indegree[v]++
    }
    val queue = ArrayDeque<Int>()
    for (i in 0 until count) if (indegree[i] == 0) queue += i
    var visited = 0
    while (queue.isNotEmpty()) {
        val node = queue.removeFirst()
        visited++
        for (next in adj[node]) {
            indegree[next]--
            if (indegree[next] == 0) queue += next
        }
    }
    return visited == count
}
