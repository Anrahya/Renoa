import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { ArtifactFrame, PreviewPanel } from "./preview-panel";
import { appArtifactFromHost, shareArtifact, siteArtifactFromHost, type PreviewArtifact } from "./artifact-model";
import type { HostLiveApp, HostSite } from "./host-artifacts-client";

const SHARE = "0f0e0d0c-0b0a-4908-8706-050403020100";
const share = shareArtifact(`/s/${SHARE}`, "report.html")!;
const site = siteArtifactFromHost({
  name: "demo", agent_id: "agent", source_folder: "dist", file_count: 3, total_bytes: 12,
  published_at_ms: 200, path: "/sites/demo/", url: "https://sites.example.com/sites/demo/",
} satisfies HostSite);
const app = appArtifactFromHost({
  name: "preview", agent_id: "agent", source_folder: "app", command: "python3 server.py", port: 20001,
  state: "running", failure_reason: null, updated_at_ms: 300, last_active_ms: 400,
  path: "/apps/preview/", url: "https://sites.example.com/apps/preview/",
} satisfies HostLiveApp);

function renderPanel(artifacts: readonly PreviewArtifact[], selectedId: string | null, takeover = false) {
  return renderToStaticMarkup(<PreviewPanel
    artifacts={artifacts}
    selectedId={selectedId}
    takeover={takeover}
    busy={false}
    loading={false}
    notice={null}
    error={null}
    onSelect={() => undefined}
    onDismiss={() => undefined}
    onTakeover={() => undefined}
    onRefresh={() => undefined}
    onUnpublish={() => undefined}
    onStopApp={() => undefined}
  />);
}

describe("artifact preview panel", () => {
  it("frames a share on the coordinator origin with no referrer and offers takeover and new-tab actions", () => {
    const html = renderPanel([share], share.id);
    expect(html).toContain(`src="/s/${SHARE}"`);
    expect(html.toLowerCase()).toContain('referrerpolicy="no-referrer"');
    expect(html).toContain('title="Preview of report.html"');
    expect(html).toContain('role="tablist"');
    expect(html).toContain("Expand");
    expect(html).toContain('href="/s/' + SHARE + '"');
    expect(html).toContain('target="_blank"');
    expect(html).toContain('rel="noreferrer noopener"');
  });

  it("frames validated cross-origin site and app urls, and shows calm guidance when the gateway url is absent", () => {
    const siteHtml = renderPanel([site, app], site.id);
    expect(siteHtml).toContain('src="https://sites.example.com/sites/demo/"');
    expect(siteHtml).toContain("Unpublish");
    const appHtml = renderPanel([site, app], app.id);
    expect(appHtml).toContain('src="https://sites.example.com/apps/preview/"');
    expect(appHtml).toContain("Stop app");
    expect(appHtml).toContain("Running");

    const absent = renderPanel([{ ...site, url: null }], site.id);
    expect(absent).not.toContain("<iframe");
    expect(absent).toContain("site_origin");
    expect(absent).toContain("Preview needs the Host gateway");
  });

  it("refuses an unsafe url even if an artifact bypasses parsing", () => {
    const unsafeSite = { ...site, url: "javascript:alert(1)" };
    const html = renderToStaticMarkup(<ArtifactFrame artifact={unsafeSite} />);
    expect(html).not.toContain("<iframe");
    expect(html).not.toContain("javascript:");
    expect(html).toContain("Preview needs the Host gateway");
    const badShare = { ...share, path: "//evil.example/s/1" };
    const shareHtml = renderToStaticMarkup(<ArtifactFrame artifact={badShare} />);
    expect(shareHtml).not.toContain("<iframe");
    expect(shareHtml).toContain("cannot be previewed");
  });

  it("switches to takeover with a Back to split control", () => {
    const html = renderPanel([share], share.id, true);
    expect(html).toContain("preview-takeover");
    expect(html).toContain("Back to split");
    expect(html).not.toContain(">Expand<");
  });
});
