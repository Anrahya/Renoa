package live.renoa.app.nav

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue

/** Every screen the app has. */
sealed interface Route {
    data object SignIn : Route

    data object SignUp : Route

    data object Home : Route

    data class Chat(val agentId: String) : Route

    data class LibraryBoard(val slug: String) : Route

    data class Edit(val agentId: String) : Route

    data object Create : Route

    /** Whether this screen rises as a modal sheet over the push stack rather than pushing onto it. */
    val isModal: Boolean get() = this is Create || this is Edit

    /** A string that [parse] turns back into this route, so the stack survives the process being recreated. */
    fun encode(): String =
        when (this) {
            SignIn -> "signin"
            SignUp -> "signup"
            Home -> "home"
            is Chat -> "chat/$agentId"
            is LibraryBoard -> "library/$slug"
            is Edit -> "edit/$agentId"
            Create -> "create"
        }

    companion object {
        fun parse(text: String): Route =
            when {
                text == "signin" -> SignIn
                text == "signup" -> SignUp
                text == "home" -> Home
                text == "create" -> Create
                text.startsWith("chat/") -> Chat(text.removePrefix("chat/"))
                text.startsWith("library/") -> LibraryBoard(text.removePrefix("library/"))
                text.startsWith("edit/") -> Edit(text.removePrefix("edit/"))
                else -> throw IllegalArgumentException("not a route: \"$text\"")
            }
    }
}

/** One screen on the back stack. [id] is never reused, so two visits to the same route are two entries. */
data class Entry(val id: Int, val route: Route)

/** The back stack. The bottom entry is where back leaves the app. */
class Navigator private constructor(entries: List<Entry>, private var nextId: Int) {
    var entries: List<Entry> by mutableStateOf(entries)
        private set

    val stack: List<Route> get() = entries.map { it.route }

    val topEntry: Entry get() = entries.last()

    val top: Route get() = topEntry.route

    fun push(route: Route) {
        entries = entries + Entry(nextId++, route)
    }

    /** Starts over with [route] alone, so back cannot return to what came before. */
    fun resetTo(route: Route) {
        entries = listOf(Entry(nextId++, route))
    }

    /**
     * Opens the chat with [agentId] over whatever is shown, as a tapped notice asks, so back returns
     * there. An open sheet closes first, so back never brings it up again. One already on top stays as
     * it is; before Home is reached, as on sign-in, nothing opens.
     */
    fun openChat(agentId: String) {
        if (entries.none { it.route == Route.Home }) return
        val screens = entries.filterNot { it.route.isModal }
        entries = if (screens.last().route == Route.Chat(agentId)) screens else screens + Entry(nextId++, Route.Chat(agentId))
    }

    /** Closes [entry] if it is still on top; a second close of the same screen, as a sheet slides away, does nothing. */
    fun close(entry: Entry) {
        if (entries.size > 1 && topEntry.id == entry.id) entries = entries.dropLast(1)
    }

    /** Swaps [entry] for [route] if it is still on top, so back skips it. */
    fun replace(entry: Entry, route: Route) {
        if (topEntry.id == entry.id) entries = entries.dropLast(1) + Entry(nextId++, route)
    }

    /** Goes back one screen. Returns false at the bottom, where the system should take over. */
    fun pop(): Boolean {
        if (entries.size <= 1) return false
        entries = entries.dropLast(1)
        return true
    }

    companion object {
        fun starting(at: Route) = Navigator(listOf(Entry(0, at)), 1)

        /** The first item is the next entry id, so a restored stack never reuses the id of a screen that was popped. */
        val Saver: Saver<Navigator, List<String>> =
            Saver(
                save = { nav -> listOf(nav.nextId.toString()) + nav.entries.map { "${it.id} ${it.route.encode()}" } },
                restore = { saved ->
                    val entries =
                        saved.drop(1).map { line ->
                            val (id, route) = line.split(' ', limit = 2)
                            Entry(id.toInt(), Route.parse(route))
                        }
                    Navigator(entries, saved.first().toInt())
                },
            )
    }
}

@Composable
fun rememberNavigator(start: Route): Navigator = rememberSaveable(saver = Navigator.Saver) { Navigator.starting(start) }
