import { useMemo, type MouseEvent } from "react";
import type { TaskEvent } from "@renoa/rcp-client/browser";
import { CheckCircle, CircleNotch, WarningCircle } from "@phosphor-icons/react";
import { HostMarkdown } from "./host-markdown";
import type { LiveTaskState } from "./live-activity";
import { executionTimeline, jsonBlock, toolDisplayLabel } from "./task-transcript-model";
import { sharePathFromHref } from "./artifact-model";

export function TaskTranscript({ events, live, onOpenShare }: {
  readonly events: readonly TaskEvent[];
  readonly live: LiveTaskState | undefined;
  readonly onOpenShare?: ((path: string) => void) | undefined;
}) {
  function handleClick(event: MouseEvent<HTMLDivElement>): void {
    if (onOpenShare === undefined) return;
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return;
    const target = event.target;
    if (!(target instanceof Element)) return;
    const anchor = target.closest("a[href]");
    const href = anchor?.getAttribute("href") ?? null;
    if (href === null) return;
    const sharePath = sharePathFromHref(href);
    if (sharePath === null) return;
    event.preventDefault();
    onOpenShare(sharePath);
  }
  const entries = useMemo(() => executionTimeline(events), [events]);
  const draft = live?.draft ?? "";
  const activity = live?.activity ?? null;
  const lastEntry = entries.at(-1);
  const showActivity =
    activity !== null &&
    !(lastEntry?.kind === "assistant" && lastEntry.note &&
      (activity === lastEntry.text || lastEntry.text.startsWith(activity)));
  if (entries.length === 0 && draft === "" && activity === null) {
    return <div className="task-transcript task-transcript-empty"><p>No durable events yet. Send a message to begin.</p></div>;
  }
  return <div className="task-transcript" aria-label="Conversation transcript" onClick={handleClick}>
    {entries.map((entry) => {
      if (entry.kind === "user") return <article key={entry.id} className="transcript-entry transcript-user">
        <span className="transcript-role">You</span>
        <p>{entry.text}</p>
      </article>;
      if (entry.kind === "assistant") {
        if (entry.note) return <p key={entry.id} className="transcript-progress-note" role="note">
          <span className="transcript-role">Progress</span> {entry.text}
        </p>;
        return <article key={entry.id} className="transcript-entry transcript-assistant">
          <span className="transcript-role">Agent</span>
          <HostMarkdown text={entry.text} />
        </article>;
      }
      if (entry.kind === "status") return <p key={entry.id} className={`transcript-status transcript-status-${entry.tone}`}>
        {entry.tone === "success" ? <CheckCircle size={15} aria-hidden="true" /> : entry.tone === "danger" ? <WarningCircle size={15} aria-hidden="true" /> : <CircleNotch size={15} aria-hidden="true" />}
        <strong>{entry.label}</strong><span>{entry.detail}</span>
      </p>;
      return <details key={entry.id} className={`transcript-step ${entry.isError ? "transcript-step-error" : ""}`}>
        <summary>
          {entry.finished ? (entry.isError ? <WarningCircle size={14} aria-hidden="true" /> : <CheckCircle size={14} aria-hidden="true" />) : <CircleNotch size={14} aria-hidden="true" />}
          <span>{toolDisplayLabel(entry.name, entry.activity ?? undefined)}</span>
          <small>{entry.finished ? (entry.isError ? "Failed" : "Finished") : "Working"}</small>
        </summary>
        <div className="transcript-step-body">
          <span className="transcript-step-label">Arguments</span>
          <pre>{jsonBlock(entry.arguments)}</pre>
          {entry.output !== null && <>
            <span className="transcript-step-label">Output</span>
            <pre>{entry.output}</pre>
          </>}
        </div>
      </details>;
    })}
    {(showActivity || draft !== "") && <article className="transcript-entry transcript-assistant transcript-live">
      <span className="transcript-role">Agent · live</span>
      {showActivity && <p className="transcript-live-activity" role="status"><CircleNotch size={14} aria-hidden="true" />{activity}</p>}
      {draft !== "" && <HostMarkdown text={draft} />}
    </article>}
  </div>;
}
