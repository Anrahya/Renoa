import { afterEach, describe, expect, it, vi } from "vitest";
import {
  fetchHostApps, fetchHostSites, parseHostApps, parseHostSites, parseHostUnpublish,
  safeArtifactUrl, stopHostApp, unpublishHostSite,
} from "./host-artifacts-client";

const site = {
  name: "demo",
  agent_id: "00000000-0000-0000-0000-000000000001",
  source_folder: "dist",
  file_count: 3,
  total_bytes: 12,
  published_at_ms: 200,
  path: "/sites/demo/",
  url: "https://sites.example.com/sites/demo/",
};
const app = {
  name: "preview",
  agent_id: "00000000-0000-0000-0000-000000000001",
  source_folder: "app",
  command: "python3 server.py",
  port: 20001,
  state: "running",
  updated_at_ms: 300,
  last_active_ms: 400,
  path: "/apps/preview/",
  url: "https://sites.example.com/apps/preview/",
};
const stopped = { ...app, state: "failed", failure_reason: "exited with status 1" };

afterEach(() => vi.useRealTimers());

describe("Host artifact client", () => {
  it("decodes exactly the Rust control shape, including omitted urls", () => {
    const noUrl: Partial<typeof site> = { ...site };
    delete noUrl.url;
    const parsedSites = parseHostSites({ sites: [site, { ...noUrl, name: "plain", path: "/sites/plain/" }] });
    expect(parsedSites[0]).toMatchObject({ name: "demo", file_count: 3, path: "/sites/demo/", url: site.url });
    expect(parsedSites[1]?.url).toBeNull();
    expect("unknown" in (parsedSites[0] ?? {})).toBe(false);

    const parsedApps = parseHostApps({ apps: [app, stopped] });
    expect(parsedApps[0]).toMatchObject({ name: "preview", state: "running", url: app.url, failure_reason: null });
    expect(parsedApps[1]).toMatchObject({ state: "failed", failure_reason: "exited with status 1" });
    expect(parsedApps[1]?.url).toBe(app.url);
  });

  it("rejects malformed payloads, mismatched paths and unsafe artifact urls", () => {
    expect(() => parseHostSites({ sites: [{ ...site, path: "/sites/other/" }] })).toThrow(/incompatible/);
    expect(() => parseHostSites({ sites: [{ ...site, name: "Bad Name" }] })).toThrow(/incompatible/);
    expect(() => parseHostApps({ apps: [{ ...app, port: 0 }] })).toThrow(/incompatible/);
    expect(() => parseHostApps({ apps: [{ ...app, state: "starting" }] })).toThrow(/incompatible/);
    for (const unsafe of [
      "javascript:alert(1)", "data:text/html,hi", "//evil.example/apps/preview/",
      "/sites/demo/", "https://sites.example.com/\n/apps/preview/", "file:///etc/passwd",
    ]) {
      expect(safeArtifactUrl(unsafe)).toBeNull();
      expect(() => parseHostSites({ sites: [{ ...site, url: unsafe }] })).toThrow(/unsafe|incompatible/);
    }
    expect(safeArtifactUrl("https://sites.example.com/sites/demo/")).toBe("https://sites.example.com/sites/demo/");
    expect(() => parseHostUnpublish({ name: "demo" })).toThrow(/incompatible/);
  });

  it("lists, unpublishes and stops at the exact Host routes", async () => {
    const transport = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ sites: [site] }))
      .mockResolvedValueOnce(Response.json({ name: "demo", unpublished: true }))
      .mockResolvedValueOnce(Response.json({ apps: [app] }))
      .mockResolvedValueOnce(Response.json(stopped));
    expect((await fetchHostSites(transport))[0]?.url).toBe(site.url);
    expect(await unpublishHostSite("demo", transport)).toEqual({ name: "demo", unpublished: true });
    expect((await fetchHostApps(transport))[0]?.state).toBe("running");
    expect((await stopHostApp("preview", transport)).failure_reason).toBe("exited with status 1");
    expect(transport.mock.calls.map((call) => call[0])).toEqual([
      "/v1/host/sites",
      "/v1/host/sites/demo/unpublish",
      "/v1/host/apps",
      "/v1/host/apps/preview/stop",
    ]);
    expect(transport.mock.calls[1]?.[1]).toMatchObject({ method: "POST", credentials: "same-origin", cache: "no-store" });
    expect(transport.mock.calls[3]?.[1]).toMatchObject({ method: "POST" });
  });

  it("surfaces Host refusals clearly and gives up after the 20 second timeout", async () => {
    const refused = vi.fn<typeof fetch>().mockResolvedValue(
      Response.json({ code: "site_not_found", message: "Nothing is published at this address." }, { status: 404 }),
    );
    await expect(unpublishHostSite("missing", refused)).rejects.toThrow("Nothing is published at this address.");
    const unauthorized = vi.fn<typeof fetch>().mockResolvedValue(new Response(null, { status: 401 }));
    await expect(fetchHostApps(unauthorized)).rejects.toThrow(/Sign in as the Host owner/);

    vi.useFakeTimers();
    const hanging = vi.fn<typeof fetch>((_path, init) => new Promise<Response>((_resolve, reject) => {
      init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
    }));
    const pending = fetchHostSites(hanging);
    const expectation = expect(pending).rejects.toThrow("The Host took too long to answer. Retry in a moment.");
    await vi.advanceTimersByTimeAsync(20_000);
    await expectation;
  });

  it("forwards caller cancellation to the request signal", async () => {
    const controller = new AbortController();
    let seen: AbortSignal | undefined;
    const transport = vi.fn<typeof fetch>((_path, init) => {
      seen = init?.signal ?? undefined;
      return new Promise<Response>((_resolve, reject) => {
        init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
      });
    });
    const pending = fetchHostSites(transport, controller.signal);
    controller.abort();
    await expect(pending).rejects.toBeTruthy();
    expect(seen?.aborted).toBe(true);
  });
});
