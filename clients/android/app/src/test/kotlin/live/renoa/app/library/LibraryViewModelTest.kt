package live.renoa.app.library

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import live.renoa.app.MainDispatcherRule
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.FakeAgentRepository
import live.renoa.app.agents.FakeWorld
import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import org.junit.Rule
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalCoroutinesApi::class)
class LibraryViewModelTest {
    @get:Rule val main = MainDispatcherRule()

    @Test
    fun libraryListLoadsFiltersAndRefreshesOnLibraryVersion() = runTest {
        val repo = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val vm = LibraryListViewModel(repo)
        runCurrent()

        assertEquals(listOf("portfolio-snapshot", "dinner-ideas"), vm.state.value.items?.map { it.slug })
        vm.onQuery("dinner")
        assertEquals("dinner", vm.state.value.query)

        // Mutating a board bumps libraryVersion and reloads the list.
        repo.patchLibrary("dinner-ideas", LibraryPatch(operationId = "op-pin", pinned = true))
        runCurrent()
        assertTrue(vm.state.value.items?.first { it.slug == "dinner-ideas" }?.pinned == true)
    }

    @Test
    fun boardSerializesOptimisticPatchesAndAdvancesExpectedRevision() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val firstGate = CompletableDeferred<Unit>()
        val seenRevisions = mutableListOf<String?>()
        val held =
            object : AgentRepository by inner {
                override suspend fun patchLibrary(slug: String, patch: LibraryPatch): LibraryItem {
                    seenRevisions += patch.expectedRevision
                    if (seenRevisions.size == 1) firstGate.await()
                    return inner.patchLibrary(slug, patch)
                }
            }

        val vm = LibraryBoardViewModel(held, "portfolio-snapshot")
        runCurrent()
        val initialRev = assertNotNull(vm.state.value.board).revision

        // Rapid toggle + quick-add: toggle reflects optimistically immediately, second waits for first's revision.
        vm.toggleItem("chk1", "i2", true)
        vm.onDraftChange("chk1", "Rebalance debt fund")
        vm.addItem("chk1")
        runCurrent()

        val optimisticChecklist = vm.state.value.board!!.blocks.filterIsInstance<LibraryBlock.Checklist>().single()
        assertTrue(optimisticChecklist.items.first { it.id == "i2" }.checked)
        assertEquals(1, seenRevisions.size, "second patch must wait in FIFO queue until first settles")
        assertEquals(initialRev, seenRevisions[0])

        firstGate.complete(Unit)
        runCurrent()

        assertEquals(2, seenRevisions.size)
        assertTrue(seenRevisions[1] != initialRev, "second patch must carry the revision returned by the first")
        val settled = vm.state.value.board!!.blocks.filterIsInstance<LibraryBlock.Checklist>().single()
        assertTrue(settled.items.any { it.label == "Rebalance debt fund" })
        assertTrue(settled.items.first { it.id == "i2" }.checked)
    }

    @Test
    fun failedAddRestoresDraftAndConflictReloadsFreshBoard() = runTest {
        val inner = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        var failure: Problem? = Problem.Unavailable
        val failing =
            object : AgentRepository by inner {
                override suspend fun patchLibrary(slug: String, patch: LibraryPatch): LibraryItem {
                    failure?.let { throw RepositoryException(it, "refused") }
                    return inner.patchLibrary(slug, patch)
                }
            }

        val vm = LibraryBoardViewModel(failing, "portfolio-snapshot")
        runCurrent()

        vm.onDraftChange("chk1", "Review tax harvesting")
        vm.addItem("chk1")
        runCurrent()
        assertEquals("Review tax harvesting", vm.state.value.drafts["chk1"], "draft restored when add fails")
        assertNotNull(vm.state.value.notice)

        // Conflict reloads fresh server state.
        failure = Problem.Conflict
        vm.toggleItem("chk1", "i2", true)
        runCurrent()
        val reloaded = vm.state.value.board!!.blocks.filterIsInstance<LibraryBlock.Checklist>().single()
        assertFalse(reloaded.items.first { it.id == "i2" }.checked)
        assertTrue(vm.state.value.notice.orEmpty().contains("reloaded", ignoreCase = true))
    }

    @Test
    fun twoStepDeleteChecksDisplayedRevisionAndDeletesBoard() = runTest {
        val repo = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        val vm = LibraryBoardViewModel(repo, "dinner-ideas")
        runCurrent()
        assertNull(vm.state.value.confirmDeleteRevision)

        // First tap arms delete with displayed revision.
        vm.requestDelete()
        assertEquals("rev-2", vm.state.value.confirmDeleteRevision)
        assertFalse(vm.state.value.deleted)

        // Second tap deletes on Host and marks board deleted.
        vm.requestDelete()
        runCurrent()
        assertTrue(vm.state.value.deleted)
        assertFalse(repo.libraryList().items.any { it.slug == "dinner-ideas" })
    }
}
