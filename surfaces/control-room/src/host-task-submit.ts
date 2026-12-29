import {
  RcpSurfaceClient,
  type PendingTextCommand,
  type RcpSurfaceState,
  type SubmitTextOptions,
} from "@renoa/rcp-client/browser";
import { browserStorage } from "./host-mutations";
import { rcpEndpoint } from "./passkeys";

const REPLY_KEY_PREFIX = "renoa:feed-reply:v1:";
const UUID = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;

class EphemeralSurfaceState implements RcpSurfaceState {
  async cursor(): Promise<number | null> { return null; }
  async advanceCursor(): Promise<void> {}
  async enqueueCommand(_command: PendingTextCommand): Promise<void> {}
  async pendingCommands(): Promise<readonly PendingTextCommand[]> { return []; }
  async removeCommand(_commandId: string): Promise<void> {}
  async close(): Promise<void> {}
}

interface OwnerTaskSubmitOptions {
  readonly steer?: boolean;
  /** Stable key for one feed reply; retries reuse the same RCP command id. */
  readonly idempotencyKey?: string;
}

interface PendingReplyCommand {
  readonly commandId: string;
  readonly taskId: string;
  readonly text: string;
}

export interface OwnerReplyClient {
  connect(): Promise<void>;
  submitText(taskId: string, text: string, options?: SubmitTextOptions): Promise<{ commandId: string; accepted: Promise<void> }>;
  close(): Promise<void>;
}

interface OwnerTaskSubmitDependencies {
  readonly createClient?: (ticket: string) => OwnerReplyClient;
  readonly readTicket?: (transport: typeof fetch) => Promise<string>;
  readonly storage?: Storage;
}

function replyKey(idempotencyKey: string): string {
  return `${REPLY_KEY_PREFIX}${idempotencyKey}`;
}

export function pendingFeedReply(
  idempotencyKey: string, storage: Storage = browserStorage(),
): PendingReplyCommand | null {
  const raw = storage.getItem(replyKey(idempotencyKey));
  if (raw === null) return null;
  const value: unknown = JSON.parse(raw);
  if (typeof value !== "object" || value === null) throw new Error("The saved reply identity cannot be read.");
  const record = value as Record<string, unknown>;
  if (typeof record.commandId !== "string" || !UUID.test(record.commandId) ||
    typeof record.taskId !== "string" || typeof record.text !== "string") {
    throw new Error("The saved reply identity cannot be read. Restore this browser’s storage before retrying.");
  }
  return { commandId: record.commandId, taskId: record.taskId, text: record.text };
}

export function reserveFeedReply(
  idempotencyKey: string, taskId: string, text: string, storage: Storage = browserStorage(),
): PendingReplyCommand {
  const existing = pendingFeedReply(idempotencyKey, storage);
  if (existing !== null && existing.taskId === taskId && existing.text === text) return existing;
  const next = { commandId: crypto.randomUUID(), taskId, text };
  storage.setItem(replyKey(idempotencyKey), JSON.stringify(next));
  return next;
}

export function clearFeedReply(
  idempotencyKey: string, commandId: string, storage: Storage = browserStorage(),
): void {
  const existing = pendingFeedReply(idempotencyKey, storage);
  if (existing?.commandId === commandId) storage.removeItem(replyKey(idempotencyKey));
}

function parseOwnerTicket(value: unknown): string {
  if (typeof value !== "object" || value === null) throw new Error("The Host returned an invalid connection ticket.");
  const record = value as Record<string, unknown>;
  if (typeof record.connectionTicket !== "string" || !/^[0-9a-fA-F]{64}$/.test(record.connectionTicket) ||
    !Number.isSafeInteger(record.expiresAtMs)) {
    throw new Error("The Host returned an invalid connection ticket.");
  }
  return record.connectionTicket;
}

async function ownerConnectionTicket(transport: typeof fetch): Promise<string> {
  const response = await transport("/v1/identity/connection-ticket", {
    method: "POST",
    credentials: "same-origin",
    cache: "no-store",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ surface: "control_room" }),
  });
  if (!response.ok) {
    const body: unknown = await response.json().catch(() => null);
    const message = typeof body === "object" && body !== null && "message" in body && typeof body.message === "string"
      ? body.message
      : "This browser needs to sign in again before replying.";
    throw new Error(message);
  }
  return parseOwnerTicket(await response.json());
}

/** Opens a short-lived RCP surface with the signed-in browser's ticket and submits one text command. */
export async function submitOwnerTaskText(
  taskId: string,
  text: string,
  options: OwnerTaskSubmitOptions = {},
  transport: typeof fetch = fetch,
  dependencies: OwnerTaskSubmitDependencies = {},
): Promise<string> {
  const storage = dependencies.storage ?? browserStorage();
  const pending = options.idempotencyKey === undefined
    ? null
    : reserveFeedReply(options.idempotencyKey, taskId, text, storage);
  const ticket = await (dependencies.readTicket ?? ownerConnectionTicket)(transport);
  const client = dependencies.createClient?.(ticket) ?? new RcpSurfaceClient({
    endpoint: rcpEndpoint(),
    authentication: { type: "ticket", getTicket: () => ticket },
    state: new EphemeralSurfaceState(),
  });
  try {
    await client.connect();
    const clientOptions: SubmitTextOptions = {
      ...(options.steer === undefined ? {} : { steer: options.steer }),
      ...(pending === null ? {} : { commandId: pending.commandId }),
    };
    const submission = await client.submitText(taskId, text, clientOptions);
    await submission.accepted;
    if (options.idempotencyKey !== undefined && pending !== null) {
      clearFeedReply(options.idempotencyKey, submission.commandId, storage);
    }
    return submission.commandId;
  } finally {
    await client.close();
  }
}
