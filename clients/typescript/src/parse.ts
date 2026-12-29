import { MAX_ATTACHMENTS, validateAttachment } from "./attachment.js";
import type {
  CommandEnvelope,
  ExecutionEvent,
  ExecutionEventKind,
  ExecutionTerminal,
  LiveActivity,
  RcpErrorCode,
  ServerMessage,
  StopOutcome,
  TaskEvent,
  TaskEventKind,
  TaskStatus,
  TaskSummary,
  TextAttachment,
} from "./protocol.js";

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

export function parseServerMessage(json: string): ServerMessage {
  const value: unknown = JSON.parse(json);
  const object = record(value, "server message");
  const type = string(object.type, "message type");
  switch (type) {
    case "authenticated":
      return {
        type,
        version: safeUnsignedInteger(object.version, "version"),
      };
    case "task_list":
      return {
        type,
        request_id: safeUnsignedInteger(object.request_id, "request_id"),
        tasks: array(object.tasks, "tasks").map((task) => parseTask(task)),
      };
    case "attached":
      return {
        type,
        request_id: safeUnsignedInteger(object.request_id, "request_id"),
        task_id: uuid(object.task_id, "task_id"),
        through_sequence:
          object.through_sequence === null
            ? null
            : safeUnsignedInteger(object.through_sequence, "through_sequence"),
      };
    case "command_accepted":
      return {
        type,
        request_id: safeUnsignedInteger(object.request_id, "request_id"),
        command_id: uuid(object.command_id, "command_id"),
      };
    case "task_event":
      return { type, event: parseTaskEvent(object.event) };
    case "stop_accepted":
      return {
        type,
        request_id: safeUnsignedInteger(object.request_id, "request_id"),
        command_id: uuid(object.command_id, "command_id"),
        outcome: stopOutcome(object.outcome),
      };
    case "live_activity":
      return {
        type,
        task_id: uuid(object.task_id, "task_id"),
        command_id: uuid(object.command_id, "command_id"),
        activity: parseLiveActivity(object.activity),
      };
    case "error":
      return {
        type,
        request_id:
          object.request_id === null
            ? null
            : safeUnsignedInteger(object.request_id, "request_id"),
        code: errorCode(object.code),
        message: string(object.message, "error message"),
      };
    default:
      throw new Error(`unsupported RCP message type ${type}`);
  }
}

function parseTaskEvent(value: unknown): TaskEvent {
  const event = record(value, "task event");
  return {
    eventId: uuid(event.eventId, "eventId"),
    taskId: uuid(event.taskId, "taskId"),
    sequence: safeUnsignedInteger(event.sequence, "sequence"),
    kind: parseTaskEventKind(event.kind),
  };
}

function parseTaskEventKind(value: unknown): TaskEventKind {
  const kind = record(value, "task event kind");
  const type = string(kind.type, "task event kind type");
  switch (type) {
    case "command_submitted":
      return { type, command: parseCommand(kind.command) };
    case "execution_event":
      return {
        type,
        commandId: uuid(kind.commandId, "execution event commandId"),
        event: parseExecutionEvent(kind.event),
      };
    default:
      throw new Error(`unsupported task event kind ${type}`);
  }
}

function parseCommand(value: unknown): CommandEnvelope {
  const command = record(value, "command");
  const input = record(command.input, "command input");
  const inputType = string(input.type, "command input type");
  if (inputType !== "text") {
    throw new Error(`unsupported command input type ${inputType}`);
  }
  return {
    commandId: uuid(command.commandId, "commandId"),
    principalId: uuid(command.principalId, "principalId"),
    surface: string(command.surface, "surface"),
    target: string(command.target, "target"),
    input: {
      type: inputType,
      text: string(input.text, "command text"),
      ...(input.context === undefined
        ? {}
        : { context: string(input.context, "command context") }),
      ...(input.author === undefined ? {} : { author: guestAuthor(input.author) }),
      ...(steer(input.steer) ? { steer: true } : {}),
      ...(input.attachments === undefined
        ? {}
        : { attachments: parseTextAttachments(input.attachments) }),
    },
  };
}

function guestAuthor(value: unknown): "guest" {
  if (value !== "guest") {
    throw new Error(`unsupported command author ${String(value)}`);
  }
  return value;
}

function steer(value: unknown): boolean {
  if (value === undefined) {
    return false;
  }
  if (typeof value !== "boolean") {
    throw new Error("command steer must be a boolean");
  }
  return value;
}

function parseTextAttachments(value: unknown): readonly TextAttachment[] {
  const items = array(value, "command attachments");
  if (items.length > MAX_ATTACHMENTS) {
    throw new Error(`a command carries at most ${MAX_ATTACHMENTS} attachments`);
  }
  return items.map(validateAttachment);
}

function parseExecutionEvent(value: unknown): ExecutionEvent {
  const event = record(value, "execution event");
  return {
    eventId: uuid(event.eventId, "execution eventId"),
    executionId: uuid(event.executionId, "executionId"),
    sequence: safeUnsignedInteger(event.sequence, "execution sequence"),
    recordedAtMs: safeInteger(event.recordedAtMs, "recordedAtMs"),
    kind: parseExecutionEventKind(event.kind),
  };
}

function parseExecutionEventKind(value: unknown): ExecutionEventKind {
  const kind = record(value, "execution event kind");
  const type = string(kind.type, "execution event kind type");
  switch (type) {
    case "execution_started":
    case "turn_started":
      return { type };
    case "assistant_message":
      return {
        type,
        text: string(kind.text, "assistant message text"),
        ...(kind.note === undefined
          ? {}
          : { note: boolean(kind.note, "assistant message note") }),
      };
    case "tool_started":
      return {
        type,
        call_id: string(kind.call_id, "tool call_id"),
        name: string(kind.name, "tool name"),
        arguments: required(kind, "arguments", "tool arguments"),
        ...(kind.activity === undefined || kind.activity === null
          ? {}
          : { activity: string(kind.activity, "tool activity") }),
      };
    case "tool_finished":
      return {
        type,
        call_id: string(kind.call_id, "tool call_id"),
        output: string(kind.output, "tool output"),
        is_error: boolean(kind.is_error, "tool is_error"),
      };
    case "execution_terminated":
      return { type, terminal: parseExecutionTerminal(kind.terminal) };
    default:
      throw new Error(`unsupported execution event kind ${type}`);
  }
}

function parseExecutionTerminal(value: unknown): ExecutionTerminal {
  const terminal = record(value, "execution terminal");
  const status = string(terminal.status, "execution terminal status");
  switch (status) {
    case "completed":
      return { status };
    case "failed":
      return { status, error: string(terminal.error, "execution failure") };
    case "cancelled":
      return { status, reason: string(terminal.reason, "execution cancellation") };
    default:
      throw new Error(`unsupported execution terminal status ${status}`);
  }
}

function parseTask(value: unknown): TaskSummary {
  const task = record(value, "task summary");
  return {
    taskId: uuid(task.taskId, "taskId"),
    target: string(task.target, "target"),
    status: taskStatus(task.status),
    throughSequence:
      task.throughSequence === null
        ? null
        : safeUnsignedInteger(task.throughSequence, "throughSequence"),
  };
}

function parseLiveActivity(value: unknown): LiveActivity {
  const activity = record(value, "live activity");
  const type = string(activity.type, "live activity type");
  switch (type) {
    case "text_delta":
      return {
        type,
        sequence: safeUnsignedInteger(activity.sequence, "live text sequence"),
        text: string(activity.text, "live text"),
      };
    case "text_reset":
      return { type };
    case "activity":
      return { type, text: string(activity.text, "live activity text") };
    default:
      throw new Error(`unsupported live activity ${type}`);
  }
}

function taskStatus(value: unknown): TaskStatus {
  const status = string(value, "task status");
  switch (status) {
    case "working":
    case "idle":
    case "failed":
      return status;
    default:
      throw new Error(`unsupported task status ${status}`);
  }
}

function stopOutcome(value: unknown): StopOutcome {
  const outcome = string(value, "stop outcome");
  switch (outcome) {
    case "requested":
    case "already_ended":
      return outcome;
    default:
      throw new Error(`unsupported stop outcome ${outcome}`);
  }
}

function record(value: unknown, name: string): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`${name} must be an object`);
  }
  return value as Record<string, unknown>;
}

function array(value: unknown, name: string): readonly unknown[] {
  if (!Array.isArray(value)) {
    throw new Error(`${name} must be an array`);
  }
  return value;
}

function required(
  object: Readonly<Record<string, unknown>>,
  key: string,
  name: string,
): unknown {
  if (!Object.hasOwn(object, key)) {
    throw new Error(`${name} is required`);
  }
  return object[key];
}

function string(value: unknown, name: string): string {
  if (typeof value !== "string") {
    throw new Error(`${name} must be a string`);
  }
  return value;
}

function boolean(value: unknown, name: string): boolean {
  if (typeof value !== "boolean") {
    throw new Error(`${name} must be a boolean`);
  }
  return value;
}

export function uuid(value: unknown, name: string): string {
  const candidate = string(value, name);
  if (!UUID_PATTERN.test(candidate)) {
    throw new Error(`${name} must be a canonical UUID`);
  }
  return candidate;
}

function safeUnsignedInteger(value: unknown, name: string): number {
  if (!Number.isSafeInteger(value) || (value as number) < 0) {
    throw new Error(`${name} must be a safe unsigned integer`);
  }
  return value as number;
}

function safeInteger(value: unknown, name: string): number {
  if (!Number.isSafeInteger(value)) {
    throw new Error(`${name} must be a safe integer`);
  }
  return value as number;
}

function errorCode(value: unknown): RcpErrorCode {
  const code = string(value, "error code");
  switch (code) {
    case "authentication_failed":
    case "invalid_message":
    case "invalid_role":
    case "node_offline":
    case "not_found":
    case "conflict":
    case "internal":
    case "replay_required":
    case "version_mismatch":
      return code;
    default:
      throw new Error(`unsupported RCP error code ${code}`);
  }
}
