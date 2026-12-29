package live.renoa.app.agents

import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonEncoder
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import live.renoa.rcp.HostMethod
import java.net.URLEncoder

/** How a stored secret is injected into requests to its allowed hosts. */
@Serializable(with = NetworkSecretAuthFormatSerializer::class)
sealed interface NetworkSecretAuthFormat {
    data object Bearer : NetworkSecretAuthFormat

    data class Header(val headerName: String) : NetworkSecretAuthFormat

    data object Basic : NetworkSecretAuthFormat

    data class Query(val queryParam: String) : NetworkSecretAuthFormat
}

internal object NetworkSecretAuthFormatSerializer : KSerializer<NetworkSecretAuthFormat> {
    override val descriptor: SerialDescriptor = JsonElement.serializer().descriptor

    override fun serialize(encoder: Encoder, value: NetworkSecretAuthFormat) {
        val target = encoder as? JsonEncoder ?: throw SerializationException("auth format needs a structured encoder")
        target.encodeJsonElement(
            buildJsonObject {
                when (value) {
                    NetworkSecretAuthFormat.Bearer -> put("kind", "bearer")
                    is NetworkSecretAuthFormat.Header -> {
                        put("kind", "header")
                        put("header_name", value.headerName)
                    }
                    NetworkSecretAuthFormat.Basic -> put("kind", "basic")
                    is NetworkSecretAuthFormat.Query -> {
                        put("kind", "query")
                        put("query_param", value.queryParam)
                    }
                }
            },
        )
    }

    override fun deserialize(decoder: Decoder): NetworkSecretAuthFormat {
        val target = decoder as? JsonDecoder ?: throw SerializationException("auth format needs a structured decoder")
        val value = target.decodeJsonElement().jsonObject
        return when (value["kind"]?.jsonPrimitive?.contentOrNull) {
            "bearer" -> NetworkSecretAuthFormat.Bearer
            "header" ->
                NetworkSecretAuthFormat.Header(
                    value["header_name"]?.jsonPrimitive?.contentOrNull
                        ?: throw SerializationException("missing header name"),
                )
            "basic" -> NetworkSecretAuthFormat.Basic
            "query" ->
                NetworkSecretAuthFormat.Query(
                    value["query_param"]?.jsonPrimitive?.contentOrNull
                        ?: throw SerializationException("missing query parameter"),
                )
            else -> throw SerializationException("unknown auth format")
        }
    }
}

/** One saved secret's metadata. Secret and placeholder values are write-only and never returned. */
@Serializable
data class NetworkSecret(
    val id: String,
    val name: String,
    @SerialName("allowed_hosts") val allowedHosts: List<String>,
    @SerialName("auth_format") val authFormat: NetworkSecretAuthFormat,
    @SerialName("placeholder_env_var") val placeholderEnvVar: String,
    @SerialName("created_at_ms") val createdAtMs: Long,
    @SerialName("updated_at_ms") val updatedAtMs: Long,
)

/** A request to create one secret. Its [toString] never prints [secretValue]. */
@Serializable
data class CreateNetworkSecret(
    @SerialName("operation_id") val operationId: String,
    val name: String,
    @SerialName("secret_value") val secretValue: String,
    @SerialName("allowed_hosts") val allowedHosts: List<String>,
    @SerialName("auth_format") val authFormat: NetworkSecretAuthFormat,
    @SerialName("placeholder_env_var") val placeholderEnvVar: String,
) {
    override fun toString(): String =
        "CreateNetworkSecret(operationId=$operationId, name=$name, secretValue=<secret>, " +
            "allowedHosts=$allowedHosts, authFormat=$authFormat, placeholderEnvVar=$placeholderEnvVar)"
}

@Serializable
private data class SecretsAnswer(val secrets: List<NetworkSecret>)

@Serializable
private data class DeleteAnswer(val id: String, val deleted: Boolean)

private val secretsJson = Json { ignoreUnknownKeys = true }
private val secretIdPattern = Regex("^[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}$")

private fun checkedSecret(secret: NetworkSecret): NetworkSecret {
    val formatValid =
        when (val format = secret.authFormat) {
            is NetworkSecretAuthFormat.Header -> format.headerName.isNotEmpty()
            is NetworkSecretAuthFormat.Query -> format.queryParam.isNotEmpty()
            NetworkSecretAuthFormat.Bearer, NetworkSecretAuthFormat.Basic -> true
        }
    if (!secretIdPattern.matches(secret.id) || !formatValid) {
        throw RepositoryException(Problem.Unavailable, "the Host returned a malformed network secret")
    }
    return secret
}

/** `GET`, `POST`, and `DELETE /v1/host/secrets` over RCP. */
internal class HostSecrets(private val host: HostClient) {
    suspend fun list(): List<NetworkSecret> =
        host.call(HostMethod.Get, "/v1/host/secrets", null, SecretsAnswer.serializer()).secrets.map(::checkedSecret)

    suspend fun create(request: CreateNetworkSecret): NetworkSecret {
        val body = secretsJson.encodeToString(CreateNetworkSecret.serializer(), request)
        return checkedSecret(host.call(HostMethod.Post, "/v1/host/secrets", body, NetworkSecret.serializer()))
    }

    suspend fun delete(id: String): Boolean {
        val receipt =
            host.call(
                HostMethod.Delete,
                "/v1/host/secrets/${URLEncoder.encode(id, "UTF-8").replace("+", "%20")}",
                null,
                DeleteAnswer.serializer(),
            )
        if (!receipt.id.equals(id, ignoreCase = true)) {
            throw RepositoryException(Problem.Unavailable, "the Host answered a removal for another secret")
        }
        return receipt.deleted
    }
}
