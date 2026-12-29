package live.renoa.app.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.kyant.shapes.RoundedRectangle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import live.renoa.app.agents.AgentRepository
import live.renoa.app.agents.NetworkSecret
import live.renoa.app.agents.NetworkSecretAuthFormat
import live.renoa.app.agents.RepositoryException
import live.renoa.app.agents.wordsOr
import live.renoa.design.CardSection
import live.renoa.design.DesignDialog
import live.renoa.design.DesignSheet
import live.renoa.design.DialogAction
import live.renoa.design.ModalHeader
import live.renoa.design.Palette
import live.renoa.design.SecondaryButton
import live.renoa.design.Type
import live.renoa.design.monospaced
import live.renoa.design.semibold

private fun authFormatSummary(format: NetworkSecretAuthFormat): String =
    when (format) {
        NetworkSecretAuthFormat.Bearer -> "Standard auth"
        is NetworkSecretAuthFormat.Header -> "Header: ${format.headerName}"
        NetworkSecretAuthFormat.Basic -> "Basic"
        is NetworkSecretAuthFormat.Query -> "Query parameter: ${format.queryParam}"
    }

/**
 * The owner's saved network secrets: metadata only (values are write-only), with add and
 * confirmed remove actions. Loads fresh every time it opens.
 */
@Composable
internal fun NetworkSecretsSheet(open: Boolean, onDismiss: () -> Unit, repository: AgentRepository) {
    var secrets by remember { mutableStateOf<List<NetworkSecret>?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<String?>(null) }
    var attempt by remember { mutableStateOf(0) }
    var addOpen by remember { mutableStateOf(false) }
    var confirming by remember { mutableStateOf<NetworkSecret?>(null) }
    var busyId by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    LaunchedEffect(open, attempt) {
        if (!open) {
            addOpen = false
            confirming = null
            return@LaunchedEffect
        }
        secrets = null
        error = null
        notice = null
        confirming = null
        try {
            secrets = repository.networkSecrets()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (refused: RepositoryException) {
            error = refused.wordsOr("Network secrets could not be read. Try again.")
        }
    }

    fun remove(target: NetworkSecret) {
        if (busyId != null) return
        busyId = target.id
        error = null
        notice = null
        scope.launch {
            try {
                val removed = repository.deleteNetworkSecret(target.id)
                secrets = secrets?.filterNot { it.id == target.id }
                notice = if (removed) "Removed ${target.name}." else "That secret was already gone."
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (refused: RepositoryException) {
                error = refused.wordsOr("That secret could not be removed. Try again.")
            } finally {
                busyId = null
            }
        }
    }

    DesignSheet(open, onDismiss) {
        Column(Modifier.fillMaxSize().background(Palette.background)) {
            ModalHeader(
                "Network secrets",
                trailing = {
                    SecondaryButton("Add secret", enabled = secrets != null) { addOpen = true }
                },
            )
            Column(
                Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(horizontal = 20.dp).padding(top = 4.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                notice?.let { Text(it, Modifier.padding(horizontal = 2.dp), style = Type.footnote, color = Palette.secondary) }
                val current = secrets
                when {
                    current == null && error != null -> Unread(error ?: "", { error = null; attempt++ })
                    current == null -> LoadingPage("Loading network secrets…")
                    current.isEmpty() -> {
                        error?.let { message -> InlineError(message) { error = null; attempt++ } }
                        Empty(
                            "No network secrets yet",
                            "Add a secret to give your environment a fake placeholder value under its name. The proxy swaps in the real secret only on requests to its allowed hosts.",
                        )
                    }
                    else -> {
                        error?.let { message -> InlineError(message) { error = null; attempt++ } }
                        CardSection(footer = "Each secret stays write-only. Removing it stops new requests from using it.") {
                            for (secret in current) {
                                row {
                                    SecretRow(
                                        secret = secret,
                                        enabled = busyId == null,
                                        onRemove = { confirming = secret },
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    DesignDialog(
        title = confirming?.let { "Remove ${it.name}?" } ?: "Remove secret?",
        isPresented = confirming != null,
        onDismiss = { if (busyId == null) confirming = null },
        message = "Requests to its allowed hosts will stop using this secret. This cannot be undone.",
        actions = {
            val target = confirming
            listOf(
                DialogAction("Remove", destructive = true, action = {
                    confirming = null
                    if (target != null) remove(target)
                }),
            )
        },
    )

    AddNetworkSecretSheet(
        open = addOpen,
        onDismiss = { addOpen = false },
        create = { request -> repository.createNetworkSecret(request) },
        onSaved = { created ->
            secrets = (secrets ?: emptyList()).filterNot { it.id == created.id } + created
            notice = "Saved ${created.name}."
        },
    )
}

@Composable
private fun SecretRow(secret: NetworkSecret, enabled: Boolean, onRemove: () -> Unit) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(secret.name, style = Type.subheadline.semibold, color = Palette.text, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Text(authFormatSummary(secret.authFormat), style = Type.caption, color = Palette.secondary)
            }
            SecondaryButton("Remove", enabled = enabled) { onRemove() }
        }
        Text(
            secret.placeholderEnvVar,
            Modifier.clip(RoundedRectangle(8.dp)).background(Palette.bubbleAgent).padding(horizontal = 8.dp, vertical = 4.dp),
            style = Type.caption.monospaced,
            color = Palette.text,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        Text(
            "Allowed hosts: ${secret.allowedHosts.joinToString(", ")}",
            style = Type.caption,
            color = Palette.secondary,
        )
    }
}

@Composable
private fun InlineError(message: String, onRetry: () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(message, style = Type.footnote, color = Palette.danger)
        SecondaryButton("Try again", action = onRetry)
    }
}
