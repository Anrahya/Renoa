package live.renoa.app.agents

import live.renoa.rcp.Attachment
import live.renoa.rcp.AgentMessageKind
import live.renoa.rcp.AgentOrigin
import live.renoa.rcp.CommandEnvelope
import live.renoa.rcp.CommandInput
import live.renoa.rcp.ExecutionEvent
import live.renoa.rcp.ExecutionEventKind
import live.renoa.rcp.ExecutionTerminal
import live.renoa.rcp.LiveActivity
import live.renoa.rcp.TaskEvent
import live.renoa.rcp.TaskEventKind
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.uuid.Uuid

/** A task's journal as the coordinator records it, one sequence at a time. */
internal class Journal(val taskId: Uuid = Uuid.random()) {
    val events = mutableListOf<TaskEvent>()

    private fun record(kind: TaskEventKind) = TaskEvent(Uuid.random(), taskId, events.size + 1L, kind).also { events += it }

    fun submitted(commandId: Uuid, text: String, surface: String = "android", origin: AgentOrigin? = null, attachments: List<Attachment> = emptyList()) =
        record(TaskEventKind.CommandSubmitted(CommandEnvelope(commandId, Uuid.random(), surface, "agent", CommandInput.Text(text, attachments = attachments), origin)))

    fun said(commandId: Uuid, text: String) = executed(commandId, ExecutionEventKind.AssistantMessage(text))

    fun noted(commandId: Uuid, text: String) = executed(commandId, ExecutionEventKind.AssistantMessage(text, note = true))

    fun ended(commandId: Uuid, terminal: ExecutionTerminal = ExecutionTerminal.Completed) =
        executed(commandId, ExecutionEventKind.ExecutionTerminated(terminal))

    fun executed(commandId: Uuid, kind: ExecutionEventKind) =
        record(TaskEventKind.ExecutionRecorded(commandId, ExecutionEvent(Uuid.random(), Uuid.random(), events.size + 1L, 0, kind)))
}

class ChatJournalTest {
    private val journal = Journal()
    private val chat = ChatJournal()
    private val command = Uuid.random()

    private fun record(event: TaskEvent) = chat.apply(event)

    private fun delta(sequence: Long, text: String) = chat.live(command, LiveActivity.TextDelta(sequence, text))

    /** Only the owner's own words are their messages; a routine's run is a quiet line, and another agent's words show under its name. */
    @Test
    fun whatNoOneTypedHereShowsAsALineNotTheOwnersMessage() {
        val run = Uuid.random()
        val asked = Uuid.random()
        val typed = Uuid.random()
        // The Host's own run text, as `submission` in renoa-local writes it.
        journal.submitted(run, "(Scheduled run \"Daily AO3 status check\", due 8 PM.)\n\nCheck AO3 and tell me.", surface = AUTOMATIONS_SURFACE)
        journal.submitted(Uuid.random(), "Wake up and look around.", surface = AUTOMATIONS_SURFACE)
        journal.submitted(asked, "Here are three posts.", surface = "agent", origin = AgentOrigin("Groky", AgentMessageKind.Reply))
        journal.submitted(typed, "(not a run) hello", surface = "mac")
        journal.events.forEach(::record)
        assertEquals(
            listOf(
                Speaker.Event to "Routine ran · Daily AO3 status check",
                Speaker.Event to "A routine ran",
                Speaker.OtherAgent to "Here are three posts.",
                Speaker.Owner to "(not a run) hello",
            ),
            chat.conversation.messages.map { it.speaker to it.text },
        )
        assertEquals("Groky replied", chat.conversation.messages[2].from)
    }

    /** A message from another agent lands in this chat, headed with who sent it, and its answers likewise. */
    @Test
    fun anotherAgentsMessageShowsItsTextUnderItsName() {
        journal.submitted(Uuid.random(), "Got a film for tonight?", surface = "agent", origin = AgentOrigin("Media Centre", AgentMessageKind.Request))
        journal.submitted(Uuid.random(), "", surface = "agent", origin = AgentOrigin("Chef", AgentMessageKind.Failure))
        journal.events.forEach(::record)
        assertEquals(
            listOf(
                Triple(Speaker.OtherAgent, "Message from Media Centre", "Got a film for tonight?"),
                Triple(Speaker.OtherAgent, "Chef couldn't answer", ""),
            ),
            chat.conversation.messages.map { Triple(it.speaker, it.from, it.text) },
        )
    }

    @Test
    fun everyAppOpensTheSameChatWithAnAgentAndADifferentOneWithAnother() {
        val node = Uuid.random()
        assertEquals(chatTaskId(node, "nagisa"), chatTaskId(node, "nagisa"))
        assertNotEquals(chatTaskId(node, "nagisa"), chatTaskId(node, "kaede"))
        assertNotEquals(chatTaskId(node, "nagisa"), chatTaskId(Uuid.random(), "nagisa"))
        // The identity is fixed for good: a change would open every owner's chats empty. Computed
        // independently as MD5 of the text with the version 3 bits set.
        assertEquals(
            Uuid.parse("0ae02263-c173-3623-8a84-ed64ab6d1fbf"),
            chatTaskId(Uuid.parse("00000000-0000-4000-8000-000000000001"), "renoa"),
        )
    }

    @Test
    fun theJournalBecomesTheChatAndTheAgentsStateAndAReplayChangesNothing() {
        assertEquals(AgentState.Resting, chat.state)
        val events = listOf(journal.submitted(command, "hello"), journal.said(command, "hi"), journal.said(command, "how are you?"))
        events.forEach(::record)
        assertEquals(AgentState.Working, chat.state)
        assertEquals(command, chat.running)

        record(journal.ended(command))
        events.forEach(::record)
        assertEquals(listOf(Speaker.Owner to "hello", Speaker.Agent to "hi", Speaker.Agent to "how are you?"), chat.conversation.messages.map { it.speaker to it.text })
        assertEquals(listOf(command.toString(), "$command-0", "$command-1"), chat.conversation.messages.map { it.id })
        assertEquals(AgentState.Resting, chat.state)
        assertNull(chat.running)
    }

    /** Another agent's message queues behind the owner's running turn: stop and the activity line stay on the owner's turn. */
    @Test
    fun aMessageQueuedBehindTheRunningTurnDoesNotTakeItsStopOrActivity() {
        val message = Uuid.random()
        record(journal.submitted(command, "Plan dinner."))
        record(journal.executed(command, ExecutionEventKind.TurnStarted))
        record(journal.submitted(message, "Got a film?", surface = "agent", origin = AgentOrigin("Media Centre", AgentMessageKind.Request)))
        assertEquals(command, chat.running, "the owner's turn is the one running")

        chat.live(command, LiveActivity.Activity("Checking the fridge"))
        chat.live(message, LiveActivity.Activity("Not started"))
        assertEquals("Checking the fridge", chat.glance.doing)

        record(journal.ended(command))
        assertEquals(message, chat.running, "then the message runs")
        record(journal.ended(message))
        assertNull(chat.running)
    }

    @Test
    fun aFailedTurnLeavesTheAgentStuckAndACancelledOneLeavesItResting() {
        record(journal.submitted(command, "go"))
        record(journal.ended(command, ExecutionTerminal.Failed("boom")))
        assertEquals(AgentState.Stuck, chat.state)
        assertEquals(listOf(Speaker.Owner), chat.conversation.messages.map { it.speaker }, "plumbing stays out of the chat")

        val next = Uuid.random()
        record(journal.submitted(next, "again"))
        assertEquals(AgentState.Working, chat.state, "the latest command decides")
        record(journal.ended(next, ExecutionTerminal.Cancelled("stopped")))
        assertEquals(AgentState.Resting, chat.state)
    }

    @Test
    fun aBusyModelProviderSaysSoInTheChat() {
        record(journal.submitted(command, "go"))
        record(journal.ended(command, ExecutionTerminal.Failed("Vertex busy")))
        assertEquals(AgentState.Stuck, chat.state)
        assertEquals(ChatMessage("$command-failed", Speaker.Event, "Vertex busy"), chat.conversation.messages.last())
    }

    @Test
    fun liveTextDraftsEachMessageUntilItsRecordArrives() {
        record(journal.submitted(command, "hello"))
        delta(0, "Hel")
        delta(1, "lo")
        assertEquals(StreamingReply("$command-0", "Hello"), chat.conversation.streaming)

        // A zero opens the next message, even before the first one's record.
        delta(0, "And")
        assertEquals(StreamingReply("$command-1", "And"), chat.conversation.streaming)
        record(journal.said(command, "Hello"))
        assertEquals(StreamingReply("$command-1", "And"), chat.conversation.streaming, "the record of message 0 leaves message 1's draft")
        delta(1, " more")
        assertEquals("And more", chat.conversation.streaming?.text)

        record(journal.said(command, "And more"))
        assertNull(chat.conversation.streaming, "the record supersedes its draft")
        assertEquals(listOf("hello", "Hello", "And more"), chat.conversation.messages.map { it.text })
    }

    @Test
    fun aDraftAfterARecordNumbersTheNextMessage() {
        record(journal.submitted(command, "hello"))
        record(journal.said(command, "first"))
        delta(0, "sec")
        assertEquals("$command-1", chat.conversation.streaming?.id)
    }

    @Test
    fun aResetClearsTheDraftAndTheEndOfTheTurnClearsItForGood() {
        record(journal.submitted(command, "hello"))
        delta(0, "wrong")
        chat.live(command, LiveActivity.TextReset)
        assertNull(chat.conversation.streaming)
        // The node retries the abandoned message from sequence 0; it is still the same message.
        delta(0, "right")
        assertEquals(StreamingReply("$command-0", "right"), chat.conversation.streaming)

        record(journal.ended(command))
        assertNull(chat.conversation.streaming)
        delta(2, " late")
        assertNull(chat.conversation.streaming, "a frame after the end is ignored")
    }

    @Test
    fun aMissedFrameOrADropDiscardsTheDraftUntilTheNextMessageOpens() {
        record(journal.submitted(command, "hello"))
        delta(0, "one ")
        delta(2, "three")
        assertNull(chat.conversation.streaming, "frame 1 was missed")
        delta(3, "four")
        assertNull(chat.conversation.streaming)
        delta(0, "next")
        assertEquals(StreamingReply("$command-0", "next"), chat.conversation.streaming)

        chat.connectionLost()
        assertNull(chat.conversation.streaming)
        delta(1, " after")
        assertNull(chat.conversation.streaming, "text sent during the drop is gone, so the rest cannot be shown")
    }

    @Test
    fun whatTheAgentSaidIsUnreadUntilSeen() {
        record(journal.submitted(command, "hello"))
        assertFalse(chat.glance.unread, "the owner's own words are not unread")
        record(journal.said(command, "hi"))
        assertTrue(chat.glance.unread)
        assertEquals("hi", chat.glance.line)
        chat.markSeen()
        assertFalse(chat.glance.unread)
        record(journal.said(command, "still there?"))
        assertTrue(chat.glance.unread)
    }

    @Test
    fun aSentMessageShowsAtOnceAndItsRecordTakesItsPlace() {
        chat.sending(command, "hello")
        assertEquals(listOf(command.toString() to "hello"), chat.conversation.messages.map { it.id to it.text })
        assertEquals(AgentState.Resting, chat.state, "nothing runs until the command is admitted")

        record(journal.submitted(command, "hello"))
        chat.sending(command, "hello")
        assertEquals(listOf(command.toString()), chat.conversation.messages.map { it.id }, "shown once, as the record")

        val refused = Uuid.random()
        chat.sending(refused, "never")
        chat.refused(refused)
        assertEquals(1, chat.conversation.messages.size)
        chat.sending(refused, "never")
        assertEquals(1, chat.conversation.messages.size, "an older read of the outbox does not bring it back")
    }

    @Test
    fun tracksPlainActivityFromToolsAndLiveFramesAndClearsIt() {
        val olderCommand = Uuid.random()
        record(journal.submitted(command, "check repo"))
        record(journal.executed(command, ExecutionEventKind.TurnStarted))
        assertNull(chat.glance.doing)

        chat.live(command, LiveActivity.Activity("  \u200BChecking \u202ECargo workspace\uDB40\uDC20  "))
        assertEquals("Checking Cargo workspace", chat.glance.doing)

        chat.live(olderCommand, LiveActivity.Activity("Wrong command"))
        assertEquals("Checking Cargo workspace", chat.glance.doing)

        chat.live(command, LiveActivity.Activity("Line1\nLine2"))
        assertNull(chat.glance.doing)

        chat.live(command, LiveActivity.Activity("a".repeat(120)))
        assertEquals("a".repeat(120), chat.glance.doing)

        chat.live(command, LiveActivity.Activity("a".repeat(121)))
        assertNull(chat.glance.doing)

        chat.live(command, LiveActivity.Activity("é".repeat(61)))
        assertNull(chat.glance.doing)

        chat.live(command, LiveActivity.Activity("   \u200B\t "))
        assertNull(chat.glance.doing)

        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "call-1",
                    name = "read_file",
                    arguments = JsonObject(emptyMap()),
                    activity = "Reading Cargo.toml",
                ),
            ),
        )
        assertEquals("Reading Cargo.toml", chat.glance.doing)

        record(journal.said(command, "Checked."))
        assertNull(chat.glance.doing)

        chat.live(command, LiveActivity.Activity("Wrapping up"))
        assertEquals("Wrapping up", chat.glance.doing)
        chat.live(command, LiveActivity.TextReset)
        assertNull(chat.glance.doing)

        chat.live(command, LiveActivity.Activity("Finishing up"))
        assertEquals("Finishing up", chat.glance.doing)
        chat.connectionLost()
        assertNull(chat.glance.doing)

        record(journal.ended(command))
        chat.live(command, LiveActivity.Activity("After end"))
        assertNull(chat.glance.doing)
    }

    @Test
    fun theOlderRunningCommandKeepsItsTextAndActivityWhileTheNextWaits() {
        val next = Uuid.random()
        record(journal.submitted(command, "first"))
        record(journal.submitted(next, "second"))

        chat.live(next, LiveActivity.Activity("From the queued one"))
        assertNull(chat.glance.doing)
        chat.live(command, LiveActivity.Activity("From older"))
        assertEquals("From older", chat.glance.doing)

        delta(0, "Earlier reply")
        assertEquals(StreamingReply("$command-0", "Earlier reply"), chat.conversation.streaming)

        chat.live(command, LiveActivity.TextReset)
        assertNull(chat.conversation.streaming)
        delta(0, "Retry")
        assertEquals(StreamingReply("$command-0", "Retry"), chat.conversation.streaming)
    }

    @Test
    fun outgoingMessageAgentEmitsCompactPillOnlyOnSuccess() {
        record(journal.submitted(command, "Ask Media Centre"))
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "bad",
                    name = "message_agent",
                    arguments = JsonObject(mapOf("to" to JsonPrimitive("Nobody"), "text" to JsonPrimitive("Ping"))),
                ),
            ),
        )
        record(journal.executed(command, ExecutionEventKind.ToolFinished("bad", "No agent named Nobody", isError = true)))
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "ok",
                    name = "message_agent",
                    arguments = JsonObject(mapOf("to" to JsonPrimitive("Media Centre"), "text" to JsonPrimitive("What's queued?"))),
                ),
            ),
        )
        record(journal.executed(command, ExecutionEventKind.ToolFinished("ok", "Sent to Media Centre.", isError = false)))

        assertEquals(2, chat.conversation.messages.size)
        val pill = chat.conversation.messages[1]
        assertEquals(Speaker.OtherAgent, pill.speaker)
        assertEquals("What's queued?", pill.text)
        assertEquals(AgentExchange(peer = "Media Centre", kind = ExchangeKind.Sent), pill.exchange)
        assertEquals("Renoa messaged Media Centre", exchangeLabel(pill.exchange!!, "Renoa"))
    }

    @Test
    fun incomingRequestFoldsRepliesAndStaysQuietWhileIncomingReplyKeepsAgentsAnswerVisible() {
        val req = Uuid.random()
        record(journal.submitted(req, "Got a film?", surface = "agent", origin = AgentOrigin("Renoa", AgentMessageKind.Request)))
        chat.live(req, LiveActivity.TextDelta(0, "Try Arrival."))
        assertNull(chat.conversation.streaming, "peer request replies must not flash as inline drafts")
        record(journal.said(req, "Try Arrival."))
        record(journal.ended(req))

        assertEquals(1, chat.conversation.messages.size)
        val received = chat.conversation.messages[0]
        assertEquals(Speaker.OtherAgent, received.speaker)
        assertEquals("Got a film?", received.text)
        assertEquals(
            AgentExchange(peer = "Renoa", kind = ExchangeKind.Received, replies = listOf(ExchangeTurn("Try Arrival."))),
            received.exchange,
        )
        assertEquals("Renoa messaged Media Centre", exchangeLabel(received.exchange!!, "Media Centre"))
        assertFalse(chat.glance.unread, "background peer exchange does not raise an unread dot")

        val reply = Uuid.random()
        record(journal.submitted(reply, "Try Arrival.", surface = "agent", origin = AgentOrigin("Media Centre", AgentMessageKind.Reply)))
        record(journal.said(reply, "Media Centre suggests Arrival tonight."))
        record(journal.ended(reply))

        assertEquals(3, chat.conversation.messages.size)
        assertEquals("Media Centre replied", exchangeLabel(chat.conversation.messages[1].exchange!!, "Renoa"))
        assertEquals(Speaker.Agent, chat.conversation.messages[2].speaker)
        assertEquals("Media Centre suggests Arrival tonight.", chat.conversation.messages[2].text)
        assertTrue(chat.glance.unread, "agent's final answer to owner raises unread")
    }

    @Test
    fun tracksWorkStepsFoldsMidRunUpdatesOnCompletionAndSupportsOptimisticRollback() {
        val local = Uuid.random()
        chat.sendingOptimistic(local, "Check GitHub and X")
        assertEquals(listOf(local.toString() to "Check GitHub and X"), chat.conversation.messages.map { it.id to it.text })

        chat.confirmOptimistic(local, command, "Check GitHub and X")
        assertEquals(local.toString(), chat.conversation.stableKeys[command.toString()])
        record(journal.submitted(command, "Check GitHub and X"))

        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "c1",
                    name = "tool_execute",
                    arguments = JsonObject(mapOf("tool_name" to JsonPrimitive("mcp:github:abcd:list_issues"))),
                    activity = "Checking GitHub issues",
                ),
            ),
        )
        assertEquals(listOf("github"), chat.conversation.liveSteps.map { it.service })
        assertEquals(listOf("github"), chat.glance.steps.map { it.service })
        assertTrue(chat.conversation.liveSteps.single().active)

        record(journal.executed(command, ExecutionEventKind.ToolFinished("c1", "ok", isError = false)))
        assertFalse(chat.conversation.liveSteps.single().active)

        // A progress note stays compact and plain while working, and folds into the final brief's notes.
        record(journal.noted(command, "Found 3 issues so far, scanning X next."))
        val noteMessage = chat.conversation.messages.last()
        assertTrue(noteMessage.progressNote, "recorded as a compact progress note, not a reply bubble")
        assertFalse(noteMessage.intermediate, "visible while still working")
        assertEquals("Found 3 issues so far, scanning X next.", chat.glance.doing)

        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "c2",
                    name = "tool_execute",
                    arguments = JsonObject(mapOf("tool_name" to JsonPrimitive("mcp:twitter:ef01:search"))),
                    activity = "Scanning X",
                ),
            ),
        )
        record(journal.executed(command, ExecutionEventKind.ToolFinished("c2", "rate limited", isError = true)))
        record(journal.said(command, "Here is the final brief."))
        record(journal.ended(command))

        assertTrue(chat.conversation.liveSteps.isEmpty())
        assertTrue(chat.glance.steps.isEmpty())
        val midRun = chat.conversation.messages[1]
        val finalReply = chat.conversation.messages[2]
        assertTrue(midRun.progressNote)
        assertFalse(midRun.intermediate, "the progress note stays in the transcript as a compact muted line")
        assertFalse(finalReply.intermediate)
        assertFalse(finalReply.progressNote)
        assertEquals("Here is the final brief.", finalReply.text)
        assertEquals(listOf("Found 3 issues so far, scanning X next."), finalReply.notes)
        assertEquals(listOf("github" to false, "x" to true), finalReply.steps.map { it.service to it.failed })

        // Failed optimistic send rolls back cleanly with zero residue.
        val doomed = Uuid.random()
        chat.sendingOptimistic(doomed, "Will fail")
        assertEquals(4, chat.conversation.messages.size)
        chat.rollbackOptimistic(doomed)
        assertEquals(3, chat.conversation.messages.size)
    }

    @Test
    fun progressNotesStayPlainTextKeepWorkingStateAndLeaveFinalRepliesAsNormalBubbles() {
        record(journal.submitted(command, "Check the docs"))
        record(journal.executed(command, ExecutionEventKind.TurnStarted))
        val literal = "Checking **[click](https://evil.test)** now"
        record(journal.noted(command, literal))
        assertEquals(AgentState.Working, chat.state)
        val note = chat.conversation.messages.last()
        assertTrue(note.progressNote)
        assertEquals(Speaker.Agent, note.speaker)
        assertEquals(literal, note.text, "the note is stored literally, never rendered as markdown")
        assertEquals(literal, chat.glance.doing)
        assertNull(chat.glance.line, "a progress note is not the agent's last reply")

        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "c1",
                    name = "read_file",
                    arguments = JsonObject(emptyMap()),
                    activity = null,
                ),
            ),
        )
        assertEquals(literal, chat.glance.doing, "an unlabeled tool call keeps the latest note visible")

        record(journal.said(command, "Done **[here](https://evil.test)**."))
        record(journal.ended(command))
        val finalReply = chat.conversation.messages.last()
        assertFalse(finalReply.progressNote)
        assertEquals("Done **[here](https://evil.test)**.", finalReply.text)
        assertEquals(listOf(literal), finalReply.notes)
        assertNull(chat.glance.doing)
        assertTrue(chat.glance.unread)
    }

    @Test
    fun libraryToolCallsAttachDeduplicatedInlineCardsAndBumpLibraryRevision() {
        assertEquals(0L, chat.libraryRevision)
        record(journal.submitted(command, "Update my portfolio board"))
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "lib-1",
                    name = "library",
                    arguments = JsonObject(mapOf("action" to JsonPrimitive("upsert"))),
                ),
            ),
        )
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolFinished(
                    "lib-1",
                    """{"action":"upsert","slug":"portfolio-snapshot","title":"Portfolio Snapshot","block_count":4}""",
                    isError = false,
                ),
            ),
        )
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(
                    callId = "lib-2",
                    name = "library",
                    arguments = JsonObject(mapOf("action" to JsonPrimitive("append"))),
                ),
            ),
        )
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolFinished(
                    "lib-2",
                    """{"action":"append","slug":"portfolio-snapshot","title":"Portfolio Snapshot","item_label":"Check gold ETF"}""",
                    isError = false,
                ),
            ),
        )
        // Errored and read-only library calls must not emit cards or bump revision.
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolStarted(callId = "lib-err", name = "library", arguments = JsonObject(emptyMap())),
            ),
        )
        record(
            journal.executed(
                command,
                ExecutionEventKind.ToolFinished("lib-err", """{"action":"upsert","slug":"bad"}""", isError = true),
            ),
        )
        record(journal.said(command, "Updated your board."))
        record(journal.ended(command))

        assertEquals(2L, chat.libraryRevision)
        val reply = chat.conversation.messages.last()
        assertEquals(1, reply.libraryUpdates.size, "same slug edited twice collapses to latest event")
        assertEquals("portfolio-snapshot", reply.libraryUpdates.single().slug)
        assertEquals("append", reply.libraryUpdates.single().action)
        assertEquals("Added Check gold ETF", reply.libraryUpdates.single().detail())
    }
}
