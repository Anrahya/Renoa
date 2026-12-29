import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import {
  fetchAgentApps, parseAgentApps, requestAgentAppAuthorization, setAgentAppEnabled, UnavailableError,
} from "./host-agent-apps-client";
import { safeHref } from "./host-markdown";
import { AgentAppsSection } from "./host-agent-apps";
import type { HostSnapshot } from "./host-contract";

const apps = {
  apps: [
    { connection: "mail", name: "Personal inbox", endpoint: "http://127.0.0.1:9000/mcp", on: true, auth: { method: "oauth", status: "connected" }, last_error: null },
    { connection: "drive", endpoint: "http://127.0.0.1:9001/mcp", on: false },
  ],
};
const host: HostSnapshot = {
  host_id: "host", agents: [{ id: "agent-1", name: "Arcee", created_by: null, preset_id: null }],
  sessions: [], automations: [], plugins: [], skills: [],
  connections: [{ id: "mail", catalog_available: true, tool_count: 4, selected_by_agents: ["agent-1"] }],
};

describe("interactive connectors client", () => {
  it("consumes the real Host app shape and ignores fields the Host does not produce", () => {
    const parsed = parseAgentApps(apps);
    expect(parsed[0]).toEqual({ connection: "mail", name: "Personal inbox", endpoint: "http://127.0.0.1:9000/mcp", on: true });
    expect(parsed[1]).toEqual({ connection: "drive", name: null, endpoint: "http://127.0.0.1:9001/mcp", on: false });
    expect("auth" in (parsed[0] ?? {})).toBe(false);
    expect("last_error" in (parsed[0] ?? {})).toBe(false);
  });

  it("lists, toggles, and requests reconnect at the documented per-agent paths", async () => {
    const transport = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json(apps))
      .mockResolvedValueOnce(Response.json(apps))
      .mockResolvedValueOnce(Response.json({ setup_url: "https://provider.example/authorize?state=one" }));
    expect((await fetchAgentApps("agent-1", transport))[0]?.on).toBe(true);
    await setAgentAppEnabled("agent-1", "mail", false, transport);
    const authorized = await requestAgentAppAuthorization("agent-1", "mail", transport, safeHref);
    expect(authorized).toEqual({ kind: "setup_url", url: "https://provider.example/authorize?state=one" });
    expect(transport.mock.calls.map((call) => call[0])).toEqual([
      "/v1/host/agents/agent-1/apps",
      "/v1/host/agents/agent-1/apps/mail/enabled",
      "/v1/host/agents/agent-1/apps/mail/authorize",
    ]);
    expect(transport.mock.calls[1]?.[1]).toMatchObject({ method: "POST", body: '{"enabled":false}' });
    expect(transport.mock.calls[2]?.[1]).toMatchObject({ method: "POST" });
  });

  it("reports 404, 409 and 503 reconnect errors clearly and rejects unsafe links", async () => {
    for (const status of [404, 405, 409, 503]) {
      const unavailable = vi.fn<typeof fetch>().mockResolvedValue(Response.json({}, { status }));
      await expect(requestAgentAppAuthorization("agent-1", "mail", unavailable, safeHref)).rejects.toBeInstanceOf(UnavailableError);
    }
    const conflict = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ message: "App is temporarily unavailable" }, { status: 409 }));
    await expect(requestAgentAppAuthorization("agent-1", "mail", conflict, safeHref)).rejects.toThrow("App is temporarily unavailable");
    const alreadyAuthorized = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ connection: "mail", status: "authorized" }));
    expect(await requestAgentAppAuthorization("agent-1", "mail", alreadyAuthorized, safeHref)).toEqual({ kind: "authorized" });
    const unsafe = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ setup_url: "javascript:alert(1)" }));
    await expect(requestAgentAppAuthorization("agent-1", "mail", unsafe, safeHref)).rejects.toThrow(/unsafe sign-in link/);
  });

  it("renders working toggles and reconnect in the live configuration panel", () => {
    const controls = { hostId: "host", refresh() {}, available: true, preview: false };
    const html = renderToStaticMarkup(<AgentAppsSection host={host} agent={host.agents[0]!} controls={controls} />);
    expect(html).toContain('aria-label="mail: selected"');
    expect(html).toContain("Reconnect");
    expect(html).not.toContain("Selection editing is not available yet");
    expect(html).not.toContain('disabled="" aria-label="mail: selected"');
  });
});
