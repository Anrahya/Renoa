package live.renoa.rcp

import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import java.security.KeyPairGenerator
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import java.util.Base64
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.uuid.Uuid

class DevicePairingTest {
    private val token = "ab".repeat(32)

    @Test
    fun parsePairingUriAcceptsValidHttpsAndLoopbackAndRejectsUnsafeOrMalformed() {
        val https = parsePairingUri("renoa://pair?origin=https%3A%2F%2Frenoa.live&code=$token")
        assertEquals(PairingLink("https://renoa.live", token), https)
        assertEquals("renoa.live", https?.displayHost)
        assertFalse(token in https.toString(), "pairing token must not appear in toString")

        val customPort = parsePairingUri("RENOA://PAIR?origin=https%3A%2F%2Fbox.ts.net%3A8443%2F&code=${token.uppercase()}")
        assertEquals(PairingLink("https://box.ts.net:8443", token), customPort)
        assertEquals("box.ts.net:8443", customPort?.displayHost)

        val local = parsePairingUri("renoa://pair?origin=http%3A%2F%2F127.0.0.1%3A8080&code=$token")
        assertEquals(PairingLink("http://127.0.0.1:8080", token), local)

        val ipv6 = parsePairingUri("renoa://pair?origin=http%3A%2F%2F%5B%3A%3A1%5D%3A8080&code=$token")
        assertEquals(PairingLink("http://[::1]:8080", token), ipv6)
        assertEquals("[::1]:8080", ipv6?.displayHost)

        for (bad in listOf(
            "https://renoa.live/pair?code=$token",
            "renoa://other?origin=https%3A%2F%2Frenoa.live&code=$token",
            "renoa://user@pair?origin=https%3A%2F%2Frenoa.live&code=$token",
            "renoa://pair:1234?origin=https%3A%2F%2Frenoa.live&code=$token",
            "renoa://pair?origin=http%3A%2F%2Frenoa.live&code=$token",
            "renoa://pair?origin=https%3A%2F%2Frenoa.live%2Fsub&code=$token",
            "renoa://pair?origin=https%3A%2F%2Fuser%3Apass%40renoa.live&code=$token",
            "renoa://pair?origin=https%3A%2F%2Frenoa.live&code=short",
            "renoa://pair?origin=https%3A%2F%2Frenoa.live&code=$token&extra=1",
            "renoa://pair?origin=https%3A%2F%2Frenoa.live&code=$token#frag",
            "not a uri",
        )) {
            assertNull(parsePairingUri(bad), "expected rejection for $bad")
        }
    }

    @Test
    fun connectEndpointAndAppReleaseUrlDeriveFromDynamicOrigin() {
        assertEquals("wss://renoa.live/connect", connectEndpoint("https://renoa.live/"))
        assertEquals("wss://box.ts.net:8443/connect", connectEndpoint("https://box.ts.net:8443"))
        assertEquals("ws://127.0.0.1:8080/connect", connectEndpoint("http://127.0.0.1:8080"))
        assertEquals("https://renoa.live/app/android.json", appReleaseUrl("https://renoa.live"))
        assertFailsWith<IllegalArgumentException> { connectEndpoint("http://renoa.live") }
    }

    @Test
    fun devicePairingSendsSignedProofAndReturnsCredentials() = runTest {
        val server = MockWebServer()
        server.start()
        try {
            val deviceId = Uuid.random()
            val credential = "cd".repeat(32)
            server.enqueue(
                MockResponse(
                    code = 200,
                    body = """{"credentials":{"deviceId":"$deviceId","credential":"$credential"}}""",
                ),
            )
            val origin = "http://localhost:${server.port}"
            val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
            val key =
                DeviceKey(uncompressedPoint(pair.public as ECPublicKey)) { bytes ->
                    Signature.getInstance("SHA256withECDSA").run {
                        initSign(pair.private)
                        update(bytes)
                        sign()
                    }
                }
            val result = DevicePairing(origin, surface = "android", label = "Pixel 9").pair(token, key)
            assertEquals(deviceId, result.deviceId)
            assertEquals(credential, result.credential)

            val recorded = server.takeRequest()
            assertEquals("/v1/identity/pair-device", recorded.target)
            val body = wireJson.parseToJsonElement(recorded.body!!.utf8()).jsonObject
            assertEquals(token, body["pairingToken"]?.jsonPrimitive?.content)
            assertEquals("android", body["surface"]?.jsonPrimitive?.content)
            val device = body["device"]!!.jsonObject
            assertEquals("Pixel 9", device["label"]?.jsonPrimitive?.content)
            assertEquals(base64Url(key.publicKey), device["publicKey"]?.jsonPrimitive?.content)

            val proofBytes = Base64.getUrlDecoder().decode(body["deviceProof"]!!.jsonPrimitive.content)
            val valid =
                Signature.getInstance("SHA256withECDSA").run {
                    initVerify(pair.public)
                    update("renoa device pair v1\n$origin\n$token".toByteArray(Charsets.UTF_8))
                    verify(proofBytes)
                }
            assertTrue(valid, "deviceProof must verify over origin + pairingToken")
        } finally {
            server.close()
        }
    }

    @Test
    fun devicePairingDoesNotFollowRedirectsAndReportsRefusals() = runTest {
        val server = MockWebServer()
        server.start()
        try {
            val origin = "http://localhost:${server.port}"
            val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
            val key =
                DeviceKey(uncompressedPoint(pair.public as ECPublicKey)) { bytes ->
                    Signature.getInstance("SHA256withECDSA").run {
                        initSign(pair.private)
                        update(bytes)
                        sign()
                    }
                }

            server.enqueue(
                MockResponse(
                    code = 307,
                    headers = okhttp3.Headers.headersOf("Location", "$origin/stolen"),
                    body = "",
                ),
            )
            val redirected = assertFailsWith<SignInRefused> { DevicePairing(origin, "android", "Phone").pair(token, key) }
            assertEquals(307, redirected.status)
            assertEquals(1, server.requestCount, "redirect must never be followed with the pairing token")

            server.enqueue(MockResponse(code = 401, body = """{"code":"authentication_failed","message":"expired"}"""))
            val refused = assertFailsWith<SignInRefused> { DevicePairing(origin, "android", "Phone").pair(token, key) }
            assertEquals(401, refused.status)
            assertEquals("authentication_failed", refused.code)
        } finally {
            server.close()
        }
    }
}
