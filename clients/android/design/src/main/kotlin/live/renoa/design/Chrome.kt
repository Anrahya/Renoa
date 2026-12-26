// Copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// Adapted from Codync apps/android/design at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.design

import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import kotlinx.coroutines.CancellationException

// Screen chrome: headers, back buttons, the tab bar
// and the push navigation of a `NavigationStack`.

/** A modal's title row: title, optional trailing actions, and a close button. */
@Composable fun ModalHeader(title: String, trailing: @Composable RowScope.() -> Unit = {}) =
    ModalHeader({ Text(title, style = Type.body.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis) }, trailing)

@Composable fun ModalHeader(title: @Composable RowScope.() -> Unit, trailing: @Composable RowScope.() -> Unit = {}) {
    val dismiss = LocalDismissModal.current
    Row(Modifier.fillMaxWidth().height(56.dp).padding(start = 20.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.weight(1f).semantics(mergeDescendants = true) { heading() }, verticalAlignment = Alignment.CenterVertically) { title() }
        trailing()
        IconButton("Close", "xmark", action = dismiss)
    }
}

/** A full screen's top bar: leading, centered title, trailing. */
@Composable fun ScreenHeader(leading: @Composable RowScope.() -> Unit = {}, title: @Composable () -> Unit = {},
    trailing: @Composable RowScope.() -> Unit = {}) {
    Box(Modifier.fillMaxWidth().height(52.dp).background(Palette.background).padding(horizontal = 12.dp), contentAlignment = Alignment.Center) {
        Box(Modifier.semantics(mergeDescendants = true) { heading() }) { title() }
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            leading()
            Spacer(Modifier.weight(1f))
            trailing()
        }
    }
}

/** A screen with nothing to show (iOS `EmptyState`): a large symbol, a title and, under it, an optional line. */
@Composable fun EmptyState(symbol: String, title: String, modifier: Modifier = Modifier, message: String? = null) {
    Column(modifier.padding(horizontal = 24.dp), horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically)) {
        Symbol(symbol, size = 48.dp, tint = Palette.tertiary)
        Text(title, style = Type.title3.semibold, color = Palette.text, textAlign = TextAlign.Center)
        message?.let { Text(it, style = Type.subheadline, color = Palette.secondary, textAlign = TextAlign.Center) }
    }
}

/** The back button for a pushed screen. */
@Composable fun BackButton(action: () -> Unit) = IconButton("Back", "chevron.left", action = action)

/** A page's title row: the close button on a modal's first page, a back button once pushed in it. */
@Composable fun PageHeader(title: String, pop: (() -> Unit)? = null, icon: String? = null,
    trailing: @Composable RowScope.() -> Unit = {}) {
    val heading: @Composable () -> Unit = {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (icon != null) Symbol(icon, size = 24.dp, tint = Palette.text)
            Text(title, style = Type.body.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
    if (pop != null) ScreenHeader({ BackButton(pop) }, heading, trailing)
    else ModalHeader({ heading() }, trailing)
}

/** One tab of the system tab bar, with distinct outline and active icons. */
class TabItem<T>(
    val value: T,
    val title: String,
    val systemImage: String,
    val iconSize: Dp = 21.dp,
    val activeImage: String = systemImage,
)

/** The docked bottom rail: crisp 1px top hairline, 2-state precision icons, and subtle active capsule. */
@Composable fun <T> DockedTabBar(selection: T, tabs: List<TabItem<T>>, select: (T) -> Unit, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxWidth().background(Palette.background)) {
        Hairline()
        Row(
            Modifier.fillMaxWidth().height(64.dp).padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.SpaceEvenly,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            for (tab in tabs) {
                val on = tab.value == selection
                val iconTint = if (on) Palette.text else Palette.tertiary
                val labelTint = if (on) Palette.text else Palette.secondary
                Column(
                    Modifier
                        .weight(1f)
                        .height(54.dp)
                        .clip(Capsule())
                        .selectable(on, role = Role.Tab) { select(tab.value) },
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(3.dp, Alignment.CenterVertically),
                ) {
                    Box(
                        Modifier
                            .size(width = 48.dp, height = 28.dp)
                            .clip(Capsule())
                            .background(if (on) Palette.text.copy(alpha = 0.08f) else Color.Transparent),
                        contentAlignment = Alignment.Center,
                    ) {
                        Symbol(if (on) tab.activeImage else tab.systemImage, size = tab.iconSize, tint = iconTint)
                    }
                    Text(
                        tab.title,
                        style = if (on) Type.caption2.semibold else Type.caption2.medium,
                        color = labelTint,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

/**
 * `NavigationStack`: the top screen slides in from the right over the one below, which drifts
 * left and dims; the system back gesture drags it away like the iOS edge swipe.
 */
@Composable fun <T : Any> NavStack(stack: List<T>, key: (T) -> Any, pop: () -> Unit, modifier: Modifier = Modifier,
    content: @Composable (T) -> Unit) {
    val holder = rememberSaveableStateHolder()
    var shown by remember { mutableStateOf(stack) }
    val away = remember { Animatable(0f) }
    LaunchedEffect(stack) {
        when {
            stack.size > shown.size -> {
                away.snapTo(1f)
                shown = stack
                // Let the pushed screen compose and lay out offscreen before frame 1 of the slide.
                withFrameNanos {}
                away.animateTo(0f, Motion.presentFloat)
            }
            stack.size < shown.size -> {
                if (away.value < 1f) away.animateTo(1f, Motion.presentFloat)
                shown = stack
                away.snapTo(0f)
            }
            else -> shown = stack
        }
    }
    PredictiveBackHandler(enabled = stack.size > 1 && stack == shown) { events ->
        try {
            events.collect { away.snapTo(it.progress * 0.9f) }
            away.animateTo(1f, Motion.layout())
            pop()
        } catch (cancelled: CancellationException) {
            away.animateTo(0f, Motion.layout())
            throw cancelled
        }
    }
    val animating by remember { derivedStateOf { away.value > 0f } }
    BoxWithConstraints(modifier.fillMaxSize()) {
        val width = with(LocalDensity.current) { maxWidth.toPx() }
        val below = shown.getOrNull(shown.size - 2)
        if (below != null && animating) {
            Box(Modifier.fillMaxSize().graphicsLayer { translationX = -0.3f * width * (1f - away.value) }) {
                holder.SaveableStateProvider(key(below)) { content(below) }
                Box(Modifier.fillMaxSize().graphicsLayer { alpha = 0.12f * (1f - away.value) }.background(Color.Black))
            }
        }
        val top = shown.lastOrNull() ?: return@BoxWithConstraints
        Box(
            Modifier.fillMaxSize().graphicsLayer {
                val p = away.value
                translationX = width * p
                shadowElevation = if (p > 0f) 16f else 0f
            },
        ) {
            holder.SaveableStateProvider(key(top)) { content(top) }
        }
    }
}

/** A tappable row that dims while pressed (`Button { } .buttonStyle(.plain)`). */
@Composable fun Modifier.plainButton(enabled: Boolean = true, role: Role = Role.Button, action: () -> Unit): Modifier {
    val (source, pressed) = rememberPress()
    return clickable(source, null, enabled = enabled, role = role, onClick = action).graphicsLayer { alpha = if (pressed) 0.6f else 1f }
}
