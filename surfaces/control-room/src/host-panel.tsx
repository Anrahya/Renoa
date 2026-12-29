import { PreviewConnectionProvider } from "./agent-work-preview/connection-state";
import { PreviewWorkProvider } from "./agent-work-preview/work-state";
import { workDesignPreview } from "./agent-work-preview/mode";
import { PreviewConfigurationProvider } from "./agent-work-preview/configuration-state";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { useHostArtifacts } from "./use-host-artifacts";
import { ArrowClockwise, SignOut } from "@phosphor-icons/react";
import { useHost } from "./use-host";
import { HostLogin } from "./host-login";
import { HostLoadingState } from "./host-loading";
import { AgentsView } from "./host-agents";
import { ConnectionsView } from "./host-library";
import { WorkView } from "./host-work";
import { SystemView } from "./host-system";
import { HomeView } from "./host-home";
import { HostShell } from "./host-shell";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { liveHostHref } from "./host-entry";
import { hostRoute } from "./host-navigation";
import { timestamp } from "./host-presentation";
import { runHostAutomation } from "./host-automation-actions";
import "./styles/host.css";

const SystemPreview = import.meta.env.DEV ? (await import("./host-design-preview/system")).SystemPreview : null;
const WorkPreview = import.meta.env.DEV ? (await import("./host-design-preview/work")).WorkPreview : null;
const ConnectionsPreview = import.meta.env.DEV ? (await import("./host-design-preview/connections")).ConnectionsPreview : null;

export function HostPanel() {
  const host = useHost();
  return <HostPanelView host={host} />;
}
export function HostPanelView({ host, preview = false, previewLabel = "Example data", previewAction, demo = false }: {
  host: ReturnType<typeof useHost>; preview?: boolean; previewLabel?: string; previewAction?: ReactNode; demo?: boolean;
}) {
  const [hash, setHash] = useState(() => window.location.hash);
  const route = hostRoute(hash);
  const previous = useRef(hash);
  const [logoutError, setLogoutError] = useState<string | null>(null);
  const [automationNotice, setAutomationNotice] = useState<string | null>(null);
  const [automationError, setAutomationError] = useState<string | null>(null);
  const [automationRunning, setAutomationRunning] = useState<string | null>(null);
  const [focusArtifactId, setFocusArtifactId] = useState<string | null>(null);
  const [secretCreateSignal, setSecretCreateSignal] = useState(0);
  const hostArtifacts = useHostArtifacts(host.status === "connected" && !preview);
  const consumeSecretCreateSignal = useCallback(() => setSecretCreateSignal(0), []);
  function openAddNetworkSecret(): void {
    setSecretCreateSignal((value) => value + 1);
    if (window.location.hash.replace(/^#/, "") !== "library/secrets") window.location.hash = "library/secrets";
  }
  function previewHostArtifact(id: string): void {
    setFocusArtifactId(id);
    if (typeof window !== "undefined" && window.location.hash.replace(/^#/, "").split("/")[0] !== "work") {
      window.location.hash = "work";
    }
  }
  useEffect(() => {
    const update = () => setHash(window.location.hash);
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  useEffect(() => {
    if (previous.current === hash) return;
    const before = hostRoute(previous.current); previous.current = hash;
    // Keep section-navigation focus in place; focus the title on page changes.
    if (before.view === route.view && before.agent === route.agent) return;
    const heading = document.querySelector<HTMLElement>("#host-main h1");
    if (heading) { heading.tabIndex = -1; heading.focus({ preventScroll: true }); }
    window.scrollTo({ top: 0 });
  }, [hash, route.agent, route.view]);
  async function runAutomation(automationId: string): Promise<void> {
    if (host.snapshot === null || host.status !== "connected") {
      setAutomationError("The Host is not connected. Retry when it returns.");
      return;
    }
    const name = host.snapshot.automations.find((automation) => automation.id === automationId)?.name ?? "automation";
    setAutomationRunning(name);
    setAutomationNotice(null);
    setAutomationError(null);
    try {
      const result = await runHostAutomation(host.snapshot.host_id, automationId);
      if (result.kind === "started") {
        setAutomationNotice(`Started ${name}.`);
        host.refresh();
      } else {
        setAutomationError(result.message);
      }
    } catch (failure) {
      setAutomationError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setAutomationRunning(null);
    }
  }
  async function logout() {
    try {
      const response = await fetch("/v1/identity/logout", { method: "POST", credentials: "same-origin", cache: "no-store" });
      if (!response.ok) throw new Error("Sign-out did not complete. Please retry when the Host is available.");
      setLogoutError(null); host.lock();
    } catch (error) { setLogoutError(error instanceof Error ? error.message : "Could not sign out."); }
  }
  const signedIn = host.snapshot !== null;
  const controls = { hostId: host.snapshot?.host_id ?? "", refresh: host.refresh, available: host.status === "connected", preview };
  if (host.snapshot && host.status !== "locked" && host.status !== "forbidden") {
    const designPreview = workDesignPreview(preview);
    const page = <>
      {route.view === "home" && <HomeView host={host.snapshot} controls={controls} refreshKey={host.receivedAt} />}
      {route.view === "overview" && (designPreview && SystemPreview ? <SystemPreview host={host.snapshot} /> : <SystemView host={host.snapshot} live={(!preview || demo) && host.status === "connected"} receivedAt={host.receivedAt} refresh={host.refresh} />)}
      {route.view === "work" && (designPreview && WorkPreview
        ? <WorkPreview host={host.snapshot} route={route} />
        : <WorkView host={host.snapshot} controls={controls} artifacts={hostArtifacts}
            focusArtifactId={focusArtifactId} onFocusHandled={() => setFocusArtifactId(null)} />)}
      {route.view === "agents" && <AgentsView host={host.snapshot} route={route} controls={controls} />}
      {route.view === "library" && (designPreview && ConnectionsPreview ? <ConnectionsPreview host={host.snapshot} tab={route.tab ?? "plugins"} /> : <ConnectionsView host={host.snapshot} tab={route.tab ?? "plugins"} controls={controls} openCreateSignal={secretCreateSignal} onCreateSignalConsumed={consumeSecretCreateSignal} />)}
    </>;
    return <PreviewConfigurationProvider key={host.snapshot.host_id}><PreviewWorkProvider><PreviewConnectionProvider><HostShell {...{ route, preview, designPreview }} snapshot={host.snapshot} status={host.status} receivedAt={host.receivedAt} refresh={host.refresh} logout={() => void logout()} onRunAutomation={preview ? undefined : (automationId) => void runAutomation(automationId)} hostArtifacts={hostArtifacts} onPreviewArtifact={preview ? undefined : previewHostArtifact} onAddNetworkSecret={preview || host.status !== "connected" ? undefined : openAddNetworkSecret}>
      {preview && <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/30 px-4 py-2 text-xs text-muted-foreground md:px-6">
        <span>{designPreview ? "Example data · 17 Sep, 11:30 · Changes stay in this tab" : <>{previewLabel}{host.receivedAt && !demo && ` · ${timestamp(host.receivedAt)}`}</>}</span>
        <Button asChild size="xs" variant="ghost"><a href={liveHostHref(import.meta.env.DEV)}>Open live Host</a></Button>
      </div>}
      {automationRunning && <Alert className="mx-4 mt-4 w-auto md:mx-6"><AlertDescription role="status">Starting {automationRunning}…</AlertDescription></Alert>}
      {automationNotice && <Alert className="mx-4 mt-4 w-auto md:mx-6"><AlertDescription role="status">{automationNotice}</AlertDescription></Alert>}
      {automationError && <Alert variant="destructive" className="mx-4 mt-4 w-auto md:mx-6">
        <AlertTitle>Automation run failed</AlertTitle><AlertDescription>{automationError}</AlertDescription>
      </Alert>}
      {(host.error || logoutError) && <Alert variant="destructive" className="mx-4 mt-4 w-auto md:mx-6">
        <AlertTitle>{logoutError ? "Sign-out failed" : "Host update unavailable"}</AlertTitle>
        <AlertDescription>{logoutError ?? host.error}{host.receivedAt && ` Showing records from ${timestamp(host.receivedAt)}.`}</AlertDescription>
        <Button variant="outline" size="sm" className="mt-2 w-fit" onClick={logoutError ? () => void logout() : host.refresh}>{logoutError ? "Retry sign-out" : "Retry now"}</Button>
      </Alert>}
      {page}{preview && previewAction && <div className="px-4 py-4 md:px-8">{previewAction}</div>}
    </HostShell></PreviewConnectionProvider></PreviewWorkProvider></PreviewConfigurationProvider>;
  }
  return <div className="host-app renoa-ui"><a className="host-skip" href="#host-main" onClick={event => {
    event.preventDefault();
    const main = document.getElementById("host-main");
    if (main) { main.tabIndex = -1; main.focus(); }
  }}>Skip to content</a><header className="host-header">
    <a className="host-brand" href="/" aria-label="Renoa home">renoa<span>.</span></a>
    {signedIn && <nav aria-label="Host navigation">{[["home", "Home"], ["agents", "Agents"], ["work", "Work"], ["library", "Connections"], ["overview", "System"]].map(([item, label]) =>
      <a key={item} href={`#${item}`} aria-current={route.view === item ? "page" : undefined}>{label}</a>)}</nav>}
    <div className="host-header-status"><span className={host.status === "connected" && !preview ? "host-online" : "host-secondary"}>
      {preview ? "Read-only preview" : host.status === "connected" ? "Host connected" : host.status === "reconnecting" ? "Reconnecting" : host.status === "connecting" ? "Connecting" : "Private Host"}</span>
      {signedIn && !preview && <><button aria-label="Refresh Host" title="Refresh Host" className="host-icon" onClick={host.refresh}><ArrowClockwise size={18} /></button>
        <button aria-label="Sign out of this browser" title="Sign out of this browser" className="host-icon" onClick={() => void logout()}><SignOut size={18} /></button></>}
    </div></header>
    {preview && <div className="host-banner"><span>{previewLabel}{host.receivedAt && !demo && ` · ${timestamp(host.receivedAt)}`}</span>{previewAction}<a className="host-link" href={liveHostHref(import.meta.env.DEV)}>Open live Host</a></div>}
    {(host.error || logoutError) && host.status !== "forbidden" && <div className="host-banner host-banner-error" role="status">
      <span>{logoutError ?? host.error}{host.receivedAt && ` Showing records from ${timestamp(host.receivedAt)}.`}</span>
      <button className="host-link" onClick={host.refresh}>Retry now</button></div>}
    {host.status === "locked" || host.status === "forbidden" ? <HostLogin refresh={host.refresh} forbidden={host.status === "forbidden"} />
      : <HostLoadingState reconnecting={host.status === "reconnecting"} />}
    {host.snapshot && <footer className="host-footer"><details><summary>Host identity</summary><code>{host.snapshot.host_id}</code></details>
      <span>{demo ? "Example activity" : host.receivedAt && `${preview ? "Snapshot saved" : "Last received"} ${timestamp(host.receivedAt)}`}</span></footer>}
  </div>;
}
