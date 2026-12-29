export const HEARTBEAT_PRESETS: readonly number[] = [0, 1, 2, 4, 6, 12, 24];

export interface PendingHeartbeat {
  readonly operation_id: string;
  readonly heartbeat_hours: number;
}

type HeartbeatStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">;
const UUID = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;

function storageKey(hostId: string, agentId: string): string {
  return `renoa:heartbeat:v1:${hostId}:${agentId}`;
}

const fallback = new Map<string, string>();
const memoryStorage: HeartbeatStorage = {
  getItem: (key) => fallback.get(key) ?? null,
  setItem: (key, value) => { fallback.set(key, value); },
  removeItem: (key) => { fallback.delete(key); },
};

function defaultStorage(): HeartbeatStorage {
  try { return typeof sessionStorage === "undefined" ? memoryStorage : sessionStorage; } catch { return memoryStorage; }
}

function validHeartbeatHours(value: unknown): value is number {
  return Number.isSafeInteger(value) && (value as number) >= 0 && (value as number) <= 24;
}

export function parseHeartbeat(value: unknown): number {
  if (typeof value !== "object" || value === null || !("heartbeat_hours" in value) || !validHeartbeatHours(value.heartbeat_hours)) {
    throw new Error("The Host returned incompatible heartbeat settings.");
  }
  return value.heartbeat_hours;
}

export function pendingHeartbeat(
  hostId: string, agentId: string, storage: HeartbeatStorage | null = defaultStorage(),
): PendingHeartbeat | null {
  if (storage === null) return null;
  const raw = storage.getItem(storageKey(hostId, agentId));
  if (raw === null) return null;
  const value: unknown = JSON.parse(raw);
  if (typeof value !== "object" || value === null || !("operation_id" in value) || typeof value.operation_id !== "string" ||
    !UUID.test(value.operation_id) || !("heartbeat_hours" in value) || !validHeartbeatHours(value.heartbeat_hours)) {
    throw new Error("The saved heartbeat change cannot be read. Restore this tab’s storage before retrying.");
  }
  return { operation_id: value.operation_id, heartbeat_hours: value.heartbeat_hours };
}

export async function readHeartbeat(
  agentId: string,
  transport: typeof fetch = fetch,
  signal?: AbortSignal,
): Promise<number> {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 20_000);
  const forwardAbort = () => controller.abort(signal?.reason);
  if (signal?.aborted) controller.abort(signal.reason);
  else signal?.addEventListener("abort", forwardAbort, { once: true });
  try {
    const response = await transport(`/v1/host/agents/${encodeURIComponent(agentId)}/heartbeat`, {
      credentials: "same-origin", cache: "no-store", signal: controller.signal,
    });
    if (!response.ok) throw new Error(await ownerMessage(response, "The heartbeat could not be read."));
    return parseHeartbeat(await response.json());
  } catch (error) {
    if (error instanceof Error && error.name === "AbortError") {
      if (signal?.aborted) throw error;
      throw new Error("The heartbeat could not be read in time. Retry in a moment.");
    }
    throw error;
  } finally {
    clearTimeout(timeout);
    signal?.removeEventListener("abort", forwardAbort);
  }
}

export async function setHeartbeat(
  hostId: string,
  agentId: string,
  hours: number,
  transport: typeof fetch = fetch,
  storage: HeartbeatStorage | null = defaultStorage(),
): Promise<number> {
  if (!validHeartbeatHours(hours)) throw new Error("Heartbeat hours must be a whole number from 0 to 24.");
  const path = `/v1/host/agents/${encodeURIComponent(agentId)}/heartbeat`;
  const pending = storage === null ? null : pendingHeartbeat(hostId, agentId, storage);
  // Reuse only the identity of the same requested cadence; a new cadence is a new operation.
  const request: PendingHeartbeat = pending !== null && pending.heartbeat_hours === hours
    ? pending
    : { operation_id: crypto.randomUUID(), heartbeat_hours: hours };
  if (storage !== null) storage.setItem(storageKey(hostId, agentId), JSON.stringify(request));
  function clearOwnReceipt() {
    if (storage === null) return;
    const current = pendingHeartbeat(hostId, agentId, storage);
    if (current?.operation_id === request.operation_id) storage.removeItem(storageKey(hostId, agentId));
  }
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 20_000);
  try {
    const response = await transport(path, {
      method: "PUT",
      credentials: "same-origin",
      cache: "no-store",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(request),
      signal: controller.signal,
    });
    if ([400, 404, 409, 413, 415, 422].includes(response.status)) {
      clearOwnReceipt();
      throw new Error(await ownerMessage(response, "The Host rejected this heartbeat change."));
    }
    if (response.status === 401 || response.status === 403) {
      throw new Error("Sign in as the Host owner, then retry this saved heartbeat change.");
    }
    if (!response.ok) throw new Error(await ownerMessage(response, "The heartbeat could not be confirmed. Retry the same request."));
    const saved = parseHeartbeat(await response.json());
    clearOwnReceipt();
    return saved;
  } catch (error) {
    if (error instanceof Error && error.name === "AbortError") {
      throw new Error("The response was interrupted. Retry the saved heartbeat change.");
    }
    throw error;
  } finally {
    clearTimeout(timeout);
  }
}

async function ownerMessage(response: Response, fallback: string): Promise<string> {
  const body: unknown = await response.json().catch(() => null);
  return typeof body === "object" && body !== null && "message" in body && typeof body.message === "string" && body.message !== ""
    ? body.message : fallback;
}
