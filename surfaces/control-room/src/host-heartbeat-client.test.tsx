import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { HEARTBEAT_PRESETS, parseHeartbeat, readHeartbeat, setHeartbeat, type PendingHeartbeat } from "./host-heartbeat-client";
import { HeartbeatSettings } from "./host-heartbeat";

function memoryStorage() {
  const values = new Map<string, string>();
  return {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
    removeItem: (key: string) => { values.delete(key); },
  };
}

describe("adaptive heartbeat client", () => {
  it("reads and validates 0–24 hour settings", async () => {
    expect(parseHeartbeat({ heartbeat_hours: 0 })).toBe(0);
    expect(parseHeartbeat({ heartbeat_hours: 24 })).toBe(24);
    expect(() => parseHeartbeat({ heartbeat_hours: 25 })).toThrow(/incompatible heartbeat/);
    const transport = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ heartbeat_hours: 6 }));
    expect(await readHeartbeat("agent-1", transport)).toBe(6);
    expect(transport.mock.calls[0]?.[0]).toBe("/v1/host/agents/agent-1/heartbeat");
  });

  it("retries the same cadence with the same operation identity", async () => {
    const storage = memoryStorage();
    const first = vi.fn<typeof fetch>().mockRejectedValue(new TypeError("offline"));
    await expect(setHeartbeat("host", "agent-1", 4, first, storage)).rejects.toThrow();
    const saved = (await import("./host-heartbeat-client")).pendingHeartbeat("host", "agent-1", storage);
    expect(saved?.heartbeat_hours).toBe(4);
    const retry = vi.fn<typeof fetch>(async (_path, init) => {
      const body = JSON.parse(String(init?.body)) as PendingHeartbeat;
      return Response.json({ heartbeat_hours: body.heartbeat_hours });
    });
    expect(await setHeartbeat("host", "agent-1", 4, retry, storage)).toBe(4);
    const sent = JSON.parse(String(retry.mock.calls[0]?.[1]?.body)) as PendingHeartbeat;
    expect(sent).toEqual(saved);
    expect(retry.mock.calls[0]?.[1]).toMatchObject({ method: "PUT" });
    expect((await import("./host-heartbeat-client")).pendingHeartbeat("host", "agent-1", storage)).toBeNull();
  });

  it("starts a fresh operation when the owner picks a different cadence", async () => {
    const storage = memoryStorage();
    const first = vi.fn<typeof fetch>().mockRejectedValue(new TypeError("offline"));
    await expect(setHeartbeat("host", "agent-1", 4, first, storage)).rejects.toThrow();
    const old = (await import("./host-heartbeat-client")).pendingHeartbeat("host", "agent-1", storage);
    expect(old?.heartbeat_hours).toBe(4);
    const next = vi.fn<typeof fetch>(async (_path, init) => {
      const body = JSON.parse(String(init?.body)) as PendingHeartbeat;
      return Response.json({ heartbeat_hours: body.heartbeat_hours });
    });
    expect(await setHeartbeat("host", "agent-1", 12, next, storage)).toBe(12);
    const sent = JSON.parse(String(next.mock.calls[0]?.[1]?.body)) as PendingHeartbeat;
    expect(sent.heartbeat_hours).toBe(12);
    expect(sent.operation_id).not.toBe(old?.operation_id);
    expect((await import("./host-heartbeat-client")).pendingHeartbeat("host", "agent-1", storage)).toBeNull();
  });

  it("passes an abort signal through readHeartbeat and reports a disconnected UI state", async () => {
    const transport = vi.fn<typeof fetch>(async (_path, init) => {
      expect(init?.signal).toBeInstanceOf(AbortSignal);
      return Response.json({ heartbeat_hours: 8 });
    });
    expect(await readHeartbeat("agent-1", transport, new AbortController().signal)).toBe(8);
    const disconnected = renderToStaticMarkup(<HeartbeatSettings agentId="agent-1"
      controls={{ hostId: "host", refresh() {}, available: false, preview: false }} />);
    expect(disconnected).toContain("unavailable while the Host is disconnected");
    expect(disconnected).not.toContain("Loading current cadence");
  });

  it("clears a definitively rejected change and lists all presets", async () => {
    const storage = memoryStorage();
    const rejected = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ message: "Invalid" }, { status: 422 }));
    await expect(setHeartbeat("host", "agent-1", 2, rejected, storage)).rejects.toThrow("Invalid");
    expect((await import("./host-heartbeat-client")).pendingHeartbeat("host", "agent-1", storage)).toBeNull();
    expect(HEARTBEAT_PRESETS).toEqual([0, 1, 2, 4, 6, 12, 24]);
    const html = renderToStaticMarkup(<HeartbeatSettings agentId="agent-1" controls={{ hostId: "host", refresh() {}, available: true, preview: true }} />);
    for (const label of ["Off", "1h", "2h", "4h", "6h", "12h", "24h"]) expect(html).toContain(`>${label}</button>`);
  });
});
