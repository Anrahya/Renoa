import { safeHref } from "./host-markdown";

export type HostAppState = "running" | "stopped" | "failed";

export interface HostSite {
  readonly name: string;
  readonly agent_id: string;
  readonly source_folder: string;
  readonly file_count: number;
  readonly total_bytes: number;
  readonly published_at_ms: number;
  readonly path: string;
  readonly url: string | null;
}

export interface HostLiveApp {
  readonly name: string;
  readonly agent_id: string;
  readonly source_folder: string;
  readonly command: string;
  readonly port: number;
  readonly state: HostAppState;
  readonly failure_reason: string | null;
  readonly updated_at_ms: number;
  readonly last_active_ms: number;
  readonly path: string;
  readonly url: string | null;
}

export interface HostUnpublishResult {
  readonly name: string;
  readonly unpublished: boolean;
}

type RecordValue = Record<string, unknown>;
const record = (value: unknown): value is RecordValue =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const text = (value: unknown): value is string => typeof value === "string";
const count = (value: unknown): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
const slug = (value: string): boolean => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(value);

/**
 * Only an absolute http(s) address may be framed or opened. Shared paths are handled by their
 * own validator so this helper never accepts a relative path, protocol-relative address, or
 * script/data/protocol scheme.
 */
export function safeArtifactUrl(raw: string): string | null {
  const value = safeHref(raw);
  if (value === null || !/^https?:\/\//i.test(value)) {
    return null;
  }
  try {
    const parsed = new URL(value);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? value : null;
  } catch {
    return null;
  }
}

function optionalUrl(value: RecordValue): string | null {
  if (!Object.hasOwn(value, "url") || value.url === null) return null;
  if (!text(value.url)) throw new Error("The Host returned an incompatible artifact link.");
  const url = safeArtifactUrl(value.url);
  if (url === null) throw new Error("The Host returned an unsafe artifact link.");
  return url;
}

function parseSite(value: unknown): HostSite {
  if (!record(value) || !text(value.name) || !slug(value.name) || !text(value.agent_id) || value.agent_id === "" ||
    !text(value.source_folder) || !count(value.file_count) || !count(value.total_bytes) ||
    !count(value.published_at_ms) || !text(value.path) || value.path !== `/sites/${value.name}/`) {
    throw new Error("The Host returned an incompatible site list.");
  }
  return {
    name: value.name,
    agent_id: value.agent_id,
    source_folder: value.source_folder,
    file_count: value.file_count,
    total_bytes: value.total_bytes,
    published_at_ms: value.published_at_ms,
    path: value.path,
    url: optionalUrl(value),
  };
}

function parseApp(value: unknown): HostLiveApp {
  if (!record(value) || !text(value.name) || !slug(value.name) || !text(value.agent_id) || value.agent_id === "" ||
    !text(value.source_folder) || !text(value.command) || !count(value.port) || value.port < 1 || value.port > 65_535 ||
    (value.state !== "running" && value.state !== "stopped" && value.state !== "failed") ||
    !count(value.updated_at_ms) || !count(value.last_active_ms) ||
    !text(value.path) || value.path !== `/apps/${value.name}/` ||
    (Object.hasOwn(value, "failure_reason") && value.failure_reason !== null && !text(value.failure_reason))) {
    throw new Error("The Host returned an incompatible live app list.");
  }
  return {
    name: value.name,
    agent_id: value.agent_id,
    source_folder: value.source_folder,
    command: value.command,
    port: value.port,
    state: value.state,
    failure_reason: Object.hasOwn(value, "failure_reason") && text(value.failure_reason) ? value.failure_reason : null,
    updated_at_ms: value.updated_at_ms,
    last_active_ms: value.last_active_ms,
    path: value.path,
    url: optionalUrl(value),
  };
}

export function parseHostSites(value: unknown): HostSite[] {
  if (!record(value) || !Array.isArray(value.sites)) {
    throw new Error("The Host returned an incompatible site list.");
  }
  return value.sites.map(parseSite);
}

export function parseHostApps(value: unknown): HostLiveApp[] {
  if (!record(value) || !Array.isArray(value.apps)) {
    throw new Error("The Host returned an incompatible live app list.");
  }
  return value.apps.map(parseApp);
}

export function parseHostLiveApp(value: unknown): HostLiveApp {
  return parseApp(value);
}

export function parseHostUnpublish(value: unknown): HostUnpublishResult {
  if (!record(value) || !text(value.name) || value.name === "" || typeof value.unpublished !== "boolean") {
    throw new Error("The Host returned an incompatible unpublish receipt.");
  }
  return { name: value.name, unpublished: value.unpublished };
}

async function ownerMessage(response: Response, fallback: string): Promise<string> {
  const body: unknown = await response.json().catch(() => null);
  if (record(body)) {
    if (text(body.message) && body.message.trim() !== "") return body.message;
    if (text(body.code) && body.code.trim() !== "") return body.code;
  }
  if (response.status === 401 || response.status === 403) {
    return "Sign in as the Host owner, then try again.";
  }
  return fallback;
}

async function request(
  path: string,
  init: RequestInit,
  transport: typeof fetch,
  fallback: string,
  signal?: AbortSignal,
): Promise<unknown> {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 20_000);
  const forwardAbort = () => controller.abort(signal?.reason);
  if (signal?.aborted) controller.abort(signal.reason);
  else signal?.addEventListener("abort", forwardAbort, { once: true });
  try {
    const response = await transport(path, {
      credentials: "same-origin",
      cache: "no-store",
      ...init,
      signal: controller.signal,
    });
    if (!response.ok) throw new Error(await ownerMessage(response, fallback));
    return await response.json();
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

const SITES_FALLBACK = "The published sites could not be read. Retry in a moment.";
const APPS_FALLBACK = "The live apps could not be read. Retry in a moment.";

export async function fetchHostSites(
  transport: typeof fetch = fetch,
  signal?: AbortSignal,
): Promise<HostSite[]> {
  return parseHostSites(await request("/v1/host/sites", {}, transport, SITES_FALLBACK, signal));
}

export async function unpublishHostSite(
  name: string,
  transport: typeof fetch = fetch,
  signal?: AbortSignal,
): Promise<HostUnpublishResult> {
  const receipt = parseHostUnpublish(await request(
    `/v1/host/sites/${encodeURIComponent(name)}/unpublish`,
    { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" },
    transport,
    "The site could not be unpublished. Retry in a moment.",
    signal,
  ));
  if (receipt.name !== name) throw new Error("The Host returned an incompatible unpublish receipt.");
  return receipt;
}

export async function fetchHostApps(
  transport: typeof fetch = fetch,
  signal?: AbortSignal,
): Promise<HostLiveApp[]> {
  return parseHostApps(await request("/v1/host/apps", {}, transport, APPS_FALLBACK, signal));
}

export async function stopHostApp(
  name: string,
  transport: typeof fetch = fetch,
  signal?: AbortSignal,
): Promise<HostLiveApp> {
  const app = parseHostLiveApp(await request(
    `/v1/host/apps/${encodeURIComponent(name)}/stop`,
    { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" },
    transport,
    "The live app could not be stopped. Retry in a moment.",
    signal,
  ));
  if (app.name !== name) throw new Error("The Host returned an incompatible live app receipt.");
  return app;
}
