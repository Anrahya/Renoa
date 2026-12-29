import { afterEach, describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { TaskEvent } from "@renoa/rcp-client/browser";
import { Workspace } from "./workspace";
import type { ControlRoomController } from "./use-control-room";
import type { LiveJournal } from "./live-activity";

const taskId = "00000000-0000-0000-0000-000000000010";
const events: TaskEvent[] = [
  {
    eventId: "00000000-0000-0000-0000-000000000001", taskId, sequence: 0,
    kind: {
      type: "command_submitted",
      command: {
        commandId: "00000000-0000-0000-0000-000000000002", principalId: "00000000-0000-0000-0000-000000000003",
        surface: "control_room", target: "workspace:renoa", input: { type: "text", text: "Inspect the repo" },
      },
    },
  },
  {
    eventId: "00000000-0000-0000-0000-000000000004", taskId, sequence: 1,
    kind: {
      type: "execution_event", commandId: "00000000-0000-0000-0000-000000000002",
      event: {
        eventId: "00000000-0000-0000-0000-000000000005", executionId: "00000000-0000-0000-0000-000000000006",
        sequence: 0, recordedAtMs: 100, kind: { type: "tool_started", call_id: "call-1", name: "read_file", arguments: { path: "README.md" }, activity: "Reading the readme" },
      },
    },
  },
  {
    eventId: "00000000-0000-0000-0000-000000000007", taskId, sequence: 2,
    kind: {
      type: "execution_event", commandId: "00000000-0000-0000-0000-000000000002",
      event: {
        eventId: "00000000-0000-0000-0000-000000000008", executionId: "00000000-0000-0000-0000-000000000006",
        sequence: 1, recordedAtMs: 200, kind: { type: "assistant_message", text: "**Done** with `README.md`" },
      },
    },
  },
];
const live: LiveJournal = {
  [taskId]: { commandId: "00000000-0000-0000-0000-000000000009", draft: "streaming **draft**", draftSequence: 0, activity: "Checking tests" },
};

const control: ControlRoomController = {
  connection: "connected", error: null, tasks: [{ taskId, target: "workspace:renoa", status: "working", throughSequence: 2 }],
  events: { [taskId]: events }, selectedTaskId: taskId, attachedTaskIds: new Set([taskId]), live,
  pendingCount: 0, busy: false, savedPrincipalId: "00000000-0000-0000-0000-000000000003",
  unlock: async () => undefined, register: async () => undefined, reconnect: async () => undefined,
  leave: async () => undefined, refresh: async () => undefined, selectTask: async () => undefined,
  submit: async () => undefined, retryPending: async () => undefined,
};

afterEach(() => vi.unstubAllGlobals());

describe("unified task workspace", () => {
  it("renders durable markdown, humanized tool steps, live drafts and steer/queue controls", () => {
    vi.stubGlobal("window", { location: { hash: "", search: "" } });
    const html = renderToStaticMarkup(<Workspace control={control} />);
    expect(html).toContain("Search or run a command");
    expect(html).toContain("Home");
    expect(html).toContain("Connections");
    expect(html).toContain("Steer now");
    expect(html).toContain("Queue next");
    expect(html).toContain("Read · Reading the readme");
    expect(html).toContain("<strong>Done</strong>");
    expect(html).toContain("streaming <strong>draft</strong>");
    expect(html).toContain("Checking tests");
    expect(html).toContain("README.md");
  });
});
