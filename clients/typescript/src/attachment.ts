import type { TextAttachment } from "./protocol.js";

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
// Rust `char::is_control` is Unicode General Category Cc.
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f-\u009f]/u;
const encoder = new TextEncoder();

export const MAX_ATTACHMENTS = 10;
const MAX_ATTACHMENT_NAME_BYTES = 255;
const MAX_ATTACHMENT_MIME_BYTES = 255;

/** Validates one attachment against the RCP Host's exact wire rules before it reaches the outbox. */
export function validateAttachment(value: unknown): TextAttachment {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error("each attachment must be an object");
  }
  const attachment = value as Record<string, unknown>;
  const uploadId = attachment.uploadId;
  if (typeof uploadId !== "string" || !UUID_PATTERN.test(uploadId)) {
    throw new Error("attachment uploadId must be a canonical UUID");
  }
  const name = attachment.name;
  if (typeof name !== "string" || name === "" || encoder.encode(name).length > MAX_ATTACHMENT_NAME_BYTES ||
    CONTROL_CHARACTERS.test(name)) {
    throw new Error("attachment name must be 1 to 255 UTF-8 bytes with no control character");
  }
  const mimeType = attachment.mimeType;
  if (!validMimeType(mimeType)) {
    throw new Error("attachment mimeType must be a printable-ASCII type/subtype of at most 255 bytes");
  }
  return { uploadId, name, mimeType };
}

function validMimeType(value: unknown): value is string {
  if (typeof value !== "string" || value === "" || value.length > MAX_ATTACHMENT_MIME_BYTES) {
    return false;
  }
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code < 0x21 || code > 0x7e) return false;
  }
  const slash = value.indexOf("/");
  if (slash <= 0 || slash === value.length - 1) return false;
  return value.indexOf("/", slash + 1) === -1;
}

export function validateAttachmentList(
  value: readonly unknown[] | undefined,
): readonly TextAttachment[] | undefined {
  if (value === undefined) return undefined;
  if (!Array.isArray(value)) throw new Error("attachments must be an array");
  if (value.length === 0) return undefined;
  if (value.length > MAX_ATTACHMENTS) {
    throw new Error(`a command carries at most ${MAX_ATTACHMENTS} attachments`);
  }
  return value.map(validateAttachment);
}
