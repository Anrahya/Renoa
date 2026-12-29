import { useState } from "react";
import { ArrowRight, CheckCircle, WarningCircle } from "@phosphor-icons/react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import type { Controls } from "./host-controls";
import type { FeedItem } from "./host-owner-feed";
import { agentHref, agentName, timestamp } from "./host-presentation";
import { attentionRecords, canShowAllQuiet, feedGroups } from "./host-home-model";
import { AskCard, NoticeCard } from "./host-needs-you";
import { runAutomationNow } from "./host-automation-actions";
import { useOwnerFeed, type OwnerFeedController } from "./use-owner-feed";
import type { HostSnapshot } from "./host-contract";
import "./styles/host-home.css";

export function HomeView({ host, controls, refreshKey }: {
  readonly host: HostSnapshot;
  readonly controls: Controls;
  readonly refreshKey?: number | null;
}) {
  const feedEnabled = controls.available && !controls.preview;
  const feed = useOwnerFeed({
    hostId: host.host_id,
    enabled: feedEnabled,
    refreshKey: refreshKey ?? null,
  });
  return <HomeContent host={host} controls={controls} feed={feed} feedEnabled={feedEnabled} />;
}

export function HomeContent({ host, controls, feed, feedEnabled }: {
  readonly host: HostSnapshot;
  readonly controls: Controls;
  readonly feed: OwnerFeedController;
  readonly feedEnabled: boolean;
}) {
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const groups = feedGroups(feed.page);
  const records = attentionRecords(host);
  const needs = records.filter((record) => record.state !== "working");
  const active = records.filter((record) => record.state === "working");
  const needsCount = groups.asks.length + groups.problems.length + groups.urgentUpdates.length + needs.length;
  const quiet = canShowAllQuiet({
    feedEnabled, loading: feed.loading, error: feed.error, page: feed.page, needsCount,
  });

  async function retryAutomation(item: FeedItem): Promise<void> {
    setActionError(null);
    setActionNotice(null);
    const result = await runAutomationNow(host.host_id, item.subject_id);
    if (result.kind === "saved") {
      setActionNotice(`Started ${item.title}.`);
      controls.refresh();
      await feed.reload();
      return;
    }
    setActionError(result.message);
  }

  return <main id="host-main" className="host-home">
    <header className="home-heading">
      <div>
        <span className="eyebrow">Home</span>
        <h1>Needs you</h1>
        <p>{feed.page?.today ?? "Here is what is waiting on you across your agents."}</p>
      </div>
      <div className="home-heading-actions">
        {feed.page && feed.page.unread > 0 && <Badge variant="secondary">{feed.page.unread} unseen</Badge>}
        <Button variant="outline" size="sm" disabled={!feed.page || feed.busyId === "seen" || (feed.page?.unread ?? 0) === 0}
          onClick={() => void feed.markSeen()}>
          <CheckCircle data-icon="inline-start" />{feed.busyId === "seen" ? "Marking…" : "Mark all seen"}
        </Button>
      </div>
    </header>

    {actionError && <Alert variant="destructive">
      <AlertTitle>Home needs attention</AlertTitle>
      <AlertDescription>{actionError}</AlertDescription>
      <Button variant="outline" size="sm" className="mt-2 w-fit" onClick={() => setActionError(null)}>Dismiss</Button>
    </Alert>}
    {actionNotice && <Alert><AlertDescription role="status">{actionNotice}</AlertDescription></Alert>}

    {feed.loading && feed.page === null && <section className="home-section" aria-busy="true"><p className="desk-note">Loading what needs you…</p></section>}

    <section className="home-section" aria-labelledby="home-needs-title">
      <div className="desk-section-heading">
        <h2 id="home-needs-title">Needs you <Badge variant="secondary">{needsCount}</Badge></h2>
        <span className="desk-note">Questions and problems waiting for a decision</span>
      </div>
      {groups.asks.map((item) => <AskCard key={item.id} item={item} busy={feed.busyId === item.id}
        onAnswer={(ask, text) => feed.answer(ask, text)} onDismiss={(ask) => feed.dismiss(ask)} />)}
      {groups.urgentUpdates.map((item) => <NoticeCard key={item.id} item={item} busy={feed.busyId === item.id}
        openHref={agentHref(item.agent.id, "activity")}
        onDismiss={(notice) => feed.dismiss(notice)} />)}
      {groups.problems.map((item) => <NoticeCard key={item.id} item={item} busy={feed.busyId === item.id}
        onDismiss={(notice) => feed.dismiss(notice)}
        onRetry={item.action === "retry" ? retryAutomation : undefined} />)}
      {needs.map(({ session, state, label }) => <article className={`home-run home-run-${state}`} key={session.id}>
        <span className={`home-run-pip home-run-pip-${state}`} aria-hidden="true" />
        <div>
          <strong>{agentName(host, session.agent_id)}</strong>
          <p>{label} · Session {session.id.slice(0, 8)}{session.observation === "available" ? ` · ${session.event_count} recorded events` : ` · ${session.reason}`}</p>
        </div>
        <a className="desk-link" href={session.agent_id ? agentHref(session.agent_id, "activity") : "#work"}>Open activity<ArrowRight size={14} aria-hidden="true" /></a>
      </article>)}
      {quiet && <div className="home-clear" role="status">
        <CheckCircle size={20} aria-hidden="true" /><p><strong>All quiet.</strong> Nothing needs you right now.</p>
      </div>}
    </section>

    {groups.updates.length > 0 && <section className="home-section" aria-labelledby="home-away-title">
      <div className="desk-section-heading">
        <h2 id="home-away-title">While you were away</h2>
        <span className="desk-note">Notes agents left for you</span>
      </div>
      {groups.updates.map((item) => <NoticeCard key={item.id} item={item} busy={feed.busyId === item.id}
        onDismiss={(notice) => feed.dismiss(notice)} />)}
    </section>}

    {(active.length > 0 || groups.results.length > 0) && <section className="home-section" aria-labelledby="home-activity-title">
      <div className="desk-section-heading">
        <h2 id="home-activity-title">Active work</h2>
        <span className="desk-note">What your agents are doing and finished recently</span>
      </div>
      {active.map(({ session, label }) => <article className="home-run home-run-working" key={session.id}>
        <span className="home-run-pip home-run-pip-working" aria-hidden="true" />
        <div>
          <strong>{agentName(host, session.agent_id)}</strong>
          <p>{label} · Session {session.id.slice(0, 8)}{session.observation === "available" ? ` · ${session.active_operation?.state.replaceAll("_", " ") ?? "queued"}` : ""}</p>
        </div>
        <a className="desk-link" href={session.agent_id ? agentHref(session.agent_id, "activity") : "#work"}>Open activity<ArrowRight size={14} aria-hidden="true" /></a>
      </article>)}
      {groups.results.map((item) => <article className="home-note" key={item.id}>
        <strong>{item.agent.name}</strong>
        <span>{item.title}{item.body !== "" ? ` — ${item.body}` : ""}</span>
        <time dateTime={new Date(item.at_ms).toISOString()}>{timestamp(item.at_ms)}</time>
      </article>)}
    </section>}

    {!feedEnabled && <div className="home-clear home-unavailable" role="status">
      <WarningCircle size={20} aria-hidden="true" />
      <p><strong>{controls.preview ? "Preview" : "Host disconnected"}.</strong>{controls.preview ? " Feed items are available on your live Host." : " Reconnect to see what needs you."}</p>
    </div>}
    {feed.error && <div className="home-clear home-error" role="alert">
      <WarningCircle size={20} aria-hidden="true" />
      <p><strong>Feed unavailable.</strong> {feed.error}</p>
      <Button variant="outline" size="sm" onClick={() => { feed.clearError(); void feed.reload(); }}>Retry</Button>
    </div>}
  </main>;
}
