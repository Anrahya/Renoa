package live.renoa.app.agents

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import live.renoa.rcp.ApplyLiveActivity
import live.renoa.rcp.Attachment
import live.renoa.rcp.HostMethod
import live.renoa.rcp.InMemoryRcpState
import live.renoa.rcp.PendingTextCommand
import live.renoa.rcp.RcpErrorCode
import live.renoa.rcp.RcpException
import live.renoa.rcp.RcpSurface
import live.renoa.rcp.TaskEvent
import java.io.File
import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.uuid.Uuid

class SavedChatsTest {
    @Test
    fun roundTripsJournalSnapshotEnforcesOwnerIgnoresCorruptAndForgets() =
        runBlocking {
            val dir = Files.createTempDirectory("renoa-saved-chats-test").toFile()
            try {
                val journal = Journal()
                val taskId = journal.taskId
                val store = SavedChats(dir, owner = "https://renoa.live dev-1", io = Dispatchers.Unconfined)
                val chat = ChatJournal()
                val command = Uuid.random()
                val first = journal.submitted(command, "Hello")
                chat.apply(first)
                chat.apply(journal.said(command, "Hi there"))
                chat.apply(journal.ended(command))
                chat.markSeen()

                val snapshot = assertNotNull(chat.snapshot())
                assertEquals(3L, snapshot.through)
                store.save(taskId, snapshot)

                val loaded = assertNotNull(store.load(taskId))
                assertEquals(3L, loaded.through)
                assertEquals(2, loaded.messages.size)

                // Restored journal ignores already-applied sequences and accepts deltas cleanly.
                val restored = ChatJournal()
                restored.restore(loaded)
                restored.apply(first)
                assertEquals(2, restored.conversation.messages.size)
                val nextCommand = Uuid.random()
                restored.apply(journal.submitted(nextCommand, "Delta follow-up"))
                assertEquals(3, restored.conversation.messages.size)
                assertEquals(4L, restored.snapshot()?.through)

                // Different owner cannot read the snapshot.
                val other = SavedChats(dir, owner = "https://renoa.live dev-2", io = Dispatchers.Unconfined)
                assertNull(other.load(taskId))

                // Corrupt JSON is ignored cleanly.
                File(dir, taskId.toString()).writeText("{bad")
                assertNull(store.load(taskId))

                // Regressive out-of-order save cannot overwrite a newer cursor.
                store.save(taskId, snapshot)
                store.save(taskId, snapshot.copy(through = 1L))
                assertEquals(3L, store.load(taskId)?.through)

                // Stale-epoch save captured before forgetTask must not resurrect deleted file or block fresh saves.
                store.forgetTask(taskId)
                store.save(taskId, snapshot.copy(through = 99L), expectedEpoch = 0L)
                assertNull(store.load(taskId))
                store.save(taskId, snapshot.copy(through = 1L))
                assertEquals(1L, store.load(taskId)?.through)

                store.forgetTask(taskId)
                assertNull(store.load(taskId))

                store.save(taskId, snapshot)
                store.forget()
                assertFalse(dir.exists())
                store.save(taskId, snapshot.copy(through = 10L))
                assertFalse(dir.exists())
            } finally {
                dir.deleteRecursively()
            }
        }

    @Test
    fun attachWithCursorRecoveryResetsStaleCursorAndReplaysFromZero() =
        runBlocking {
            val dir = Files.createTempDirectory("renoa-cursor-recovery-test").toFile()
            try {
                val oldJournal = Journal()
                val taskId = oldJournal.taskId
                val store = SavedChats(dir, owner = "owner", io = Dispatchers.Unconfined)
                val state = InMemoryRcpState()
                val chat = ChatJournal()
                chat.apply(oldJournal.submitted(Uuid.random(), "Stale line"))
                store.save(taskId, assertNotNull(chat.snapshot()))
                state.advanceCursor(taskId, 99L)

                val freshJournal = Journal(taskId)
                var attempts = 0
                var resetCalled = false
                val surface =
                    object : RcpSurface by FakeUnimplementedSurface {
                        override suspend fun attach(taskId: Uuid, live: ApplyLiveActivity?, onReset: suspend () -> Unit, apply: suspend (TaskEvent) -> Unit) =
                            attach(taskId, live, apply)

                        override suspend fun attach(taskId: Uuid, live: ApplyLiveActivity?, apply: suspend (TaskEvent) -> Unit) {
                            attempts++
                            if (state.cursor(taskId) != null) {
                                throw RcpException(RcpErrorCode.InvalidMessage, "cursor ahead", requestId = 1L)
                            }
                            apply(freshJournal.submitted(Uuid.random(), "Fresh line 0"))
                        }
                    }

                attachWithCursorRecovery(
                    surface = surface,
                    state = state,
                    chats = store,
                    taskId = taskId,
                    live = { _, _ -> },
                    onReset = {
                        resetCalled = true
                        chat.reset()
                    },
                ) { event -> chat.apply(event) }

                assertEquals(2, attempts)
                assertTrue(resetCalled)
                assertNull(state.cursor(taskId))
                assertNull(store.load(taskId))
                assertEquals(listOf("Fresh line 0"), chat.conversation.messages.map { it.text })
            } finally {
                dir.deleteRecursively()
            }
        }
}

private object FakeUnimplementedSurface : RcpSurface {
    private fun nope(): Nothing = throw UnsupportedOperationException()

    override suspend fun connect() = nope()

    override suspend fun disconnect() = nope()

    override fun close() = nope()

    override suspend fun awaitDisconnect() = nope()

    override suspend fun probe() = nope()

    override suspend fun listTasks() = nope()

    override suspend fun listTargets() = nope()

    override suspend fun openTask(taskId: Uuid, nodeId: Uuid, target: String) = nope()

    override suspend fun deleteTask(taskId: Uuid) = nope()

    override suspend fun attach(taskId: Uuid, live: ApplyLiveActivity?, apply: suspend (TaskEvent) -> Unit) = nope()

    override suspend fun submitText(taskId: Uuid, text: String, files: List<Attachment>, steer: Boolean) = nope()

    override suspend fun resendPending(command: PendingTextCommand) = nope()

    override suspend fun stopCommand(taskId: Uuid, commandId: Uuid) = nope()

    override suspend fun callHost(method: HostMethod, path: String, body: String?) = nope()

    override suspend fun shareLink(shareId: Uuid) = nope()

    override suspend fun approveDevice(code: String) = nope()

    override suspend fun revokeDevice(deviceId: Uuid) = nope()

    override suspend fun setPushToken(token: String) = nope()

    override suspend fun clearPushToken() = nope()

    override suspend fun setNoticeKey(publicKey: ByteArray) = nope()

    override suspend fun listNotices() = nope()

    override suspend fun acknowledgeNotice(noticeId: Uuid) = nope()
}
