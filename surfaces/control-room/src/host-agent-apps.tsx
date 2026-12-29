import { useEffect, useId, useState } from "react";
import { ArrowClockwise, LinkBreak, WarningCircle } from "@phosphor-icons/react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "@/components/ui/empty";
import { Input } from "@/components/ui/input";
import type { Agent, HostSnapshot } from "./host-contract";
import type { Controls } from "./host-controls";
import {
  appName, fetchAgentApps, mergeAppView, requestAgentAppAuthorization, setAgentAppEnabled, type AgentApp,
} from "./host-agent-apps-client";
import { agentHref, connectionName, displayName, isEarlier } from "./host-presentation";
import { TonePill } from "./host-part-pill";
import { safeHref } from "./host-markdown";

export function AgentAppsSection({ host, agent, controls }: {
  readonly host: HostSnapshot; readonly agent: Agent; readonly controls?: Controls | undefined;
}) {
  const searchId = useId();
  const fallback = host.connections.map((connection): AgentApp => ({
    connection: connection.id,
    name: connectionName(host, connection),
    endpoint: "",
    on: connection.selected_by_agents.includes(agent.id),
  }));
  const [apps, setApps] = useState<AgentApp[]>(() => mergeAppView(fallback));
  const [query, setQuery] = useState("");
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [setup, setSetup] = useState<{ name: string; url: string } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const live = controls !== undefined && controls.available && !controls.preview;

  useEffect(() => {
    if (!live) {
      setLoading(false);
      return;
    }
    const controller = new AbortController();
    let active = true;
    setLoading(true);
    fetchAgentApps(agent.id, fetch, controller.signal)
      .then((next) => { if (active) { setApps(mergeAppView(next)); setError(null); } })
      .catch((failure: unknown) => { if (active) setError(failure instanceof Error ? failure.message : String(failure)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; controller.abort(); setLoading(false); };
  }, [agent.id, live, attempt, controls?.hostId]);

  async function toggle(app: AgentApp, enabled: boolean): Promise<void> {
    if (!live || busy !== null) return;
    setBusy(app.connection);
    setError(null);
    setNotice(null);
    try {
      const next = await setAgentAppEnabled(agent.id, app.connection, enabled);
      setApps(mergeAppView(next));
      setNotice(`${appName(app)} ${enabled ? "enabled" : "disabled"} for ${displayName(agent.name)}.`);
      controls?.refresh();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(null);
    }
  }

  async function reconnect(app: AgentApp): Promise<void> {
    if (!live || busy !== null) return;
    setBusy(app.connection);
    setError(null);
    setNotice(null);
    setSetup(null);
    try {
      const result = await requestAgentAppAuthorization(agent.id, app.connection, fetch, safeHref);
      if (result.kind === "authorized") {
        setNotice(`${appName(app)} is already authorized.`);
        controls?.refresh();
      } else {
        setSetup({ name: appName(app), url: result.url });
      }
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : "Reconnect is not available for this app yet.");
    } finally {
      setBusy(null);
    }
  }

  const term = query.trim().toLocaleLowerCase();
  const visible = apps.filter((app) => `${appName(app)} ${app.connection}`.toLocaleLowerCase().includes(term));
  return <section className="profile-settings-section" aria-labelledby="profile-connections">
    <div>
      <h3 id="profile-connections" tabIndex={-1} className="scroll-mt-20 font-medium">Tools &amp; connections</h3>
      <p className="mt-1 text-muted-foreground">Selected from the shared library</p>
      <Badge variant="secondary" className="mt-3">{apps.filter((app) => app.on).length} selected</Badge>
      <div className="mt-3"><TonePill part="tools">Tools</TonePill></div>
    </div>
    <div className="flex min-w-0 flex-col gap-4">
      <p className="text-sm text-muted-foreground">Changes apply to this agent’s next turn. Turning an app off keeps its sign-in and catalog.</p>
      {host.connections.length > 0 && <div className="flex flex-col gap-2"><label className="sr-only" htmlFor={searchId}>Find a connection</label><Input id={searchId} type="search" placeholder="Find a connection…" value={query} onChange={(event) => setQuery(event.target.value)} /></div>}
      {error && <div className="flex flex-wrap items-center gap-3 rounded-md border border-destructive/40 p-3 text-sm text-destructive" role="alert">
        <WarningCircle size={18} aria-hidden="true" /><span>{error}</span>
        <Button variant="outline" size="sm" onClick={() => { setError(null); setAttempt((value) => value + 1); }}><ArrowClockwise data-icon="inline-start" />Retry</Button>
      </div>}
      {notice && <p role="status" className="text-sm text-muted-foreground">{notice}</p>}
      {setup && <div className="rounded-md border bg-card p-3 text-sm" role="status">
        <strong>Sign in to {setup.name}</strong>
        <p className="mt-1 text-muted-foreground">Open the private sign-in link the Host prepared for this app.</p>
        <Button asChild variant="outline" size="sm" className="mt-3"><a href={setup.url} target="_blank" rel="noreferrer noopener">Open sign-in link</a></Button>
      </div>}
      <div className="flex flex-col">
        {visible.map((app) => {
          const checked = app.on;
          const name = appName(app);
          const peers = host.connections.find((connection) => connection.id === app.connection)?.selected_by_agents
            .filter((id) => id !== agent.id) ?? [];
          const peerAgents = host.agents.filter((item) => peers.includes(item.id) && !isEarlier(item));
          return <div key={app.connection} className="flex items-start gap-3 border-b py-4 first:pt-0 last:border-0">
            <Checkbox className="mt-1" checked={checked} disabled={!live || busy !== null}
              aria-label={`${name}: ${checked ? "selected" : "not selected"}`}
              onCheckedChange={(next) => void toggle(app, next === true)} />
            <details className="min-w-0 flex-1">
              <summary className="text-sm font-medium">
                <span className="break-all">{name}</span>
                <span className="ml-2 text-xs font-normal text-muted-foreground">{apps.length > 0 && app.endpoint === "" ? "Saved selection" : checked ? "Enabled" : "Disabled"}</span>
              </summary>
              <div className="mt-3 flex flex-col gap-3 text-xs text-muted-foreground">
                {peerAgents.length > 0 && <div className="flex flex-wrap items-center gap-2"><span>Also selected by</span>{peerAgents.map((peer) => <Badge asChild key={peer.id} variant="outline"><a href={agentHref(peer.id, "connections")}>{displayName(peer.name)}</a></Badge>)}</div>}
                <p>Connection <code>{app.connection}</code></p>
                <div className="flex flex-wrap items-center gap-2">
                  <Button type="button" size="sm" variant="outline" disabled={!live || busy !== null} onClick={() => void reconnect(app)}><LinkBreak data-icon="inline-start" />Reconnect</Button>
                  {!live && <span>Connect on your live Host to change apps.</span>}
                </div>
              </div>
            </details>
          </div>;
        })}
        {!visible.length && <Empty><EmptyHeader><EmptyTitle>{query ? "No matching connections" : "No connections installed"}</EmptyTitle><EmptyDescription>{query ? "Try another name or connection ID." : "Host connections will appear here when installed."}</EmptyDescription></EmptyHeader></Empty>}
      </div>
      <div className="flex flex-wrap items-center gap-3">
        <Button variant="outline" className="w-fit" asChild><a href="#library">Manage Host connections</a></Button>
        {loading && <span className="text-xs text-muted-foreground" role="status">Refreshing apps…</span>}
      </div>
    </div>
  </section>;
}
