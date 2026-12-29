import type { TaskEvent } from "@renoa/rcp-client/browser";

type TranscriptEntry =
  | { readonly kind: "user"; readonly id: string; readonly text: string }
  | {
      readonly kind: "assistant";
      readonly id: string;
      readonly text: string;
      readonly recordedAtMs: number;
      /** A short mid-turn progress note, rendered as plain text instead of Markdown. */
      readonly note: boolean;
    }
  | {
      readonly kind: "tool";
      readonly id: string;
      readonly callId: string;
      readonly name: string;
      readonly label: string;
      readonly activity: string | null;
      readonly arguments: unknown;
      readonly output: string | null;
      readonly isError: boolean;
      readonly finished: boolean;
    }
  | { readonly kind: "status"; readonly id: string; readonly label: string; readonly tone: "success" | "danger" | "muted"; readonly detail: string };

const TOOL_LABELS: Readonly<Record<string, string>> = {
  bash: "Bash", shell: "Bash", terminal: "Bash", exec: "Bash", execute: "Bash", run_command: "Bash", command: "Bash",
  read: "Read", read_file: "Read", view: "Read", cat: "Read", open_file: "Read",
  edit: "Edit", write: "Edit", write_file: "Edit", patch: "Edit", apply_patch: "Edit", multiedit: "Edit", replace: "Edit",
  grep: "Search", search: "Search", search_files: "Search", find: "Search", glob: "Search", list_files: "Search", list_dir: "Search",
  web_search: "Web · Browse", web_fetch: "Web · Browse", browse: "Web · Browse", browser: "Web · Browse", fetch: "Web · Browse", search_web: "Web · Browse",
};

function friendlyToolName(name: string): string {
  const key = name.trim().toLocaleLowerCase().replace(/[\s.-]+/g, "_");
  const known = TOOL_LABELS[key];
  if (known !== undefined) return known;
  const words = name.replace(/[_-]+/g, " ").replace(/([a-z])([A-Z])/g, "$1 $2").trim();
  if (words === "") return "Tool";
  return words.replace(/\b\w/g, (letter) => letter.toUpperCase());
}

export function toolDisplayLabel(name: string, activity: string | undefined): string {
  const label = friendlyToolName(name);
  return activity && activity.trim() !== "" ? `${label} · ${activity.trim()}` : label;
}

export function executionTimeline(events: readonly TaskEvent[]): TranscriptEntry[] {
  const entries: TranscriptEntry[] = [];
  const tools = new Map<string, number>();
  for (const record of events) {
    if (record.kind.type === "command_submitted") {
      entries.push({ kind: "user", id: record.eventId, text: record.kind.command.input.text });
      continue;
    }
    const event = record.kind.event;
    const kind = event.kind;
    switch (kind.type) {
      case "execution_started":
      case "turn_started":
        break;
      case "assistant_message":
        entries.push({
          kind: "assistant",
          id: event.eventId,
          text: kind.text,
          recordedAtMs: event.recordedAtMs,
          note: kind.note === true,
        });
        break;
      case "tool_started": {
        const entry: TranscriptEntry = {
          kind: "tool", id: event.eventId, callId: kind.call_id, name: kind.name,
          label: friendlyToolName(kind.name), activity: kind.activity ?? null,
          arguments: kind.arguments, output: null, isError: false, finished: false,
        };
        tools.set(kind.call_id, entries.length);
        entries.push(entry);
        break;
      }
      case "tool_finished": {
        const index = tools.get(kind.call_id);
        const existing = index === undefined ? undefined : entries[index];
        if (index !== undefined && existing?.kind === "tool") {
          entries[index] = { ...existing, output: kind.output, isError: kind.is_error, finished: true };
        } else {
          entries.push({
            kind: "tool", id: event.eventId, callId: kind.call_id, name: "tool", label: "Tool",
            activity: null, arguments: null, output: kind.output, isError: kind.is_error, finished: true,
          });
        }
        break;
      }
      case "execution_terminated": {
        const terminal = kind.terminal;
        if (terminal.status === "completed") {
          entries.push({ kind: "status", id: event.eventId, label: "Completed", tone: "success", detail: "Ready to continue" });
        } else if (terminal.status === "failed") {
          entries.push({ kind: "status", id: event.eventId, label: "Failed", tone: "danger", detail: terminal.error });
        } else {
          entries.push({ kind: "status", id: event.eventId, label: "Cancelled", tone: "muted", detail: terminal.reason });
        }
        break;
      }
    }
  }
  return entries;
}

export function jsonBlock(value: unknown): string {
  if (typeof value === "string") return value;
  try {
    return JSON.stringify(value, null, 2) ?? String(value);
  } catch {
    return String(value);
  }
}
