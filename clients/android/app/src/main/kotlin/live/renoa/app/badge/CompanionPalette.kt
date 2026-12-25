package live.renoa.app.badge

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import live.renoa.app.agents.HairColour
import live.renoa.app.agents.Look
import live.renoa.app.agents.Tile
import kotlin.math.PI

private const val TAU = (PI * 2.0).toFloat()

/**
 * Bioluminescent liquid-glass companion palette ported from desktop `clients/mac/src/face/blob.rs`
 * and enhanced with subtle per-agent variation from [Look].
 */
internal data class CompanionPalette(
    val bg: Color,
    val bgGlow: Color,
    val bgGlow2: Color,
    val shell: Color,
    val bodyDeep: Color,
    val bodyMid: Color,
    val bodyCore: Color,
    val rimHi: Color,
    val bounce: Color,
    val cheek: Color,
    val eyeGlow: Color,
    val pupil: Color,
    val iris: Color,
    val mote1: Color,
    val mote2: Color,
)

internal fun companionPalette(look: Look?, primary: Boolean): CompanionPalette {
    if (primary) {
        return CompanionPalette(
            bg = Color(0xFF141319),
            bgGlow = Color(0xFF4B3423),
            bgGlow2 = Color(0xFFCC8630),
            shell = Color(0xFFF5BF60),
            bodyDeep = Color(0xFF1C1A24),
            bodyMid = Color(0xFF332D40),
            bodyCore = Color(0xFF534866),
            rimHi = Color(0xFFFFF3D4),
            bounce = Color(0xFFED9F42),
            cheek = Color(0xFFF09D8B),
            eyeGlow = Color(0xFFFFE5AB),
            pupil = Color(0xFF14121A),
            iris = Color(0xFFF4B854),
            mote1 = Color(0xFFFFD87D),
            mote2 = Color(0xFFF2806E),
        )
    }
    val base =
        when (look?.tile ?: Tile.Cobalt) {
            Tile.Cobalt ->
                CompanionPalette(
                    bg = Color(0xFF0E1422),
                    bgGlow = Color(0xFF223C73),
                    bgGlow2 = Color(0xFF477CE0),
                    shell = Color(0xFF639BFF),
                    bodyDeep = Color(0xFF1C356B),
                    bodyMid = Color(0xFF3662BD),
                    bodyCore = Color(0xFF6099FF),
                    rimHi = Color(0xFFCDE3FF),
                    bounce = Color(0xFF64DEC9),
                    cheek = Color(0xFF8CBAFF),
                    eyeGlow = Color(0xFFAAD6FF),
                    pupil = Color(0xFF101D38),
                    iris = Color(0xFF6CE6CF),
                    mote1 = Color(0xFF9EC7FF),
                    mote2 = Color(0xFF6CE6CF),
                )
            Tile.Ochre ->
                CompanionPalette(
                    bg = Color(0xFF18130C),
                    bgGlow = Color(0xFF5E3E14),
                    bgGlow2 = Color(0xFFD18E2A),
                    shell = Color(0xFFFAC660),
                    bodyDeep = Color(0xFF5D390E),
                    bodyMid = Color(0xFFC07B1C),
                    bodyCore = Color(0xFFF0B042),
                    rimHi = Color(0xFFFFF2C9),
                    bounce = Color(0xFFFF8C5C),
                    cheek = Color(0xFFFFAD6E),
                    eyeGlow = Color(0xFFFFE7A1),
                    pupil = Color(0xFF261708),
                    iris = Color(0xFFFF8E5C),
                    mote1 = Color(0xFFFFD97D),
                    mote2 = Color(0xFFFF9268),
                )
            Tile.Clay ->
                CompanionPalette(
                    bg = Color(0xFF1B1112),
                    bgGlow = Color(0xFF63231D),
                    bgGlow2 = Color(0xFFD45B46),
                    shell = Color(0xFFFF907A),
                    bodyDeep = Color(0xFF61211B),
                    bodyMid = Color(0xFFC44C38),
                    bodyCore = Color(0xFFED715B),
                    rimHi = Color(0xFFFFE0D8),
                    bounce = Color(0xFFFFB66E),
                    cheek = Color(0xFFFF9A8E),
                    eyeGlow = Color(0xFFFFC7B8),
                    pupil = Color(0xFF2B100E),
                    iris = Color(0xFFFFB973),
                    mote1 = Color(0xFFFFA894),
                    mote2 = Color(0xFFFFD38E),
                )
        }
    return when (look?.hairColour) {
        HairColour.Blonde -> base.copy(bounce = lerp(base.bounce, Color(0xFFFFDF8A), 0.35f), iris = lerp(base.iris, Color(0xFFFFD978), 0.25f))
        HairColour.Auburn -> base.copy(bounce = lerp(base.bounce, Color(0xFFFF8966), 0.35f))
        HairColour.Grey -> base.copy(rimHi = lerp(base.rimHi, Color(0xFFF2F6FF), 0.45f), bounce = lerp(base.bounce, Color(0xFFAAD9FF), 0.30f))
        HairColour.Brown -> base.copy(bodyDeep = lerp(base.bodyDeep, Color(0xFF2A1C16), 0.20f))
        HairColour.Ink, null -> base
    }
}

internal fun seedPhase(look: Look, primary: Boolean): Float =
    if (primary) {
        0.55f
    } else {
        (look.hairFront.ordinal * 0.71f + look.hairColour.ordinal * 0.43f + look.eyes.ordinal * 0.29f) % TAU
    }
