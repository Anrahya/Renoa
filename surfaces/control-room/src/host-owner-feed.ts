type FeedKind = "ask" | "update" | "result" | "problem" | "ability";
type FeedAction = "reply" | "open" | "retry" | "turn_off";
type FeedUrgency = "whenever" | "soon" | "now";

interface FeedAgent { readonly id: string; readonly name: string }
export interface FeedItem {
  readonly id: string;
  readonly sequence: number;
  readonly kind: FeedKind;
  readonly agent: FeedAgent;
  readonly title: string;
  readonly body: string;
  readonly at_ms: number;
  readonly done: boolean;
  readonly action: FeedAction;
  readonly subject_id: string;
  readonly urgency: FeedUrgency;
  readonly choices: readonly string[] | null;
}
export interface OwnerFeedPage {
  readonly today: string;
  readonly unread: number;
  readonly seen_through: number;
  readonly items: readonly FeedItem[];
  readonly next_before: number | null;
}
interface FeedSeen { readonly seen_through: number; readonly unread: number }

type RecordValue = Record<string, unknown>;
const record = (v: unknown): v is RecordValue => typeof v === "object" && v !== null && !Array.isArray(v);
const text = (v: unknown): v is string => typeof v === "string";
const count = (v: unknown): v is number => Number.isSafeInteger(v) && (v as number) >= 0;
const kinds: readonly FeedKind[] = ["ask", "update", "result", "problem", "ability"];
const actions: readonly FeedAction[] = ["reply", "open", "retry", "turn_off"];
const urgencies: readonly FeedUrgency[] = ["whenever", "soon", "now"];
const UUID = /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;

export function parseOwnerFeedPage(value: unknown): OwnerFeedPage {
  if (!record(value) || !text(value.today) || !count(value.unread) || !count(value.seen_through) ||
    !Array.isArray(value.items) || !value.items.every(isFeedItem) ||
    !(value.next_before === null || value.next_before === undefined || count(value.next_before))) {
    throw new Error("The Host returned incompatible feed items.");
  }
  return {
    today: value.today,
    unread: value.unread,
    seen_through: value.seen_through,
    items: value.items as FeedItem[],
    next_before: value.next_before ?? null,
  };
}

function isFeedItem(value: unknown): value is FeedItem {
  if (!record(value) || !text(value.id) || !count(value.sequence) || !text(value.title) ||
    !text(value.body) || !Number.isSafeInteger(value.at_ms) || typeof value.done !== "boolean" ||
    !text(value.subject_id) || !kinds.includes(value.kind as FeedKind) ||
    !actions.includes(value.action as FeedAction) || !urgencies.includes(value.urgency as FeedUrgency) ||
    !record(value.agent) || !text(value.agent.id) || !text(value.agent.name)) return false;
  return value.choices === null || value.choices === undefined ||
    (Array.isArray(value.choices) && value.choices.every(text));
}

function parseFeedSeen(value: unknown): FeedSeen {
  if (!record(value) || !count(value.seen_through) || !count(value.unread)) {
    throw new Error("The Host returned an incompatible feed receipt.");
  }
  return { seen_through: value.seen_through, unread: value.unread };
}

function parseFeedItem(value: unknown): FeedItem {
  if (!isFeedItem(value)) throw new Error("The Host returned an incompatible feed item.");
  return { ...value, choices: value.choices ?? null };
}

async function messageFor(response: Response): Promise<string> {
  const body: unknown = await response.json().catch(() => null);
  return record(body) && text(body.message) && body.message !== ""
    ? body.message
    : `The Host could not complete this request (${response.status}).`;
}

async function request<T>(path: string, init: RequestInit, parse: (value: unknown) => T, transport: typeof fetch): Promise<T> {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 20_000);
  try {
    const response = await transport(path, {
      credentials: "same-origin", cache: "no-store", signal: controller.signal, ...init,
    });
    if (!response.ok) throw new Error(await messageFor(response));
    return parse(await response.json());
  } catch (error) {
    if (error instanceof Error && error.name === "AbortError") {
      throw new Error("The Host took too long to answer. Retry in a moment.");
    }
    throw error;
  } finally {
    clearTimeout(timeout);
  }
}

export function fetchOwnerFeed(transport: typeof fetch = fetch, before?: number): Promise<OwnerFeedPage> {
  const path = before === undefined ? "/v1/host/feed" : `/v1/host/feed/before/${before}`;
  return request(path, {}, parseOwnerFeedPage, transport);
}

export function markOwnerFeedSeen(through: number, transport: typeof fetch = fetch): Promise<FeedSeen> {
  if (!count(through)) throw new Error("through must be the newest feed sequence you have seen");
  return request("/v1/host/feed/seen", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ through }),
  }, parseFeedSeen, transport);
}

export function dismissOwnerFeedItem(id: string, transport: typeof fetch = fetch): Promise<FeedItem> {
  if (id === "") throw new Error("A feed item id is required.");
  return request(`/v1/host/feed/items/${encodeURIComponent(id)}/dismissal`, { method: "POST" }, parseFeedItem, transport);
}

export function newestFeedSequence(page: OwnerFeedPage): number {
  return page.items.reduce((highest, item) => Math.max(highest, item.sequence), page.seen_through);
}

export function feedItemTaskId(item: FeedItem): string | null {
  return UUID.test(item.subject_id) ? item.subject_id : null;
}

interface FeedSubmitOptions {
  readonly steer?: boolean;
  readonly idempotencyKey?: string;
}
type SubmitTaskText = (
  taskId: string, text: string, options?: FeedSubmitOptions,
) => Promise<string>;

/** Answers an ask by submitting its text to the task that produced it. */
export async function answerFeedAsk(
  item: FeedItem, reply: string, submit: SubmitTaskText, scope = "",
): Promise<string> {
  const taskId = feedItemTaskId(item);
  if (taskId === null) {
    throw new Error("This ask is not attached to a task on this Host yet. Open the agent to reply.");
  }
  const text = reply.trim();
  if (text === "") throw new Error("Choose an answer or write a reply first.");
  const idempotencyKey = `${scope === "" ? "" : `${scope}:`}${item.id}:${text}`;
  const commandId = await submit(taskId, text, { steer: true, idempotencyKey });
  return commandId;
}
