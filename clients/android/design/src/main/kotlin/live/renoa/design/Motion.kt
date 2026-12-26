// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
package live.renoa.design

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize

/** True when the person turned animations off in system settings; looping motion must stop. */
val LocalReducedMotion = compositionLocalOf { false }

/**
 * Optional fixed clock, in seconds, supplied by screenshot tests so animated drawings settle on
 * one repeatable frame. In the live app this is `null`, so screens run frame loops only for
 * animated elements that are actually visible instead of ticking globally at 120 Hz while idle.
 */
val LocalMotionClock = staticCompositionLocalOf<State<Float>?> { null }

/**
 * Seconds since this animation started, updated on display frames ONLY while [active] is true and
 * animations are enabled. When a test supplies [LocalMotionClock], that frozen clock wins.
 * Read the returned state inside `Canvas` / `drawBehind` / `graphicsLayer` so nothing recomposes.
 */
@Composable
fun rememberFrameSeconds(active: Boolean): State<Float> {
    val override = LocalMotionClock.current
    if (override != null) return override
    val reduced = LocalReducedMotion.current
    val running = active && !reduced
    val seconds = remember { mutableFloatStateOf(0f) }
    LaunchedEffect(running) {
        if (!running) return@LaunchedEffect
        val start = withFrameNanos { it }
        while (true) {
            withFrameNanos { seconds.floatValue = (it - start) / 1_000_000_000f }
        }
    }
    return seconds
}

/** Fast, critically damped 120Hz-tuned motion curves shared by every screen. */
object Motion {
    private val ease = CubicBezierEasing(0.25f, 0.1f, 0.25f, 1f)
    private val morphEase = CubicBezierEasing(0.22f, 1f, 0.36f, 1f)

    /** Selection fills, tabs, chips, switches: 110ms crisp ease. */
    fun <T> hover(): FiniteAnimationSpec<T> = tween(110, easing = ease)

    /** View crossfades: 110ms. */
    fun <T> fade(): FiniteAnimationSpec<T> = tween(110, easing = ease)

    /** Press feedback lands immediately: 45ms. */
    fun <T> press(): FiniteAnimationSpec<T> = tween(45, easing = ease)

    /** Icon, glyph, and status text morphs: 190ms editorial deceleration. */
    fun <T> morph(): FiniteAnimationSpec<T> = tween(190, easing = morphEase)

    /** Snappy critically damped spring for size, pill, and layout changes. */
    fun <T> layout(): FiniteAnimationSpec<T> = spring(Spring.DampingRatioNoBouncy, stiffness = 560f)

    /** Crisp critically damped spring for incoming chat items and live updates. */
    fun <T> conversation(): FiniteAnimationSpec<T> = spring(Spring.DampingRatioNoBouncy, stiffness = 360f)

    /** Push navigation and bottom sheets: snappy, zero-tail critically damped spring (~240ms). */
    fun <T> present(): FiniteAnimationSpec<T> = spring(Spring.DampingRatioNoBouncy, stiffness = 460f)

    /** Float-typed push transition with tight settling threshold so layers release promptly. */
    val presentFloat: FiniteAnimationSpec<Float> =
        spring(Spring.DampingRatioNoBouncy, stiffness = 460f, visibilityThreshold = 0.001f)

    /** Duration/bounce spring helper. */
    fun <T> spring(duration: Float, bounce: Float = 0f): FiniteAnimationSpec<T> =
        androidx.compose.animation.core.spring(1f - bounce, (2 * Math.PI / duration).let { (it * it).toFloat() })

    val layoutOffset = spring(Spring.DampingRatioNoBouncy, stiffness = 560f, visibilityThreshold = IntOffset(1, 1))
    val layoutSize = spring(Spring.DampingRatioNoBouncy, stiffness = 560f, visibilityThreshold = IntSize(1, 1))

    /** Tactile press scale. */
    const val PRESS_SCALE = 0.97f
}
