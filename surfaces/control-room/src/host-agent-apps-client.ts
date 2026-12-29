import { safeHref } from "./host-markdown";

export interface AgentApp {
  readonly connection: string;
  readonly name: string | null;
  readonly endpoint: string;
  readonly on: boolean;
}

type AuthorizeResult =
  | { readonly kind: "setup_url"; readonly url: string }
  | { readonly kind: "authorized" };

type RecordValue = Record<string, unknown>;
const record = (v: unknown): v is RecordValue => typeof v === "object" && v !== null && !Array.isArray(v);
const text = (v: unknown): v is string => typeof v === "string";

function parseAgentApp(value: unknown): AgentApp {
  if (!record(value) || !text(value.connection) || value.connection === "" ||
    !text(value.endpoint) || typeof value.on !== "boolean" ||
    !(value.name === null || value.name === undefined || text(value.name))) {
    throw new Error("The Host returned an incompatible app list.");
  }
  return {
    connection: value.connection,
    name: value.name ?? null,
    endpoint: value.endpoint,
    on: value.on,
  };
}

export function parseAgentApps(value: unknown): AgentApp[] {
  if (!record(value) || !Array.isArray(value.apps)) throw new Error("The Host returned an incompatible app list.");
  return value.apps.map(parseAgentApp);
}

export function mergeAppView(apps: readonly AgentApp[]): AgentApp[] {
  return [...apps].sort((left, right) => Number(right.on) - Number(left.on) || appName(left).localeCompare(appName(right)));
}

export function appName(app: AgentApp): string {
  return app.name && app.name.trim() !== "" ? app.name : app.connection;
}

async function ownerMessage(response: Response, fallback: string): Promise<string> {
  const body: unknown = await response.json().catch(() => null);
  return record(body) && text(body.message) && body.message !== "" ? body.message : fallback;
}

async function requestApps(
  path: string, init: RequestInit, transport: typeof fetch, fallback: string, signal?: AbortSignal,
): Promise<AgentApp[]> {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 20_000);
  const forwardAbort = () => controller.abort(signal?.reason);
  if (signal?.aborted) controller.abort(signal.reason);
  else signal?.addEventListener("abort", forwardAbort, { once: true });
  try {
    const response = await transport(path, {
      credentials: "same-origin", cache: "no-store", signal: controller.signal, ...init,
    });
    if (!response.ok) throw new Error(await ownerMessage(response, fallback));
    return parseAgentApps(await response.json());
  } catch (error) {
    if (error instanceof Error && error.name === "AbortError" && !signal?.aborted) {
      throw new Error("The Host took too long to answer. Retry in a moment.");
    }
    throw error;
  } finally {
    clearTimeout(timeout);
    signal?.removeEventListener("abort", forwardAbort);
  }
}

export function fetchAgentApps(
  agentId: string, transport: typeof fetch = fetch, signal?: AbortSignal,
): Promise<AgentApp[]> {
  return requestApps(`/v1/host/agents/${encodeURIComponent(agentId)}/apps`, {}, transport,
    "The apps could not be read. Retry in a moment.", signal);
}

export function setAgentAppEnabled(
  agentId: string, connection: string, enabled: boolean, transport: typeof fetch = fetch,
): Promise<AgentApp[]> {
  return requestApps(
    `/v1/host/agents/${encodeURIComponent(agentId)}/apps/${encodeURIComponent(connection)}/enabled`,
    { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ enabled }) },
    transport,
    "The app could not be changed. Retry in a moment.",
  );
}

/** Reconnect posts to PR-2's optional authorize route; missing/colliding/unavailable routes are shown clearly. */
export async function requestAgentAppAuthorization(
  agentId: string,
  connection: string,
  transport: typeof fetch = fetch,
  validate: (url: string) => string | null = safeHref,
): Promise<AuthorizeResult> {
  const path = `/v1/host/agents/${encodeURIComponent(agentId)}/apps/${encodeURIComponent(connection)}/authorize`;
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 20_000);
  try {
    const response = await transport(path, {
      method: "POST", credentials: "same-origin", cache: "no-store", signal: controller.signal,
    });
    if ([404, 405, 409, 501, 503].includes(response.status)) {
      const fallback = response.status === 409
        ? "This app can’t reconnect from here right now. Ask the agent to set it up again."
        : response.status === 503
          ? "The Host could not start sign-in right now. Retry in a moment."
          : "Reconnect is not available for this app on this Host yet. Ask the agent to sign in again.";
      throw new UnavailableError(await ownerMessage(response, fallback));
    }
    if (!response.ok) throw new Error(await ownerMessage(response, "Reconnect could not be started."));
    const body: unknown = await response.json();
    if (!record(body)) throw new Error("The Host did not return a sign-in link.");
    if (body.status === "authorized") return { kind: "authorized" };
    if (!text(body.setup_url)) throw new Error("The Host did not return a sign-in link.");
    const url = validate(body.setup_url);
    if (url === null) throw new Error("The Host returned an unsafe sign-in link.");
    return { kind: "setup_url", url };
  } finally {
    clearTimeout(timeout);
  }
}

export class UnavailableError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "UnavailableError";
  }
}
