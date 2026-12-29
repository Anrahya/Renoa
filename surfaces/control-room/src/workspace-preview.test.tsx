import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { TaskEvent } from "@renoa/rcp-client/browser";
import { Workspace } from "./workspace";
import type { ControlRoomController } from "./use-control-room";

const SHARE = "0f0e0d0c-0b0a-4908-8706-050403020100";
const taskId = "00000000-0000-0000-0000-000000000010";
const events: TaskEvent[] = [{
  eventId: "00000000-0000-0000-0000-000000000008", taskId, sequence: 1,
  kind: {
    type: "execution_event", commandId: "00000000-0000-0000-0000-000000000002",
    event: {
      eventId: "00000000-0000-0000-0000-000000000009",
      executionId: "00000000-0000-0000-0000-000000000006",
      sequence: 0, recordedAtMs: 100,
      kind: { type: "assistant_message", text: `Open [the plan](/s/${SHARE}).` },
    },
  },
}];

const control: ControlRoomController = {
  connection: "connected", error: null, tasks: [{ taskId, target: "workspace:renoa", status: "idle", throughSequence: 1 }],
  events: { [taskId]: events }, selectedTaskId: taskId, attachedTaskIds: new Set([taskId]), live: {},
  pendingCount: 0, busy: false, savedPrincipalId: "00000000-0000-0000-0000-000000000003",
  unlock: async () => undefined, register: async () => undefined, reconnect: async () => undefined,
  leave: async () => undefined, refresh: async () => undefined, selectTask: async () => undefined,
  submit: async () => undefined, retryPending: async () => undefined,
};

const evilControl: ControlRoomController = {
  ...control,
  events: {
    [taskId]: [{
      ...events[0]!,
      kind: {
        type: "execution_event", commandId: "00000000-0000-0000-0000-000000000002",
        event: {
          eventId: "00000000-0000-0000-0000-000000000019",
          executionId: "00000000-0000-0000-0000-000000000006",
          sequence: 1, recordedAtMs: 200,
          kind: { type: "assistant_message", text: "See [demo](https://evil.example/sites/demo/)." },
        },
      },
    }],
  },
};

describe("workspace split-pane preview", () => {
  it("opens the newest task artifact beside the transcript and frames a validated share path", () => {
    vi.stubGlobal("window", { location: { hash: "", search: "" } });
    const html = renderToStaticMarkup(<Workspace control={control} />);
    expect(html).toContain("with-preview");
    expect(html).toContain('aria-label="Artifact preview"');
    expect(html).toContain(`src="/s/${SHARE}"`);
    expect(html).toContain(`href="/s/${SHARE}"`);
    expect(html).toContain("Open in new tab");
    vi.unstubAllGlobals();
  });
  it("never frames a third-party site named only in assistant text while Host lists are unloaded", () => {
    vi.stubGlobal("window", { location: { hash: "", search: "" } });
    const html = renderToStaticMarkup(<Workspace control={evilControl} />);
    expect(html).not.toContain("<iframe");
    expect(html).not.toContain('src="https://evil.example');
    expect(html).not.toContain("Open in new tab");
    expect(html).toContain("Preview needs the Host gateway");
    vi.unstubAllGlobals();
  });

});
