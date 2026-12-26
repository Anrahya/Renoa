// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// Adapted from Codync apps/android `BotAvatar.kt` at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.app.badge

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.agents.AgentState
import live.renoa.app.agents.AgentSummary
import live.renoa.design.Palette
import live.renoa.design.Symbol

/** The roster's liquid-glass companion avatar with a ringed status pip or partner mini-tile on its corner. */
@Composable
fun AvatarWithStatus(
    agent: AgentSummary,
    roster: List<AgentSummary>,
    partner: AgentSummary? = null,
    size: Dp = 46.dp,
    arriveAfterMillis: Int? = null,
) {
    Box(Modifier.size(size)) {
        Badge(agent, roster, size, arriveAfterMillis = arriveAfterMillis)
        when {
            partner != null -> {
                val miniSize = size * 0.44f
                val shape = RoundedRectangle(miniSize * 0.28f)
                Box(
                    Modifier
                        .align(Alignment.BottomEnd)
                        .offset(x = 3.dp, y = 3.dp)
                        .size(miniSize)
                        .clip(shape)
                        .border(2.dp, Palette.background, shape),
                ) {
                    Badge(partner, roster, miniSize, label = "")
                }
            }
            agent.state.needsOwner -> {
                val pipSize = size * 0.34f
                val fill = if (agent.state == AgentState.Stuck) Palette.danger else Palette.attention
                Box(
                    Modifier
                        .align(Alignment.BottomEnd)
                        .offset(x = 2.dp, y = 2.dp)
                        .size(pipSize)
                        .statusRing()
                        .background(fill, CircleShape),
                    contentAlignment = Alignment.Center,
                ) {
                    Symbol("exclamationmark", size = pipSize * 0.62f, tint = Color.White)
                }
            }
        }
    }
}

/** A 2 dp ring in the ground colour around a status dot, centred on its edge. */
@Composable
private fun Modifier.statusRing(): Modifier {
    val color = Palette.background
    return drawWithContent {
        drawContent()
        drawCircle(color, size.minDimension / 2, style = Stroke(2.dp.toPx()))
    }
}
