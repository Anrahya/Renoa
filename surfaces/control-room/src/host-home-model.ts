import type { HostSnapshot, Session } from "./host-contract";
import type { FeedItem, OwnerFeedPage } from "./host-owner-feed";
import { sessionFailed, sessionNeedsAttention, sessionUnfinished, sessionWaiting } from "./host-presentation";

interface RunRecord {
  readonly session: Session;
  readonly state: "working" | "needs-you" | "failed" | "unavailable";
  readonly label: string;
}

export function feedGroups(page: OwnerFeedPage | null) {
  const open = (page?.items ?? []).filter((item) => !item.done);
  return {
    asks: open.filter((item) => item.kind === "ask"),
    problems: open.filter((item) => item.kind === "problem"),
    urgentUpdates: open.filter((item) => item.kind === "update" && item.urgency === "now"),
    updates: open.filter((item) => item.kind === "update" && item.urgency !== "now"),
    results: open.filter((item) => item.kind === "result" || item.kind === "ability"),
  };
}

export function attentionRecords(host: HostSnapshot): readonly RunRecord[] {
  const records: RunRecord[] = [];
  for (const session of host.sessions) {
    if (sessionNeedsAttention(session)) {
      const state = sessionFailed(session) ? "failed" : sessionWaiting(session) ? "needs-you" : "unavailable";
      records.push({ session, state, label: state === "failed" ? "Failed" : "Needs you" });
    } else if (sessionUnfinished(session)) {
      records.push({ session, state: "working", label: "Working" });
    }
  }
  return records;
}

export function canShowAllQuiet(options: {
  readonly feedEnabled: boolean;
  readonly loading: boolean;
  readonly error: string | null;
  readonly page: OwnerFeedPage | null;
  readonly needsCount: number;
}): boolean {
  return options.feedEnabled && !options.loading && options.error === null &&
    options.page !== null && options.needsCount === 0;
}

export function urgencyLabel(urgency: FeedItem["urgency"]): string {
  if (urgency === "now") return "Now";
  if (urgency === "soon") return "Soon";
  return "Whenever";
}
