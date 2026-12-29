import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { HostArtifactsView } from "./host-artifacts-view";
import type { HostArtifactsController } from "./use-host-artifacts";

const controller: HostArtifactsController = {
  sites: [{
    name: "demo", agent_id: "agent-1", source_folder: "dist", file_count: 3, total_bytes: 12,
    published_at_ms: 200, path: "/sites/demo/", url: "https://sites.example.com/sites/demo/",
  }],
  apps: [{
    name: "preview", agent_id: "agent-1", source_folder: "app", command: "python3 server.py", port: 20001,
    state: "running", failure_reason: null, updated_at_ms: 300, last_active_ms: 400,
    path: "/apps/preview/", url: "https://sites.example.com/apps/preview/",
  }],
  loading: false,
  busy: false,
  error: null,
  notice: null,
  refresh: () => undefined,
  unpublish: async () => undefined,
  stopApp: async () => undefined,
};

describe("Host Work artifacts view", () => {
  it("lists published sites and live apps with inspect controls", () => {
    const html = renderToStaticMarkup(<HostArtifactsView artifacts={controller} />);
    expect(html).toContain('aria-label="Published sites"');
    expect(html).toContain('aria-label="Live apps"');
    expect(html).toContain("demo");
    expect(html).toContain("preview");
    expect(html).toContain("Running · /apps/preview/");
    expect(html).toContain("3 files · /sites/demo/");
  });

  it("shows explicit errors and a retry action", () => {
    const html = renderToStaticMarkup(<HostArtifactsView artifacts={{ ...controller, error: "The Host took too long to answer." }} />);
    expect(html).toContain('role="alert"');
    expect(html).toContain("The Host took too long to answer.");
    expect(html).toContain("Retry");
  });
});
