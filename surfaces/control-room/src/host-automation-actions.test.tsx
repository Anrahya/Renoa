import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { Automation } from "./host-contract";
import { ProfileAutomation } from "./host-agent-profile-settings";
import { runAutomationNow } from "./host-automation-actions";

function memory(): Storage {
  const values = new Map<string, string>();
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => { values.set(key, value); },
    removeItem: (key) => { values.delete(key); },
    clear: () => values.clear(), key: (index) => [...values.keys()][index] ?? null,
    get length() { return values.size; },
  };
}

const automation: Automation = {
  id: "automation-1", agent_id: "agent-1", name: "Morning brief",
  schedule: { kind: "cron", expression: "0 9 * * *", timezone: "UTC" },
  enabled: true, revision: 2, next_due_ms: 1000, pending_runs: 0, completed_runs: 4,
  failed_runs: 1, skipped_runs: 0, has_check: true, last_check_error: "Upstream unavailable",
  last_run: { id: "run-1", status: "failed", due_ms: 900, finished_at_ms: 950, failed_tool_calls: 1, summary: "Source timed out" },
};

describe("automation health and Run now", () => {
  it("renders run status, failed counts, check errors and Run now on the card", () => {
    const html = renderToStaticMarkup(<ProfileAutomation automation={automation}
      controls={{ hostId: "host", refresh() {}, available: true, preview: true }} />);
    expect(html).toContain("Last run · Failed");
    expect(html).toContain("1 failed");
    expect(html).toContain("Check failed: Upstream unavailable");
    expect(html).toContain("Run now");
  });

  it("posts Run now with a stable operation_id across uncertain retries", async () => {
    const storage = memory();
    const first = vi.fn<typeof fetch>().mockRejectedValue(new TypeError("offline"));
    expect((await runAutomationNow("host", "automation-1", first, storage)).kind).toBe("uncertain");
    const retry = vi.fn<typeof fetch>(async (_path, init) => {
      const body = JSON.parse(String(init?.body)) as { operation_id: string };
      return Response.json({ operation_id: body.operation_id, id: "automation-1", revision: 3, enabled: true, next_due_ms: 2000 });
    });
    expect((await runAutomationNow("host", "automation-1", retry, storage)).kind).toBe("saved");
    expect(retry.mock.calls[0]?.[0]).toBe("/v1/host/automations/automation-1/run");
    expect(retry.mock.calls[0]?.[1]).toMatchObject({ method: "POST" });
    expect(JSON.parse(String(retry.mock.calls[0]?.[1]?.body))).toEqual(JSON.parse(String(first.mock.calls[0]?.[1]?.body)));
  });
});
