package live.renoa.app.agents

import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import live.renoa.rcp.ApprovedDevice
import live.renoa.rcp.Attachment
import live.renoa.rcp.CommandSubmission
import live.renoa.rcp.HeldNotice
import live.renoa.rcp.HostAnswer
import live.renoa.rcp.HostMethod
import live.renoa.rcp.LiveActivity
import live.renoa.rcp.PendingTextCommand
import live.renoa.rcp.RcpSurface
import live.renoa.rcp.StopOutcome
import live.renoa.rcp.TargetSummary
import live.renoa.rcp.TaskEvent
import live.renoa.rcp.TaskSummary
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.uuid.Uuid

private class SecretSurface : RcpSurface {
    val calls = mutableListOf<Triple<HostMethod, String, String?>>()
    var answer: HostAnswer = HostAnswer(200, "{}")

    override suspend fun callHost(method: HostMethod, path: String, body: String?): HostAnswer {
        calls += Triple(method, path, body)
        return answer
    }

    override suspend fun connect() = error("unused")
    override suspend fun disconnect() = error("unused")
    override suspend fun awaitDisconnect(): Throwable = error("unused")
    override suspend fun probe() = error("unused")
    override suspend fun listTasks(): List<TaskSummary> = error("unused")
    override suspend fun listTargets(): List<TargetSummary> = error("unused")
    override suspend fun openTask(taskId: Uuid, nodeId: Uuid, target: String) = error("unused")
    override suspend fun deleteTask(taskId: Uuid) = error("unused")
    override suspend fun attach(taskId: Uuid, live: ((Uuid, LiveActivity) -> Unit)?, apply: suspend (TaskEvent) -> Unit) = error("unused")
    override suspend fun submitText(taskId: Uuid, text: String, files: List<Attachment>, steer: Boolean): CommandSubmission = error("unused")
    override suspend fun stopCommand(taskId: Uuid, commandId: Uuid): StopOutcome = error("unused")
    override suspend fun shareLink(shareId: Uuid): String = error("unused")
    override suspend fun approveDevice(code: String): ApprovedDevice = error("unused")
    override suspend fun setPushToken(token: String) = error("unused")
    override suspend fun clearPushToken() = error("unused")
    override suspend fun revokeDevice(deviceId: Uuid) = error("unused")
    override suspend fun setNoticeKey(publicKey: ByteArray) = error("unused")
    override suspend fun listNotices(): List<HeldNotice> = error("unused")
    override suspend fun acknowledgeNotice(noticeId: Uuid) = error("unused")
    override suspend fun resendPending(command: PendingTextCommand) = error("unused")
    override fun close() = Unit
}

class HostSecretsTest {
    private val id = "00000000-0000-4000-8000-000000000100"

    private fun metaJson(format: String): String =
        """{"id":"$id","name":"Payments","allowed_hosts":["api.example.com"],"auth_format":$format,""" +
            """"placeholder_env_var":"MY_KEY","created_at_ms":10,"updated_at_ms":10}"""

    @Test
    fun allFourAuthFormatsRoundTripThroughTheHostWireShape() = runTest {
        val formats =
            listOf(
                NetworkSecretAuthFormat.Bearer to """{"kind":"bearer"}""",
                NetworkSecretAuthFormat.Header("x-api-key") to """{"kind":"header","header_name":"x-api-key"}""",
                NetworkSecretAuthFormat.Basic to """{"kind":"basic"}""",
                NetworkSecretAuthFormat.Query("api_key") to """{"kind":"query","query_param":"api_key"}""",
            )
        for ((format, wire) in formats) {
            val surface = SecretSurface()
            surface.answer = HostAnswer(200, metaJson(wire))
            val host = HostSecrets(HostClient(surface))
            val request = CreateNetworkSecret("op", "Payments", "real-secret", listOf("api.example.com"), format, "MY_KEY")
            val created = host.create(request)
            assertEquals(format, created.authFormat)
            assertEquals("Payments", created.name)
            val (method, path, body) = surface.calls.single()
            assertEquals(HostMethod.Post, method)
            assertEquals("/v1/host/secrets", path)
            val sent = Json.parseToJsonElement(body!!).jsonObject
            assertEquals("op", sent["operation_id"]!!.jsonPrimitive.content)
            assertEquals("real-secret", sent["secret_value"]!!.jsonPrimitive.content)
            assertEquals("MY_KEY", sent["placeholder_env_var"]!!.jsonPrimitive.content)
            assertEquals(Json.parseToJsonElement(wire), sent["auth_format"])
            assertFalse(request.toString().contains("real-secret"))
            assertTrue(request.toString().contains("<secret>"))
        }
    }

    @Test
    fun listReadsMetadataForEverySecret() = runTest {
        val surface = SecretSurface()
        surface.answer = HostAnswer(200, """{"secrets":[${metaJson("""{"kind":"bearer"}""")}]}""")
        val secrets = HostSecrets(HostClient(surface)).list()
        assertEquals(1, secrets.size)
        assertEquals(id, secrets.single().id)
        assertEquals(NetworkSecretAuthFormat.Bearer, secrets.single().authFormat)
        assertEquals(HostMethod.Get, surface.calls.single().first)
        assertEquals("/v1/host/secrets", surface.calls.single().second)
        assertNull(surface.calls.single().third)
        assertFalse(surface.answer.body.contains("real-secret"))
    }

    @Test
    fun deleteSendsNoBodyAndReturnsWhetherOneExisted() = runTest {
        val surface = SecretSurface()
        surface.answer = HostAnswer(200, """{"id":"$id","deleted":true}""")
        val host = HostSecrets(HostClient(surface))
        assertTrue(host.delete(id))
        val (method, path, body) = surface.calls.single()
        assertEquals(HostMethod.Delete, method)
        assertEquals("/v1/host/secrets/$id", path)
        assertNull(body, "the Host rejects a delete request that carries a body")

        surface.calls.clear()
        surface.answer = HostAnswer(200, """{"id":"$id","deleted":false}""")
        assertFalse(host.delete(id))
        assertNull(surface.calls.single().third)
    }

    @Test
    fun deleteRefusesAReceiptForAnotherSecret() = runTest {
        val other = "00000000-0000-4000-8000-000000000999"
        val surface = SecretSurface()
        surface.answer = HostAnswer(200, """{"id":"$other","deleted":true}""")
        val refused = assertFailsWith<RepositoryException> { HostSecrets(HostClient(surface)).delete(id) }
        assertEquals(Problem.Unavailable, refused.problem)
    }

    @Test
    fun malformedHostAnswersAreRefusedAsUnavailable() = runTest {
        val surface = SecretSurface()
        val host = HostSecrets(HostClient(surface))
        val request =
            CreateNetworkSecret(
                "op", "Payments", "real-secret", listOf("api.example.com"),
                NetworkSecretAuthFormat.Bearer, "MY_KEY",
            )
        surface.answer = HostAnswer(200, """{"secrets":[${metaJson("""{"kind":"bearer"}""").replace(id, "not-a-uuid")}]}""")
        assertEquals(Problem.Unavailable, assertFailsWith<RepositoryException> { host.list() }.problem)
        surface.answer = HostAnswer(200, metaJson("""{"kind":"header","header_name":""}"""))
        assertEquals(Problem.Unavailable, assertFailsWith<RepositoryException> { host.create(request) }.problem)
        surface.answer = HostAnswer(200, metaJson("""{"kind":"query","query_param":""}"""))
        assertEquals(Problem.Unavailable, assertFailsWith<RepositoryException> { host.create(request) }.problem)
    }

    @Test
    fun fakeRepositoryStoresWriteOnlySecretsIdempotentlyAndRemovesThem() = runTest {
        val repository = FakeAgentRepository(kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.Unconfined), seeds = emptyList(), routineSeeds = emptyList())
        val request =
            CreateNetworkSecret(
                "op-1", "Payments", "real-secret", listOf("Api.Example.com", "*.Example.com"),
                NetworkSecretAuthFormat.Header("X-Api-Key"), "MY_KEY",
            )
        val created = repository.createNetworkSecret(request)
        assertEquals("Payments", created.name)
        assertEquals(listOf("api.example.com", "*.example.com"), created.allowedHosts)
        assertEquals(NetworkSecretAuthFormat.Header("x-api-key"), created.authFormat)
        assertEquals(listOf(created), repository.networkSecrets())
        assertEquals(created, repository.createNetworkSecret(request), "retrying the same operation creates one secret")
        assertFalse(repository.networkSecrets().single().toString().contains("real-secret"))

        val reused = request.copy(name = "Other")
        assertEquals(Problem.Conflict, kotlin.test.assertFailsWith<RepositoryException> { repository.createNetworkSecret(reused) }.problem)
        assertTrue(repository.deleteNetworkSecret(created.id))
        assertFalse(repository.deleteNetworkSecret(created.id))
        assertTrue(repository.networkSecrets().isEmpty())
    }
}
