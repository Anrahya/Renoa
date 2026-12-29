package live.renoa.rcp

import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.descriptors.elementNames
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlin.uuid.Uuid

/** The wire shapes, checked against the examples in docs/rcp-json-ws-v0.md itself. */
class WireTest {
    private val bindingDoc = File(System.getProperty("renoa.docs"), "rcp-json-ws-v0.md").readText()

    /** The frame types the client's own serializers know, so a frame added there is checked here without a list to update. */
    private fun serialNames(descriptor: SerialDescriptor): Set<String> = descriptor.getElementDescriptor(1).elementNames.toSet()

    private val clientTypes = serialNames(ClientMessage.serializer().descriptor)
    private val surfaceReceivedTypes = serialNames(ServerMessage.serializer().descriptor)

    /** Frames the binding defines that a surface never sends or receives. Listing them forces a decision when the document grows. */
    private val notSurfaceFrames =
        setOf(
            "enroll", "enrolled", "advertise_targets", "send_agent_message", "execute", "acknowledge_execution",
            "execution_acknowledged", "publish_execution_events", "execution_events_accepted", "stop", "acknowledge_stop",
            "publish_live_activity", "serve_host_control", "host_call", "complete_host_call", "request_wake",
            "wake_requested", "list_notice_keys", "notice_keys", "put_notice", "notice_put", "withdraw_notices",
            "notices_withdrawn",
        )

    /** Surface frames this client does not offer yet: the app has no page that lists signed-in devices. */
    private val surfaceFramesNotOffered = setOf("list_devices", "device_list")

    private fun documentFrames(): List<JsonObject> =
        Regex("```json\\n(.*?)\\n```", RegexOption.DOT_MATCHES_ALL)
            .findAll(bindingDoc)
            .map { Json.parseToJsonElement(it.groupValues[1]).jsonObject }
            .filter { "type" in it && it.getValue("type").jsonPrimitive.isString }
            .toList()

    private fun typeOf(frame: JsonObject) = frame.getValue("type").jsonPrimitive.content

    /** The cases the coordinator's `Attachment::new` refuses (crates/renoa-protocol/src/attachment.rs). */
    @Test
    fun anAttachmentTheCoordinatorWouldRefuseCannotBeMade() {
        val id = Uuid.random()
        Attachment(id, "n".repeat(Attachment.MAX_NAME_BYTES), "text/plain")
        Attachment(id, "冷蔵庫.jpg", "image/jpeg")
        for ((name, type) in listOf(
            "" to "text/plain",
            "n".repeat(Attachment.MAX_NAME_BYTES + 1) to "text/plain",
            "冷".repeat(86) to "text/plain",
            "a\nb" to "text/plain",
            "a" to "text",
            "a" to "/plain",
            "a" to "text/",
            "a" to "text/plain/x",
            "a" to "text/pla in",
            "a" to "t/" + "x".repeat(Attachment.MAX_MEDIA_TYPE_BYTES - 1),
        )) {
            assertFailsWith<IllegalArgumentException>("$name $type") { Attachment(id, name, type) }
        }
    }

    @Test
    fun theDocumentedBindingVersionIsTheOneTheClientSpeaks() {
        val documented = Regex("current binding version is `(\\d+)`").find(bindingDoc)!!.groupValues[1].toInt()
        assertEquals(documented, RCP_BINDING_VERSION)
    }

    @Test
    fun everyDocumentedFrameIsEitherSupportedOrDeclaredNotASurfaceFrame() {
        val frames = documentFrames()
        assertTrue(frames.size > 15, "expected the document's worked examples to be found, found ${frames.size}")
        for (frame in frames) {
            val type = typeOf(frame)
            assertTrue(
                type in clientTypes || type in surfaceReceivedTypes || type in notSurfaceFrames || type in surfaceFramesNotOffered,
                "the binding document defines \"$type\", which this client neither supports nor lists as not offered",
            )
        }
    }

    @Test
    fun everyDocumentedClientFrameIsEncodedExactlyAsDocumented() {
        val documented = documentFrames().filter { typeOf(it) in clientTypes }
        assertEquals(clientTypes, documented.map(::typeOf).toSet(), "the document should show every client frame")
        for (frame in documented) {
            val decoded = wireJson.decodeFromJsonElement(ClientMessage.serializer(), frame)
            assertEquals(frame, wireJson.parseToJsonElement(encodeClientMessage(decoded)), "re-encoding ${typeOf(frame)}")
        }
    }

    @Test
    fun everyDocumentedServerFrameDecodesAndKeepsEveryDocumentedField() {
        val documented = documentFrames().filter { typeOf(it) in surfaceReceivedTypes }
        assertEquals(surfaceReceivedTypes, documented.map(::typeOf).toSet(), "the document should show every surface-received frame")
        for (frame in documented) {
            val decoded = decodeServerMessage(frame.toString())
            val reencoded = wireJson.encodeToJsonElement(ServerMessage.serializer(), decoded)
            assertEquals(frame, reencoded, "round trip of ${typeOf(frame)} dropped or changed a field")
        }
    }

    @Test
    fun hostMethodDeleteIsOnTheWire() {
        val encoded = wireJson.encodeToJsonElement(HostMethod.serializer(), HostMethod.Delete)
        assertEquals(Json.parseToJsonElement("\"DELETE\""), encoded)
        assertEquals(
            HostMethod.Delete,
            wireJson.decodeFromJsonElement(HostMethod.serializer(), encoded),
        )
    }

    @Test
    fun anEmptyTasksSequenceIsSentAsNullAndKeptAsNull() {
        val task = "00000000-0000-0000-0000-000000000010"
        val frame = """{"type":"task_list","request_id":1,"tasks":[{"taskId":"$task","target":"agent:a","status":"idle","throughSequence":null}]}"""
        val decoded = decodeServerMessage(frame) as ServerMessage.TaskList
        assertEquals(null, decoded.tasks.single().throughSequence)
        assertEquals(wireJson.parseToJsonElement(frame), wireJson.encodeToJsonElement(ServerMessage.serializer(), decoded))
    }

    @Test
    fun aPushTokenIsNeverPrinted() {
        val message = ClientMessage.SetPushToken(1, "fcm", "fcm-registration-token")
        assertTrue("fcm-registration-token" !in message.toString(), message.toString())
    }

    @Test
    fun aMissingCursorIsSentAsNullAndLiveIsAlwaysSent() {
        val frame = encodeClientMessage(ClientMessage.Attach(7, Uuid.random(), null, live = false))
        assertTrue("\"after_sequence\":null" in frame && "\"live\":false" in frame, frame)
    }

    @Test
    fun textInputOmitsContextAuthorAndAttachmentsWhenAbsent() {
        val frame = encodeClientMessage(ClientMessage.Submit(1, Uuid.random(), Uuid.random(), CommandInput.Text("hi")))
        assertTrue("context" !in frame && "author" !in frame && "attachments" !in frame && "steer" !in frame, frame)
    }

    @Test
    fun aSteerIsSentInTheTextInput() {
        val frame = encodeClientMessage(ClientMessage.Submit(1, Uuid.random(), Uuid.random(), CommandInput.Text("hi", steer = true)))
        assertTrue("\"input\":{\"type\":\"text\",\"text\":\"hi\",\"steer\":true}" in frame, frame)
    }

    @Test
    fun guestAuthorAndContextAreDecoded() {
        val id = Uuid.random()
        val frame =
            """{"type":"task_event","event":{"eventId":"$id","taskId":"$id","sequence":0,"kind":{"type":"command_submitted","command":
            {"commandId":"$id","principalId":"$id","surface":"discord","target":"agent:a","input":{"type":"text","text":"hi","context":"server 1","author":"guest"}}}}}"""
        val event = (decodeServerMessage(frame) as ServerMessage.TaskEventFrame).event
        val input = ((event.kind as TaskEventKind.CommandSubmitted).command.input) as CommandInput.Text
        assertEquals("server 1", input.context)
        assertEquals(Author.Guest, input.author)
    }

    @Test
    fun aFrameOutsideTheSurfaceVocabularyEndsTheSession() {
        for (frame in listOf("""{"type":"execute"}""", """{"type":"host_call"}""", """{"type":"stop"}""", """{"type":"nonsense"}""", "not json", """{"version":15}""")) {
            assertFailsWith<ProtocolViolation>(frame) { decodeServerMessage(frame) }
        }
    }

    @Test
    fun anIdentifierThatIsNotLowercaseCanonicalIsRejected() {
        val upper = "0A000000-0000-0000-0000-000000000001"
        val short = "00000000-0000-0000-0000-00000000001"
        for (id in listOf(upper, short, "not-a-uuid")) {
            assertFailsWith<ProtocolViolation>(id) { decodeServerMessage("""{"type":"task_deleted","request_id":1,"task_id":"$id"}""") }
        }
        assertIs<ServerMessage.TaskDeleted>(
            decodeServerMessage("""{"type":"task_deleted","request_id":1,"task_id":"0a000000-0000-0000-0000-000000000001"}"""),
        )
    }

    @Test
    fun anUnknownErrorCodeOrAuthorIsRejected() {
        assertFailsWith<ProtocolViolation> { decodeServerMessage("""{"type":"error","request_id":null,"code":"teapot","message":"m"}""") }
        val id = Uuid.random()
        val principal =
            """{"type":"task_event","event":{"eventId":"$id","taskId":"$id","sequence":0,"kind":{"type":"command_submitted","command":
            {"commandId":"$id","principalId":"$id","surface":"d","target":"t","input":{"type":"text","text":"x","author":"principal"}}}}}"""
        assertFailsWith<ProtocolViolation> { decodeServerMessage(principal) }
    }

    @Test
    fun anUnknownStatusOutcomeOrActivityAndAMissingVersion15FieldAreRejected() {
        val task = "00000000-0000-0000-0000-000000000010"
        val frames =
            listOf(
                """{"type":"task_list","request_id":1,"tasks":[{"taskId":"$task","target":"agent:a","status":"sleeping"}]}""",
                """{"type":"task_list","request_id":1,"tasks":[{"taskId":"$task","target":"agent:a"}]}""",
                """{"type":"task_list","request_id":1,"tasks":[{"taskId":"$task","target":"agent:a","status":"idle"}]}""",
                """{"type":"target_list","request_id":1,"targets":[{"nodeId":"$task","target":"agent:a"}]}""",
                """{"type":"stop_accepted","request_id":1,"command_id":"$task","outcome":"stopped"}""",
                """{"type":"live_activity","task_id":"$task","command_id":"$task","activity":{"type":"reasoning_delta","text":"x"}}""",
            )
        for (frame in frames) assertFailsWith<ProtocolViolation>(frame) { decodeServerMessage(frame) }
    }

    @Test
    fun assistantMessageDecodesLegacyRepliesAndProgressNotes() {
        val id = "00000000-0000-0000-0000-000000000010"
        fun eventKind(kind: String): ExecutionEventKind {
            val frame =
                """{"type":"task_event","event":{"eventId":"$id","taskId":"$id","sequence":1,"kind":{"type":"execution_event","commandId":"$id","event":{"eventId":"$id","executionId":"$id","sequence":0,"recordedAtMs":0,"kind":$kind}}}}"""
            return ((decodeServerMessage(frame) as ServerMessage.TaskEventFrame).event.kind as TaskEventKind.ExecutionRecorded).event.kind
        }
        assertEquals(
            ExecutionEventKind.AssistantMessage("Done.", note = false),
            eventKind("""{"type":"assistant_message","text":"Done."}"""),
        )
        assertEquals(
            ExecutionEventKind.AssistantMessage("Checking the shelf.", note = true),
            eventKind("""{"type":"assistant_message","text":"Checking the shelf.","note":true}"""),
        )
        val reply = ExecutionEventKind.AssistantMessage("Done.")
        assertTrue("note" !in wireJson.encodeToString(ExecutionEventKind.AssistantMessage.serializer(), reply))
        val note = ExecutionEventKind.AssistantMessage("Checking.", note = true)
        assertTrue("\"note\":true" in wireJson.encodeToString(ExecutionEventKind.AssistantMessage.serializer(), note))
    }

    @Test
    fun activityLiveFrameAndOptionalToolStartedActivityDecodeCleanly() {
        val task = "00000000-0000-0000-0000-000000000010"
        val live = """{"type":"live_activity","task_id":"$task","command_id":"$task","activity":{"type":"activity","text":"Reading logs"}}"""
        val decodedLive = assertIs<ServerMessage.LiveActivityFrame>(decodeServerMessage(live))
        assertEquals(LiveActivity.Activity("Reading logs"), decodedLive.activity)

        val withoutActivity =
            """{"type":"task_event","event":{"eventId":"$task","taskId":"$task","sequence":1,"kind":{"type":"execution_event","commandId":"$task","event":{"eventId":"$task","executionId":"$task","sequence":0,"recordedAtMs":0,"kind":{"type":"tool_started","call_id":"c1","name":"bash","arguments":{}}}}}}"""
        val withActivity =
            """{"type":"task_event","event":{"eventId":"$task","taskId":"$task","sequence":1,"kind":{"type":"execution_event","commandId":"$task","event":{"eventId":"$task","executionId":"$task","sequence":0,"recordedAtMs":0,"kind":{"type":"tool_started","call_id":"c2","name":"bash","arguments":{},"activity":"Running tests"}}}}}"""
        val execWithout = ((decodeServerMessage(withoutActivity) as ServerMessage.TaskEventFrame).event.kind as TaskEventKind.ExecutionRecorded).event.kind
        val execWith = ((decodeServerMessage(withActivity) as ServerMessage.TaskEventFrame).event.kind as TaskEventKind.ExecutionRecorded).event.kind
        assertEquals(null, assertIs<ExecutionEventKind.ToolStarted>(execWithout).activity)
        assertEquals("Running tests", assertIs<ExecutionEventKind.ToolStarted>(execWith).activity)
    }
}
