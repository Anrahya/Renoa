package live.renoa.rcp

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.net.URI
import java.net.URLDecoder

private val PAIRING_TOKEN_HEX = Regex("^[0-9a-fA-F]{64}$")

/**
 * A parsed `renoa://pair?origin=<url>&code=<64-hex>` QR pairing link. The token is a secret until
 * redeemed, so [toString] never prints it.
 */
data class PairingLink(val origin: String, val token: String) {
    /** Host (and non-default port) shown to the owner when confirming which server to pair with. */
    val displayHost: String
        get() {
            val url = origin.toHttpUrlOrNull() ?: return origin
            val host = if (':' in url.host) "[${url.host}]" else url.host
            val defaultPort = (url.scheme == "https" && url.port == 443) || (url.scheme == "http" && url.port == 80)
            return if (defaultPort) host else "$host:${url.port}"
        }

    override fun toString() = "PairingLink(origin=$origin, token=<secret>)"
}

/**
 * Validates and canonicalizes a Renoa coordinator origin (`https://…`, or `http://` for loopback
 * hosts only, with no path, query, fragment, or userinfo). Returns null when invalid.
 */
fun canonicalOrigin(raw: String): String? {
    val trimmed = raw.trim()
    val url = trimmed.toHttpUrlOrNull() ?: return null
    val secure = url.scheme == "https"
    val loopback = url.scheme == "http" && url.host in LOOPBACK_HOSTS
    if (!secure && !loopback) return null
    if (url.username.isNotEmpty() || url.password.isNotEmpty()) return null
    if (url.encodedPath != "/") return null
    if (url.encodedQuery != null || url.fragment != null) return null
    return url.toString().removeSuffix("/")
}

/** Derives the RCP WebSocket URL (`wss://<host>/connect`, or `ws://` for loopback) from [origin]. */
fun connectEndpoint(origin: String): String {
    val canonical = requireNotNull(canonicalOrigin(origin)) { "invalid Renoa origin: $origin" }
    val ws = if (canonical.startsWith("https://")) "wss://" + canonical.removePrefix("https://") else "ws://" + canonical.removePrefix("http://")
    return "$ws/connect"
}

/** Derives the self-hosted Android release descriptor URL (`<origin>/app/android.json`) from [origin]. */
fun appReleaseUrl(origin: String): String {
    val canonical = requireNotNull(canonicalOrigin(origin)) { "invalid Renoa origin: $origin" }
    return "$canonical/app/android.json"
}

/** True when [raw] looks like a URI rather than a bare passkey ID or setup code. */
fun looksLikePairingUri(raw: String): Boolean {
    val trimmed = raw.trim()
    return "://" in trimmed || trimmed.startsWith("renoa:", ignoreCase = true)
}

/** Parses a `renoa://pair?origin=…&code=…` URI, returning null for anything malformed or unsafe. */
fun parsePairingUri(raw: String): PairingLink? {
    val trimmed = raw.trim()
    val uri = runCatching { URI(trimmed) }.getOrNull() ?: return null
    if (!uri.scheme.equals("renoa", ignoreCase = true)) return null
    if (!uri.host.equals("pair", ignoreCase = true)) return null
    if (uri.rawUserInfo != null || uri.port != -1) return null
    if (!uri.rawPath.isNullOrEmpty() && uri.rawPath != "/") return null
    if (uri.rawFragment != null) return null
    val query = uri.rawQuery ?: return null
    var origin: String? = null
    var code: String? = null
    for (part in query.split('&')) {
        val eq = part.indexOf('=')
        if (eq <= 0) return null
        val key = decodeQueryComponent(part.substring(0, eq)) ?: return null
        val value = decodeQueryComponent(part.substring(eq + 1)) ?: return null
        when (key) {
            "origin" -> {
                if (origin != null) return null
                origin = canonicalOrigin(value) ?: return null
            }
            "code" -> {
                if (code != null || !PAIRING_TOKEN_HEX.matches(value)) return null
                code = value.lowercase()
            }
            else -> return null
        }
    }
    val validOrigin = origin ?: return null
    val validCode = code ?: return null
    return PairingLink(validOrigin, validCode)
}

private fun decodeQueryComponent(component: String): String? =
    runCatching { URLDecoder.decode(component, Charsets.UTF_8.name()) }.getOrNull()

/** The text a device key signs to redeem a pairing token for [origin], as `docs/identity-v0.md` defines it. */
internal fun devicePairText(origin: String, pairingToken: String): ByteArray =
    "renoa device pair v1\n$origin\n$pairingToken".toByteArray(Charsets.UTF_8)

/**
 * Redeems a short-lived QR device pairing token with this installation's hardware device key over
 * `POST /v1/identity/pair-device`, returning key-bound credentials for [WebSocketRcpSurface].
 */
class DevicePairing(
    origin: String,
    private val surface: String,
    private val label: String,
    http: OkHttpClient = OkHttpClient(),
) {
    // Redirects must never carry the pairing token or return credentials from another host.
    private val http = http.newBuilder().followRedirects(false).followSslRedirects(false).build()
    private val base = requireNotNull(canonicalOrigin(origin)) { "invalid Renoa origin: $origin" }

    init {
        require(label.isNotBlank() && label.codePointCount(0, label.length) <= 64 && label.none(Char::isISOControl)) {
            "a device label is 1 to 64 printable characters"
        }
    }

    /** Signs the pairing proof with [key] and exchanges [pairingToken] for device credentials. */
    suspend fun pair(pairingToken: String, key: DeviceKey): DeviceCredentials {
        require(PAIRING_TOKEN_HEX.matches(pairingToken)) { "pairing token must be 64 hex characters" }
        val normalizedToken = pairingToken.lowercase()
        val proof = base64Url(key.sign(devicePairText(base, normalizedToken)))
        val body =
            buildJsonObject {
                put("pairingToken", normalizedToken)
                put("surface", surface)
                putJsonObject("device") {
                    put("publicKey", base64Url(key.publicKey))
                    put("label", label)
                }
                put("deviceProof", proof)
            }
        val response = post("/v1/identity/pair-device", body)
        val credentials = response["credentials"] ?: throw IOException("the coordinator's pairing answer has no credentials")
        return runCatching { wireJson.decodeFromJsonElement(DeviceCredentials.serializer(), credentials) }
            .getOrElse { throw IOException("the coordinator's pairing credentials are malformed", it) }
    }

    private suspend fun post(path: String, body: JsonObject): JsonObject =
        withContext(Dispatchers.IO) {
            val request =
                Request.Builder()
                    .url(base + path)
                    .post(body.toString().toRequestBody("application/json".toMediaType()))
                    .build()
            http.newCall(request).execute().use { response ->
                val text = response.body.string()
                val json = runCatching { wireJson.parseToJsonElement(text).jsonObject }.getOrNull()
                if (!response.isSuccessful) {
                    throw SignInRefused(
                        response.code,
                        json?.string("code") ?: "http_${response.code}",
                        json?.string("message") ?: "the coordinator answered ${response.code}",
                    )
                }
                json ?: throw IOException("the coordinator's answer to $path is not a JSON object")
            }
        }

    private fun JsonObject.string(name: String): String? = runCatching { this[name]?.jsonPrimitive?.contentOrNull }.getOrNull()
}
