package live.renoa.app.signin

import android.app.Activity
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlin.coroutines.resume

/** Result of invoking Google Play services' system QR code scanner (no CAMERA permission required). */
internal sealed interface QrScanOutcome {
    data class Scanned(val rawValue: String) : QrScanOutcome

    data object Cancelled : QrScanOutcome

    data class Unavailable(val message: String) : QrScanOutcome
}

/**
 * Opens Google Play services' native QR scanner UI and returns the scanned text. On devices without
 * Play services or when the scanner module cannot start, returns [QrScanOutcome.Unavailable] so the
 * owner can scan with their phone's stock camera or paste the pairing link instead.
 */
internal suspend fun scanQrCode(activity: Activity): QrScanOutcome =
    suspendCancellableCoroutine { continuation ->
        val options =
            GmsBarcodeScannerOptions.Builder()
                .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
                .enableAutoZoom()
                .build()
        val task =
            try {
                GmsBarcodeScanning.getClient(activity, options).startScan()
            } catch (_: Exception) {
                if (continuation.isActive) {
                    continuation.resume(QrScanOutcome.Unavailable(SCANNER_UNAVAILABLE))
                }
                return@suspendCancellableCoroutine
            }
        task.addOnSuccessListener { barcode ->
            if (!continuation.isActive) return@addOnSuccessListener
            val value = barcode.rawValue
            if (value.isNullOrBlank()) {
                continuation.resume(QrScanOutcome.Unavailable("Couldn't read that QR code. Try again."))
            } else {
                continuation.resume(QrScanOutcome.Scanned(value))
            }
        }.addOnCanceledListener {
            if (continuation.isActive) continuation.resume(QrScanOutcome.Cancelled)
        }.addOnFailureListener {
            if (continuation.isActive) {
                continuation.resume(QrScanOutcome.Unavailable(SCANNER_UNAVAILABLE))
            }
        }
    }

private const val SCANNER_UNAVAILABLE =
    "QR scanner isn't ready on this phone. Scan with your camera app or paste the pairing link below."
