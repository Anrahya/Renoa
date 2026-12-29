import { DatabaseSync } from "node:sqlite";
import type { PendingTextCommand, RcpSurfaceState } from "./contract.js";
import { uuid, type TextAttachment } from "./protocol.js";

export class SurfaceState implements RcpSurfaceState {
  readonly #database: DatabaseSync;
  #closed = false;

  constructor(path: string) {
    this.#database = new DatabaseSync(path);
    this.#database.exec(`
      PRAGMA journal_mode = WAL;
      PRAGMA synchronous = FULL;
      CREATE TABLE IF NOT EXISTS task_cursors (
        task_id TEXT PRIMARY KEY,
        sequence INTEGER NOT NULL
          CHECK (sequence BETWEEN 0 AND 9007199254740991)
      ) STRICT;
      CREATE TABLE IF NOT EXISTS command_outbox (
        ordinal INTEGER PRIMARY KEY AUTOINCREMENT,
        command_id TEXT NOT NULL UNIQUE,
        task_id TEXT NOT NULL,
        text TEXT NOT NULL
      ) STRICT;
    `);
    const columns = this.#database
      .prepare("PRAGMA table_info(command_outbox)")
      .all() as Array<{ readonly name: string }>;
    if (!columns.some((column) => column.name === "options")) {
      this.#database.exec("ALTER TABLE command_outbox ADD COLUMN options TEXT");
    }
  }

  cursor(taskId: string): number | null {
    const row = this.#database
      .prepare("SELECT sequence FROM task_cursors WHERE task_id = ?")
      .get(taskId) as { readonly sequence: number } | undefined;
    if (row === undefined) {
      return null;
    }
    if (!Number.isSafeInteger(row.sequence) || row.sequence < 0) {
      throw new Error(`stored cursor for task ${taskId} is invalid`);
    }
    return row.sequence;
  }

  advanceCursor(taskId: string, sequence: number): void {
    this.#database
      .prepare(`
        INSERT INTO task_cursors (task_id, sequence) VALUES (?, ?)
        ON CONFLICT (task_id) DO UPDATE SET sequence = excluded.sequence
        WHERE task_cursors.sequence < excluded.sequence
      `)
      .run(taskId, sequence);
  }

  enqueueCommand(command: PendingTextCommand): void {
    const options = storedOptions(command);
    this.#database
      .prepare(
        "INSERT INTO command_outbox (command_id, task_id, text, options) VALUES (?, ?, ?, ?)",
      )
      .run(command.commandId, command.taskId, command.text, options);
  }

  pendingCommands(): readonly PendingTextCommand[] {
    const rows = this.#database
      .prepare(`
        SELECT command_id, task_id, text, options
        FROM command_outbox
        ORDER BY ordinal
      `)
      .all() as Array<{
      readonly command_id: string;
      readonly task_id: string;
      readonly text: string;
      readonly options: string | null;
    }>;
    return rows.map((row) => {
      const { steer, attachments } = readOptions(row.options);
      return {
        commandId: row.command_id,
        taskId: row.task_id,
        text: row.text,
        ...(steer ? { steer: true } : {}),
        ...(attachments === undefined ? {} : { attachments }),
      };
    });
  }

  removeCommand(commandId: string): void {
    this.#database.prepare("DELETE FROM command_outbox WHERE command_id = ?").run(commandId);
  }

  close(): void {
    if (!this.#closed) {
      this.#database.close();
      this.#closed = true;
    }
  }
}

function storedOptions(command: PendingTextCommand): string | null {
  const options: { steer?: true; attachments?: readonly TextAttachment[] } = {};
  if (command.steer === true) {
    options.steer = true;
  }
  if (command.attachments !== undefined && command.attachments.length > 0) {
    options.attachments = command.attachments;
  }
  return options.steer === undefined && options.attachments === undefined
    ? null
    : JSON.stringify(options);
}

function readOptions(raw: string | null): {
  readonly steer: boolean | undefined;
  readonly attachments: readonly TextAttachment[] | undefined;
} {
  if (raw === null) {
    return { steer: undefined, attachments: undefined };
  }
  const value: unknown = JSON.parse(raw);
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error("stored command options are invalid");
  }
  const record = value as Record<string, unknown>;
  const steer = record.steer === undefined ? undefined : record.steer === true;
  if (record.steer !== undefined && typeof record.steer !== "boolean") {
    throw new Error("stored command steer option is invalid");
  }
  const attachments =
    record.attachments === undefined
      ? undefined
      : parseStoredAttachments(record.attachments);
  return { steer, attachments };
}

function parseStoredAttachments(value: unknown): readonly TextAttachment[] {
  if (!Array.isArray(value)) {
    throw new Error("stored command attachments are invalid");
  }
  return value.map((item) => {
    if (typeof item !== "object" || item === null || Array.isArray(item)) {
      throw new Error("stored command attachment is invalid");
    }
    const attachment = item as Record<string, unknown>;
    return {
      uploadId: uuid(attachment.uploadId, "attachment uploadId"),
      name: stringValue(attachment.name, "attachment name"),
      mimeType: stringValue(attachment.mimeType, "attachment mimeType"),
    };
  });
}

function stringValue(value: unknown, name: string): string {
  if (typeof value !== "string" || value === "") {
    throw new Error(`${name} must be a non-empty string`);
  }
  return value;
}
