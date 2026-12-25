package live.renoa.rcp

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonPrimitive

/**
 * Human-readable classification of an [ExecutionEventKind.ToolStarted] frame so surfaces can show
 * monochrome brand/capability marks and calm activity summaries without leaking raw wire names.
 */
data class ToolActivityInfo(
    /** Canonical service or capability key (e.g. "github", "exa", "memory", "script", "agent:Kai'Sa"). */
    val service: String,
    /** Human-readable name of the app, capability, or teammate (e.g. "GitHub", "Memory", "Kai'Sa"). */
    val title: String,
    /** Concise plain-language description of what this step is doing. */
    val summary: String,
    /** True when this step delegates work to another agent via `message_agent`. */
    val isAgent: Boolean = false,
    /** Teammate name when [isAgent] is true. */
    val peer: String? = null,
)

/**
 * Unwraps `tool_execute` wrappers and classifies a tool invocation into a clean [ToolActivityInfo].
 * Prefers the runtime's own sanitized [activity] string for [ToolActivityInfo.summary] when given.
 */
fun classifyExecutionTool(name: String, arguments: JsonElement, activity: String? = null): ToolActivityInfo {
    val obj = arguments as? JsonObject
    val cleanActivity = activity?.trim()?.takeIf { it.isNotEmpty() }
    val rawName = unwrapToolName(name, obj)
    val lowered = rawName.lowercase()

    if (lowered == "message_agent") {
        val peer = obj?.stringField("to") ?: "teammate"
        return ToolActivityInfo(
            service = "agent:$peer",
            title = peer,
            summary = cleanActivity ?: "Working with $peer",
            isAgent = true,
            peer = peer,
        )
    }

    if (lowered.startsWith("mcp:")) {
        val parts = rawName.split(':')
        val connection = parts.getOrNull(1)?.trim().orEmpty()
        val operation = parts.lastOrNull()?.trim().orEmpty()
        val key = normalizeServiceKey(connection, operation)
        val title = serviceTitle(key, connection.ifEmpty { operation })
        val fallback = humanizeOperation(operation, title)
        return ToolActivityInfo(key, title, cleanActivity ?: fallback)
    }

    if (lowered.startsWith("mcp__")) {
        val rest = rawName.substring(5)
        val connection = rest.substringBefore("__").trim()
        val operation = rest.substringAfter("__", "").trim()
        val key = normalizeServiceKey(connection, operation)
        val title = serviceTitle(key, connection.ifEmpty { operation })
        val fallback = humanizeOperation(operation, title)
        return ToolActivityInfo(key, title, cleanActivity ?: fallback)
    }

    if (lowered.startsWith("host:")) {
        val parts = rawName.split(':')
        val plugin = parts.getOrNull(1)?.trim().orEmpty()
        val operation = parts.lastOrNull()?.trim().orEmpty()
        val key = normalizeServiceKey(plugin, operation)
        val title = serviceTitle(key, plugin.ifEmpty { operation })
        val fallback = humanizeOperation(operation, title)
        return ToolActivityInfo(key, title, cleanActivity ?: fallback)
    }

    return when {
        lowered.contains("memory") || lowered.contains("remember") || lowered.contains("recall") || lowered.contains("user_profile") ->
            ToolActivityInfo("memory", "Memory", cleanActivity ?: "Checking memory")
        lowered == "code_mode" || lowered.startsWith("exec") || lowered.startsWith("run_") || lowered.contains("shell") || lowered.contains("script") || lowered.contains("bash") ->
            ToolActivityInfo("script", "Script", cleanActivity ?: "Running a script")
        lowered.contains("search") || lowered.contains("browse") || lowered.contains("fetch") || lowered.contains("web") ->
            ToolActivityInfo("web", "Web", cleanActivity ?: "Searching the web")
        lowered.contains("schedule") || lowered.contains("automation") || lowered.contains("routine") || lowered.contains("remind") ->
            ToolActivityInfo("routine", "Schedule", cleanActivity ?: "Updating schedule")
        lowered == "share_file" || lowered.contains("file") || lowered.contains("read_") || lowered.contains("write_") || lowered.contains("list_dir") ->
            ToolActivityInfo("files", "Files", cleanActivity ?: if (lowered == "share_file") "Sharing a file" else "Reading files")
        else -> {
            val key = normalizeServiceKey(rawName.substringBefore('.').substringBefore(':'))
            val title = serviceTitle(key, rawName)
            ToolActivityInfo(key, title, cleanActivity ?: "Checking $title")
        }
    }
}

private fun unwrapToolName(name: String, args: JsonObject?): String {
    if (name != "tool_execute" || args == null) return name
    return args.stringField("tool_name")
        ?: args.stringField("reference")
        ?: args.stringField("tool")
        ?: args.stringField("name")
        ?: name
}

private fun JsonObject.stringField(key: String): String? =
    this[key]?.jsonPrimitive?.contentOrNull?.trim()?.takeIf { it.isNotEmpty() }

private fun normalizeServiceKey(raw: String, operation: String = ""): String {
    val combined = listOf(raw, operation).filter { it.isNotBlank() }.joinToString(" ").lowercase()
    knownBrandKey(combined)?.let { return it }
    val tokens =
        raw.lowercase()
            .removePrefix("renoa.")
            .split('-', '_', '.', ' ')
            .filter { it.isNotEmpty() && it != "mcp" && it != "plugin" && it != "api" }
    val joined = tokens.joinToString("-")
    return when {
        joined.contains("google") -> "google"
        joined.contains("notion") -> "notion"
        joined.contains("figma") -> "figma"
        joined.contains("spotify") -> "spotify"
        joined.contains("dropbox") -> "dropbox"
        joined.contains("linkedin") -> "linkedin"
        joined.contains("slack") -> "slack"
        joined.contains("outlook") || joined.contains("microsoft") -> "outlook"
        joined.contains("mail") -> "mail"
        joined.contains("memory") -> "memory"
        joined.isEmpty() -> "work"
        else -> joined
    }
}

private fun knownBrandKey(lower: String): String? =
    when {
        lower.contains("agentmail") || lower.contains("agent mail") || lower.contains("agent_mail") -> "agentmail"
        lower.contains("gmail") -> "gmail"
        lower.contains("calendar") || lower.contains("gcal") || hasToken(lower, "cal") -> "google-calendar"
        lower.contains("drive") || lower.contains("gdrive") -> "google-drive"
        lower.contains("colab") -> "colab"
        lower.contains("upstox") || lower.contains("upstock") -> "upstox"
        lower.contains("groww") -> "groww"
        hasToken(lower, "exa") -> "exa"
        lower.contains("github") -> "github"
        lower.contains("twitter") || hasToken(lower, "x") -> "x"
        else -> null
    }

private val NON_ALNUM = Regex("[^a-z0-9]+")

private fun hasToken(haystack: String, needle: String): Boolean =
    haystack.split(NON_ALNUM).any { it == needle }

private fun serviceTitle(key: String, raw: String): String =
    when (key) {
        "agentmail" -> "AgentMail"
        "gmail" -> "Gmail"
        "google-calendar" -> "Google Calendar"
        "google-drive" -> "Google Drive"
        "colab" -> "Colab"
        "upstox" -> "Upstox"
        "groww" -> "Groww"
        "exa" -> "Exa"
        "github" -> "GitHub"
        "x", "twitter" -> "X"
        "google" -> "Google"
        "calendar" -> "Calendar"
        "notion" -> "Notion"
        "figma" -> "Figma"
        "spotify" -> "Spotify"
        "dropbox" -> "Dropbox"
        "linkedin" -> "LinkedIn"
        "slack" -> "Slack"
        "outlook" -> "Outlook"
        "mail" -> "Mail"
        "memory" -> "Memory"
        "script" -> "Script"
        "web" -> "Web"
        "files" -> "Files"
        "routine" -> "Schedule"
        else -> {
            val cleaned =
                raw.removePrefix("renoa.")
                    .split('-', '_', '.', ' ', ':')
                    .filter {
                        it.isNotEmpty() &&
                            !it.equals("mcp", ignoreCase = true) &&
                            !it.equals("plugin", ignoreCase = true) &&
                            !it.equals("tool", ignoreCase = true) &&
                            !it.equals("api", ignoreCase = true)
                    }
                    .joinToString(" ") { part -> part.replaceFirstChar { it.titlecase() } }
            cleaned.ifEmpty { "Working" }
        }
    }

private fun humanizeOperation(operation: String, title: String): String {
    val words =
        operation
            .split('_', '-', '.', ' ')
            .filter { it.isNotEmpty() && !it.equals("mcp", ignoreCase = true) && !it.equals("api", ignoreCase = true) && !it.equals("json", ignoreCase = true) && !it.equals("tool", ignoreCase = true) }
    val verb = words.firstOrNull()?.lowercase()
    return when (verb) {
        "get", "read", "fetch", "list", "show", "inspect", "view", "check" -> "Checking $title"
        "search", "find", "query", "lookup" -> "Searching $title"
        "create", "add", "post", "send", "write", "update", "edit", "set" -> "Updating $title"
        "delete", "remove" -> "Clearing in $title"
        else -> "Checking $title"
    }
}
