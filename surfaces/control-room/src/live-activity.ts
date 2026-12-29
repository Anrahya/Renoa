import type { LiveActivity, TaskEvent } from "@renoa/rcp-client/browser";

export interface LiveTaskState {
  readonly commandId: string | null;
  readonly draft: string;
  readonly draftSequence: number | null;
  readonly activity: string | null;
}

export type LiveJournal = Readonly<Record<string, LiveTaskState>>;

const emptyLiveTaskState: LiveTaskState = {
  commandId: null,
  draft: "",
  draftSequence: null,
  activity: null,
};

export function applyLiveActivity(
  current: LiveTaskState | undefined,
  commandId: string,
  activity: LiveActivity,
): LiveTaskState {
  const base = current ?? emptyLiveTaskState;
  switch (activity.type) {
    case "text_delta": {
      if (activity.sequence === 0) {
        return { ...base, commandId, draft: activity.text, draftSequence: 0 };
      }
      if (base.commandId !== commandId) {
        return { ...base, commandId, draft: "", draftSequence: null };
      }
      if (base.draftSequence === null) {
        return { ...base, commandId, draft: "", draftSequence: null };
      }
      if (activity.sequence <= base.draftSequence) {
        return base;
      }
      if (activity.sequence === base.draftSequence + 1) {
        return { ...base, commandId, draft: base.draft + activity.text, draftSequence: activity.sequence };
      }
      // A gap means the draft is incomplete; drop it instead of showing concatenated corruption.
      return { ...base, commandId, draft: "", draftSequence: null };
    }
    case "text_reset":
      return { ...base, commandId, draft: "", draftSequence: null, activity: null };
    case "activity":
      return { ...base, commandId, activity: activity.text };
  }
}

export function reduceLiveJournal(
  journal: LiveJournal,
  taskId: string,
  commandId: string,
  activity: LiveActivity,
): LiveJournal {
  return {
    ...journal,
    [taskId]: applyLiveActivity(journal[taskId], commandId, activity),
  };
}

function durableClearsLive(event: TaskEvent): boolean {
  if (event.kind.type !== "execution_event") return false;
  const kind = event.kind.event.kind;
  return kind.type === "assistant_message" || kind.type === "execution_terminated";
}

export function clearLiveForDurableEvent(journal: LiveJournal, event: TaskEvent): LiveJournal {
  if (!durableClearsLive(event) || event.kind.type !== "execution_event") return journal;
  const current = journal[event.taskId];
  if (current === undefined) return journal;
  if (current.commandId !== null && current.commandId !== event.kind.commandId) return journal;
  return {
    ...journal,
    [event.taskId]: { ...current, draft: "", draftSequence: null, activity: null },
  };
}
