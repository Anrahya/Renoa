export const RCP_VERSION = 19;

export interface DeviceCredentials {
  readonly deviceId: string;
  readonly credential: string;
}

/** What a task is doing, from its latest command. */
export type TaskStatus = "working" | "idle" | "failed";

export interface TaskSummary {
  readonly taskId: string;
  readonly target: string;
  readonly status: TaskStatus;
  /**
   * The task's last committed sequence, as `attached` reports it; `null` for
   * an empty task. A surface attaches only where it passed its own cursor.
   */
  readonly throughSequence: number | null;
}

/**
 * Ephemeral output of a running turn. It is not a task record: it has no task
 * sequence, is never replayed, and the durable `assistant_message` that
 * completes the same text supersedes it.
 */
export type LiveActivity =
  | {
      readonly type: "text_delta";
      /** Counts from zero for each message of the turn. */
      readonly sequence: number;
      readonly text: string;
    }
  | { readonly type: "text_reset" }
  | { readonly type: "activity"; readonly text: string };

export type StopOutcome = "requested" | "already_ended";

export interface TextAttachment {
  readonly uploadId: string;
  readonly name: string;
  readonly mimeType: string;
}

export interface TextCommandInput {
  readonly type: "text";
  readonly text: string;
  /** Where the submitting surface received the text, in its own words. */
  readonly context?: string;
  /** Present when someone other than the principal wrote the text. */
  readonly author?: "guest";
  /** Ask the running turn to take this text before its next model call. */
  readonly steer?: boolean;
  /** Files uploaded to the Host and attached to this text. */
  readonly attachments?: readonly TextAttachment[];
}

export interface CommandEnvelope {
  readonly commandId: string;
  readonly principalId: string;
  readonly surface: string;
  readonly target: string;
  readonly input: TextCommandInput;
}

export type ExecutionTerminal =
  | { readonly status: "completed" }
  | { readonly status: "failed"; readonly error: string }
  | { readonly status: "cancelled"; readonly reason: string };

export type ExecutionEventKind =
  | { readonly type: "execution_started" }
  | { readonly type: "turn_started" }
  | {
      readonly type: "assistant_message";
      readonly text: string;
      /** Present and true for a short mid-turn progress note written alongside tool calls. */
      readonly note?: boolean;
    }
  | {
      readonly type: "tool_started";
      readonly call_id: string;
      readonly name: string;
      readonly arguments: unknown;
      readonly activity?: string;
    }
  | {
      readonly type: "tool_finished";
      readonly call_id: string;
      readonly output: string;
      readonly is_error: boolean;
    }
  | { readonly type: "execution_terminated"; readonly terminal: ExecutionTerminal };

export interface ExecutionEvent {
  readonly eventId: string;
  readonly executionId: string;
  readonly sequence: number;
  readonly recordedAtMs: number;
  readonly kind: ExecutionEventKind;
}

export type TaskEventKind =
  | { readonly type: "command_submitted"; readonly command: CommandEnvelope }
  | {
      readonly type: "execution_event";
      readonly commandId: string;
      readonly event: ExecutionEvent;
    };

export interface TaskEvent {
  readonly eventId: string;
  readonly taskId: string;
  readonly sequence: number;
  readonly kind: TaskEventKind;
}

export interface RcpSurfaceClientOptions {
  readonly endpoint: string;
  readonly authentication:
    | { readonly type: "device"; readonly credentials: DeviceCredentials }
    | {
        readonly type: "ticket";
        readonly getTicket: () => string | Promise<string>;
      };
  readonly statePath: string;
}

export type RcpErrorCode =
  | "authentication_failed"
  | "invalid_message"
  | "invalid_role"
  | "node_offline"
  | "not_found"
  | "conflict"
  | "internal"
  | "replay_required"
  | "version_mismatch";

export type ServerMessage =
  | { readonly type: "authenticated"; readonly version: number }
  | {
      readonly type: "task_list";
      readonly request_id: number;
      readonly tasks: readonly TaskSummary[];
    }
  | {
      readonly type: "attached";
      readonly request_id: number;
      readonly task_id: string;
      readonly through_sequence: number | null;
    }
  | {
      readonly type: "command_accepted";
      readonly request_id: number;
      readonly command_id: string;
    }
  | { readonly type: "task_event"; readonly event: TaskEvent }
  | {
      readonly type: "stop_accepted";
      readonly request_id: number;
      readonly command_id: string;
      readonly outcome: StopOutcome;
    }
  | {
      readonly type: "live_activity";
      readonly task_id: string;
      readonly command_id: string;
      readonly activity: LiveActivity;
    }
  | {
      readonly type: "error";
      readonly request_id: number | null;
      readonly code: RcpErrorCode;
      readonly message: string;
    };

export { parseServerMessage, uuid } from "./parse.js";
