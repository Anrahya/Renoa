package live.renoa.app.chat

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import live.renoa.app.agents.DEMO_LOOKS
import live.renoa.app.MainDispatcherRule
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.AgentState
import live.renoa.app.agents.AgentSummary
import live.renoa.app.agents.CreateAgent
import live.renoa.app.agents.FakeAgentRepository
import live.renoa.app.agents.FakeWorld
import live.renoa.app.agents.OutgoingFile
import live.renoa.app.agents.Problem
import live.renoa.app.agents.Reply
import live.renoa.app.agents.ReplyScript
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.Speaker
import org.junit.Rule
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalCoroutinesApi::class)
class ChatViewModelTest {
    @get:Rule val main = MainDispatcherRule()

    private val oneTwoThree = ReplyScript { _, _ -> Reply.Words("one two three") }

    private class Flaky(private val inner: AgentRepository) : AgentRepository by inner {
        var refuseSend = false

        /** Whether each send asked to steer, in order. */
        val sent = mutableListOf<Boolean>()
        var refuseStop: Problem? = null

        override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
            if (refuseSend) throw RepositoryException(Problem.Invalid, "refused")
            sent += steer
            inner.send(agentId, text, files, steer)
        }

        override suspend fun stop(agentId: String) {
            refuseStop?.let { throw RepositoryException(it, "refused") }
            inner.stop(agentId)
        }
    }

    private fun TestScope.model(agentId: String = "nagisa", flaky: Boolean = false): Pair<ChatViewModel, Flaky> {
        val repo = Flaky(FakeAgentRepository(backgroundScope, FakeWorld.demo(), wordDelayMs = 100, script = oneTwoThree))
        val vm = ChatViewModel(repo, agentId)
        backgroundScope.launch { vm.state.collect {} }
        return vm to repo.also { it.refuseSend = flaky }
    }

    // --- the composer button ---

    private val working = AgentSummary("a", "A", "", AgentState.Working)
    private val resting = working.copy(state = AgentState.Resting)

    @Test
    fun theButtonSendsWhenThereAreWordsStopsWhenWorkingAndRestsOtherwise() {
        assertEquals(ComposerAction.Send, ChatUiState(agent = resting, draft = "hi").action)
        assertEquals(ComposerAction.Send, ChatUiState(agent = working, draft = "hi").action, "typing wins over stop")
        assertEquals(ComposerAction.Stop, ChatUiState(agent = working, draft = "").action)
        assertEquals(ComposerAction.Idle, ChatUiState(agent = resting, draft = "").action)
        assertEquals(ComposerAction.Idle, ChatUiState(agent = resting, draft = "   ").action, "spaces are not words")
        assertEquals(ComposerAction.Stop, ChatUiState(agent = working, draft = "  ").action)
    }

    @Test
    fun onlyWorkingMeansWorking() {
        for (state in AgentState.entries) {
            assertEquals(state == AgentState.Working, ChatUiState(agent = working.copy(state = state)).working, "$state")
        }
        assertTrue(!ChatUiState(agent = null).working)
    }

    @Test
    fun theComposerOffersToWaitOnlyWhileSendingWouldJoinARunningTurn() {
        assertTrue(ChatUiState(agent = working, draft = "hi").steers)
        assertFalse(ChatUiState(agent = working, draft = "").steers, "nothing typed: the button stops")
        assertFalse(ChatUiState(agent = resting, draft = "hi").steers, "no turn to join")
        val asking = working.copy(glance = live.renoa.app.agents.Glance(ask = live.renoa.app.agents.Ask("Which one?", emptyList())))
        assertFalse(ChatUiState(agent = asking, draft = "the blue one").steers, "words alone answer the question")
        assertTrue(ChatUiState(agent = asking, draft = "this", files = listOf(OutgoingFile("a.jpg", "image/jpeg", ByteArray(1)))).steers)
    }

    @Test
    fun aTapSteersAndTheHeldChoiceWaitsForATurnOfItsOwn() = runTest {
        val (vm, repo) = model()
        runCurrent()
        vm.onDraft("use the blue one")
        vm.send()
        runCurrent()
        vm.onDraft("then the red one")
        vm.send(steer = false)
        runCurrent()
        assertEquals(listOf(true, false), repo.sent)
    }

    @Test
    fun theExplicitSteerOrQueueChoiceChangesTheNextSendAndDefaultsBackToSteer() = runTest {
        val (vm, repo) = model()
        runCurrent()
        vm.onDraft("first")
        vm.send()
        runCurrent()
        assertTrue(vm.state.value.working)
        assertTrue(vm.state.value.canChooseSendMode)
        assertEquals(SendMode.Steer, vm.state.value.sendMode)
        assertTrue(vm.state.value.sendSteers)

        vm.chooseSendMode(SendMode.Queue)
        runCurrent()
        assertFalse(vm.state.value.steers)
        assertFalse(vm.state.value.sendSteers)
        vm.onDraft("second")
        vm.send(steer = vm.state.value.sendSteers)
        runCurrent()
        assertEquals(listOf(true, false), repo.sent)
        assertEquals(SendMode.Steer, vm.state.value.sendMode, "the next run starts on the intuitive default")
    }

    @Test
    fun theChoiceAppearsOnlyWhileWordsWouldJoinARunningTurn() {
        val state = ChatUiState(agent = working, draft = "hi")
        assertTrue(state.canChooseSendMode)
        assertFalse(state.copy(sendMode = SendMode.Queue).steers)
        assertFalse(state.copy(sendMode = SendMode.Queue).sendSteers)
        assertTrue(ChatUiState(agent = working).canChooseSendMode, "still shown while it works before typing")
        val askingAgent = working.copy(glance = live.renoa.app.agents.Glance(ask = live.renoa.app.agents.Ask("Which one?", emptyList())))
        val asking = state.copy(agent = askingAgent)
        assertFalse(asking.copy(sendMode = SendMode.Steer).canChooseSendMode, "words alone answer the question")
        assertTrue(asking.copy(files = listOf(OutgoingFile("a.jpg", "image/jpeg", ByteArray(1)))).canChooseSendMode)
    }

    @Test
    fun choosingAModelAndReasoningSendsTheExactNodeCommandsAndKeepsTheChoice() = runTest {
        val sent = mutableListOf<Pair<String, Boolean>>()
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo(), wordDelayMs = 100, script = oneTwoThree)
        val repo =
            object : AgentRepository by inner {
                override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
                    sent += text to steer
                }
            }
        val vm = ChatViewModel(repo, "nagisa").also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        val option = live.renoa.app.agents.ModelOption("xai", "grok-4.7", "Grok 4.7", listOf("low", "high"), defaultReasoning = "high")
        vm.chooseModel(option)
        runCurrent()
        assertEquals(listOf("/model xai/grok-4.7 low" to true), sent, "a reasoning level the new model supports is kept")
        assertEquals("xai/grok-4.7", vm.state.value.activeModel?.selectionId)
        assertEquals("low", vm.state.value.activeModel?.reasoning)

        vm.chooseReasoning("high")
        runCurrent()
        assertEquals("/reasoning high", sent.last().first)
        assertEquals("high", vm.state.value.activeModel?.reasoning)

        vm.chooseReasoning("high")
        runCurrent()
        assertEquals(2, sent.size, "choosing the same effort again sends nothing")
    }

    @Test
    fun aRefusedModelChangeKeepsThePreviousChoiceAndSaysSo() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val repo =
            object : AgentRepository by inner {
                override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) = throw RepositoryException(Problem.Invalid, "refused")
            }
        val vm = ChatViewModel(repo, "nagisa").also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        val before = vm.state.value.activeModel
        vm.chooseModel(live.renoa.app.agents.ModelOption("xai", "grok-4.7", "Grok 4.7", listOf("high"), "high"))
        runCurrent()
        assertEquals(before, vm.state.value.activeModel)
        assertNotNull(vm.state.value.notice)
        assertFalse(vm.state.value.modelUpdating)
    }

    @Test
    fun stagingAVisualActionFillsTheComposerWithoutSending() = runTest {
        val (vm, repo) = model()
        runCurrent()
        vm.composeAction("  Rebalance my portfolio  ")
        runCurrent()
        assertEquals("Rebalance my portfolio", vm.state.value.draft)
        assertTrue(repo.sent.isEmpty())
    }

    // --- sending ---

    @Test
    fun aChatOpensOnItsAgentAndComposerBeforeRenoaAnswersAndASendFailsCleanly() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val waiting =
            object : AgentRepository by inner {
                override fun conversation(agentId: String) = kotlinx.coroutines.flow.flow<live.renoa.app.agents.Conversation> { kotlinx.coroutines.awaitCancellation() }

                override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) = throw RepositoryException(Problem.Unavailable, "not reached")
            }
        val vm = ChatViewModel(waiting, "nagisa").also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        assertEquals("Nagisa", vm.state.value.agent?.name, "the header shows")
        assertFalse(vm.state.value.loaded)
        assertFalse(vm.state.value.empty, "not offered a start: the chat is not known yet")
        vm.onDraft("hello")
        assertEquals("hello", vm.state.value.draft)
        vm.send()
        runCurrent()
        assertEquals("hello", vm.state.value.draft, "the words come back")
        assertEquals(Problem.Unavailable.ownerWords, vm.state.value.notice)
    }

    @Test
    fun aSecondTapOnAnAnswerWhileTheFirstGoesSendsNothing() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val release = CompletableDeferred<Unit>()
        val answers = mutableListOf<String>()
        val repo =
            object : AgentRepository by inner {
                override suspend fun answer(agentId: String, choice: String) {
                    answers += choice
                    release.await()
                    inner.answer(agentId, choice)
                }
            }
        val vm = ChatViewModel(repo, "tifa").also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        vm.answer("Dal and a salad")
        vm.answer("Not sure yet")
        runCurrent()
        release.complete(Unit)
        runCurrent()
        assertEquals(listOf("Dal and a salad"), answers)
        vm.answer("Not sure yet")
        runCurrent()
        assertEquals(2, answers.size, "once it went, the next answer goes")
    }

    @Test
    fun whatTheOwnerTypesWhileAQuestionWaitsIsTheAnswer() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val calls = mutableListOf<String>()
        val repo =
            object : AgentRepository by inner {
                override suspend fun answer(agentId: String, choice: String) {
                    calls += "answer $choice"
                    inner.answer(agentId, choice)
                }

                override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
                    calls += "send $text"
                    inner.send(agentId, text)
                }
            }
        val vm = ChatViewModel(repo, "tifa").also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        vm.onDraft("Dal, and some fruit")
        vm.send()
        runCurrent()
        assertNull(vm.state.value.ask)

        vm.onDraft("Thanks")
        vm.send()
        runCurrent()
        assertEquals(listOf("answer Dal, and some fruit", "send Thanks"), calls, "with no question waiting, a message is a message")
    }

    @Test
    fun aChatWhoseAgentIsGoneIsEmptyRatherThanStuck() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val gone =
            object : AgentRepository by inner {
                override fun conversation(agentId: String) = kotlinx.coroutines.flow.flow<live.renoa.app.agents.Conversation> { throw RepositoryException(Problem.NotFound, "gone") }
            }
        val vm = ChatViewModel(gone, "nagisa").also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        assertTrue(vm.state.value.loaded)
        assertTrue(vm.state.value.messages.isEmpty())
    }

    @Test
    fun aChatWearsItsAgentsLookFromHome() = runTest {
        val seen =
            listOf("renoa", "kaisa", "nagisa").map { id ->
                val (vm, _) = model(id)
                runCurrent()
                Triple(id, vm.state.value.agent?.look, vm.state.value.main)
            }
        assertEquals(listOf(Triple("renoa", null, true), Triple("kaisa", DEMO_LOOKS["Kai'Sa"], false), Triple("nagisa", DEMO_LOOKS["Nagisa"], false)), seen)
    }

    @Test
    fun sendingTrimsTheWordsEmptiesTheComposerAndKeepsTheMessage() = runTest {
        val (vm, _) = model()
        runCurrent()
        vm.onDraft("  hello there  ")
        vm.send()
        assertEquals("", vm.state.value.draft, "the composer empties at once")
        runCurrent()
        assertEquals(listOf(Speaker.Owner to "hello there"), vm.state.value.messages.map { it.speaker to it.text })
    }

    @Test
    fun aNewChatOpensOnItsStartAndLeavesItTheMomentTheFirstMessageIsSent() = runTest {
        val held = CompletableDeferred<Unit>()
        val inner = FakeAgentRepository(backgroundScope, seeds = emptyList())
        val repo =
            object : AgentRepository by inner {
                override suspend fun send(agentId: String, text: String, files: List<OutgoingFile>, steer: Boolean) {
                    held.await()
                    inner.send(agentId, text)
                }
            }
        val tifa = inner.create(CreateAgent("op", "Tifa", "Food", emptySet())).id
        val vm = ChatViewModel(repo, tifa).also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        assertTrue(vm.state.value.empty)

        vm.onDraft("hello")
        vm.send()
        runCurrent()
        assertEquals(emptyList(), vm.state.value.messages, "not in the chat yet")
        assertFalse(vm.state.value.empty, "but the start does not come back meanwhile")

        held.complete(Unit)
        runCurrent()
        assertFalse(vm.state.value.sending)
        assertEquals(listOf("hello"), vm.state.value.messages.map { it.text })
    }

    @Test
    fun aRefusedFirstMessageLeavesTheChatOnItsStartWithTheWordsBack() = runTest {
        val inner = FakeAgentRepository(backgroundScope, seeds = emptyList())
        val repo = Flaky(inner).apply { refuseSend = true }
        val tifa = inner.create(CreateAgent("op", "Tifa", "Food", emptySet())).id
        val vm = ChatViewModel(repo, tifa).also { vm -> backgroundScope.launch { vm.state.collect {} } }
        runCurrent()
        vm.onDraft("hello")
        vm.send()
        runCurrent()
        assertEquals("hello", vm.state.value.draft)
        assertFalse(vm.state.value.sending)
        assertTrue(vm.state.value.empty)
    }

    @Test
    fun aPhotoAloneIsSendableAndARefusedOneComesBackToTheComposer() = runTest {
        val photo = OutgoingFile("fridge.jpg", "image/jpeg", byteArrayOf(1, 2, 3))
        assertEquals(ComposerAction.Send, ChatUiState(agent = working, files = listOf(photo)).action, "a photo wins over stop")
        val (vm, repo) = model(flaky = true)
        runCurrent()
        vm.attach(listOf(photo))
        vm.send()
        runCurrent()
        assertEquals(listOf(photo), vm.state.value.files, "a refused photo comes back")
        assertNotNull(vm.state.value.notice)
        repo.refuseSend = false
        vm.send()
        runCurrent()
        assertEquals(listOf(listOf("fridge.jpg")), vm.state.value.messages.map { m -> m.attachments.map { it.name } })
    }

    @Test
    fun sendingNothingDoesNothing() = runTest {
        val (vm, _) = model()
        runCurrent()
        vm.onDraft("   ")
        vm.send()
        runCurrent()
        assertEquals(emptyList(), vm.state.value.messages)
        assertEquals("   ", vm.state.value.draft)
    }

    @Test
    fun wordsThatWereNotKeptComeBackWithANoticeNotInventedGratitude() = runTest {
        val (vm, _) = model(flaky = true)
        runCurrent()
        vm.onDraft("hello")
        vm.send()
        runCurrent()
        assertEquals("hello", vm.state.value.draft)
        assertNotNull(vm.state.value.notice)
        assertEquals(emptyList(), vm.state.value.messages)
        vm.onDraft("hello!")
        assertNull(vm.state.value.notice, "typing again clears the notice")
    }

    @Test
    fun aRefusedSendDoesNotOverwriteWhatTheOwnerTypedMeanwhile() = runTest {
        val (vm, repo) = model(flaky = true)
        runCurrent()
        vm.onDraft("first")
        repo.refuseSend = true
        vm.send()
        vm.onDraft("second")
        runCurrent()
        assertEquals("second", vm.state.value.draft)
    }

    // --- working, streaming and stop ---

    @Test
    fun theChatShowsWorkingThenWordsArrivingThenTheWholeReply() = runTest {
        val (vm, _) = model()
        runCurrent()
        assertTrue(!vm.state.value.working)

        vm.onDraft("hello")
        vm.send()
        runCurrent()
        assertTrue(vm.state.value.working)
        assertEquals(ComposerAction.Stop, vm.state.value.action)

        advanceTimeBy(750)
        assertEquals("one", vm.state.value.streaming?.text)

        settle()
        val state = vm.state.value
        assertTrue(!state.working)
        assertNull(state.streaming)
        assertEquals("one two three", state.messages.last().text)
    }

    @Test
    fun stopHaltsTheAgentAndKeepsItStopped() = runTest {
        val (vm, _) = model()
        runCurrent()
        vm.onDraft("hello")
        vm.send()
        advanceTimeBy(750)

        vm.stop()
        runCurrent()
        assertTrue(!vm.state.value.working)
        assertNull(vm.state.value.streaming)
        advanceTimeBy(60_000)
        assertEquals(1, vm.state.value.messages.size, "only the owner's message; the reply never lands")
    }

    @Test
    fun aRefusedStopSaysSoAndLeavesTheAgentWorking() = runTest {
        val (vm, repo) = model()
        runCurrent()
        vm.onDraft("hello")
        vm.send()
        runCurrent()
        repo.refuseStop = Problem.Invalid
        vm.stop()
        runCurrent()
        assertNotNull(vm.state.value.notice)
        assertTrue(vm.state.value.working)
    }

    @Test
    fun aStopThatMayHaveLandedDoesNotClaimItDidNot() = runTest {
        val (vm, repo) = model()
        runCurrent()
        vm.onDraft("hello")
        vm.send()
        runCurrent()
        repo.refuseStop = Problem.Unavailable
        vm.stop()
        runCurrent()
        assertEquals("It may not have stopped. Try again.", vm.state.value.notice)
    }

    @Test
    fun anAgentThatIsGoneGivesAnEmptyChatNotACrash() = runTest {
        val (vm, _) = model(agentId = "nobody")
        runCurrent()
        assertNull(vm.state.value.agent)
        assertEquals(emptyList(), vm.state.value.messages)
    }
}

/** Lets every pending delay run. `advanceUntilIdle` would skip them: the fake's work lives in the background scope. */
@OptIn(ExperimentalCoroutinesApi::class)
private suspend fun TestScope.settle() {
    advanceTimeBy(60_000)
    runCurrent()
}
