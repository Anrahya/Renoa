import { describe, expect, it } from "vitest";
import type { ExecutionEventKind, TaskEvent } from "@renoa/rcp-client/browser";
import type { HostLiveApp, HostSite } from "./host-artifacts-client";
import {
  extractTaskArtifacts, initialArtifactPanelState, mergeArtifacts, newestTaskArtifactId,
  reduceArtifactPanel, safeSharePath, shareArtifact, sharePathFromHref,
} from "./artifact-model";

const SHARE = "0f0e0d0c-0b0a-4908-8706-050403020100";
const SHARE_TWO = "1f1e1d1c-1b1a-4918-8716-151413121110";
const SHARE_THREE = "2f2e2d2c-2b2a-4928-8726-252423222120";
const TASK = "00000000-0000-0000-0000-000000000010";
const COMMAND = "00000000-0000-0000-0000-000000000020";
const EXECUTION = "00000000-0000-0000-0000-000000000030";

function toolStarted(sequence: number, call: string, name: string, args: unknown = {}): TaskEvent {
  return event(sequence, { type: "tool_started", call_id: call, name, arguments: args });
}
function toolFinished(sequence: number, call: string, output: string, isError = false): TaskEvent {
  return event(sequence, { type: "tool_finished", call_id: call, output, is_error: isError });
}
function assistant(sequence: number, text: string): TaskEvent {
  return event(sequence, { type: "assistant_message", text });
}
function event(sequence: number, kind: ExecutionEventKind): TaskEvent {
  const suffix = String(sequence + 100).padStart(12, "0");
  return {
    eventId: `00000000-0000-0000-0000-${suffix}`,
    taskId: TASK,
    sequence,
    kind: {
      type: "execution_event",
      commandId: COMMAND,
      event: {
        eventId: `10000000-0000-0000-0000-${suffix}`,
        executionId: EXECUTION,
        sequence,
        recordedAtMs: 1_000 + sequence,
        kind,
      },
    },
  };
}

const hostSite: HostSite = {
  name: "demo", agent_id: "agent-1", source_folder: "dist", file_count: 3, total_bytes: 12,
  published_at_ms: 200, path: "/sites/demo/", url: "https://sites.example.com/sites/demo/",
};
const hostApp: HostLiveApp = {
  name: "preview", agent_id: "agent-1", source_folder: "app", command: "python3 server.py", port: 20001,
  state: "running", failure_reason: null, updated_at_ms: 300, last_active_ms: 400,
  path: "/apps/preview/", url: "https://sites.example.com/apps/preview/",
};

describe("validated artifact paths and discovery", () => {
  it("accepts only lowercase /s/<uuid> share paths and rejects script, traversal and uppercase forms", () => {
    expect(safeSharePath(`/s/${SHARE}`)).toBe(`/s/${SHARE}`);
    expect(sharePathFromHref(`/s/${SHARE}`)).toBe(`/s/${SHARE}`);
    for (const bad of [
      "javascript:alert(1)", `//evil.example/s/${SHARE}`, `/s/${SHARE.toUpperCase()}`,
      `/s/${SHARE}/extra`, `/s/${SHARE}?ticket=x`, `s/${SHARE}`, `/s/${SHARE.slice(0, -1)}A`,
    ]) {
      expect(safeSharePath(bad)).toBeNull();
      expect(sharePathFromHref(bad)).toBeNull();
    }
    expect(shareArtifact(`/s/${SHARE}`)?.id).toBe(`share:${SHARE}`);
    expect(shareArtifact(`/s/${SHARE.toUpperCase()}`)).toBeNull();
  });

  it("extracts newest-first shares and tool artifacts from durable task events", () => {
    const artifacts = extractTaskArtifacts([
      toolStarted(1, "c1", "share_file", { path: "report.md" }),
      toolFinished(2, "c1", `Shared report.md. Put this link in your reply exactly as it is: [report.md](/s/${SHARE})`),
      toolStarted(3, "c2", "site_manage", { action: "publish" }),
      toolFinished(4, "c2", "Published [demo](https://sites.example.com/sites/demo/) (3 files, 12 bytes)."),
      toolStarted(5, "c3", "app_manage", { action: "start" }),
      toolFinished(6, "c3", "Started [preview](https://sites.example.com/apps/preview/) (state=running, port=127.0.0.1:20001, command=`python3 server.py`)"),
      toolStarted(7, "c4", "share_file", { path: "secret.txt" }),
      toolFinished(8, "c4", `Shared secret.txt. [secret.txt](/s/${SHARE_TWO})`, true),
      assistant(9, "Here it is: [the plan](/s/<x>) and [the real plan](/s/0f0e0d0c-0b0a-4908-8706-050403020100)."),
    ]);
    expect(artifacts.map((artifact) => artifact.id)).toEqual([
      "app:preview", "site:demo", `share:${SHARE}`,
    ]);
    expect(artifacts.find((artifact) => artifact.id === `share:${SHARE}`)).toMatchObject({ kind: "share", name: "the real plan", path: `/s/${SHARE}` });
    expect(artifacts[0]).toMatchObject({ kind: "app", name: "preview", state: "running", url: null });
    expect(artifacts[1]).toMatchObject({ kind: "site", name: "demo", url: null, path: "/sites/demo/" });
    expect(artifacts.some((artifact) => artifact.id === `share:${SHARE_TWO}`)).toBe(false);
  });

  it("never derives a trusted url from a third-party origin named only in task text", () => {
    const task = extractTaskArtifacts([
      assistant(1, "Published [demo](https://evil.example/sites/demo/) and [preview](https://evil.example/apps/preview/)."),
    ]);
    const fallback = mergeArtifacts(task, null, null);
    expect(fallback.map((artifact) => artifact.id)).toEqual(["site:demo", "app:preview"]);
    for (const artifact of fallback) {
      if (artifact.kind !== "share") expect(artifact.url).toBeNull();
    }
    const trusted = mergeArtifacts(task, [hostSite], [hostApp]);
    expect(trusted.find((artifact) => artifact.id === "site:demo")).toMatchObject({ url: hostSite.url, origin: "host" });
    expect(trusted.find((artifact) => artifact.id === "app:preview")).toMatchObject({ url: hostApp.url, origin: "host" });
    expect(JSON.stringify(trusted)).not.toContain("evil.example");
  });

  it("keeps task artifacts as fallback until host lists load, then trusts the Host lists", () => {
    const task = extractTaskArtifacts([
      toolStarted(1, "c1", "share_file"),
      toolFinished(2, "c1", `[report](/s/${SHARE})`),
      toolStarted(3, "c2", "site_manage"),
      toolFinished(4, "c2", "Published [old](https://sites.example.com/sites/old/)"),
      toolStarted(5, "c3", "app_manage"),
      toolFinished(6, "c3", "Started [preview](https://sites.example.com/apps/preview/) (state=running)"),
    ]);
    const fallback = mergeArtifacts(task, null, null);
    expect(fallback.map((artifact) => artifact.id)).toEqual([
      `share:${SHARE}`, "site:old", "app:preview",
    ]);
    for (const artifact of fallback) {
      if (artifact.kind !== "share") expect(artifact.url).toBeNull();
    }
    const merged = mergeArtifacts(task, [{ ...hostSite, url: null }], [{ ...hostApp, state: "stopped" }]);
    expect(merged.map((artifact) => artifact.id)).toEqual([`share:${SHARE}`, "site:demo", "app:preview"]);
    expect(merged[1]).toMatchObject({ kind: "site", url: null, fileCount: 3 });
    expect(merged[2]).toMatchObject({ kind: "app", state: "stopped" });
  });
});

describe("artifact panel selection and pinning", () => {
  const first = shareArtifact(`/s/${SHARE}`)!;
  const second = shareArtifact(`/s/${SHARE_TWO}`, "new report")!;

  it("auto-opens and selects the newest task artifact, pins user choices, and reopens only for a new distinct artifact", () => {
    let state = reduceArtifactPanel(initialArtifactPanelState, {
      type: "sync", artifacts: [second, first], newestTaskArtifactId: second.id,
    });
    expect(state).toMatchObject({ open: true, selectedId: second.id, dismissed: false });
    expect(newestTaskArtifactId([second, first])).toBe(second.id);

    state = reduceArtifactPanel(state, { type: "select", id: first.id });
    expect(state).toMatchObject({ open: true, selectedId: first.id, pinnedId: first.id });
    state = reduceArtifactPanel(state, {
      type: "sync", artifacts: [second, first], newestTaskArtifactId: second.id,
    });
    expect(state.selectedId).toBe(first.id);

    state = reduceArtifactPanel(state, { type: "dismiss" });
    expect(state).toMatchObject({ open: false, dismissed: true, pinnedId: null });
    state = reduceArtifactPanel(state, {
      type: "sync", artifacts: [second, first], newestTaskArtifactId: second.id,
    });
    expect(state.open).toBe(false);
    const newest = shareArtifact(`/s/${SHARE_THREE}`, "new")!;
    state = reduceArtifactPanel(state, {
      type: "sync", artifacts: [newest, first], newestTaskArtifactId: newest.id,
    });
    expect(state).toMatchObject({ open: true, selectedId: newest.id, dismissed: false });

    state = reduceArtifactPanel(state, { type: "open", artifacts: [newest, second, first] });
    expect(state.selectedId).toBe(newest.id);
  });

  it("re-mentioning an already-seen share preserves insertion order and never reopens a dismissed panel", () => {
    const firstEvents = [assistant(1, `First: [plan](/s/${SHARE}).`)];
    const initial = extractTaskArtifacts(firstEvents);
    expect(initial.map((artifact) => artifact.id)).toEqual([`share:${SHARE}`]);
    let state = reduceArtifactPanel(initialArtifactPanelState, {
      type: "sync", artifacts: initial, newestTaskArtifactId: newestTaskArtifactId(initial),
    });
    expect(state).toMatchObject({ open: true, selectedId: `share:${SHARE}` });
    state = reduceArtifactPanel(state, { type: "dismiss" });
    expect(state).toMatchObject({ open: false, dismissed: true });

    const repeated = extractTaskArtifacts([...firstEvents, assistant(2, `Again: [plan](/s/${SHARE}).`)]);
    expect(repeated.map((artifact) => artifact.id)).toEqual([`share:${SHARE}`]);
    state = reduceArtifactPanel(state, {
      type: "sync", artifacts: repeated, newestTaskArtifactId: newestTaskArtifactId(repeated),
    });
    expect(state).toMatchObject({ open: false, dismissed: true });

    const withNewer = extractTaskArtifacts([
      assistant(1, `First: [plan](/s/${SHARE}).`),
      assistant(2, `Second: [other](/s/${SHARE_TWO}).`),
      assistant(3, `Again: [plan](/s/${SHARE}).`),
    ]);
    expect(withNewer.map((artifact) => artifact.id)).toEqual([`share:${SHARE_TWO}`, `share:${SHARE}`]);
  });

  it("falls back to the first available artifact when the selected one disappears", () => {
    let state = reduceArtifactPanel(initialArtifactPanelState, {
      type: "sync", artifacts: [second, first], newestTaskArtifactId: second.id,
    });
    state = reduceArtifactPanel(state, { type: "sync", artifacts: [first], newestTaskArtifactId: null });
    expect(state.selectedId).toBe(first.id);
    expect(state.open).toBe(true);
  });
});

