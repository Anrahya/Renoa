package live.renoa.app.library

import live.renoa.app.agents.Problem
import live.renoa.app.agents.RepositoryException
import java.util.UUID

/**
 * In-memory Library store for [live.renoa.app.agents.FakeAgentRepository], enforcing idempotent
 * `operation_id` receipts and optimistic concurrency (`expected_revision`) just like the Host.
 */
internal class FakeLibraryStore(seeds: List<LibraryItem> = demoLibraryBoards()) {
    private val lock = Any()
    private val boards = LinkedHashMap<String, LibraryItem>().apply { seeds.forEach { put(it.slug, it) } }
    private val appliedOps = HashMap<String, LibraryItem>()
    private var nextRev = 10

    fun list(): LibraryPage =
        synchronized(lock) {
            val sorted =
                boards.values
                    .map(LibraryItem::toSummary)
                    .sortedWith(
                        compareBy<LibrarySummary> { it.archived }
                            .thenByDescending { it.pinned }
                            .thenByDescending { it.updatedAtMs }
                            .thenBy { it.slug },
                    )
            LibraryPage(items = sorted, nextCursor = null)
        }

    fun get(slug: String): LibraryItem =
        synchronized(lock) {
            boards[slug] ?: throw RepositoryException(Problem.NotFound, "no board $slug")
        }

    fun patch(slug: String, patch: LibraryPatch): LibraryItem =
        synchronized(lock) {
            appliedOps[patch.operationId]?.let { return it }
            val current = boards[slug] ?: throw RepositoryException(Problem.NotFound, "no board $slug")
            if (patch.expectedRevision != null && patch.expectedRevision != current.revision) {
                throw RepositoryException(Problem.Conflict, "revision mismatch for $slug")
            }
            var blocks = current.blocks
            patch.toggleItem?.let { toggle ->
                blocks =
                    blocks.map { block ->
                        if (block is LibraryBlock.Checklist && block.id == toggle.blockId) {
                            block.copy(items = block.items.map { if (it.id == toggle.itemId) it.copy(checked = toggle.checked) else it })
                        } else {
                            block
                        }
                    }
            }
            patch.addItem?.let { add ->
                val newId = add.item.id.ifBlank { UUID.randomUUID().toString() }
                blocks =
                    blocks.map { block ->
                        if (block is LibraryBlock.Checklist && block.id == add.blockId) {
                            block.copy(items = block.items + add.item.copy(id = newId))
                        } else {
                            block
                        }
                    }
            }
            patch.removeItem?.let { rem ->
                blocks =
                    blocks.map { block ->
                        if (block is LibraryBlock.Checklist && block.id == rem.blockId) {
                            block.copy(items = block.items.filterNot { it.id == rem.itemId })
                        } else {
                            block
                        }
                    }
            }
            patch.clearChecked?.let { blockId ->
                blocks =
                    blocks.map { block ->
                        if (block is LibraryBlock.Checklist && block.id == blockId) {
                            block.copy(items = block.items.filterNot { it.checked })
                        } else {
                            block
                        }
                    }
            }
            val updated =
                current.copy(
                    pinned = patch.pinned ?: current.pinned,
                    archived = patch.archived ?: current.archived,
                    blocks = blocks,
                    revision = "rev-${++nextRev}",
                    updatedBy = UpdatedBy.Owner,
                    updatedAtMs = current.updatedAtMs + 1_000L,
                )
            boards[slug] = updated
            appliedOps[patch.operationId] = updated
            updated
        }

    fun delete(slug: String, delete: LibraryDelete) {
        synchronized(lock) {
            val current = boards[slug] ?: return
            if (delete.expectedRevision != null && delete.expectedRevision != current.revision) {
                throw RepositoryException(Problem.Conflict, "revision mismatch for $slug")
            }
            boards.remove(slug)
        }
    }
}

/** Seeded demo Library boards for tests and previews showcasing every structured visual block. */
fun demoLibraryBoards(): List<LibraryItem> =
    listOf(
        LibraryItem(
            slug = "portfolio-snapshot",
            title = "Portfolio Snapshot",
            subtitle = "Weekly holdings, P&L trend, and rebalance checklist",
            kind = BoardKind.Living,
            pinned = true,
            revision = "rev-1",
            agentId = "renoa",
            updatedBy = UpdatedBy.Agent,
            updatedAtMs = 1_760_000_000_000L,
            blocks =
                listOf(
                    LibraryBlock.Metrics(
                        id = "m1",
                        title = "Overview",
                        items =
                            listOf(
                                MetricCard("Net Value", "₹8.42L", "+2.4% this week", LibraryTone.Success),
                                MetricCard("Cash Buffer", "₹1.15L", "13.6% liquid", LibraryTone.Info),
                            ),
                    ),
                    LibraryBlock.Chart(
                        id = "c1",
                        title = "Equity Curve",
                        chartType = LibraryChartType.Area,
                        x = listOf("Mon", "Tue", "Wed", "Thu", "Fri"),
                        series = listOf(ChartSeries("Portfolio", listOf(8.12, 8.20, 8.18, 8.31, 8.42))),
                    ),
                    LibraryBlock.Checklist(
                        id = "chk1",
                        title = "This week's actions",
                        currency = "INR",
                        items =
                            listOf(
                                ChecklistItem("i1", "Review Nifty Midcap SIP", meta = "Upstox", amount = 15000.0, checked = true),
                                ChecklistItem("i2", "Check gold ETF allocation", meta = "Groww", amount = 10000.0, checked = false),
                            ),
                    ),
                    LibraryBlock.Table(
                        id = "t1",
                        title = "Top Positions",
                        columns = listOf("Asset", "Weight", "Day"),
                        rows =
                            listOf(
                                listOf("Nifty 50 Index", "42%", "+0.8%"),
                                listOf("Midcap 150", "28%", "+1.4%"),
                                listOf("Short Debt", "16%", "+0.1%"),
                            ),
                    ),
                ),
        ),
        LibraryItem(
            slug = "dinner-ideas",
            title = "Dinner Ideas",
            subtitle = "High-fibre weeknight meals from Tifa",
            kind = BoardKind.Brief,
            pinned = false,
            revision = "rev-2",
            agentId = "tifa",
            updatedBy = UpdatedBy.Agent,
            updatedAtMs = 1_759_990_000_000L,
            blocks =
                listOf(
                    LibraryBlock.Entries(
                        id = "e1",
                        title = "Shortlist",
                        items =
                            listOf(
                                LedgerEntry(
                                    id = "le1",
                                    title = "Dal tadka & cucumber koshimbir",
                                    subtitle = "Balanced protein + 14g fibre",
                                    status = LibraryTone.Success,
                                    statusLabel = "Recommended",
                                    fields = listOf(FieldPair("Calories", "480 kcal"), FieldPair("Prep", "25 min")),
                                    date = "Tonight",
                                ),
                            ),
                    ),
                ),
        ),
    )
