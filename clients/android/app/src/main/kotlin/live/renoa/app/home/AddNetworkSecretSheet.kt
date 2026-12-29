package live.renoa.app.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.RoundedRectangle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import live.renoa.app.agents.CreateNetworkSecret
import live.renoa.app.agents.NetworkSecret
import live.renoa.app.agents.NetworkSecretAuthFormat
import live.renoa.app.agents.NetworkSecretDraft
import live.renoa.app.agents.NetworkSecretRules
import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.wordsOr
import live.renoa.design.ChoicePicker
import live.renoa.design.DesignSheet
import live.renoa.design.FieldBox
import live.renoa.design.ModalHeader
import live.renoa.design.Palette
import live.renoa.design.PrimaryButton
import live.renoa.design.SecondaryButton
import live.renoa.design.Type
import live.renoa.design.monospaced
import live.renoa.design.semibold
import java.util.UUID

private enum class SecretAuthChoice(val label: String) {
    Standard("Standard auth"),
    CustomHeader("Custom header"),
    Basic("Basic"),
    Query("Query parameter"),
}

private fun wireFormat(choice: SecretAuthChoice, headerName: String, queryParam: String): NetworkSecretAuthFormat =
    when (choice) {
        SecretAuthChoice.Standard -> NetworkSecretAuthFormat.Bearer
        SecretAuthChoice.CustomHeader -> NetworkSecretAuthFormat.Header(headerName)
        SecretAuthChoice.Basic -> NetworkSecretAuthFormat.Basic
        SecretAuthChoice.Query -> NetworkSecretAuthFormat.Query(queryParam)
    }

private fun secretFailure(refused: RepositoryException): String =
    when {
        refused.hostCode == "placeholder_env_var_conflict" -> "Another secret already uses that placeholder name."
        refused.hostCode == "operation_reused" -> "That save was already used for a different secret. Change a field and try again."
        refused.problem == Problem.Conflict -> "That secret could not be saved because it conflicts with another. Change a field and try again."
        refused.problem == Problem.Invalid -> "That secret could not be saved. Check what you entered."
        else -> refused.wordsOr("That secret could not be saved. Try again.")
    }

/**
 * The Grok-style Add network secret sheet. The secret value and `.env` paste text live only in
 * `remember` state, never in saved instance state, and are wiped on close or save.
 */
@Composable
internal fun AddNetworkSecretSheet(
    open: Boolean,
    onDismiss: () -> Unit,
    create: suspend (CreateNetworkSecret) -> NetworkSecret,
    onSaved: (NetworkSecret) -> Unit = {},
) {
    var name by remember { mutableStateOf("") }
    var secretValue by remember { mutableStateOf("") }
    var allowedHosts by remember { mutableStateOf("") }
    var authChoice by remember { mutableStateOf(SecretAuthChoice.Standard) }
    var headerName by remember { mutableStateOf("") }
    var queryParam by remember { mutableStateOf("") }
    var placeholderEnvVar by remember { mutableStateOf("") }
    var envPaste by remember { mutableStateOf("") }
    var envOpen by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var failed by remember { mutableStateOf(false) }
    var operationId by remember { mutableStateOf(UUID.randomUUID().toString()) }
    var generation by remember { mutableStateOf(0) }
    val scope = rememberCoroutineScope()

    fun wipe() {
        generation += 1
        name = ""
        secretValue = ""
        allowedHosts = ""
        authChoice = SecretAuthChoice.Standard
        headerName = ""
        queryParam = ""
        placeholderEnvVar = ""
        envPaste = ""
        envOpen = false
        error = null
        busy = false
        failed = false
        operationId = UUID.randomUUID().toString()
    }

    fun closeAndWipe() {
        if (busy) return
        wipe()
        onDismiss()
    }

    fun edited(change: () -> Unit) {
        if (failed) {
            operationId = UUID.randomUUID().toString()
            failed = false
        }
        change()
    }

    fun applyEnvLine(raw: String) {
        envPaste = ""
        val parsed = NetworkSecretRules.parseEnvLine(raw)
        if (parsed == null) {
            error = NetworkSecretRules.envLineError(raw) ?: NetworkSecretRules.ENV_LINE_ERROR
            return
        }
        edited {
            placeholderEnvVar = parsed.placeholderEnvVar
            secretValue = parsed.secretValue
            if (name.isBlank()) name = parsed.name
        }
        error = null
        envOpen = false
    }

    LaunchedEffect(open) {
        wipe()
    }
    DisposableEffect(Unit) {
        onDispose { generation += 1 }
    }

    fun submit() {
        if (busy) return
        val hosts = NetworkSecretRules.parseAllowedHosts(allowedHosts)
        if (hosts == null) {
            error = "Allowed hosts must be exact hostnames, exact IP addresses, or a single wildcard like *.example.com."
            return
        }
        val draft = NetworkSecretDraft(name, secretValue, hosts, wireFormat(authChoice, headerName, queryParam), placeholderEnvVar)
        val problem = NetworkSecretRules.validate(draft)
        if (problem != null) {
            error = problem
            return
        }
        val normalized = NetworkSecretRules.normalized(draft)
        if (normalized == null) {
            error = "That secret could not be saved. Check what you entered."
            return
        }
        val request =
            CreateNetworkSecret(
                operationId = operationId,
                name = normalized.name,
                secretValue = normalized.secretValue,
                allowedHosts = normalized.allowedHosts,
                authFormat = normalized.authFormat,
                placeholderEnvVar = normalized.placeholderEnvVar,
            )
        error = null
        busy = true
        val startedAt = generation
        scope.launch {
            try {
                val created = create(request)
                if (generation != startedAt) return@launch
                wipe()
                onSaved(created)
                onDismiss()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (refused: RepositoryException) {
                if (generation != startedAt) return@launch
                busy = false
                failed = true
                error = secretFailure(refused)
            }
        }
    }

    DesignSheet(open, { if (!busy) closeAndWipe() }) {
        Column(Modifier.fillMaxSize().background(Palette.background)) {
            ModalHeader("Add network secret")
            Column(
                Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(horizontal = 24.dp).padding(top = 4.dp, bottom = 20.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Text(
                    "Never exposed inside your environment. The proxy injects this secret only on requests to allowed hosts.",
                    style = Type.subheadline,
                    color = Palette.secondary,
                )
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Text(
                        "Paste a single KEY=VALUE line or fill fields below",
                        Modifier.weight(1f),
                        style = Type.caption,
                        color = Palette.secondary,
                    )
                    SecondaryButton("Paste .env", enabled = !busy) {
                        envOpen = !envOpen
                        envPaste = ""
                    }
                }
                if (envOpen) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        MaskedBox(
                            value = envPaste,
                            onChange = { envPaste = it },
                            prompt = "MY_SERVICE_KEY=...",
                            description = "Pasted line",
                            enabled = !busy,
                            style = Type.footnote.monospaced,
                            minLines = 1,
                            maxLines = 3,
                        )
                        SecondaryButton("Apply", enabled = !busy && envPaste.isNotEmpty()) { applyEnvLine(envPaste) }
                    }
                }
                FormLabel("Name")
                FieldBox(
                    text = name,
                    onChange = { next -> edited { name = next } },
                    prompt = "e.g. Service key",
                    fieldModifier = Modifier.semantics { contentDescription = "Secret name" },
                    enabled = !busy,
                )
                FormLabel("Secret value")
                MaskedBox(
                    value = secretValue,
                    onChange = { next -> edited { secretValue = next } },
                    prompt = "Paste secret key (hidden after saving)",
                    description = "Secret value",
                    enabled = !busy,
                )
                FormLabel("Allowed hosts")
                FieldBox(
                    text = allowedHosts,
                    onChange = { next -> edited { allowedHosts = next } },
                    prompt = "service.example.com, *.example.com",
                    fieldModifier = Modifier.semantics { contentDescription = "Allowed hosts" },
                    style = Type.body.monospaced,
                    capitalize = false,
                    enabled = !busy,
                )
                Text(
                    "At least one host is required (comma-separated). Leaving this empty does not allow all hosts.",
                    style = Type.caption,
                    color = Palette.secondary,
                )
                FormLabel("Auth format")
                ChoicePicker(
                    selection = authChoice,
                    options = SecretAuthChoice.entries.map { it to it.label },
                    select = { next -> edited { authChoice = next } },
                    label = "Auth format",
                    enabled = !busy,
                )
                if (authChoice == SecretAuthChoice.CustomHeader) {
                    FormLabel("Header name")
                    FieldBox(
                        text = headerName,
                        onChange = { next -> edited { headerName = next } },
                        prompt = "x-service-key",
                        fieldModifier = Modifier.semantics { contentDescription = "Header name" },
                        capitalize = false,
                        enabled = !busy,
                    )
                }
                if (authChoice == SecretAuthChoice.Query) {
                    FormLabel("Query parameter")
                    FieldBox(
                        text = queryParam,
                        onChange = { next -> edited { queryParam = next } },
                        prompt = "key",
                        fieldModifier = Modifier.semantics { contentDescription = "Query parameter" },
                        capitalize = false,
                        enabled = !busy,
                    )
                }
                FormLabel("Placeholder env var")
                FieldBox(
                    text = placeholderEnvVar,
                    onChange = { next -> edited { placeholderEnvVar = next } },
                    prompt = "MY_SERVICE_KEY",
                    fieldModifier = Modifier.semantics { contentDescription = "Placeholder name" },
                    style = Type.body.monospaced,
                    capitalize = false,
                    enabled = !busy,
                )
                Text(
                    "Your environment gets a fake placeholder value under this name. The proxy swaps in the real secret only on requests to allowed hosts.",
                    style = Type.caption,
                    color = Palette.secondary,
                )
                error?.let { message ->
                    Text(message, Modifier.fillMaxWidth(), style = Type.footnote, color = Palette.danger)
                }
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.End),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    SecondaryButton("Cancel", enabled = !busy) { closeAndWipe() }
                    PrimaryButton(if (busy) "Saving…" else "Save secret", enabled = !busy) { submit() }
                }
            }
        }
    }
}

@Composable
private fun FormLabel(text: String) {
    Text(text, style = Type.body.semibold, color = Palette.text, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

@Composable
private fun MaskedBox(
    value: String,
    onChange: (String) -> Unit,
    prompt: String,
    description: String,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    style: TextStyle = Type.body,
    minLines: Int = 1,
    maxLines: Int = 1,
) {
    Box(
        modifier.fillMaxWidth().clip(RoundedRectangle(12.dp)).background(Palette.background).padding(horizontal = 14.dp, vertical = 11.dp),
    ) {
        BasicTextField(
            value = value,
            onValueChange = onChange,
            modifier = Modifier.fillMaxWidth().semantics { contentDescription = description },
            enabled = enabled,
            singleLine = maxLines == 1,
            minLines = minLines,
            maxLines = maxLines,
            textStyle = style.copy(color = Palette.text),
            cursorBrush = SolidColor(Palette.accent),
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
            decorationBox = { inner ->
                Box(contentAlignment = Alignment.CenterStart) {
                    if (value.isEmpty()) {
                        Text(prompt, style = style, color = Palette.tertiary, maxLines = if (maxLines == 1) 1 else maxLines)
                    }
                    inner()
                }
            },
        )
    }
}
