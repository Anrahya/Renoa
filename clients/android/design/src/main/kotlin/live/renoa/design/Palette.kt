// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
package live.renoa.design

import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color

/** Whether the dark half of each color pair applies; `DesignTheme` sets it from the active theme. */
val LocalDark = staticCompositionLocalOf { false }

private fun hex(value: Long) = Color(0xFF000000 or value)

/**
 * Tactile Studio tones for Paper (light) and Graphite (dark), readable outside composition
 * (a WebView's stylesheet, tests). Every text pair holds 4.5:1 or better; every control edge 3:1+.
 */
class Tones private constructor(private val dark: Boolean) {
    private fun pair(light: Long, night: Long) = hex(if (dark) night else light)

    /** Warm mineral paper / deep warm obsidian ground. */
    val background: Color = pair(0xF8F6F1, 0x121110)

    /** Elevated crisp surface for cards, sheets, and floating bars. */
    val surface: Color = pair(0xFFFFFF, 0x1B1A18)

    /** Soft recessed surface for secondary plates and code blocks. */
    val bubbleAgent: Color = pair(0xEFECE4, 0x1F1E1B)

    /** Warm stone fill for owner pills, inputs, and secondary controls. */
    val bubbleUser: Color = pair(0xEAE6DC, 0x262420)

    /** Crisp 1px hairline border separating structural regions. */
    val border: Color = pair(0xE2DDD3, 0x2C2A26)

    /** Primary warm ink for headings, labels, and high-emphasis content. */
    val text: Color = pair(0x171614, 0xF2EFE9)

    /** Running prose ink, softened slightly so long reads never glare. */
    val textSoft: Color = pair(0x36332E, 0xD2CCC2)

    /** Quiet taupe / warm pewter for metadata, captions, and inactive tabs. */
    val secondary: Color = pair(0x615D55, 0x9E988E)

    /** Control edges, subtle icons, and placeholders. */
    val tertiary: Color = pair(0x736E65, 0x7D776E)

    /** Ink used for primary action fills (primary buttons, send button, active dots). */
    val accentFill: Color = pair(0x171614, 0xF2EFE9)

    /** Ink readable as text and tint on the ground. */
    val accent: Color = pair(0x171614, 0xF2EFE9)

    /** Text and icons on top of [accentFill]. */
    val onAccent: Color = pair(0xF8F6F1, 0x121110)

    /** Disabled or quiet fill behind inactive pills and step tracks. */
    val accentDim: Color = pair(0xDDD9CF, 0x32302C)

    /** Signature warm clay accent for carets, unread indicators, and active focus. */
    val clay: Color = pair(0xC4553F, 0xE27B63)

    /** Calm sage for active running states and live connections. */
    val running: Color = pair(0x1E7A57, 0x5EC29A)

    /** Crimson / soft coral for failed runs and destructive actions. */
    val danger: Color = pair(0xB3321E, 0xF08770)

    /** Warm ochre for pending asks and items needing the owner's call. */
    val attention: Color = pair(0x945F0C, 0xE6AF4E)

    val codeBackground: Color = pair(0xEFECE4, 0x181715)
    val added: Color = pair(0x1E7A57, 0x5EC29A)
    val removed: Color = pair(0xB3321E, 0xF08770)

    companion object {
        val Light = Tones(false)
        val Dark = Tones(true)
    }
}

/**
 * Tactile Studio palette: warm Paper and deep Obsidian Graphite grounds, crisp hairline borders,
 * ink as the primary accent, and quiet semantic signals (clay, sage, ochre, crimson).
 */
object Palette {
    private val tones: Tones @Composable @ReadOnlyComposable get() = if (LocalDark.current) Tones.Dark else Tones.Light

    val background: Color @Composable @ReadOnlyComposable get() = tones.background
    val surface: Color @Composable @ReadOnlyComposable get() = tones.surface
    val bubbleAgent: Color @Composable @ReadOnlyComposable get() = tones.bubbleAgent
    val bubbleUser: Color @Composable @ReadOnlyComposable get() = tones.bubbleUser
    val border: Color @Composable @ReadOnlyComposable get() = tones.border
    val text: Color @Composable @ReadOnlyComposable get() = tones.text
    val textSoft: Color @Composable @ReadOnlyComposable get() = tones.textSoft
    val secondary: Color @Composable @ReadOnlyComposable get() = tones.secondary
    val tertiary: Color @Composable @ReadOnlyComposable get() = tones.tertiary
    val accentFill: Color @Composable @ReadOnlyComposable get() = tones.accentFill
    val accent: Color @Composable @ReadOnlyComposable get() = tones.accent
    val onAccent: Color @Composable @ReadOnlyComposable get() = tones.onAccent
    val accentDim: Color @Composable @ReadOnlyComposable get() = tones.accentDim
    val clay: Color @Composable @ReadOnlyComposable get() = tones.clay
    val running: Color @Composable @ReadOnlyComposable get() = tones.running
    val danger: Color @Composable @ReadOnlyComposable get() = tones.danger
    val attention: Color @Composable @ReadOnlyComposable get() = tones.attention
    val codeBackground: Color @Composable @ReadOnlyComposable get() = tones.codeBackground
    val added: Color @Composable @ReadOnlyComposable get() = tones.added
    val removed: Color @Composable @ReadOnlyComposable get() = tones.removed
    val warning: Color @Composable @ReadOnlyComposable get() = tones.attention
}
