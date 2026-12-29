import type { Agent, HostSnapshot } from "./host-contract";
import { agentPresence, displayName } from "./host-presentation";

/** Shared live-status pip used in the sidebar roster, directory rows, and agent headers. */
export function AgentPresence({ host, agent, showLabel = false }: {
  readonly host: HostSnapshot; readonly agent: Agent; readonly showLabel?: boolean;
}) {
  const presence = agentPresence(host, agent);
  return <span
    className={`agent-presence agent-presence-${presence.state}`}
    data-state={presence.state}
    title={presence.label}
    aria-label={`${displayName(agent.name)}: ${presence.label}`}
  >
    <span className="agent-presence-pip" aria-hidden="true" />
    {showLabel && <span className="agent-presence-label">{presence.label}</span>}
  </span>;
}
