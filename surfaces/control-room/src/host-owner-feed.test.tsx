import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import {
  answerFeedAsk, dismissOwnerFeedItem, feedItemTaskId, fetchOwnerFeed, markOwnerFeedSeen,
  newestFeedSequence, parseOwnerFeedPage, type FeedItem, type OwnerFeedPage,
} from "./host-owner-feed";
import { AskCard } from "./host-needs-you";
import { canShowAllQuiet, feedGroups } from "./host-home-model";
import { HomeContent } from "./host-home";
import type { OwnerFeedController } from "./use-owner-feed";
import type { HostSnapshot } from "./host-contract";

const TASK = "00000000-0000-0000-0000-000000000010";
const item: FeedItem = {
  id: "00000000-0000-0000-0000-000000000001", sequence: 4, kind: "ask",
  agent: { id: "00000000-0000-0000-0000-000000000011", name: "Arcee" },
  title: "Deploy the release?", body: "The checks are green.", at_ms: 100, done: false,
  action: "reply", subject_id: TASK, urgency: "now", choices: ["Ship it", "Wait"],
};
const page: OwnerFeedPage = {
  today: "1 thing needs you.", unread: 1, seen_through: 2,
  items: [item, { ...item, id: "00000000-0000-0000-0000-000000000002", sequence: 5, kind: "update", title: "Away note", choices: null, urgency: "soon" }],
  next_before: null,
};

describe("owner feed client and ask routing", () => {
  it("parses the Host feed shape including choices, urgency and away notes", () => {
    const parsed = parseOwnerFeedPage(page);
    expect(parsed.items[0]).toMatchObject({ kind: "ask", urgency: "now", subject_id: TASK, choices: ["Ship it", "Wait"] });
    expect(feedGroups(parsed).asks).toHaveLength(1);
    expect(feedGroups(parsed).updates).toHaveLength(1);
    expect(newestFeedSequence(parsed)).toBe(5);
    expect(() => parseOwnerFeedPage({ ...page, items: [{ ...item, urgency: "later" }] })).toThrow(/incompatible feed/);
  });

  it("reads the feed and sends seen and dismissal receipts to the exact Host paths", async () => {
    const transport = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json(page))
      .mockResolvedValueOnce(Response.json({ seen_through: 5, unread: 0 }))
      .mockResolvedValueOnce(Response.json({ ...item, done: true }));
    expect((await fetchOwnerFeed(transport)).items).toHaveLength(2);
    expect(await markOwnerFeedSeen(5, transport)).toEqual({ seen_through: 5, unread: 0 });
    expect((await dismissOwnerFeedItem(item.id, transport)).done).toBe(true);
    expect(transport.mock.calls.map((call) => call[0])).toEqual([
      "/v1/host/feed", "/v1/host/feed/seen", `/v1/host/feed/items/${item.id}/dismissal`,
    ]);
    expect(transport.mock.calls[1]?.[1]).toMatchObject({ method: "POST", body: '{"through":5}' });
    expect(transport.mock.calls[2]?.[1]).toMatchObject({ method: "POST" });
  });

  it("routes a chosen chip or free-text reply to the ask's subject task via submitText", async () => {
    const submit = vi.fn(async () => "command-id");
    expect(feedItemTaskId(item)).toBe(TASK);
    expect(await answerFeedAsk(item, "Ship it", submit)).toBe("command-id");
    expect(submit).toHaveBeenCalledWith(TASK, "Ship it", { steer: true, idempotencyKey: `${item.id}:Ship it` });
    await expect(answerFeedAsk({ ...item, subject_id: "not-a-task" }, "Ship it", submit)).rejects.toThrow(/not attached to a task/);
    await expect(answerFeedAsk(item, "   ", submit)).rejects.toThrow(/reply first/);
    expect(submit).toHaveBeenCalledTimes(1);
  });

  it("renders one-click choices and a free-text reply box on an ask card", () => {
    const html = renderToStaticMarkup(<AskCard item={item} busy={false} onAnswer={async () => undefined} />);
    expect(html).toContain(`data-subject-id="${TASK}"`);
    expect(html).toContain("Ship it");
    expect(html).toContain("Wait");
    expect(html).toContain("Write a reply…");
    expect(html).toContain("Now");
  });
});

const quietHost: HostSnapshot = { host_id: "host", agents: [], sessions: [], automations: [], connections: [], plugins: [], skills: [] };

function feedController(overrides: Partial<OwnerFeedController> = {}): OwnerFeedController {
  return {
    page: null, loading: false, error: null, busyId: null,
    reload: async () => undefined, markSeen: async () => undefined,
    dismiss: async () => undefined, answer: async () => "command", clearError: () => undefined,
    ...overrides,
  };
}

describe("Home quiet and unavailable states", () => {
  it("never shows All quiet when the feed is disabled or errored", () => {
    expect(canShowAllQuiet({ feedEnabled: false, loading: false, error: null, page, needsCount: 0 })).toBe(false);
    expect(canShowAllQuiet({ feedEnabled: true, loading: false, error: "offline", page, needsCount: 0 })).toBe(false);
    expect(canShowAllQuiet({ feedEnabled: true, loading: false, error: null, page: null, needsCount: 0 })).toBe(false);
    expect(canShowAllQuiet({ feedEnabled: true, loading: false, error: null, page, needsCount: 1 })).toBe(false);
    expect(canShowAllQuiet({ feedEnabled: true, loading: false, error: null, page: { ...page, items: [] }, needsCount: 0 })).toBe(true);

    const disabled = renderToStaticMarkup(<HomeContent host={quietHost} feed={feedController()} feedEnabled={false}
      controls={{ hostId: "host", refresh() {}, available: false, preview: false }} />);
    expect(disabled).not.toContain("All quiet");
    expect(disabled).toContain("Host disconnected");

    const errored = renderToStaticMarkup(<HomeContent host={quietHost} feed={feedController({ error: "Feed failed" })} feedEnabled
      controls={{ hostId: "host", refresh() {}, available: true, preview: false }} />);
    expect(errored).not.toContain("All quiet");
    expect(errored).toContain("Feed unavailable");
    expect(errored).toContain("Feed failed");
  });
});
