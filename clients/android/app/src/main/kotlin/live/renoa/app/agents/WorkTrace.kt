package live.renoa.app.agents

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import live.renoa.app.library.LibraryToolEvent
import live.renoa.app.library.parseLibraryToolOutput
import live.renoa.rcp.classifyExecutionTool
import kotlin.uuid.Uuid

/**
 * One visible step an agent took while working (an app, memory, script, or teammate).
 * Shown quietly as monochrome marks while running and on demand inside the Activity sheet.
 */
@Serializable
data class WorkStep(
    val id: String,
    /** Canonical service or capability key ("github", "exa", "memory", "script", or "agent:<name>"). */
    val service: String,
    /** Human-readable name of the app, capability, or teammate ("GitHub", "Memory", "Kai'Sa"). */
    val title: String,
    /** Short plain-language line describing what this step did. */
    val summary: String,
    val startedAtMs: Long = 0L,
    val finishedAtMs: Long? = null,
    val failed: Boolean = false,
    /** True when this step delegated to another agent. */
    val isAgent: Boolean = false,
) {
    val active: Boolean get() = finishedAtMs == null
}

/** Cached in-flight trace for a single running command across app restarts. */
@Serializable
data class PendingTraceSnapshot(
    val commandId: String,
    val steps: List<WorkStep> = emptyList(),
    val notes: List<String> = emptyList(),
    val noteIndexes: List<Int> = emptyList(),
    val libraryUpdates: List<LibraryToolEvent> = emptyList(),
)

/**
 * Tracks per-command [WorkStep] history and mid-run check-ins for [ChatJournal].
 * Keeps active steps live while the turn runs, then attaches settled provenance and folded notes
 * onto the command's final [ChatMessage] when execution completes.
 */
internal class WorkTraceTracker {
    private class CommandTrace {
        val steps = mutableListOf<WorkStep>()
        val notes = mutableListOf<String>()
        val noteIndexes = mutableListOf<Int>()
        val libraryCalls = HashSet<String>()
        val libraryUpdates = mutableListOf<LibraryToolEvent>()
        var lastMessageIndex: Int? = null
    }

    private val traces = LinkedHashMap<Uuid, CommandTrace>()

    fun onToolStarted(
        commandId: Uuid,
        callId: String,
        name: String,
        arguments: JsonElement,
        activity: String?,
        recordedAtMs: Long,
    ): WorkStep {
        val info = classifyExecutionTool(name, arguments, activity)
        val step =
            WorkStep(
                id = "$commandId:$callId",
                service = info.service,
                title = info.title,
                summary = info.summary,
                startedAtMs = recordedAtMs,
                isAgent = info.isAgent,
            )
        val trace = traces.getOrPut(commandId) { CommandTrace() }
        if (name == "library") trace.libraryCalls += callId
        val existing = trace.steps.indexOfFirst { it.id == step.id }
        if (existing >= 0) trace.steps[existing] = step else trace.steps += step
        return step
    }

    fun onToolFinished(
        commandId: Uuid,
        callId: String,
        output: String,
        isError: Boolean,
        recordedAtMs: Long,
    ): LibraryToolEvent? {
        val trace = traces[commandId] ?: return null
        val id = "$commandId:$callId"
        val idx = trace.steps.indexOfFirst { it.id == id }
        if (idx >= 0) {
            val current = trace.steps[idx]
            trace.steps[idx] = current.copy(finishedAtMs = recordedAtMs.takeIf { it > 0L } ?: current.startedAtMs, failed = isError)
        }
        val isLibrary = trace.libraryCalls.remove(callId)
        if (!isLibrary || isError) return null
        val event = parseLibraryToolOutput(output) ?: return null
        val existing = trace.libraryUpdates.indexOfFirst { it.slug == event.slug }
        if (existing >= 0) trace.libraryUpdates[existing] = event else trace.libraryUpdates += event
        return event
    }

    /** Records a `note: true` progress note as plain text for the turn's Activity notes. */
    fun onProgressNote(commandId: Uuid, text: String) {
        val clean = text.trim()
        if (clean.isEmpty()) return
        val trace = traces.getOrPut(commandId) { CommandTrace() }
        trace.notes += clean
    }

    /**
     * Records that a final assistant reply was appended at [messageIndex] for [commandId].
     * A legacy non-note message before it folds into the final reply's Activity notes on termination.
     */
    fun onAssistantMessage(commandId: Uuid, messageIndex: Int, messages: MutableList<ChatMessage>) {
        val trace = traces.getOrPut(commandId) { CommandTrace() }
        val previous = trace.lastMessageIndex
        if (previous != null && trace.steps.isNotEmpty() && previous in messages.indices) {
            val prevMsg = messages[previous]
            if (prevMsg.speaker == Speaker.Agent && !prevMsg.progressNote && prevMsg.text.isNotBlank()) {
                trace.notes += prevMsg.text.trim()
                trace.noteIndexes += previous
            }
        }
        trace.lastMessageIndex = messageIndex
    }

    /** Attaches collected steps and folded mid-run notes to the command's final reply and clears live tracking. */
    fun onTerminated(commandId: Uuid, messages: MutableList<ChatMessage>) {
        val trace = traces.remove(commandId) ?: return
        val finalIdx = trace.lastMessageIndex
        if (finalIdx != null && finalIdx in messages.indices && (trace.steps.isNotEmpty() || trace.notes.isNotEmpty() || trace.libraryUpdates.isNotEmpty())) {
            for (idx in trace.noteIndexes) {
                if (idx in messages.indices && idx != finalIdx) {
                    messages[idx] = messages[idx].copy(intermediate = true)
                }
            }
            val settledSteps =
                trace.steps.map { step ->
                    if (step.finishedAtMs == null) step.copy(finishedAtMs = step.startedAtMs) else step
                }
            messages[finalIdx] =
                messages[finalIdx].copy(
                    steps = settledSteps,
                    notes = trace.notes.toList(),
                    libraryUpdates = trace.libraryUpdates.toList(),
                )
        }
    }

    /** All steps recorded for the currently running [commandId]. */
    fun liveSteps(commandId: Uuid?): List<WorkStep> =
        commandId?.let { traces[it]?.steps?.toList() }.orEmpty()

    /** Up to 4 deduplicated service/agent marks for compact live rendering on Home and Agent Space. */
    fun compactMarks(commandId: Uuid?): List<WorkStep> = compactWorkMarks(liveSteps(commandId))

    fun snapshot(activeCommands: Set<Uuid>): List<PendingTraceSnapshot> =
        traces.entries
            .filter { (id, trace) -> id in activeCommands && (trace.steps.isNotEmpty() || trace.notes.isNotEmpty() || trace.libraryUpdates.isNotEmpty()) }
            .map { (id, trace) ->
                PendingTraceSnapshot(
                    commandId = id.toString(),
                    steps = trace.steps.toList(),
                    notes = trace.notes.toList(),
                    noteIndexes = trace.noteIndexes.toList(),
                    libraryUpdates = trace.libraryUpdates.toList(),
                )
            }

    fun restore(snapshots: List<PendingTraceSnapshot>) {
        traces.clear()
        for (snap in snapshots) {
            val id = Uuid.parseOrNull(snap.commandId) ?: continue
            traces[id] =
                CommandTrace().apply {
                    steps += snap.steps
                    notes += snap.notes
                    noteIndexes += snap.noteIndexes
                    libraryUpdates += snap.libraryUpdates
                }
        }
    }

    fun clear() {
        traces.clear()
    }
}

/** Deduplicates [steps] by service key (keeping the latest state per service, max 4 marks). */
fun compactWorkMarks(steps: List<WorkStep>, limit: Int = 4): List<WorkStep> {
    if (steps.isEmpty()) return emptyList()
    val byService = LinkedHashMap<String, WorkStep>()
    for (step in steps) {
        val prev = byService[step.service]
        // Keep failed signal sticky if an earlier step failed and no later one succeeded.
        byService[step.service] =
            if (prev != null && prev.failed && step.active) step.copy(failed = true) else step
    }
    val ordered = byService.values.toList()
    return if (ordered.size <= limit) ordered else ordered.takeLast(limit)
}
