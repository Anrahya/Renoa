import { describe, expect, it } from "vitest";
import type { TaskEvent } from "@renoa/rcp-client/browser";
import { applyLiveActivity, clearLiveForDurableEvent, reduceLiveJournal, type LiveTaskState } from "./live-activity";

const taskId = "00000000-0000-0000-0000-000000000001";
const commandId = "00000000-0000-0000-0000-000000000002";
const otherCommandId = "00000000-0000-0000-0000-000000000099";

function executionEvent(sequence: number, kind: unknown, eventCommandId = commandId): TaskEvent {
  return {
    eventId: `00000000-0000-0000-0000-${String(sequence + 10).padStart(12, "0")}`,
    taskId,
    sequence,
    kind: {
      type: "execution_event",
      commandId: eventCommandId,
      event: {
        eventId: `00000000-0000-0000-0000-${String(sequence + 20).padStart(12, "0")}`,
        executionId: "00000000-0000-0000-0000-000000000003",
        sequence,
        recordedAtMs: 100 + sequence,
        kind: kind as Extract<TaskEvent["kind"], { type: "execution_event" }>["event"]["kind"],
      },
    },
  };
}

describe("ephemeral live activity", () => {
  it("accumulates contiguous numbered deltas and ignores duplicates and stale frames", () => {
    let state: LiveTaskState | undefined;
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: 0, text: "Hel" });
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: 1, text: "lo" });
    expect(state.draft).toBe("Hello");
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: 1, text: "!" });
    expect(state.draft).toBe("Hello");
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: 0, text: "A" });
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: -1, text: "ignored" });
    expect(state.draft).toBe("A");
  });

  it("drops an incomplete draft when a sequence gap or a new command skips the start", () => {
    let state = applyLiveActivity(undefined, commandId, { type: "text_delta", sequence: 0, text: "Hel" });
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: 2, text: "lo" });
    expect(state.draft).toBe("");
    expect(state.draftSequence).toBeNull();
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: 3, text: "still incomplete" });
    expect(state.draft).toBe("");
    state = applyLiveActivity(state, commandId, { type: "text_delta", sequence: 0, text: "fresh" });
    expect(state.draft).toBe("fresh");

    const missedStart = applyLiveActivity(undefined, commandId, { type: "text_delta", sequence: 2, text: "tail" });
    expect(missedStart.draft).toBe("");
    const otherCommand = applyLiveActivity(state, otherCommandId, { type: "text_delta", sequence: 1, text: "tail" });
    expect(otherCommand.draft).toBe("");
  });

  it("text_reset clears both the draft and the activity status", () => {
    let state = applyLiveActivity(undefined, commandId, { type: "text_delta", sequence: 0, text: "partial" });
    state = applyLiveActivity(state, commandId, { type: "activity", text: "Reading the logs" });
    expect(state.activity).toBe("Reading the logs");
    state = applyLiveActivity(state, commandId, { type: "text_reset" });
    expect(state.draft).toBe("");
    expect(state.activity).toBeNull();
    expect(state.draftSequence).toBeNull();
  });

  it("clears the draft on a durable progress note while keeping the working note in the status strip", () => {
    const live = reduceLiveJournal({}, taskId, commandId, { type: "text_delta", sequence: 0, text: "Checking..." });
    const withActivity = reduceLiveJournal(live, taskId, commandId, { type: "activity", text: "Reading" });
    const afterNote = clearLiveForDurableEvent(
      withActivity,
      executionEvent(7, { type: "assistant_message", text: "Found the config.", note: true }),
    );
    expect(afterNote[taskId]).toEqual({
      commandId,
      draft: "",
      draftSequence: null,
      activity: "Found the config.",
    });
    expect(afterNote[taskId]?.activity).toBe("Found the config.");
  });

  it("keeps live drafts separate from durable events and clears only matching durable completions", () => {
    const durable: TaskEvent[] = [executionEvent(1, { type: "turn_started" })];
    const snapshot = structuredClone(durable);
    const live = reduceLiveJournal({}, taskId, commandId, { type: "text_delta", sequence: 0, text: "draft text" });
    const withActivity = reduceLiveJournal(live, taskId, commandId, { type: "activity", text: "Checking tests" });
    expect(withActivity[taskId]?.draft).toBe("draft text");
    expect(durable).toEqual(snapshot);

    const otherResult = clearLiveForDurableEvent(
      withActivity,
      executionEvent(2, { type: "assistant_message", text: "old reply" }, otherCommandId),
    );
    expect(otherResult).toBe(withActivity);

    const afterMessage = clearLiveForDurableEvent(withActivity, executionEvent(3, { type: "assistant_message", text: "durable reply" }));
    expect(afterMessage[taskId]).toEqual({ ...withActivity[taskId], draft: "", draftSequence: null, activity: null });
    expect(withActivity[taskId]?.draft).toBe("draft text");

    const afterTerminal = clearLiveForDurableEvent(withActivity, executionEvent(4, { type: "execution_terminated", terminal: { status: "completed" } }));
    expect(afterTerminal[taskId]).toEqual({ ...withActivity[taskId], draft: "", draftSequence: null, activity: null });

    const anonymous = { [taskId]: { commandId: null, draft: "old", draftSequence: 0, activity: "x" } };
    expect(clearLiveForDurableEvent(anonymous, executionEvent(5, { type: "assistant_message", text: "done" }))[taskId]?.draft).toBe("");
    expect(clearLiveForDurableEvent(withActivity, executionEvent(6, { type: "tool_started", call_id: "c", name: "read", arguments: {} }))).toBe(withActivity);
  });
});
