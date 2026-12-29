package live.renoa.rcp

import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import mockwebserver3.Dispatcher
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import mockwebserver3.RecordedRequest
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.security.PublicKey
import java.security.SecureRandom
import java.security.Signature
import java.util.Base64
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlin.uuid.Uuid

/**
 * A coordinator written from docs/rcp-json-ws-v0.md, not from the client's own models: it builds
 * and reads raw JSON, so a client that drifts from the binding cannot agree with it by accident.
 */
class FakeCoordinator : AutoCloseable {
    class TaskRecord(val nodeId: Uuid, val target: String) {
        val journal = mutableListOf<JsonObject>()
        val commands = LinkedHashMap<String, String>()

        /** Commands submitted with `steer`, which a reused command id must repeat. */
        val steers = mutableSetOf<String>()
        var status = "idle"

        /** Commands whose execution has ended, and commands with a recorded stop. */
        val ended = mutableSetOf<String>()
        val stopped = mutableSetOf<String>()
    }

    val principalId: Uuid = Uuid.random()
    val credentials = DeviceCredentials(Uuid.random(), "c".repeat(64))
    val validTickets = mutableSetOf<String>()
    val nodeId: Uuid = Uuid.random()
    var nodeOnline = true
    /** Advertised targets and the names their owner gave them. */
    val advertised = linkedMapOf("agent:arcee" to "Arcee", "agent:alpha" to "Alpha")

    /** When set, the device registered this key at sign-in and must prove it on every connection. */
    @Volatile var deviceKey: PublicKey? = null

    /** When set, the challenge carries this nonce instead of a fresh one. */
    @Volatile var nonceOverride: String? = null
    val tasks = LinkedHashMap<Uuid, TaskRecord>()

    /** Every frame a client sent, in arrival order. */
    val received = CopyOnWriteArrayList<JsonObject>()
    val connectionsAccepted = AtomicInteger()

    /** When set, the next submit is admitted and journaled but its acknowledgement is never sent. */
    @Volatile var dropNextAcknowledgement = false

    /** Runs on the server thread the moment a submit frame arrives, before it is admitted. */
    @Volatile var onSubmitArrived: () -> Unit = {}

    /** Lets a test make the coordinator answer wrongly: every reply passes through it. */
    @Volatile var rewriteReply: (JsonObject) -> JsonObject = { it }

    /** The owner's Host: answers a `call_host` with a status and JSON text, or null to refuse it as offline. */
    @Volatile var host: (method: String, path: String, body: String?) -> Pair<Int, String>? = { _, _, _ -> 200 to "{}" }

    /** Frames of these types are read and never answered, as when the answer is lost on its way. */
    @Volatile var unanswered: Set<String> = emptySet()

    /**
     * When set, a connection goes silent once it is authenticated, as a peer behind a Wi-Fi or NAT
     * change: it reads nothing more, so it answers no request and no ping, and never closes.
     */
    @Volatile var vanishAfterAuthenticating = false
    private val vanished = CountDownLatch(1)

    /** When set, an attach replays at most this many events and the rest never come. */
    @Volatile var replayOnly: Int? = null

    /** Tasks whose attach drops the connection at once, as a fault that ends it. */
    val dropOnAttach: MutableSet<Uuid> = ConcurrentHashMap.newKeySet()

    /** Tasks whose next replay drops the connection after this many events, once each. */
    val dropDuringReplay: MutableMap<Uuid, Int> = ConcurrentHashMap()

    /** Tasks whose next replay drops the connection once it is all sent, once each. */
    val dropAfterReplay: MutableSet<Uuid> = ConcurrentHashMap.newKeySet()

    /** Milliseconds between the events of a replay, as over a slow link. */
    @Volatile var replayEvery = 0L

    /** When set, the next submit is admitted and journaled, and its acknowledgement is lost while the connection stays up. */
    @Volatile var withholdNextAcknowledgement = false

    /** When set, every connection attempt is answered with a redirect to this URL instead of an upgrade. */
    @Volatile var redirectTo: String? = null

    /** The version the coordinator claims in `authenticated`, and whether it refuses the client's version instead. */
    @Volatile var authenticatedVersion = RCP_BINDING_VERSION
    @Volatile var refuseVersion = false

    /** The push token the signed-in device registered, or null once it is cleared or before it is set. */
    @Volatile var pushToken: String? = null

    /** The devices revoked, by id, in order. */
    val revokedDevices: MutableList<String> = CopyOnWriteArrayList()

    /** The shares one-time links were issued for, in order. */
    val sharedLinks: MutableList<String> = CopyOnWriteArrayList()

    /** The computers waiting to sign in, by the code each shows, with the name it gave. */
    val waitingComputers: MutableMap<String, String> = ConcurrentHashMap()

    /** The codes approved, as typed, in order. */
    val approvedCodes: MutableList<String> = CopyOnWriteArrayList()

    /** The notice key the device registered, as sent, and the notices held for it. */
    @Volatile var noticeKey: String? = null
    val notices = CopyOnWriteArrayList<HeldNotice>()

    private val sockets = CopyOnWriteArrayList<Session>()
    private val server = MockWebServer()

    val endpoint: String get() = "ws://127.0.0.1:${server.port}/connect"

    init {
        server.dispatcher =
            object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    connectionsAccepted.incrementAndGet()
                    redirectTo?.let { return MockResponse.Builder().code(307).addHeader("Location", it).build() }
                    return MockResponse.Builder().webSocketUpgrade(Session()).build()
                }
            }
        server.start()
    }

    fun seedTask(taskId: Uuid = Uuid.random(), target: String = "agent:arcee"): Uuid {
        tasks[taskId] = TaskRecord(nodeId, target)
        return taskId
    }

    /** Appends to a task's journal and pushes the event to every socket attached to it. */
    fun publish(taskId: Uuid, kind: JsonObject): JsonObject {
        val frame = append(taskId, kind)
        for (session in sockets) if (taskId in session.attached) session.socket.send(frame.toString())
        return frame
    }

    /** Sends a live frame to every socket attached to the task that asked for live activity. */
    fun publishLive(taskId: Uuid, commandId: Uuid, activity: JsonObject) {
        val frame =
            buildJsonObject {
                put("type", "live_activity")
                put("task_id", taskId.toString())
                put("command_id", commandId.toString())
                put("activity", activity)
            }
        for (session in sockets) if (taskId in session.attachedLive) session.socket.send(frame.toString())
    }

    /** Appends without pushing, as if the event had happened while the surface was offline. */
    fun append(taskId: Uuid, kind: JsonObject): JsonObject {
        val record = tasks.getValue(taskId)
        val frame =
            buildJsonObject {
                put("type", "task_event")
                putJsonObject("event") {
                    put("eventId", Uuid.random().toString())
                    put("taskId", taskId.toString())
                    put("sequence", record.journal.size.toLong())
                    put("kind", kind)
                }
            }
        record.journal += frame
        return frame
    }

    fun assistantMessage(commandId: Uuid, text: String, note: Boolean = false): JsonObject =
        buildJsonObject {
            put("type", "execution_event")
            put("commandId", commandId.toString())
            putJsonObject("event") {
                put("eventId", Uuid.random().toString())
                put("executionId", Uuid.random().toString())
                put("sequence", 1L)
                put("recordedAtMs", 1_786_137_600_000L)
                putJsonObject("kind") {
                    put("type", "assistant_message")
                    put("text", text)
                    if (note) put("note", true)
                }
            }
        }

    /** Sends a raw frame to every connected socket, for protocol faults the coordinator never produces itself. */
    fun injectRaw(frame: String) {
        for (session in sockets) session.socket.send(frame)
    }

    fun framesOfType(type: String): List<JsonObject> = received.filter { it["type"]?.jsonPrimitive?.contentOrNull == type }

    fun error(requestId: Long?, code: String, message: String): String =
        buildJsonObject {
            put("type", "error")
            put("request_id", requestId?.let { JsonPrimitive(it) } ?: JsonNull)
            put("code", code)
            put("message", message)
        }.toString()

    override fun close() {
        vanished.countDown()
        server.close()
    }

    private inner class Session : WebSocketListener() {
        lateinit var socket: WebSocket
        val attached: MutableSet<Uuid> = ConcurrentHashMap.newKeySet()
        val attachedLive: MutableSet<Uuid> = ConcurrentHashMap.newKeySet()
        private var authenticated = false
        private var byTicket = false
        private var nonce: String? = null

        override fun onOpen(webSocket: WebSocket, response: Response) {
            socket = webSocket
            sockets += this
        }

        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
            sockets -= this
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            sockets -= this
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            webSocket.close(code, null)
        }

        override fun onMessage(webSocket: WebSocket, text: String) {
            val frame = Json.parseToJsonElement(text).jsonObject
            received += frame
            val type = frame.getValue("type").jsonPrimitive.content
            if (type in unanswered) return
            if (type == "authenticate" || type == "authenticate_ticket") {
                authenticate(frame, type)
                // Holding the reader holds every pong: the server answers a ping only once it reads it.
                if (authenticated && vanishAfterAuthenticating) vanished.await()
                return
            }
            if (type == "device_proof" && nonce != null && !authenticated) {
                verifyProof(frame)
                return
            }
            if (!authenticated) {
                webSocket.send(error(null, "authentication_failed", "authenticate first"))
                webSocket.close(1008, null)
                return
            }
            val requestId = frame.getValue("request_id").jsonPrimitive.long
            when (type) {
                "list_tasks" -> reply(requestId, "task_list") { put("tasks", tasks.entries.sortedBy { it.key.toString() }.toJsonArray { id, record -> task(id, record) }) }
                "list_targets" -> reply(requestId, "target_list") { put("targets", targetList()) }
                "open_task" -> openTask(requestId, frame)
                "delete_task" -> deleteTask(requestId, frame)
                "attach" -> attach(requestId, frame)
                "submit" -> submit(requestId, frame)
                "stop_command" -> stopCommand(requestId, frame)
                "call_host" -> callHost(requestId, frame)
                "share_link" -> shareLink(requestId, frame)
                "approve_device" -> approveDevice(requestId, frame)
                "set_push_token" -> setPushToken(requestId, frame)
                "clear_push_token" -> clearPushToken(requestId)
                "revoke_device" -> revokeDevice(requestId, frame)
                "set_notice_key", "list_notices", "acknowledge_notice" -> notices(requestId, type, frame)
                else -> webSocket.send(error(requestId, "invalid_message", "unsupported frame $type"))
            }
        }

        private fun authenticate(frame: JsonObject, type: String) {
            val version = frame.getValue("version").jsonPrimitive.long
            if (version != RCP_BINDING_VERSION.toLong() || refuseVersion) {
                socket.send(error(null, "version_mismatch", "expected binding $RCP_BINDING_VERSION, received $version"))
                socket.close(1008, null)
                return
            }
            val valid =
                if (type == "authenticate") {
                    val credentials = frame.getValue("credentials").jsonObject
                    credentials["deviceId"]?.jsonPrimitive?.content == this@FakeCoordinator.credentials.deviceId.toString() &&
                        credentials["credential"]?.jsonPrimitive?.content == this@FakeCoordinator.credentials.credential
                } else {
                    validTickets.remove(frame.getValue("ticket").jsonPrimitive.content)
                }
            if (!valid) {
                socket.send(error(null, "authentication_failed", "credentials were not accepted"))
                socket.close(1008, null)
                return
            }
            if (type == "authenticate" && deviceKey != null) {
                val bytes = ByteArray(32).also { SecureRandom().nextBytes(it) }
                val challenge = nonceOverride ?: bytes.joinToString("") { "%02x".format(it) }
                nonce = challenge
                socket.send("""{"type":"device_challenge","nonce":"$challenge"}""")
                return
            }
            authenticated = true
            byTicket = type == "authenticate_ticket"
            socket.send("""{"type":"authenticated","version":$authenticatedVersion}""")
        }

        /** Checks the signature over the proof text the binding defines, as the coordinator does. */
        private fun verifyProof(frame: JsonObject) {
            val text = "renoa device proof v1\n${credentials.deviceId}\n$nonce"
            val valid =
                runCatching {
                    val encoded = frame.getValue("signature").jsonPrimitive.content
                    // The coordinator decodes base64url without padding and refuses padding.
                    require('=' !in encoded)
                    val signature = Base64.getUrlDecoder().decode(encoded)
                    Signature.getInstance("SHA256withECDSA").run {
                        initVerify(deviceKey)
                        update(text.toByteArray(Charsets.UTF_8))
                        verify(signature)
                    }
                }.getOrDefault(false)
            if (!valid) {
                socket.send(error(null, "authentication_failed", "the device proof did not verify"))
                socket.close(1008, null)
                return
            }
            authenticated = true
            socket.send("""{"type":"authenticated","version":$authenticatedVersion}""")
        }

        private fun reply(requestId: Long, type: String, body: kotlinx.serialization.json.JsonObjectBuilder.() -> Unit) {
            val frame =
                buildJsonObject {
                    put("type", type)
                    put("request_id", requestId)
                    body()
                }
            socket.send(rewriteReply(frame).toString())
        }

        private fun targetList(): JsonArray =
            JsonArray(
                if (nodeOnline) {
                    advertised.keys.sorted().map { target ->
                        buildJsonObject {
                            put("nodeId", nodeId.toString())
                            put("target", target)
                            put("name", advertised.getValue(target))
                        }
                    }
                } else {
                    emptyList()
                },
            )

        private fun task(id: Uuid, record: TaskRecord): JsonObject =
            buildJsonObject {
                put("taskId", id.toString())
                put("target", record.target)
                put("status", record.status)
                put("throughSequence", if (record.journal.isEmpty()) JsonNull else JsonPrimitive(record.journal.size - 1L))
            }

        private fun openTask(requestId: Long, frame: JsonObject) {
            val taskId = Uuid.parse(frame.getValue("task_id").jsonPrimitive.content)
            val target = frame.getValue("target").jsonPrimitive.content
            when {
                frame.getValue("node_id").jsonPrimitive.content != nodeId.toString() || target !in advertised ->
                    socket.send(error(requestId, "not_found", "no such node or target"))
                !nodeOnline -> socket.send(error(requestId, "node_offline", "the node is offline"))
                tasks[taskId]?.target?.let { it != target } == true ->
                    socket.send(error(requestId, "conflict", "task identity already bound differently"))
                else -> {
                    tasks.getOrPut(taskId) { TaskRecord(nodeId, target) }
                    reply(requestId, "task_opened") { put("task_id", taskId.toString()) }
                }
            }
        }

        private fun deleteTask(requestId: Long, frame: JsonObject) {
            val taskId = Uuid.parse(frame.getValue("task_id").jsonPrimitive.content)
            tasks.remove(taskId)
            reply(requestId, "task_deleted") { put("task_id", taskId.toString()) }
        }

        private fun attach(requestId: Long, frame: JsonObject) {
            val taskId = Uuid.parse(frame.getValue("task_id").jsonPrimitive.content)
            if (taskId in dropOnAttach) {
                socket.cancel()
                return
            }
            val record = tasks[taskId] ?: run {
                socket.send(error(requestId, "not_found", "no such task"))
                return
            }
            val live = frame["live"]?.jsonPrimitive?.booleanOrNull ?: run {
                socket.send(error(requestId, "invalid_message", "a version $RCP_BINDING_VERSION attach carries live"))
                return
            }
            val after = frame.getValue("after_sequence").let { if (it is JsonNull) -1L else it.jsonPrimitive.long }
            val through = record.journal.size - 1L
            reply(requestId, "attached") { put("task_id", taskId.toString()); put("through_sequence", if (through < 0) JsonNull else JsonPrimitive(through)) }
            val replayed = record.journal.filter { it.getValue("event").jsonObject.getValue("sequence").jsonPrimitive.long > after }
            val cutAfter = dropDuringReplay.remove(taskId)
            for ((sent, event) in replayed.take(replayOnly ?: replayed.size).withIndex()) {
                if (sent == cutAfter) {
                    dropOnceDelivered()
                    return
                }
                Thread.sleep(replayEvery)
                socket.send(event.toString())
            }
            if (dropAfterReplay.remove(taskId)) {
                dropOnceDelivered()
                return
            }
            attached += taskId
            if (live) attachedLive += taskId
        }

        /** Drops the connection once what was sent has left and the client has had a moment to apply it. */
        private fun dropOnceDelivered() {
            while (socket.queueSize() > 0) Thread.sleep(5)
            Thread.sleep(200)
            socket.cancel()
        }

        private fun callHost(requestId: Long, frame: JsonObject) {
            if (deviceKey == null) {
                socket.send(error(requestId, "invalid_role", "the Host is controlled from a signed-in app or a browser"))
                return
            }
            val body = frame.getValue("body").let { if (it is JsonNull) null else it.jsonPrimitive.content }
            val answer = host(frame.getValue("method").jsonPrimitive.content, frame.getValue("path").jsonPrimitive.content, body)
            if (answer == null) {
                socket.send(error(requestId, "node_offline", "Your Host is not connected. Retry when it returns."))
                return
            }
            reply(requestId, "host_answer") { put("status", answer.first); put("body", answer.second) }
        }

        /** As the coordinator: only a device that proved its key gets a link, and each link is new. */
        private fun shareLink(requestId: Long, frame: JsonObject) {
            if (deviceKey == null) {
                socket.send(error(requestId, "invalid_role", "Shared files open from a signed-in app here, or from a browser at its Host address."))
                return
            }
            val share = frame.getValue("share_id").jsonPrimitive.content
            sharedLinks += share
            reply(requestId, "share_link_issued") { put("path", "/s/$share?ticket=${"%064x".format(sharedLinks.size)}") }
        }

        /** As the coordinator: only a device that proved its key approves, and only a code a computer shows. */
        private fun approveDevice(requestId: Long, frame: JsonObject) {
            if (deviceKey == null) {
                socket.send(error(requestId, "invalid_role", "A computer is signed in from a signed-in app on your phone."))
                return
            }
            val typed = frame.getValue("code").jsonPrimitive.content
            val code = typed.filter { it != ' ' && it != '-' }.uppercase()
            val label = waitingComputers[code]
            if (label == null) {
                socket.send(error(requestId, "not_found", "no computer is waiting with this code; check it, or start again on the computer"))
                return
            }
            approvedCodes += typed
            reply(requestId, "device_approved") {
                put("surface", "mac")
                put("label", label)
            }
        }

        private fun setPushToken(requestId: Long, frame: JsonObject) {
            if (refuseTicket(requestId)) return
            val provider = frame.getValue("provider").jsonPrimitive.content
            if (provider != "fcm") {
                socket.send(error(requestId, "invalid_message", "provider \"$provider\" is not supported; expected \"fcm\""))
                return
            }
            pushToken = frame.getValue("token").jsonPrimitive.content
            reply(requestId, "push_token_set") {}
        }

        /** Setup notices belong to a device that proved its key; this fake refuses only tickets, as tests need. */
        private fun notices(requestId: Long, type: String, frame: JsonObject) {
            if (byTicket) {
                socket.send(error(requestId, "invalid_role", "setup notices belong to an app that proved its device key; this connection did not"))
                return
            }
            when (type) {
                "set_notice_key" -> {
                    noticeKey = frame.getValue("public_key").jsonPrimitive.content
                    reply(requestId, "notice_key_set") {}
                }
                "list_notices" -> reply(requestId, "notice_list") { put("notices", Json.encodeToJsonElement(ListSerializer(HeldNotice.serializer()), notices.toList())) }
                else -> {
                    val id = frame.getValue("notice_id").jsonPrimitive.content
                    notices.removeIf { it.noticeId.toString() == id }
                    reply(requestId, "notice_acknowledged") {}
                }
            }
        }

        /** Revokes the device, answers, then ends the connection, as Renoa does when a device revokes itself. */
        private fun revokeDevice(requestId: Long, frame: JsonObject) {
            val deviceId = frame.getValue("device_id").jsonPrimitive.content
            revokedDevices += deviceId
            reply(requestId, "device_revoked") { put("device_id", deviceId) }
            socket.close(1000, "revoked")
        }

        private fun clearPushToken(requestId: Long) {
            if (refuseTicket(requestId)) return
            pushToken = null
            reply(requestId, "push_token_cleared") {}
        }

        /** Push tokens belong to an enrolled device, so a ticket connection is refused. Returns whether it was. */
        private fun refuseTicket(requestId: Long): Boolean {
            if (byTicket) socket.send(error(requestId, "invalid_role", "push tokens belong to an enrolled device; this connection was opened with a browser ticket"))
            return byTicket
        }

        private fun stopCommand(requestId: Long, frame: JsonObject) {
            val taskId = Uuid.parse(frame.getValue("task_id").jsonPrimitive.content)
            val commandId = frame.getValue("command_id").jsonPrimitive.content
            val record = tasks[taskId]
            if (record == null || commandId !in record.commands) {
                socket.send(error(requestId, "not_found", "no such command"))
                return
            }
            val outcome =
                when {
                    commandId in record.stopped -> "requested"
                    commandId in record.ended -> "already_ended"
                    else -> "requested".also { record.stopped += commandId }
                }
            reply(requestId, "stop_accepted") { put("command_id", commandId); put("outcome", outcome) }
        }

        private fun submit(requestId: Long, frame: JsonObject) {
            onSubmitArrived()
            val taskId = Uuid.parse(frame.getValue("task_id").jsonPrimitive.content)
            val commandId = frame.getValue("command_id").jsonPrimitive.content
            val input = frame.getValue("input").jsonObject
            val text = input.getValue("text").jsonPrimitive.content
            val steer = input["steer"]?.jsonPrimitive?.boolean ?: false
            val record = tasks[taskId] ?: run {
                socket.send(error(requestId, "not_found", "no such task"))
                return
            }
            val existing = record.commands[commandId]
            if (existing != null && (existing != text || (commandId in record.steers) != steer)) {
                socket.send(error(requestId, "conflict", "command id was already used with different content"))
                return
            }
            if (existing == null) {
                record.commands[commandId] = text
                if (steer) record.steers += commandId
                publish(
                    taskId,
                    buildJsonObject {
                        put("type", "command_submitted")
                        putJsonObject("command") {
                            put("commandId", commandId)
                            put("principalId", principalId.toString())
                            put("surface", "android")
                            put("target", record.target)
                            putJsonObject("input") {
                                put("type", "text")
                                put("text", text)
                                if (steer) put("steer", true)
                            }
                        }
                    },
                )
            }
            if (dropNextAcknowledgement) {
                dropNextAcknowledgement = false
                socket.cancel()
                return
            }
            if (withholdNextAcknowledgement) {
                withholdNextAcknowledgement = false
                return
            }
            reply(requestId, "command_accepted") { put("command_id", commandId) }
        }

        private fun <K, V> Collection<Map.Entry<K, V>>.toJsonArray(item: (K, V) -> JsonElement): JsonArray =
            JsonArray(map { item(it.key, it.value) })
    }

}
