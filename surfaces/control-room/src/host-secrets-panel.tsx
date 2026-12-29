import { useEffect, useRef, useState } from "react";
import { ArrowClockwise, Key, MagnifyingGlass, Plus } from "@phosphor-icons/react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/components/ui/input-group";
import type { Controls } from "./host-controls";
import { timestamp } from "./host-presentation";
import {
  deleteNetworkSecret, fetchNetworkSecrets, type NetworkSecretAuthFormat, type NetworkSecretMeta,
} from "./host-secrets-client";
import { AddNetworkSecretModal } from "./host-secret-modal";

export function authFormatLabel(format: NetworkSecretAuthFormat): string {
  if (format.kind === "bearer") return "Bearer";
  if (format.kind === "basic") return "Basic";
  if (format.kind === "header") return `Header: ${format.header_name}`;
  return `Query: ${format.query_param}`;
}

/**
 * Owns the generation and abort signal for one panel's list reads. Any mutation or newer
 * read invalidates earlier answers so a slow GET can never overwrite fresher state.
 */
export class SecretsListGate {
  private generation = 0;
  private controller: AbortController | null = null;

  begin(): { readonly generation: number; readonly signal: AbortSignal } {
    this.cancel();
    const controller = new AbortController();
    this.controller = controller;
    const generation = this.generation;
    return { generation, signal: controller.signal };
  }

  cancel(): void {
    this.controller?.abort();
    this.controller = null;
    this.generation += 1;
  }

  isCurrent(request: { readonly generation: number; readonly signal: AbortSignal }): boolean {
    return request.generation === this.generation && !request.signal.aborted;
  }
}

export function mergeCreatedSecret(
  current: readonly NetworkSecretMeta[] | null,
  created: NetworkSecretMeta,
): NetworkSecretMeta[] {
  if (current === null) return [created];
  let replaced = false;
  const merged = current.map((candidate) => {
    if (candidate.id !== created.id) return candidate;
    replaced = true;
    return created;
  });
  return replaced ? merged : [...merged, created];
}

/** Consumes a pending parent create request once; a remount sees the cleared signal. */
export function consumeOpenCreateSignal(
  signal: number | undefined,
  live: boolean,
  consume: (() => void) | undefined,
): boolean {
  if (!live || typeof signal !== "number" || signal <= 0) return false;
  consume?.();
  return true;
}

export function NetworkSecretsPanel({ controls, openCreateSignal, onCreateSignalConsumed }: {
  readonly controls: Controls;
  readonly openCreateSignal?: number | undefined;
  readonly onCreateSignalConsumed?: (() => void) | undefined;
}) {
  const [secrets, setSecrets] = useState<NetworkSecretMeta[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [modalOpen, setModalOpen] = useState(false);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [gate] = useState(() => new SecretsListGate());
  const loadedHostId = useRef<string | null>(null);
  const live = controls.available && !controls.preview;

  useEffect(() => {
    if (!live) {
      gate.cancel();
      loadedHostId.current = null;
      setSecrets(null);
      setError(null);
      return undefined;
    }
    if (loadedHostId.current !== controls.hostId) {
      loadedHostId.current = controls.hostId;
      setSecrets(null);
    }
    const request = gate.begin();
    setError(null);
    fetchNetworkSecrets(fetch, request.signal)
      .then((list) => {
        if (!gate.isCurrent(request)) return;
        setSecrets(list);
      })
      .catch((failure: unknown) => {
        if (!gate.isCurrent(request)) return;
        setError(failure instanceof Error ? failure.message : String(failure));
      });
    return () => {
      if (gate.isCurrent(request)) gate.cancel();
    };
  }, [live, controls.hostId, attempt, gate]);

  useEffect(() => {
    if (!consumeOpenCreateSignal(openCreateSignal, live, onCreateSignalConsumed)) return;
    setModalOpen(true);
  }, [openCreateSignal, live, onCreateSignalConsumed]);

  const term = query.trim().toLocaleLowerCase();
  const filtered = (secrets ?? []).filter((secret) =>
    `${secret.name} ${secret.placeholder_env_var} ${secret.allowed_hosts.join(" ")}`.toLocaleLowerCase().includes(term));

  async function remove(secret: NetworkSecretMeta): Promise<void> {
    if (busyId !== null) return;
    setBusyId(secret.id);
    setError(null);
    setNotice(null);
    try {
      const result = await deleteNetworkSecret(secret.id);
      gate.cancel();
      setSecrets((current) => current?.filter((candidate) => candidate.id !== secret.id) ?? null);
      setConfirming(null);
      setNotice(result.deleted ? `Removed ${secret.name}.` : `${secret.name} was already removed.`);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusyId(null);
    }
  }

  const addDisabled = !live || secrets === null;
  const addTitle = !live
    ? (controls.preview ? "Available on your live Host" : "Host disconnected")
    : secrets === null ? "Loading network secrets…" : undefined;
  const addButton = <Button size="sm" disabled={addDisabled}
    title={addTitle}
    onClick={() => setModalOpen(true)}><Plus data-icon="inline-start" />Add secret</Button>;

  return <div className="flex flex-col gap-4">
    <div className="library-explainer">
      <Key size={20} />
      <p>
        <strong>Network secrets stay write-only</strong>
        <span>Each secret gets a fake placeholder environment variable. The Host’s proxy swaps in the real value only on requests to its allowed hosts.</span>
      </p>
    </div>

    {controls.preview && <div className="rounded-lg border bg-muted/30 px-3 py-2 text-sm text-muted-foreground" role="status">
      Preview · Network secrets are read-only here. Open your live Host to add or remove secrets.
    </div>}
    {!controls.preview && !controls.available && <div className="rounded-lg border bg-muted/30 px-3 py-2 text-sm text-muted-foreground" role="status">
      Host disconnected · Reconnect to manage network secrets.
    </div>}

    <div className="desk-toolbar">
      <div className="desk-section-heading">
        <h2>Secrets <Badge variant="secondary">{filtered.length}</Badge></h2>
        <span className="desk-note">{secrets === null ? "Not loaded" : `${secrets.length} ${secrets.length === 1 ? "secret" : "secrets"} saved`}</span>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <div className="desk-search">
          <InputGroup>
            <InputGroupAddon><MagnifyingGlass /></InputGroupAddon>
            <InputGroupInput type="search" aria-label="Search secrets" placeholder="Find a secret, variable, or host…"
              value={query} onChange={(event) => setQuery(event.target.value)} disabled={!live || secrets === null} />
          </InputGroup>
        </div>
        {addButton}
      </div>
    </div>

    {notice && <Alert><AlertDescription role="status">{notice}</AlertDescription></Alert>}
    {error && <Alert variant="destructive">
      <AlertDescription role="alert">{error}</AlertDescription>
      <Button variant="outline" size="sm" className="mt-2 w-fit" onClick={() => { setError(null); setAttempt((value) => value + 1); }}>
        <ArrowClockwise data-icon="inline-start" />Retry
      </Button>
    </Alert>}

    {live && secrets === null && error === null && <div className="flex items-center gap-2 rounded-xl border bg-muted/20 px-4 py-6 text-sm text-muted-foreground" role="status">
      <ArrowClockwise className="animate-spin" size={16} aria-hidden="true" />Loading network secrets…
    </div>}

    {live && secrets !== null && filtered.length === 0 && <div className="flex flex-col items-start gap-3 rounded-xl border bg-card p-5">
      <div>
        <h3 className="font-medium">{term === "" ? "No network secrets yet" : "No matching secrets"}</h3>
        <p className="mt-1 text-sm text-muted-foreground">
          {term === ""
            ? "Add a secret to give your environment a fake placeholder value under its name. The proxy swaps in the real secret only on requests to its allowed hosts."
            : "Try another name, placeholder variable, or allowed host."}
        </p>
      </div>
      {term === "" ? addButton : <Button size="sm" variant="outline" onClick={() => setQuery("")}>Clear search</Button>}
    </div>}

    {live && filtered.length > 0 && <div className="flex flex-col gap-3">
      {filtered.map((secret) => <article key={secret.id} data-secret-id={secret.id} className="rounded-xl border bg-card p-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0">
            <h3 className="font-medium">{secret.name}</h3>
            <div className="mt-1 flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
              <code className="rounded-md border bg-muted/40 px-1.5 py-0.5 font-mono">{secret.placeholder_env_var}</code>
              <Badge variant="outline">{authFormatLabel(secret.auth_format)}</Badge>
              <time dateTime={new Date(secret.created_at_ms).toISOString()}>Created {timestamp(secret.created_at_ms)}</time>
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {confirming === secret.id
              ? <>
                <Button size="sm" variant="outline" disabled={busyId !== null} onClick={() => setConfirming(null)}>Cancel</Button>
                <Button size="sm" variant="destructive" disabled={busyId !== null} onClick={() => void remove(secret)}>
                  {busyId === secret.id ? "Removing…" : "Confirm remove"}
                </Button>
              </>
              : <Button size="sm" variant="outline" disabled={busyId !== null} onClick={() => setConfirming(secret.id)}>Remove</Button>}
          </div>
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-2" aria-label={`Allowed hosts for ${secret.name}`}>
          <span className="text-xs text-muted-foreground">Allowed hosts</span>
          {secret.allowed_hosts.map((host) => <span key={host} className="rounded-full border bg-muted/30 px-2 py-0.5 font-mono text-xs">{host}</span>)}
        </div>
      </article>)}
    </div>}

    {!live && secrets === null && <p className="desk-note">{controls.preview ? "Secrets are managed on your live Host." : "Reconnect to list your network secrets."}</p>}

    <AddNetworkSecretModal open={modalOpen} controls={controls}
      onClose={() => setModalOpen(false)}
      onCreated={(created) => {
        gate.cancel();
        setSecrets((current) => mergeCreatedSecret(current, created));
        setNotice(`Saved ${created.name}.`);
        controls.refresh();
      }} />
  </div>;
}
