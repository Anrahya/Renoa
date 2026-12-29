package live.renoa.app.agents

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class NetworkSecretRulesTest {
    @Test
    fun envLineParsesOneEntryWithExportQuotesAndEqualsInsideTheSecret() {
        assertEquals(
            ParsedEnvLine("SERVICE_KEY", "abc=123", "Service Key"),
            NetworkSecretRules.parseEnvLine("  # comment\n  export SERVICE_KEY=abc=123  \n"),
        )
        assertEquals("secret", NetworkSecretRules.parseEnvLine("KEY=\"secret\"")?.secretValue)
        assertEquals("secret", NetworkSecretRules.parseEnvLine("KEY='secret'")?.secretValue)
        assertEquals("keep", NetworkSecretRules.parseEnvLine("KEY=keep")?.secretValue)
        assertEquals("Key", NetworkSecretRules.parseEnvLine("KEY=keep")?.name)
        assertNull(NetworkSecretRules.parseEnvLine("A=1\nB=2"), "multi-entry paste is refused, never silently truncated")
        assertNull(NetworkSecretRules.parseEnvLine("# only a comment"))
        assertNull(NetworkSecretRules.parseEnvLine("NOT AN ENTRY"))
        for (unbalanced in listOf("KEY=\"abc'", "KEY=\"abc", "KEY=\"", "KEY='abc\"", "KEY='abc", "KEY='")) {
            assertNull(NetworkSecretRules.parseEnvLine(unbalanced), "$unbalanced must be refused")
            assertEquals(NetworkSecretRules.QUOTE_ERROR, NetworkSecretRules.envLineError(unbalanced))
        }
    }

    @Test
    fun parsedLinesAndDraftsRedactSecretValuesFromToString() {
        val parsed = ParsedEnvLine("SERVICE_KEY", "super-secret", "Service Key")
        assertFalse(parsed.toString().contains("super-secret"))
        assertTrue(parsed.toString().contains("<secret>"))
        val draft =
            NetworkSecretDraft(
                "Payments", "super-secret", listOf("api.example.com"),
                NetworkSecretAuthFormat.Bearer, "MY_SERVICE_KEY",
            )
        assertFalse(draft.toString().contains("super-secret"))
        assertTrue(draft.toString().contains("<secret>"))
    }

    @Test
    fun allowedHostsNormalizeAndRefuseOpenOrDangerousRules() {
        assertEquals(listOf("api.example.com", "*.example.com"), NetworkSecretRules.parseAllowedHosts(" Api.Example.COM , *.Example.com "))
        assertEquals(listOf("127.0.0.1", "::1"), NetworkSecretRules.parseAllowedHosts("127.0.0.1, 0:0:0:0:0:0:0:1"))
        assertEquals("2001:db8::1", NetworkSecretRules.normalizeHostRule("2001:DB8::1"))
        assertEquals(emptyList(), NetworkSecretRules.parseAllowedHosts(""))
        for (bad in listOf(
            "https://api.example.com", "http://api.example.com", "api.example.com:443", "api.example.com/path",
            "*", "*.*.example.com", "*.com", "*.127.0.0.1", "api example.com", "api..example.com",
            "-api.example.com", "api.example.com.", "api.example.com\u0000", "a.example.com, ,b.example.com", "a.example.com,",
        )) {
            assertNull(NetworkSecretRules.parseAllowedHosts(bad), "$bad must be refused")
        }
    }

    @Test
    fun validateMirrorsTheHostsFailClosedRules() {
        val valid =
            NetworkSecretDraft(
                "Payments", "real-secret", listOf("api.example.com", "*.example.com"),
                NetworkSecretAuthFormat.Header("X-Api-Key"), "MY_SERVICE_KEY",
            )
        assertNull(NetworkSecretRules.validate(valid))
        assertEquals(NetworkSecretAuthFormat.Header("x-api-key"), NetworkSecretRules.normalized(valid)?.authFormat)
        assertNull(NetworkSecretRules.validate(valid.copy(name = "  Payments  ").copy(allowedHosts = listOf("API.EXAMPLE.COM"))))
        for (bad in listOf(
            valid.copy(name = ""),
            valid.copy(name = "a".repeat(121)),
            valid.copy(secretValue = ""),
            valid.copy(secretValue = "line\nbreak"),
            valid.copy(secretValue = "a".repeat(16_385)),
            valid.copy(secretValue = "€".repeat(5462)),
            valid.copy(allowedHosts = emptyList()),
            valid.copy(allowedHosts = List(33) { "host$it.example.com" }),
            valid.copy(authFormat = NetworkSecretAuthFormat.Header("host")),
            valid.copy(authFormat = NetworkSecretAuthFormat.Header("cookie")),
            valid.copy(authFormat = NetworkSecretAuthFormat.Header("bad header")),
            valid.copy(authFormat = NetworkSecretAuthFormat.Query("bad=value")),
            valid.copy(placeholderEnvVar = "PATH"),
            valid.copy(placeholderEnvVar = "RENOA_FOO"),
            valid.copy(placeholderEnvVar = "lowercase"),
        )) {
            assertNotNull(NetworkSecretRules.validate(bad), "$bad must be refused")
        }
        assertNull(NetworkSecretRules.validate(valid.copy(authFormat = NetworkSecretAuthFormat.Query("api_key"))))
        assertNull(NetworkSecretRules.validate(valid.copy(authFormat = NetworkSecretAuthFormat.Bearer)))
        assertNull(NetworkSecretRules.validate(valid.copy(authFormat = NetworkSecretAuthFormat.Basic)))
        assertNull(NetworkSecretRules.validate(valid.copy(placeholderEnvVar = "_CUSTOM")))
        assertNull(NetworkSecretRules.validate(valid.copy(secretValue = "€".repeat(5461))), "16,383 UTF-8 bytes fits the byte limit")
    }
}
