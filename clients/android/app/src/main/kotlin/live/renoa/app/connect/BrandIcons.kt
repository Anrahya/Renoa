package live.renoa.app.connect

import androidx.annotation.DrawableRes
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.R
import live.renoa.design.LocalDark
import live.renoa.design.Palette

/**
 * Official full-color brand icons for connected apps and MCP services, matching the desktop
 * client (`clients/mac/src/icons/brands.rs`).
 */
enum class Brand(
    @param:DrawableRes val drawableRes: Int,
    /** True when the asset fills its square tile edge-to-edge (no white backing or inner padding). */
    val fullBleed: Boolean,
    val title: String,
) {
    AgentMail(R.drawable.brand_agentmail, fullBleed = true, title = "AgentMail"),
    Colab(R.drawable.brand_colab, fullBleed = false, title = "Colab"),
    Exa(R.drawable.brand_exa, fullBleed = true, title = "Exa"),
    GitHub(R.drawable.brand_github, fullBleed = true, title = "GitHub"),
    Gmail(R.drawable.brand_gmail, fullBleed = false, title = "Gmail"),
    GoogleCalendar(R.drawable.brand_google_calendar, fullBleed = false, title = "Google Calendar"),
    GoogleDrive(R.drawable.brand_google_drive, fullBleed = false, title = "Google Drive"),
    Groww(R.drawable.brand_groww, fullBleed = false, title = "Groww"),
    Upstox(R.drawable.brand_upstox, fullBleed = true, title = "Upstox"),
    X(R.drawable.brand_x, fullBleed = true, title = "X"),
}

/** Resolves an app, MCP connection name, or tool label to its embedded official brand mark. */
fun resolveBrand(vararg keys: String?): Brand? {
    for (raw in keys) {
        val key = raw?.trim()?.takeIf { it.isNotEmpty() } ?: continue
        resolveSingleBrand(key)?.let { return it }
    }
    return null
}

/**
 * Resolves a brand mark strictly from a trusted URL host (never an untrusted label), so setup
 * cards never wear another service's logo on an unrelated domain.
 */
fun resolveBrandByUrl(url: String): Brand? {
    val host = linkHost(url) ?: return null
    return when {
        host == "agentmail.to" || host.endsWith(".agentmail.to") -> Brand.AgentMail
        host == "mail.google.com" -> Brand.Gmail
        host == "calendar.google.com" -> Brand.GoogleCalendar
        host == "drive.google.com" -> Brand.GoogleDrive
        host == "colab.research.google.com" -> Brand.Colab
        host == "upstox.com" || host.endsWith(".upstox.com") -> Brand.Upstox
        host == "groww.in" || host.endsWith(".groww.in") -> Brand.Groww
        host == "exa.ai" || host.endsWith(".exa.ai") -> Brand.Exa
        host == "github.com" || host.endsWith(".github.com") -> Brand.GitHub
        host == "x.com" || host.endsWith(".x.com") || host == "twitter.com" || host.endsWith(".twitter.com") -> Brand.X
        else -> null
    }
}

private fun resolveSingleBrand(key: String): Brand? {
    val lower = key.lowercase()
    return when {
        lower.contains("agentmail") || lower.contains("agent mail") || lower.contains("agent_mail") -> Brand.AgentMail
        lower.contains("gmail") -> Brand.Gmail
        lower.contains("calendar") || lower.contains("gcal") || hasWord(lower, "cal") -> Brand.GoogleCalendar
        lower.contains("drive") || lower.contains("gdrive") -> Brand.GoogleDrive
        lower.contains("colab") -> Brand.Colab
        lower.contains("upstox") || lower.contains("upstock") -> Brand.Upstox
        lower.contains("groww") -> Brand.Groww
        hasWord(lower, "exa") -> Brand.Exa
        lower.contains("github") -> Brand.GitHub
        lower.contains("twitter") || hasWord(lower, "x") -> Brand.X
        else -> null
    }
}

private val NON_ALNUM = Regex("[^a-z0-9]+")

private fun hasWord(haystack: String, needle: String): Boolean =
    haystack.split(NON_ALNUM).any { it == needle }

/**
 * Crisp rounded official brand tile for Apps list, Connect cards, and Activity Sheet rows,
 * matching desktop `brands::tile`.
 */
@Composable
fun BrandTile(
    brand: Brand,
    size: Dp,
    modifier: Modifier = Modifier,
    borderColor: Color = Palette.border,
) {
    val radius = (size.value * 0.24f).coerceIn(4.5f, 11f).dp
    val shape = RoundedRectangle(radius)
    if (brand.fullBleed) {
        Box(
            modifier
                .size(size)
                .clip(shape)
                .border(0.75.dp, borderColor, shape)
                .clearAndSetSemantics {},
        ) {
            Image(
                painter = painterResource(brand.drawableRes),
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize(),
            )
        }
        return
    }
    val backing = if (LocalDark.current) Color.White.copy(alpha = 0.08f) else Color.White
    val pad = (size.value * 0.14f).coerceAtLeast(2f).dp
    Box(
        modifier
            .size(size)
            .clip(shape)
            .background(backing)
            .border(0.75.dp, borderColor, shape)
            .padding(pad)
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Image(
            painter = painterResource(brand.drawableRes),
            contentDescription = null,
            contentScale = ContentScale.Fit,
            modifier = Modifier.fillMaxSize(),
        )
    }
}

/**
 * Clean inline brand icon for chat work traces (`LiveBreath`, `ProvenanceLine`, `AdaptiveIsland`),
 * matching desktop `brands::inline` without heavy outer chrome.
 */
@Composable
fun BrandInline(
    brand: Brand,
    size: Dp,
    modifier: Modifier = Modifier,
    failed: Boolean = false,
) {
    val radius = if (brand.fullBleed || failed) (size.value * 0.24f).coerceAtLeast(3.5f).dp else 0.dp
    val shape = RoundedRectangle(radius)
    val rim = if (failed) Palette.attention else if (brand.fullBleed) Palette.border else Color.Transparent
    Box(
        modifier
            .size(size)
            .then(if (radius > 0.dp) Modifier.clip(shape) else Modifier)
            .then(if (rim != Color.Transparent) Modifier.border(if (failed) 1.25.dp else 0.5.dp, rim, shape) else Modifier)
            .then(if (failed && !brand.fullBleed) Modifier.padding(1.5.dp) else Modifier)
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Image(
            painter = painterResource(brand.drawableRes),
            contentDescription = null,
            contentScale = if (brand.fullBleed) ContentScale.Crop else ContentScale.Fit,
            modifier = Modifier.fillMaxSize(),
        )
    }
}
