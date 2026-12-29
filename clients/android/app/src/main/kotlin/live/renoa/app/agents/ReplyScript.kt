package live.renoa.app.agents

/** What an agent says back, or that it could not. */
sealed interface Reply {
    data class Words(val text: String) : Reply

    data object Fails : Reply
}

fun interface ReplyScript {
    fun reply(agent: AgentSummary, ownerText: String): Reply

    companion object {
        private val lines =
            listOf(
                "Got it. Let me look into that properly, and I'll come back with something short and useful.",
                "Good question. I'm checking a couple of things first so I don't guess, then I'll tell you what I found.",
                "On it. I'll keep it simple and let you know as soon as there's something worth your time.",
            )

        private val dinner =
            mapOf(
                "Dal and a salad" to "Good pick. Dal and a salad covers the fibre you missed, and it lands around 480 kcal. I'll check in tomorrow morning.",
                "Not sure yet" to "No worries. Something with lentils or greens would balance the day. I'll ask again around nine.",
            )

        /** Ledger always gets stuck, so the stuck badge can be seen. Tifa answers her dinner question. */
        val Demo = ReplyScript { agent, text ->
            when {
                agent.name == "Ledger" -> Reply.Fails
                agent.name == "Tifa" && text in dinner -> Reply.Words(dinner.getValue(text))
                else -> Reply.Words(lines[(agent.name.length + text.length) % lines.size])
            }
        }
    }
}
