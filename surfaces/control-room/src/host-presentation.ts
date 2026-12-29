import type { Agent, Connection, HostSnapshot, Automation, Session } from "./host-contract";

export const isEarlier = (agent: Agent) => agent.name.startsWith("renoa.");
export const displayName = (name: string) => name.startsWith("renoa.") ? "Earlier agent record" : name;
export function agentName(host: HostSnapshot, id: string | null): string {
  const agent = host.agents.find(a => a.id === id);
  return agent ? displayName(agent.name) : "Unassigned session";
}
export function timestamp(value: number): string {
  return new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(value);
}
export function scheduleText(automation: Automation): string {
  const s = automation.schedule;
  if (s.kind === "once") return `Once · ${timestamp(Date.parse(s.at))}`;
  if (s.kind === "interval") {
    const cadence = s.every_seconds % 60 === 0 ? `Every ${s.every_seconds / 60}m` : `Every ${s.every_seconds}s`;
    return s.until ? `${cadence} · until ${timestamp(Date.parse(s.until))}` : cadence;
  }
  return `Cron ${s.expression} · ${s.timezone}`;
}
export type PresenceState = "needs-you" | "failed" | "working" | "scheduled" | "quiet";

export function sessionFailed(session: Session): boolean {
  if (session.observation !== "available") return false;
  const operation = session.active_operation ?? session.latest_operation;
  return operation?.state === "failed" || operation?.state === "outcome_unknown";
}

export function sessionWaiting(session: Session): boolean {
  if (session.observation !== "available") return false;
  const operation = session.active_operation ?? session.latest_operation;
  return operation?.state === "waiting";
}

export function sessionNeedsAttention(session: Session): boolean {
  if (session.observation === "unavailable") return true;
  return sessionFailed(session) || sessionWaiting(session);
}

export function sessionUnfinished(session: Session): boolean {
  return session.observation === "available" && (!!session.active_operation || session.queued_operations > 0);
}

export function attentionWord(state: PresenceState): string {
  switch (state) {
    case "needs-you": return "Needs you";
    case "failed": return "Failed";
    case "working": return "Working";
    case "scheduled": return "Scheduled";
    case "quiet": return "Quiet";
  }
}

export function agentPresence(host: HostSnapshot, agent: Agent): { state: PresenceState; label: string } {
  const sessions = host.sessions.filter(s => s.agent_id === agent.id);
  const failed = sessions.filter(sessionFailed).length;
  const waiting = sessions.filter(session => sessionWaiting(session) || session.observation === "unavailable").length;
  const unfinished = sessions.filter(sessionUnfinished).length + host.automations.filter(r => r.agent_id === agent.id).reduce((count, r) => count + r.pending_runs, 0);
  const next = host.automations.filter(r => r.agent_id === agent.id && r.enabled).sort((a, b) => a.next_due_ms - b.next_due_ms)[0];
  const state: PresenceState = failed ? "failed" : waiting ? "needs-you" : unfinished ? "working" : next ? "scheduled" : "quiet";
  return { state, label: attentionWord(state) };
}

export function agentActivity(host: HostSnapshot, agent: Agent) {
  const presence = agentPresence(host, agent);
  const tone = presence.state === "failed" || presence.state === "needs-you"
    ? "attention"
    : presence.state === "working" ? "pending" : presence.state === "scheduled" ? "scheduled" : "quiet";
  return { tone, label: presence.label };
}
export function connectionName(host: HostSnapshot, connection: Connection): string {
  if (connection.name && connection.name.trim() !== "") return connection.name;
  // IDs from plugins/manager/identity.rs carry 24 digest characters. Only
  // label a unique match; the full connection identity remains in its detail.
  const match = /^plugin\.([a-f0-9]{24})\.[a-f0-9]{24}\./.exec(connection.id);
  if (!match?.[1]) return connection.id;
  const packages = host.plugins.filter(p => p.digest.startsWith(match[1]!));
  return packages.length === 1 ? packages[0]!.name : connection.id;
}
export const agentHref = (id: string, section = "overview") => `#agent/${encodeURIComponent(id)}/${section}`;
