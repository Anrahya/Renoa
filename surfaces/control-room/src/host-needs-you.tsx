import { useState, type FormEvent } from "react";
import { ArrowRight, Check, PaperPlaneTilt, X } from "@phosphor-icons/react";
import { Button } from "@/components/ui/button";
import type { FeedItem } from "./host-owner-feed";
import { urgencyLabel } from "./host-home-model";
import { portraitForAgent } from "./host-identity";

export function AskCard({ item, busy, onAnswer, onDismiss }: {
  readonly item: FeedItem;
  readonly busy: boolean;
  readonly onAnswer: (item: FeedItem, text: string) => Promise<unknown>;
  readonly onDismiss?: ((item: FeedItem) => Promise<unknown>) | undefined;
}) {
  const [reply, setReply] = useState("");
  const [localBusy, setLocalBusy] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const disabled = busy || localBusy;
  async function send(text: string): Promise<void> {
    const value = text.trim();
    if (value === "" || disabled) return;
    setLocalBusy(true);
    setLocalError(null);
    try {
      await onAnswer(item, value);
      setReply("");
    } catch (failure) {
      setLocalError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setLocalBusy(false);
    }
  }
  function submit(event: FormEvent): void {
    event.preventDefault();
    void send(reply);
  }
  return <article className="needs-card needs-card-ask" data-ask-id={item.id} data-subject-id={item.subject_id}>
    <header className="needs-card-head">
      <img className="needs-card-avatar" src={portraitForAgent(item.agent.id, item.agent.name)} alt="" />
      <div className="needs-card-byline">
        <strong>{item.agent.name}</strong>
        <span>{item.title}</span>
      </div>
      <span className={`needs-urgency feels-${item.urgency}`}>{urgencyLabel(item.urgency)}</span>
      {onDismiss && <button type="button" className="needs-dismiss" aria-label={`Dismiss: ${item.title}`} disabled={disabled} onClick={() => void onDismiss(item)}><X size={16} aria-hidden="true" /></button>}
    </header>
    {item.body !== "" && <p className="needs-card-body">{item.body}</p>}
    {item.choices && item.choices.length > 0 && <div className="needs-choices" role="group" aria-label={`Answer ${item.title}`}>
      {item.choices.map((choice) => <button key={choice} type="button" className="needs-choice" disabled={disabled} onClick={() => void send(choice)}>
        <Check size={14} aria-hidden="true" />{choice}
      </button>)}
    </div>}
    <form className="needs-reply" onSubmit={submit}>
      <label className="sr-only" htmlFor={`reply-${item.id}`}>Reply to {item.agent.name}</label>
      <input id={`reply-${item.id}`} value={reply} disabled={disabled} placeholder="Write a reply…" onChange={(event) => setReply(event.target.value)} />
      <Button type="submit" size="sm" disabled={disabled || reply.trim() === ""}><PaperPlaneTilt data-icon="inline-start" />{localBusy ? "Sending…" : "Reply"}</Button>
    </form>
    {localError && <p className="needs-card-error" role="alert">{localError}</p>}
  </article>;
}

export function NoticeCard({ item, busy, onDismiss, onRetry, openHref }: {
  readonly item: FeedItem;
  readonly busy: boolean;
  readonly onDismiss: (item: FeedItem) => Promise<unknown>;
  readonly onRetry?: ((item: FeedItem) => Promise<unknown>) | undefined;
  readonly openHref?: string | undefined;
}) {
  const [localError, setLocalError] = useState<string | null>(null);
  const [retrying, setRetrying] = useState(false);
  async function run(action: () => Promise<unknown>): Promise<void> {
    setLocalError(null);
    try { await action(); } catch (failure) {
      setLocalError(failure instanceof Error ? failure.message : String(failure));
    }
  }
  return <article className={`needs-card needs-card-${item.kind}`} data-feed-id={item.id}>
    <header className="needs-card-head">
      <span className={`needs-kind-dot needs-kind-${item.kind}`} aria-hidden="true" />
      <div className="needs-card-byline">
        <strong>{item.agent.name}</strong>
        <span>{item.title}</span>
      </div>
      <span className={`needs-urgency feels-${item.urgency}`}>{urgencyLabel(item.urgency)}</span>
      <button type="button" className="needs-dismiss" aria-label={`Dismiss: ${item.title}`} disabled={busy} onClick={() => void run(() => onDismiss(item))}><X size={16} aria-hidden="true" /></button>
    </header>
    {item.body !== "" && <p className="needs-card-body">{item.body}</p>}
    {openHref && <a className="desk-link w-fit" href={openHref}>Open agent<ArrowRight size={14} aria-hidden="true" /></a>}
    {item.kind === "problem" && item.action === "retry" && onRetry && <Button size="sm" variant="outline" className="w-fit" disabled={busy || retrying} onClick={() => {
      setRetrying(true);
      void run(() => onRetry(item)).finally(() => setRetrying(false));
    }}><ArrowRight data-icon="inline-start" />{retrying ? "Starting…" : "Run now"}</Button>}
    {localError && <p className="needs-card-error" role="alert">{localError}</p>}
  </article>;
}
