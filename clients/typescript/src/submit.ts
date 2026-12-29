import type { PendingTextCommand, SubmitTextOptions } from "./contract.js";
import { uuid, type TextCommandInput } from "./protocol.js";
import { validateAttachmentList } from "./attachment.js";

export function pendingTextCommand(
  taskId: string,
  text: string,
  options: SubmitTextOptions = {},
): PendingTextCommand {
  if (typeof text !== "string") {
    throw new Error("text must be a string");
  }
  if (options.steer !== undefined && typeof options.steer !== "boolean") {
    throw new Error("steer must be a boolean");
  }
  if (options.commandId !== undefined) {
    uuid(options.commandId, "commandId");
  }
  const attachments = validateAttachmentList(options.attachments);
  return {
    commandId: options.commandId ?? globalThis.crypto.randomUUID(),
    taskId,
    text,
    ...(options.steer === true ? { steer: true } : {}),
    ...(attachments === undefined ? {} : { attachments }),
  };
}

export function textCommandInput(command: PendingTextCommand): TextCommandInput {
  return {
    type: "text",
    text: command.text,
    ...(command.steer === true ? { steer: true } : {}),
    ...(command.attachments !== undefined && command.attachments.length > 0
      ? { attachments: command.attachments }
      : {}),
  };
}
