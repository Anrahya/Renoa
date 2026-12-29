package live.renoa.app.agents

/**
 * Maximum UTF-8 byte length of one derived live activity or progress-note working line.
 * Durable `assistant_message` progress notes are bounded separately at 240 UTF-8 bytes.
 */
internal const val MAX_ACTIVITY_BYTES = 120

/** Validates a live activity line: format chars stripped, trimmed, control chars or oversized values rejected. */
internal fun normalizeActivityLine(raw: String?): String? {
    if (raw == null) return null
    val stripped = stripFormatChars(raw)
    val trimmed = stripped.trim()
    if (trimmed.isEmpty() || trimmed.any { it.isISOControl() }) return null
    if (trimmed.encodeToByteArray().size > MAX_ACTIVITY_BYTES) return null
    return trimmed
}

/** Normalizes a progress note into one plain-text line bounded on a UTF-8 character boundary. */
internal fun normalizeNoteLine(raw: String): String? {
    val builder = StringBuilder()
    var pendingSpace = false
    val stripped = stripFormatChars(raw)
    var index = 0
    while (index < stripped.length) {
        val codePoint = stripped.codePointAt(index)
        index += Character.charCount(codePoint)
        if (Character.isWhitespace(codePoint)) {
            if (builder.isNotEmpty()) pendingSpace = true
            continue
        }
        if (Character.isISOControl(codePoint)) continue
        if (pendingSpace) {
            builder.append(' ')
            pendingSpace = false
        }
        builder.appendCodePoint(codePoint)
    }
    val text = builder.toString()
    if (text.isEmpty()) return null
    return boundUtf8(text)
}

private fun stripFormatChars(raw: String): String {
    val stripped = StringBuilder(raw.length)
    var index = 0
    while (index < raw.length) {
        val codePoint = raw.codePointAt(index)
        if (Character.getType(codePoint) != Character.FORMAT.toInt()) stripped.appendCodePoint(codePoint)
        index += Character.charCount(codePoint)
    }
    return stripped.toString()
}

internal fun boundUtf8(text: String): String {
    if (text.encodeToByteArray().size <= MAX_ACTIVITY_BYTES) return text
    val out = StringBuilder()
    var bytes = 0
    var index = 0
    while (index < text.length) {
        val codePoint = text.codePointAt(index)
        val chunk = String(Character.toChars(codePoint))
        val size = chunk.encodeToByteArray().size
        if (bytes + size > MAX_ACTIVITY_BYTES) break
        out.append(chunk)
        bytes += size
        index += Character.charCount(codePoint)
    }
    return out.toString().trimEnd()
}
