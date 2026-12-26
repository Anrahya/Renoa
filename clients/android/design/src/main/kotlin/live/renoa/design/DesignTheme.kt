// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
package live.renoa.design

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color

@Composable
fun DesignTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    val tones = if (dark) Tones.Dark else Tones.Light
    val colors =
        if (dark) {
            darkColorScheme(
                primary = tones.accentFill,
                onPrimary = tones.onAccent,
                secondary = tones.accentFill,
                onSecondary = tones.onAccent,
                tertiary = tones.clay,
                onTertiary = tones.onAccent,
                background = tones.background,
                onBackground = tones.text,
                surface = tones.surface,
                onSurface = tones.text,
                onSurfaceVariant = tones.secondary,
                surfaceVariant = tones.bubbleAgent,
                surfaceContainer = tones.surface,
                surfaceContainerLow = tones.background,
                surfaceContainerHigh = tones.bubbleAgent,
                surfaceContainerHighest = tones.bubbleUser,
                surfaceTint = Color.Transparent,
                outline = tones.border,
                error = tones.danger,
            )
        } else {
            lightColorScheme(
                primary = tones.accentFill,
                onPrimary = tones.onAccent,
                secondary = tones.accentFill,
                onSecondary = tones.onAccent,
                tertiary = tones.clay,
                onTertiary = tones.onAccent,
                background = tones.background,
                onBackground = tones.text,
                surface = tones.surface,
                onSurface = tones.text,
                onSurfaceVariant = tones.secondary,
                surfaceVariant = tones.bubbleAgent,
                surfaceContainer = tones.surface,
                surfaceContainerLow = tones.background,
                surfaceContainerHigh = tones.bubbleAgent,
                surfaceContainerHighest = tones.bubbleUser,
                surfaceTint = Color.Transparent,
                outline = tones.border,
                error = tones.danger,
            )
        }
    val type =
        Typography(
            headlineLarge = Type.largeTitle,
            headlineMedium = Type.title,
            headlineSmall = Type.title2,
            titleLarge = Type.title3.semibold,
            titleMedium = Type.headline,
            titleSmall = Type.subheadline.medium,
            bodyLarge = Type.body,
            bodyMedium = Type.subheadline,
            bodySmall = Type.footnote,
            labelLarge = Type.subheadline.medium,
            labelMedium = Type.caption.medium,
            labelSmall = Type.caption2.medium,
        )
    CompositionLocalProvider(LocalDark provides dark) {
        MaterialTheme(colorScheme = colors, typography = type) {
            CompositionLocalProvider(
                LocalTextStyle provides Type.body,
                LocalContentColor provides Palette.text,
                content = content,
            )
        }
    }
}
