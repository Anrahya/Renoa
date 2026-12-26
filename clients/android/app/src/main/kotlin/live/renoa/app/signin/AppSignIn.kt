package live.renoa.app.signin

import android.content.Context
import android.os.Build
import android.provider.Settings
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import live.renoa.app.BuildConfig
import live.renoa.rcp.DevicePairing
import live.renoa.rcp.PairingLink
import live.renoa.rcp.PasskeySignIn
import live.renoa.rcp.SignInRefused
import live.renoa.rcp.SignInUncertain
import live.renoa.rcp.looksLikePairingUri
import live.renoa.rcp.parsePairingUri
import java.io.IOException
import kotlin.uuid.Uuid

/** Default Renoa origin used for legacy passkey-only sign-in when no QR origin was scanned. */
internal const val RENOA_ORIGIN = BuildConfig.RENOA_ORIGIN

/** The origin of the currently signed-in Renoa coordinator, supplied dynamically from the saved sign-in. */
internal val LocalServerOrigin = compositionLocalOf { BuildConfig.RENOA_ORIGIN }

/** What the person scanned or typed: a QR pairing link, an existing passkey ID, or a one-use passkey setup code. */
internal sealed interface SignInCode {
    data class Pair(val link: PairingLink) : SignInCode

    data class Existing(val principalId: Uuid) : SignInCode

    /** The token is a secret until it is spent, so it is never printed. */
    data class Setup(val token: String) : SignInCode {
        override fun toString() = "Setup(<secret>)"
    }

    companion object {
        fun parse(text: String): SignInCode? {
            val trimmed = text.trim()
            if (trimmed.isEmpty() || trimmed.any(Char::isWhitespace)) return null
            parsePairingUri(trimmed)?.let { return Pair(it) }
            // Never fall through to a legacy passkey setup code for a malformed or insecure URI,
            // which would send the self-hosted origin and token to the default passkey server.
            if (looksLikePairingUri(trimmed)) return null
            return runCatching { Existing(Uuid.parse(trimmed)) }.getOrElse { Setup(trimmed) }
        }
    }
}

internal sealed interface SignInState {
    data object Ready : SignInState

    data object Working : SignInState

    data class Failed(val message: String) : SignInState

    data object SignedIn : SignInState
}

/** The coordinator's `conflict` for an account at its limit of signed-in devices (`device_store.rs`). */
private const val DEVICE_LIMIT = "signed-in devices"

/** Words for a failed sign-in with [code] that tell the person what to do next. */
internal fun signInFailure(failure: Throwable, code: SignInCode): String {
    val setup = code is SignInCode.Setup
    val pairing = code is SignInCode.Pair
    return when (failure) {
        is PasskeyCancelled -> "Sign-in stopped. Try again when you're ready."
        is NoPasskey -> "This device has no passkey for your Renoa yet. Use a setup code to make one."
        is PasskeyExists -> "This device already has a passkey for your Renoa. Sign in with your Renoa ID instead of a setup code."
        is SignInUncertain -> "Renoa may have signed you in, but the answer was lost. Use a new setup code to finish."
        is SignInRefused ->
            when {
                failure.code == "conflict" && DEVICE_LIMIT in failure.message.orEmpty() ->
                    "Your Renoa already has the most devices it allows. Sign one out, then try again."
                failure.code == "conflict" -> "This device needed a fresh key and has made one. Try again."
                failure.code == "authentication_failed" && pairing ->
                    "That QR code expired or was already used. Generate a fresh QR code and scan again."
                failure.code == "authentication_failed" && setup ->
                    "That code didn't work. A setup code works once, for 30 minutes."
                failure.code == "authentication_failed" ->
                    "Renoa didn't accept that passkey. Check your Renoa ID and try again."
                failure.code == "capacity_exceeded" -> "Too many sign-ins at once. Wait a minute, then try again."
                failure.code == "not_found" && pairing -> "This Renoa server doesn't support QR pairing yet."
                failure.code == "not_found" -> "Your Renoa isn't ready for app sign-in yet."
                else -> "Renoa couldn't sign you in just now. Try again in a moment."
            }
        is IOException ->
            if (code is SignInCode.Pair) "Can't reach ${code.link.displayHost}. Check your connection and try again."
            else "Can't reach Renoa. Check your connection and try again."
        else -> "Something went wrong signing in. Try again."
    }
}

/** The name the owner will recognize in their list of signed-in apps: at most 64 characters, none of them controls. */
internal fun deviceLabel(name: String?): String {
    val label = name.orEmpty().filterNot(Char::isISOControl).trim()
    if (label.isEmpty()) return "Android"
    val end = if (label.codePointCount(0, label.length) > 64) label.offsetByCodePoints(0, 64) else label.length
    return label.substring(0, end).trim()
}

/** One sign-in: QR device pairing or passkey sign-in with this installation's device key. */
internal class SignInViewModel(
    private val signIn: suspend (SignInCode, Passkeys?) -> Unit,
    initial: SignInState = SignInState.Ready,
) : ViewModel() {
    var state by mutableStateOf(initial)
        private set

    /** What the person typed or pasted. Lives in memory only because a setup code or link is a secret. */
    var code by mutableStateOf("")

    fun pair(link: PairingLink) {
        runSignIn(SignInCode.Pair(link), passkeys = null)
    }

    fun submit(passkeys: Passkeys) {
        val parsed = SignInCode.parse(code) ?: return
        runSignIn(parsed, passkeys)
    }

    fun scanFailed(message: String) {
        if (state == SignInState.Working) return
        state = SignInState.Failed(message)
    }

    private fun runSignIn(parsed: SignInCode, passkeys: Passkeys?) {
        if (state == SignInState.Working) return
        state = SignInState.Working
        viewModelScope.launch {
            state =
                try {
                    signIn(parsed, passkeys)
                    SignInState.SignedIn
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (failure: Exception) {
                    SignInState.Failed(signInFailure(failure, parsed))
                }
        }
    }

    companion object {
        /**
         * Pairs via a scanned QR link (for any self-hosted origin) or signs in to [RENOA_ORIGIN]
         * with a passkey, storing the resulting key-bound credentials in [store].
         */
        fun signingIn(context: Context, store: SignInStore): suspend (SignInCode, Passkeys?) -> Unit {
            val name = Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL
            val label = deviceLabel(name)
            val passkeyClient = PasskeySignIn(RENOA_ORIGIN, surface = "android", label = label)
            return { code, passkeys ->
                when (code) {
                    is SignInCode.Pair -> pairWithQr(code.link, label, store)
                    is SignInCode.Setup, is SignInCode.Existing -> {
                        val prompt = checkNotNull(passkeys) { "passkey sign-in needs its activity" }
                        val key = DeviceKeys.getOrCreate()
                        val credentials =
                            try {
                                when (code) {
                                    is SignInCode.Setup -> passkeyClient.register(code.token, key, prompt.create)
                                    is SignInCode.Existing -> passkeyClient.authenticate(code.principalId, key, prompt.get)
                                }
                            } catch (refused: SignInRefused) {
                                if (refused.code == "conflict") DeviceKeys.forget()
                                throw refused
                            }
                        withContext(Dispatchers.IO) { store.save(SavedSignIn(RENOA_ORIGIN, credentials)) }
                    }
                }
            }
        }

        private suspend fun pairWithQr(link: PairingLink, label: String, store: SignInStore) {
            val client = DevicePairing(link.origin, surface = "android", label = label)
            val credentials =
                try {
                    client.pair(link.token, DeviceKeys.getOrCreate())
                } catch (refused: SignInRefused) {
                    if (refused.code == "conflict" && DEVICE_LIMIT !in refused.message.orEmpty()) {
                        // A previously signed-out installation key is never accepted again; make a
                        // fresh Keystore key and finish pairing on the same QR scan.
                        DeviceKeys.forget()
                        client.pair(link.token, DeviceKeys.getOrCreate())
                    } else {
                        throw refused
                    }
                }
            withContext(Dispatchers.IO) { store.save(SavedSignIn(link.origin, credentials)) }
        }
    }
}
