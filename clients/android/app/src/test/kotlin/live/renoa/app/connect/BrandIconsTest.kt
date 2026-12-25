package live.renoa.app.connect

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class BrandIconsTest {
    @Test
    fun resolvesEveryOfficialDesktopBrandAndRejectsFalseSubstrings() {
        assertEquals(Brand.AgentMail, resolveBrand("agentmail-mcp"))
        assertEquals(Brand.Gmail, resolveBrand("gmail"))
        assertEquals(Brand.GoogleCalendar, resolveBrand("google-calendar"))
        assertEquals(Brand.GoogleCalendar, resolveBrand("gcal"))
        assertEquals(Brand.GoogleDrive, resolveBrand("google-drive"))
        assertEquals(Brand.GoogleDrive, resolveBrand("gdrive"))
        assertEquals(Brand.Colab, resolveBrand("Google Colab"))
        assertEquals(Brand.Upstox, resolveBrand("upstox-mcp"))
        assertEquals(Brand.Upstox, resolveBrand("upstock"))
        assertEquals(Brand.Groww, resolveBrand("groww"))
        assertEquals(Brand.Exa, resolveBrand("Browse · exa search"))
        assertEquals(Brand.GitHub, resolveBrand("github-mcp"))
        assertEquals(Brand.X, resolveBrand("x-mcp"))
        assertEquals(Brand.X, resolveBrand("twitter"))

        assertNull(resolveBrand("example-service"))
        assertNull(resolveBrand("fox-news"))
        assertNull(resolveBrand("calculator"))
    }

    @Test
    fun resolvesBrandStrictlyByTrustedHostForConnectCards() {
        assertEquals(Brand.Gmail, resolveBrandByUrl("https://mail.google.com/oauth"))
        assertEquals(Brand.GoogleDrive, resolveBrandByUrl("https://drive.google.com/oauth"))
        assertEquals(Brand.Upstox, resolveBrandByUrl("https://api.upstox.com/v2/login"))
        assertEquals(Brand.AgentMail, resolveBrandByUrl("https://mcp.agentmail.to/mcp"))
        assertNull(resolveBrandByUrl("https://upstox.evil.example/oauth"))
        assertNull(resolveBrandByUrl("https://notgithub.com/oauth"))
    }
}
