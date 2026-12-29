import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { NativeSelect } from "@/components/ui/native-select";
import type { Controls } from "./host-controls";
import {
  createNetworkSecret, parseEnvLine, validateNetworkSecretDraft,
  type NetworkSecretAuthFormat, type NetworkSecretMeta,
} from "./host-secrets-client";

export type SecretAuthKind = "bearer" | "header" | "basic" | "query";

export function secretModalCanDismiss(busy: boolean): boolean {
  return !busy;
}

export interface SecretDraft {
  readonly name: string;
  readonly secret_value: string;
  readonly allowed_hosts: string;
  readonly auth_kind: SecretAuthKind;
  readonly header_name: string;
  readonly query_param: string;
  readonly placeholder_env_var: string;
}

export const EMPTY_SECRET_DRAFT: SecretDraft = {
  name: "", secret_value: "", allowed_hosts: "", auth_kind: "bearer",
  header_name: "", query_param: "", placeholder_env_var: "",
};

export function authFormatFor(kind: SecretAuthKind, headerName: string, queryParam: string): NetworkSecretAuthFormat {
  if (kind === "header") return { kind: "header", header_name: headerName };
  if (kind === "query") return { kind: "query", query_param: queryParam };
  return { kind };
}

export function AddNetworkSecretModal({ open, controls, onClose, onCreated }: {
  readonly open: boolean;
  readonly controls: Controls;
  readonly onClose: () => void;
  readonly onCreated?: ((secret: NetworkSecretMeta) => void) | undefined;
}) {
  const [draft, setDraft] = useState<SecretDraft>(EMPTY_SECRET_DRAFT);
  const [envOpen, setEnvOpen] = useState(false);
  const [envPaste, setEnvPaste] = useState("");
  const [operationId, setOperationId] = useState(() => crypto.randomUUID());
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const previousOpen = useRef(false);
  const generation = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const live = controls.available && !controls.preview;

  const wipe = useCallback(() => {
    generation.current += 1;
    abortRef.current?.abort();
    abortRef.current = null;
    setDraft(EMPTY_SECRET_DRAFT);
    setEnvPaste("");
    setEnvOpen(false);
    setError(null);
    setFailed(false);
    setBusy(false);
    setOperationId(crypto.randomUUID());
  }, []);

  const close = useCallback(() => {
    if (!secretModalCanDismiss(busy)) return;
    wipe();
    onClose();
  }, [busy, onClose, wipe]);

  useEffect(() => () => {
    generation.current += 1;
    abortRef.current?.abort();
    abortRef.current = null;
  }, []);

  useEffect(() => {
    if (open && !previousOpen.current) {
      wipe();
    } else if (!open && previousOpen.current) {
      wipe();
    }
    previousOpen.current = open;
  }, [open, wipe]);

  useEffect(() => {
    if (!open) return undefined;
    const listener = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      if (!secretModalCanDismiss(busy)) return;
      close();
    };
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, [open, busy, close]);

  function edited(patch: Partial<SecretDraft>): void {
    if (failed) {
      setOperationId(crypto.randomUUID());
      setFailed(false);
    }
    setDraft((current) => ({ ...current, ...patch }));
  }

  function applyEnvLine(raw: string): void {
    setEnvPaste("");
    try {
      const parsed = parseEnvLine(raw);
      if (failed) {
        setOperationId(crypto.randomUUID());
        setFailed(false);
      }
      setDraft((current) => ({
        ...current,
        placeholder_env_var: parsed.placeholder_env_var,
        secret_value: parsed.secret_value,
        name: current.name.trim() === "" ? parsed.name : current.name,
      }));
      setError(null);
      setEnvOpen(false);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : "Paste a single KEY=VALUE line.");
    }
  }

  async function save(event: FormEvent): Promise<void> {
    event.preventDefault();
    if (busy || !live) return;
    setError(null);
    let validated: ReturnType<typeof validateNetworkSecretDraft>;
    try {
      validated = validateNetworkSecretDraft({
        name: draft.name,
        secret_value: draft.secret_value,
        allowed_hosts: draft.allowed_hosts,
        auth_format: authFormatFor(draft.auth_kind, draft.header_name, draft.query_param),
        placeholder_env_var: draft.placeholder_env_var,
      });
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
      return;
    }
    const requestGeneration = generation.current;
    const controller = new AbortController();
    abortRef.current = controller;
    setBusy(true);
    try {
      const created = await createNetworkSecret({ operation_id: operationId, ...validated }, fetch, controller.signal);
      if (abortRef.current === controller) abortRef.current = null;
      if (generation.current !== requestGeneration || controller.signal.aborted) return;
      setDraft(EMPTY_SECRET_DRAFT);
      setEnvPaste("");
      setEnvOpen(false);
      setBusy(false);
      onCreated?.(created);
      onClose();
    } catch (failure) {
      if (abortRef.current === controller) abortRef.current = null;
      if (generation.current !== requestGeneration || controller.signal.aborted) return;
      setBusy(false);
      setFailed(true);
      setError(failure instanceof Error ? failure.message : String(failure));
    }
  }

  if (!open) return null;

  return <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4" role="presentation"
    onMouseDown={(event) => {
      if (!secretModalCanDismiss(busy)) return;
      if (event.target === event.currentTarget) close();
    }}>
    <div role="dialog" aria-modal="true" aria-labelledby="add-secret-title"
      className="flex max-h-[90vh] w-full max-w-lg flex-col overflow-hidden rounded-2xl border bg-background text-foreground shadow-xl">
      <div className="flex items-start justify-between gap-3 border-b px-5 py-4">
        <div>
          <h2 id="add-secret-title" className="text-lg font-medium">Add Network Secret</h2>
          <p className="mt-1 text-sm text-muted-foreground">
            Never exposed inside your environment. The proxy injects this secret only on requests to allowed hosts.
          </p>
        </div>
        <button type="button" aria-label="Close" title="Close" disabled={busy}
          className="grid size-8 shrink-0 place-items-center rounded-lg text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
          onClick={close}><span aria-hidden="true" className="text-xl leading-none">×</span></button>
      </div>
      <form className="flex flex-col gap-4 overflow-y-auto px-5 py-4" onSubmit={(event) => void save(event)}>
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-muted/30 px-3 py-2">
          <p className="text-xs text-muted-foreground">Paste a single KEY=VALUE line or fill fields below</p>
          <Button type="button" size="sm" variant="outline" disabled={busy}
            onClick={() => { setEnvOpen((current) => !current); setEnvPaste(""); }}>
            Paste .env
          </Button>
        </div>
        {envOpen && <div className="flex flex-col gap-2 rounded-lg border bg-card p-3">
          <Label htmlFor="secret-env-paste" className="text-xs text-muted-foreground">KEY=VALUE</Label>
          <div className="flex gap-2">
            <Input id="secret-env-paste" type="password" value={envPaste} autoComplete="off" spellCheck={false}
              placeholder="MY_API_KEY=..." className="font-mono text-xs" disabled={busy}
              onChange={(event) => setEnvPaste(event.target.value)}
              onPaste={(event) => {
                const pasted = event.clipboardData.getData("text");
                if (pasted !== "") { event.preventDefault(); applyEnvLine(pasted); }
              }} />
            <Button type="button" size="sm" disabled={busy || envPaste === ""}
              onClick={() => applyEnvLine(envPaste)}>Apply</Button>
          </div>
        </div>}

        <div className="flex flex-col gap-2">
          <Label htmlFor="secret-name">Name</Label>
          <Input id="secret-name" value={draft.name} maxLength={120} disabled={busy}
            placeholder="e.g. Service API Key" onChange={(event) => edited({ name: event.target.value })} />
        </div>

        <div className="flex flex-col gap-2">
          <Label htmlFor="secret-value">Secret value</Label>
          <Input id="secret-value" type="password" value={draft.secret_value} autoComplete="new-password"
            spellCheck={false} disabled={busy} placeholder="Paste secret key (hidden after saving)"
            onChange={(event) => edited({ secret_value: event.target.value })} />
        </div>

        <div className="flex flex-col gap-2">
          <Label htmlFor="secret-hosts">Allowed hosts</Label>
          <Input id="secret-hosts" value={draft.allowed_hosts} disabled={busy}
            placeholder="api.example.com, *.example.com"
            onChange={(event) => edited({ allowed_hosts: event.target.value })} />
          <p className="text-xs text-muted-foreground">At least one host is required (comma-separated). Leaving this empty does not allow all hosts.</p>
        </div>

        <div className="flex flex-col gap-2">
          <Label htmlFor="secret-auth">Auth format</Label>
          <NativeSelect id="secret-auth" className="w-full" value={draft.auth_kind} disabled={busy}
            onChange={(event) => edited({ auth_kind: event.target.value as SecretAuthKind })}>
            <option value="bearer">Bearer</option>
            <option value="header">Custom header</option>
            <option value="basic">Basic</option>
            <option value="query">Query parameter</option>
          </NativeSelect>
        </div>
        {draft.auth_kind === "header" && <FormField label="Header name">
          <Input id="secret-header-name" value={draft.header_name} disabled={busy} placeholder="e.g. x-api-key"
            onChange={(event) => edited({ header_name: event.target.value })} />
        </FormField>}
        {draft.auth_kind === "query" && <FormField label="Query parameter">
          <Input id="secret-query-param" value={draft.query_param} disabled={busy} placeholder="e.g. api_key"
            onChange={(event) => edited({ query_param: event.target.value })} />
        </FormField>}

        <div className="flex flex-col gap-2">
          <Label htmlFor="secret-placeholder">Placeholder env var</Label>
          <Input id="secret-placeholder" value={draft.placeholder_env_var} disabled={busy} spellCheck={false}
            className="font-mono" placeholder="MY_API_KEY"
            onChange={(event) => edited({ placeholder_env_var: event.target.value })} />
          <p className="text-xs text-muted-foreground">
            Your environment gets a fake placeholder value under this name. The proxy swaps in the real secret only on requests to allowed hosts.
          </p>
        </div>

        {error && <Alert variant="destructive"><AlertDescription role="alert">{error}</AlertDescription></Alert>}
        {!live && <p role="status" className="text-xs text-muted-foreground">Network secrets are saved on your live Host. Reconnect or leave preview to add one.</p>}

        <div className="flex flex-wrap justify-end gap-2 pt-1">
          <Button type="button" variant="outline" disabled={busy} onClick={close}>Cancel</Button>
          <Button type="submit" disabled={busy || !live}>{busy ? "Saving…" : "Save Secret"}</Button>
        </div>
      </form>
    </div>
  </div>;
}

function FormField({ label, children }: { readonly label: string; readonly children: ReactNode }) {
  return <div className="flex flex-col gap-2">
    <span className="text-sm font-medium leading-none">{label}</span>
    {children}
  </div>;
}
