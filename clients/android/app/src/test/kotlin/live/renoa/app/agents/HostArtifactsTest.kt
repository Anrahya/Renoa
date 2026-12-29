package live.renoa.app.agents

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class HostArtifactsTest {
    @Test
    fun onlyAbsoluteNetworkAddressesWithoutControlCharactersAreSafe() {
        assertEquals("https://sites.example.com/sites/demo/", safeArtifactUrl("https://sites.example.com/sites/demo/"))
        assertEquals("http://127.0.0.1:8080/apps/demo/", safeArtifactUrl(" http://127.0.0.1:8080/apps/demo/ "))
        for (bad in listOf(
            null, "", "   ", "javascript:alert(1)", "data:text/html,hi", "file:///sdcard/x",
            "content://media/1", "intent://scan#Intent;end", "//evil.example/apps/demo/",
            "/apps/demo/", "https://sites.example.com/a\nb", "sites.example.com/demo",
        )) {
            assertNull(safeArtifactUrl(bad), "$bad")
        }
    }
}
