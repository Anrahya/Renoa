package live.renoa.app.agents

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue

class HeartbeatTest {
    @Test
    fun theChangeBodyCarriesTheOperationAndHoursAndValidatesTheRange() {
        val body = Json.parseToJsonElement(heartbeatBody("op-1", 6)).jsonObject
        assertEquals(setOf("operation_id", "heartbeat_hours"), body.keys)
        assertEquals("op-1", body.getValue("operation_id").jsonPrimitive.content)
        assertEquals(6, body.getValue("heartbeat_hours").jsonPrimitive.int)

        for (valid in listOf(0, 1, 12, 24)) assertTrue(validHeartbeatHours(valid), "$valid")
        for (invalid in listOf(-1, 25, 100)) {
            assertTrue(!validHeartbeatHours(invalid), "$invalid")
            val refused = assertFailsWith<RepositoryException> { heartbeatBody("op", invalid) }
            assertEquals(Problem.Invalid, refused.problem)
        }
    }

    @Test
    fun theBookTreatsARetryAsOneChangeAndRefusesReusingAnOperationForAnother() {
        val book = HeartbeatBook()
        assertEquals(6, book.set("tifa", 6, "op-1"))
        assertEquals(6, book.stored("tifa"))
        assertEquals(6, book.set("tifa", 6, "op-1"), "the same operation changes nothing twice")
        assertEquals(6, book.stored("tifa"))
        assertEquals(Problem.Conflict, assertFailsWith<RepositoryException> { book.set("tifa", 4, "op-1") }.problem)
        assertEquals(Problem.Conflict, assertFailsWith<RepositoryException> { book.set("renoa", 6, "op-1") }.problem)
        assertEquals(Problem.Invalid, assertFailsWith<RepositoryException> { book.set("tifa", 25, "op-2") }.problem)
        assertEquals(0, book.set("tifa", 0, "op-2"))
        assertEquals(0, book.stored("tifa"))
    }

    @Test
    fun heartbeatLabelsReadAsPlainWords() {
        assertEquals("Off", heartbeatWords(0))
        assertEquals("Every hour", heartbeatWords(1))
        assertEquals("Every 3 hours", heartbeatWords(3))
        assertEquals("Every 24 hours", heartbeatWords(24))
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun theFakeStartsMainAtThreeHoursAndOthersOffAndKeepsChanges() = runTest {
        val repo = FakeAgentRepository(backgroundScope, FakeWorld.demo())
        assertEquals(3, repo.heartbeat(FakeWorld.LEAD))
        assertEquals(0, repo.heartbeat("tifa"))
        assertEquals(6, repo.setHeartbeat("tifa", 6, "op-1"))
        assertEquals(6, repo.heartbeat("tifa"))
        assertEquals(6, repo.setHeartbeat("tifa", 6, "op-1"))
        assertEquals(Problem.Conflict, assertFailsWith<RepositoryException> { repo.setHeartbeat("tifa", 4, "op-1") }.problem)
        assertEquals(Problem.NotFound, assertFailsWith<RepositoryException> { repo.heartbeat("nobody") }.problem)
    }

}
