// Portions copyright 2026 Po Kai Lee and the Codync contributors.
// Licensed under the Apache License, Version 2.0; see licenses/Apache-2.0-Codync.txt.
// Adapted from Codync apps/android `MessageComposer.kt`
// at ed8daf11f89398e598ef1f791abc3014ded68496.
package live.renoa.app.chat

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.core.content.ContextCompat
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.Capsule
import com.kyant.shapes.RoundedRectangle
import live.renoa.app.agents.Link
import live.renoa.app.dictation.DictatePhase
import live.renoa.app.dictation.VoiceDictateButton
import live.renoa.app.dictation.dictationHalo
import live.renoa.app.theme.RenoaShapes
import live.renoa.design.Motion
import live.renoa.design.Palette
import live.renoa.design.Symbol
import live.renoa.design.Type
import live.renoa.design.medium
import live.renoa.design.pressScale
import live.renoa.design.rememberPress
import live.renoa.design.tonalSurface
import live.renoa.rcp.Attachment

/** Labels for the explicit steer/queue choice shown while the agent works. */
internal const val STEER_LABEL = "Steer"
internal const val QUEUE_LABEL = "Queue"

/** Docked single-pass tactile composer with "+" attachments and a morphing Send/Stop button. */
@Composable
internal fun Composer(
    state: ChatUiState,
    name: String,
    viewModel: ChatViewModel,
    send: (steer: Boolean, hideKeyboard: Boolean) -> Unit,
) {
    val context = LocalContext.current
    val requestMic =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (granted) viewModel.toggleDictation() else viewModel.onMicPermissionDenied()
        }
    val onVoiceTap = {
        if (state.dictation.phase != DictatePhase.Idle) {
            viewModel.toggleDictation()
        } else if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            viewModel.toggleDictation()
        } else {
            requestMic.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    if (state.files.isNotEmpty()) PickedFiles(state.files, viewModel::unattach, Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp))
    val nameOnModel = state.modelCatalog.labelFor(state.activeModel)
    if (nameOnModel != null) {
        Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 4.dp)) {
            ModelPill(state, viewModel::chooseModel, viewModel::chooseReasoning)
        }
    }
    if (state.canChooseSendMode && state.notice == null && !state.dictation.active) {
        SendModeBar(state.sendMode, viewModel::chooseSendMode, Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp))
    }
    Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 6.dp, bottom = 14.dp), verticalAlignment = Alignment.Bottom) {
        Row(
            Modifier
                .weight(1f)
                .dictationHalo(state.dictation.phase, state.dictation.level, RenoaShapes.Composer.value)
                .tonalSurface(RoundedRectangle(RenoaShapes.Composer), fill = Palette.surface, border = Palette.border)
                .animateContentSize(Motion.layoutSize)
                .padding(horizontal = 6.dp, vertical = 6.dp),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            AttachButton(Attachment.MAX_PER_COMMAND - state.files.size, viewModel::attach, viewModel::problem)
            BasicTextField(
                value = state.draft,
                onValueChange = viewModel::onDraft,
                textStyle = Type.body.copy(color = Palette.text),
                cursorBrush = SolidColor(Palette.clay),
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, imeAction = ImeAction.Send),
                keyboardActions = KeyboardActions(onSend = { send(state.sendSteers, true) }),
                maxLines = 8,
                modifier = Modifier.weight(1f).padding(vertical = 10.dp).semantics { contentDescription = "Message $name".trim() },
                decorationBox = { input ->
                    Box {
                        if (state.draft.isEmpty()) Text("Message $name".trim(), style = Type.body, color = Palette.tertiary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        input()
                    }
                },
            )
            VoiceDictateButton(
                phase = state.dictation.phase,
                level = state.dictation.level,
                enabled = state.link == Link.Connected,
                onClick = onVoiceTap,
            )
            SendButton(state.action, Modifier) {
                if (state.action == ComposerAction.Stop) viewModel.stop() else send(state.sendSteers, false)
            }
        }
    }
}

/** Explicit Steer / Queue control shown whenever the agent is actively working. */
@Composable
private fun SendModeBar(mode: SendMode, onChoose: (SendMode) -> Unit, modifier: Modifier = Modifier) {
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(if (mode == SendMode.Steer) "Joins this turn" else "Waits for the next turn", Modifier.weight(1f), style = Type.caption, color = Palette.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
        for ((value, label) in listOf(SendMode.Steer to STEER_LABEL, SendMode.Queue to QUEUE_LABEL)) {
            val selected = mode == value
            Box(
                Modifier
                    .tonalSurface(
                        Capsule(),
                        fill = if (selected) Palette.accentFill else Palette.surface,
                        border = if (selected) Palette.accentFill else Palette.border,
                    )
                    .selectable(selected = selected, role = Role.Tab) { onChoose(value) }
                    .semantics { stateDescription = if (selected) "Selected" else "Not selected" }
                    .padding(horizontal = 11.dp, vertical = 5.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(label, style = Type.caption.medium, color = if (selected) Palette.onAccent else Palette.text, maxLines = 1)
            }
        }
    }
}

/** Send or stop: its symbol swaps, its fill crossfades, and it dims while there is nothing to send. */
@Composable
private fun SendButton(action: ComposerAction, modifier: Modifier, onClick: () -> Unit) {
    val enabled = action != ComposerAction.Idle
    val fill by animateColorAsState(if (enabled) Palette.accentFill else Palette.accentDim, Motion.morph(), label = "Fill")
    val ink by animateColorAsState(if (enabled) Palette.onAccent else Palette.tertiary, Motion.morph(), label = "Ink")
    val (source, pressed) = rememberPress()
    Box(
        modifier
            .minimumInteractiveComponentSize()
            .clickable(source, null, enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics {
                role = Role.Button
                contentDescription = if (action == ComposerAction.Stop) "Stop" else "Send"
            }
            .pressScale(pressed)
            .size(34.dp)
            .clip(Capsule())
            .background(fill),
        contentAlignment = Alignment.Center,
    ) {
        AnimatedContent(
            action == ComposerAction.Stop,
            transitionSpec = { (fadeIn(Motion.morph()) + scaleIn(Motion.morph(), 0.6f)) togetherWith (fadeOut(Motion.morph()) + scaleOut(Motion.morph(), 0.6f)) },
            label = "Symbol",
        ) { stop -> if (stop) Symbol("stop.fill", size = 16.dp, tint = ink) else Symbol("arrow.up", size = 19.dp, tint = ink) }
    }
}
