package live.renoa.app.chat

import androidx.compose.runtime.Composable
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.remember
import com.mikepenz.markdown.compose.components.CurrentComponentsBridge
import com.mikepenz.markdown.compose.components.MarkdownComponents
import com.mikepenz.markdown.compose.components.markdownComponents
import live.renoa.app.visuals.StreamingVisualPill
import live.renoa.app.visuals.VisualBlockView
import live.renoa.app.visuals.isDiagramFence
import live.renoa.app.visuals.isVisualJsonFence
import live.renoa.app.visuals.parseVisualJson
import org.intellij.markdown.MarkdownTokenTypes
import org.intellij.markdown.ast.ASTNode
import org.intellij.markdown.ast.findChildOfType
import org.intellij.markdown.ast.getTextInNode

/** A fenced code block extracted from Markdown: its [language], [source], and whether its closing fence arrived. */
internal class CodeFence(val language: String, val source: String, val closed: Boolean)

/** A fence whose language is `mermaid`/`diagram`/`pele`: its [source] and whether its closing fence arrived. */
internal class MermaidFence(val source: String, val closed: Boolean)

private fun extractFence(content: String, node: ASTNode): CodeFence? {
    val language = node.findChildOfType(MarkdownTokenTypes.FENCE_LANG)?.getTextInNode(content)?.trim()?.split(Regex("\\s+"))?.first() ?: return null
    val parts = node.children
    val end = parts.indexOfFirst { it.type == MarkdownTokenTypes.CODE_FENCE_END }
    val body = parts.subList(0, if (end < 0) parts.size else end).dropWhile { it.type != MarkdownTokenTypes.EOL }.drop(1)
    val source = if (body.isEmpty()) "" else content.substring(body.first().startOffset, body.last().endOffset).replaceIndent()
    return CodeFence(language, source, closed = end >= 0)
}

/** The diagram in the code fence [node] of [content], or null when the fence holds anything else. */
internal fun mermaidFence(content: String, node: ASTNode): MermaidFence? {
    val fence = extractFence(content, node) ?: return null
    if (!isDiagramFence(fence.language)) return null
    return MermaidFence(fence.source, closed = fence.closed)
}

/**
 * A reply's diagrams, one for each fence, told apart by where the fence starts. A diagram is movable
 * content, so it keeps its view, already drawn, as the reply around it changes shape: from the
 * part of an arriving reply still being parsed to the settled part, and from the arriving reply to
 * the finished message. Main thread only.
 */
class ReplyDiagrams {
    private val diagrams = HashMap<Int, @Composable (String, @Composable () -> Unit) -> Unit>()

    @Composable
    internal fun Show(at: Int, source: String, fallback: @Composable () -> Unit) =
        diagrams.getOrPut(at) { movableContentOf { source: String, fallback: @Composable () -> Unit -> Diagram(source, fallback) } }(source, fallback)
}

/**
 * The markdown components for a reply: renders native `renoa-visual` / `visual` cards (metrics,
 * charts, controls, tables, checklists) and Pele/Mermaid `diagram` / `mermaid` / `pele` fences cleanly inline,
 * falling back to ordinary code blocks on malformed input and showing calm placeholders while streaming.
 */
internal fun replyComponents(diagrams: ReplyDiagrams, arriving: Boolean): MarkdownComponents =
    markdownComponents(
        codeFence = { model ->
            val fence = extractFence(model.content, model.node)
            when {
                fence == null -> CurrentComponentsBridge.codeFence(model)
                isVisualJsonFence(fence.language) -> {
                    if (arriving && !fence.closed) {
                        StreamingVisualPill("Rendering visual…")
                    } else {
                        val block = remember(fence.source) { parseVisualJson(fence.source) }
                        if (block != null) {
                            VisualBlockView(block) { CurrentComponentsBridge.codeFence(model) }
                        } else {
                            CurrentComponentsBridge.codeFence(model)
                        }
                    }
                }
                isDiagramFence(fence.language) -> {
                    if (arriving && !fence.closed) {
                        DiagramPlaceholder()
                    } else {
                        diagrams.Show(model.node.startOffset, fence.source) { CurrentComponentsBridge.codeFence(model) }
                    }
                }
                else -> CurrentComponentsBridge.codeFence(model)
            }
        },
    )
