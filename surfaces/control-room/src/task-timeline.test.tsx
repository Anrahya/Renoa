import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { TaskEvent } from "@renoa/rcp-client/browser";
import { TaskTranscript } from "./task-timeline";

const taskId = "00000000-0000-0000-0000-000000000010";
const commandId = "00000000-0000-0000-0000-000000000020";

function executionEvent(sequence: number, kind: unknown): TaskEvent {
  return {
    eventId: `00000000-0000-0000-0000-${String(sequence + 1).padStart(12, "0")}`,
    taskId,
    sequence,
    kind: {
      type: "execution_event",
      commandId,
      event: {
        eventId: `00000000-0000-0000-0000-${String(sequence + 100).padStart(12, "0")}`,
        executionId: "00000000-0000-0000-0000-000000000030",
        sequence,
        recordedAtMs: 1_788_278_400_000 + sequence,
        kind,
      },
    },
  } as TaskEvent;
}

describe("task transcript progress notes", () => {
  it("renders notes as literal plain text and never as markdown links", () => {
    const html = renderToStaticMarkup(
      <TaskTranscript
        events={[
          executionEvent(0, {
            type: "assistant_message",
            text: "Checking **[click](https://evil.test)** next",
            note: true,
          }),
        ]}
        live={undefined}
      />,
    );
    expect(html).toContain("transcript-progress-note");
    expect(html).toContain("[click](https://evil.test)");
    expect(html).toContain("**");
    expect(html).not.toContain("<a ");
    expect(html).not.toContain("href=");
    expect(html).not.toContain("<strong>");
  });

  it("keeps notes ordered inline before the tool steps they announce and leaves replies as markdown", () => {
    const html = renderToStaticMarkup(
      <TaskTranscript
        events={[
          executionEvent(0, { type: "assistant_message", text: "First I read the readme.", note: true }),
          executionEvent(1, {
            type: "tool_started",
            call_id: "call-1",
            name: "read_file",
            arguments: { path: "README.md" },
            activity: "Reading the readme",
          }),
          executionEvent(2, {
            type: "tool_finished",
            call_id: "call-1",
            output: "done",
            is_error: false,
          }),
          executionEvent(3, { type: "assistant_message", text: "**Done** with it." }),
        ]}
        live={undefined}
      />,
    );
    const noteIndex = html.indexOf("First I read the readme.");
    const toolIndex = html.indexOf("Read · Reading the readme");
    const replyIndex = html.indexOf("<strong>Done</strong>");
    expect(noteIndex).toBeGreaterThanOrEqual(0);
    expect(toolIndex).toBeGreaterThan(noteIndex);
    expect(replyIndex).toBeGreaterThan(toolIndex);
  });

  it("omits a duplicate live activity sentence when it repeats the newest progress note", () => {
    const longNote = `${"a".repeat(140)} end`;
    const derived = longNote.slice(0, 120);
    const duplicate = renderToStaticMarkup(
      <TaskTranscript
        events={[executionEvent(0, { type: "assistant_message", text: longNote, note: true })]}
        live={{ commandId, draft: "", draftSequence: null, activity: derived }}
      />,
    );
    expect(duplicate).toContain("transcript-progress-note");
    expect(duplicate).toContain(longNote);
    expect(duplicate).not.toContain("transcript-live-activity");

    const distinct = renderToStaticMarkup(
      <TaskTranscript
        events={[executionEvent(0, { type: "assistant_message", text: longNote, note: true })]}
        live={{ commandId, draft: "", draftSequence: null, activity: "Reading another file" }}
      />,
    );
    expect(distinct).toContain("transcript-live-activity");
    expect(distinct).toContain("Reading another file");
  });
});
