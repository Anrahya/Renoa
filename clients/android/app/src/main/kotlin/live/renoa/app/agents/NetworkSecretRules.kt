package live.renoa.app.agents

import java.util.Locale

/** One line read from a `.env` paste: the placeholder name, secret value, and a suggested display name. */
data class ParsedEnvLine(
    val placeholderEnvVar: String,
    val secretValue: String,
    val name: String,
) {
    override fun toString(): String =
        "ParsedEnvLine(placeholderEnvVar=$placeholderEnvVar, secretValue=<secret>, name=$name)"
}

/** The fields of a secret form before validation. */
data class NetworkSecretDraft(
    val name: String,
    val secretValue: String,
    val allowedHosts: List<String>,
    val authFormat: NetworkSecretAuthFormat,
    val placeholderEnvVar: String,
) {
    override fun toString(): String =
        "NetworkSecretDraft(name=$name, secretValue=<secret>, allowedHosts=$allowedHosts, authFormat=$authFormat, placeholderEnvVar=$placeholderEnvVar)"
}

private sealed interface EnvLineOutcome {
    data class Parsed(val line: ParsedEnvLine) : EnvLineOutcome

    data class Refused(val message: String) : EnvLineOutcome
}

/**
 * Pure, fail-closed input rules for network secrets, matching the Host's validator:
 * empty host lists are refused, placeholders cannot shadow the OS, and header/query
 * injection points are limited to safe names.
 */
object NetworkSecretRules {
    const val MAX_NAME_CHARS = 120
    const val MAX_SECRET_BYTES = 16_384
    const val MAX_HOST_RULES = 32
    const val ENV_LINE_ERROR = "Paste a single KEY=VALUE line."
    const val QUOTE_ERROR = "Check the quotes around the secret value."

    val RESERVED_ENV_VARS: Set<String> =
        setOf(
            "PATH", "HOME", "USER", "LOGNAME", "SHELL", "TERM", "PWD", "OLDPWD", "TMPDIR",
            "LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT", "DYLD_INSERT_LIBRARIES", "DYLD_LIBRARY_PATH",
            "BASH_ENV", "ENV", "IFS", "CDPATH", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY",
            "SSL_CERT_FILE", "SSL_CERT_DIR", "NODE_EXTRA_CA_CERTS", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE",
            "GIT_SSH_COMMAND", "RUSTFLAGS", "CARGO_HOME",
        )

    val FORBIDDEN_HEADERS: Set<String> =
        setOf(
            "host", "content-length", "transfer-encoding", "connection", "proxy-authorization",
            "proxy-authenticate", "te", "trailer", "upgrade", "cookie",
        )

    /** Reads a single KEY=VALUE line; returns null when it is not exactly one usable entry. */
    fun parseEnvLine(input: String): ParsedEnvLine? = (readEnvLine(input) as? EnvLineOutcome.Parsed)?.line

    /** The owner-facing reason [input] is not one usable env line, or null when it is. */
    fun envLineError(input: String): String? = (readEnvLine(input) as? EnvLineOutcome.Refused)?.message

    private fun readEnvLine(input: String): EnvLineOutcome {
        val lines = input.split(Regex("\\r?\\n")).map { it.trim() }.filter { it.isNotEmpty() && !it.startsWith("#") }
        if (lines.size != 1) return EnvLineOutcome.Refused(ENV_LINE_ERROR)
        var entry = lines[0]
        if (Regex("^export\\s+").containsMatchIn(entry)) entry = entry.replaceFirst(Regex("^export\\s+"), "")
        val separator = entry.indexOf('=')
        if (separator <= 0) return EnvLineOutcome.Refused(ENV_LINE_ERROR)
        val key = entry.substring(0, separator).trim()
        if (key.isEmpty()) return EnvLineOutcome.Refused(ENV_LINE_ERROR)
        val rawSecret = entry.substring(separator + 1).trim()
        val secret =
            if (rawSecret.startsWith('"') || rawSecret.startsWith('\'')) {
                val quote = rawSecret[0]
                if (rawSecret.length < 2 || !rawSecret.endsWith(quote)) return EnvLineOutcome.Refused(QUOTE_ERROR)
                rawSecret.substring(1, rawSecret.length - 1)
            } else {
                rawSecret
            }
        val placeholder = key.uppercase(Locale.ROOT)
        return EnvLineOutcome.Parsed(ParsedEnvLine(placeholder, secret, envVarName(placeholder)))
    }

    private fun envVarName(key: String): String =
        key.lowercase(Locale.ROOT)
            .split(Regex("[_\\-.\\s]+"))
            .filter { it.isNotEmpty() }
            .joinToString(" ") { it.replaceFirstChar(Char::uppercaseChar) }

    /** Splits comma-separated host rules and normalizes each; null when any rule is invalid or empty. */
    fun parseAllowedHosts(raw: String): List<String>? {
        if (raw.trim().isEmpty()) return emptyList()
        return raw.split(',').map { normalizeHostRule(it) ?: return null }
    }

    fun normalizeHostRule(raw: String): String? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return null
        if (trimmed.any { code -> code.code < 0x21 || code.code > 0x7e }) return null
        val lower = trimmed.lowercase(Locale.ROOT)
        parseIpLiteral(lower)?.let { return it }
        if (lower.startsWith("*.")) {
            val rest = lower.substring(2)
            if (rest.contains('*') || parseIpLiteral(rest) != null || !isDnsHostname(rest) || rest.split('.').size < 2) return null
            return "*.$rest"
        }
        if (lower.contains('*') || !isDnsHostname(lower)) return null
        return lower
    }

    private fun isDnsHostname(host: String): Boolean {
        if (host.isEmpty() || host.length > 253 || host.startsWith('.') || host.endsWith('.') || host.contains("..")) return false
        return host.split('.').all { label ->
            label.isNotEmpty() && label.length <= 63 &&
                label.all { it in 'a'..'z' || it in '0'..'9' || it == '-' } &&
                !label.startsWith('-') && !label.endsWith('-')
        }
    }

    private fun parseIPv4(input: String): String? {
        val parts = input.split('.')
        if (parts.size != 4) return null
        val octets =
            parts.map { part ->
                if (!Regex("^(0|[1-9]\\d{0,2})$").matches(part)) return null
                part.toInt().also { if (it > 255) return null }
            }
        return octets.joinToString(".")
    }

    private fun parseIPv6(input: String): String? {
        if (input.isEmpty() || input.contains('%')) return null
        var address = input
        val lastColon = address.lastIndexOf(':')
        if (lastColon >= 0 && address.substring(lastColon + 1).contains('.')) {
            val ipv4 = parseIPv4(address.substring(lastColon + 1)) ?: return null
            val octets = ipv4.split('.').map { it.toInt() }
            val high = ((octets[0] shl 8) or octets[1]).toString(16)
            val low = ((octets[2] shl 8) or octets[3]).toString(16)
            address = address.substring(0, lastColon + 1) + high + ":" + low
        }
        if (address.contains('.')) return null
        val compressed = address.indexOf("::")
        if (compressed != address.lastIndexOf("::")) return null
        val head =
            if (compressed == -1) address.split(':')
            else if (address.substring(0, compressed).isEmpty()) emptyList()
            else address.substring(0, compressed).split(':')
        val tail =
            if (compressed == -1) emptyList()
            else if (address.substring(compressed + 2).isEmpty()) emptyList()
            else address.substring(compressed + 2).split(':')
        if (compressed == -1) {
            if (head.size != 8) return null
        } else if (head.size + tail.size >= 8) {
            return null
        }
        val group = Regex("^[0-9a-fA-F]{1,4}$")
        if (!(head + tail).all { group.matches(it) }) return null
        val leading = head.map { it.toInt(16) }
        val trailing = tail.map { it.toInt(16) }
        val missing = 8 - leading.size - trailing.size
        val groups = leading + List(missing) { 0 } + trailing
        var bestStart = -1
        var bestLength = 0
        var index = 0
        while (index < groups.size) {
            if (groups[index] != 0) {
                index++
                continue
            }
            var end = index
            while (end < groups.size && groups[end] == 0) end++
            if (end - index > bestLength) {
                bestStart = index
                bestLength = end - index
            }
            index = end
        }
        if (bestLength < 2) return groups.joinToString(":") { it.toString(16) }
        val left = groups.subList(0, bestStart).joinToString(":") { it.toString(16) }
        val right = groups.subList(bestStart + bestLength, groups.size).joinToString(":") { it.toString(16) }
        return "$left::$right"
    }

    private fun parseIpLiteral(value: String): String? =
        when {
            value.contains(':') -> parseIPv6(value)
            value.all { it in '0'..'9' || it == '.' } && value.contains('.') -> parseIPv4(value)
            else -> null
        }

    private fun isHeaderToken(name: String): Boolean =
        name.isNotEmpty() &&
            name.all { character ->
                character in '0'..'9' || character in 'A'..'Z' || character in 'a'..'z' ||
                    character in "!#$%&'*+-.^_`|~"
            }

    private fun isQueryParam(name: String): Boolean =
        name.isNotEmpty() &&
            name.all { character ->
                val code = character.code
                code in 0x21..0x7e && character !in "&=#?"
            }

    fun normalizeAuthFormat(format: NetworkSecretAuthFormat): NetworkSecretAuthFormat? =
        when (format) {
            NetworkSecretAuthFormat.Bearer -> format
            NetworkSecretAuthFormat.Basic -> format
            is NetworkSecretAuthFormat.Header -> {
                val lower = format.headerName.lowercase(Locale.ROOT)
                if (!isHeaderToken(lower) || lower in FORBIDDEN_HEADERS) null else NetworkSecretAuthFormat.Header(lower)
            }
            is NetworkSecretAuthFormat.Query -> if (isQueryParam(format.queryParam)) format else null
        }

    /** Null when the draft is valid; otherwise the owner-facing reason it is refused. */
    fun validate(draft: NetworkSecretDraft): String? {
        val name = draft.name.trim()
        if (name.isEmpty() || name.codePointCount(0, name.length) > MAX_NAME_CHARS || name.any { it.isISOControl() }) {
            return "A name is needed, at most 120 characters, with no control characters."
        }
        if (draft.secretValue.isEmpty() || draft.secretValue.toByteArray(Charsets.UTF_8).size > MAX_SECRET_BYTES ||
            draft.secretValue.any { it == '\r' || it == '\n' || it == '\u0000' }
        ) {
            return "A secret value is needed, at most 16384 bytes, with no line breaks."
        }
        if (draft.allowedHosts.isEmpty() || draft.allowedHosts.size > MAX_HOST_RULES) {
            return "Add between 1 and 32 allowed hosts. Leaving this empty does not allow all hosts."
        }
        if (draft.allowedHosts.any { normalizeHostRule(it) == null }) {
            return "Allowed hosts must be exact hostnames, exact IP addresses, or a single wildcard like *.example.com."
        }
        if (normalizeAuthFormat(draft.authFormat) == null) {
            return "That auth format is not allowed."
        }
        val placeholder = draft.placeholderEnvVar
        if (!Regex("^[A-Z_][A-Z0-9_]{0,127}$").matches(placeholder)) {
            return "A placeholder name uses capital letters, digits, and underscores, starting with a letter or underscore."
        }
        if (placeholder.startsWith("RENOA_") || placeholder in RESERVED_ENV_VARS) {
            return "That placeholder name is reserved for the Host or system."
        }
        return null
    }

    fun validate(
        name: String,
        secretValue: String,
        allowedHosts: List<String>,
        authFormat: NetworkSecretAuthFormat,
        placeholderEnvVar: String,
    ): String? = validate(NetworkSecretDraft(name, secretValue, allowedHosts, authFormat, placeholderEnvVar))

    /** The normalized hosts, auth format, and trimmed name ready to send after [validate] passes. */
    fun normalized(draft: NetworkSecretDraft): NetworkSecretDraft? {
        if (validate(draft) != null) return null
        val hosts = draft.allowedHosts.map { normalizeHostRule(it) ?: return null }
        val auth = normalizeAuthFormat(draft.authFormat) ?: return null
        return draft.copy(name = draft.name.trim(), allowedHosts = hosts, authFormat = auth)
    }
}
