import { runBridgeAction } from "./bridge.js";
import { parseBridgeConfig, type BridgeConfig } from "./config.js";
import { isProviderId } from "./contract.js";
import { wireError } from "./stream.js";
import { parseWireModelRequest } from "./wire-request.js";

const WORKER_PROTOCOL_VERSION = 1;
const SHUTDOWN_GRACE_MS = 500;

interface WorkerRequestCommand {
  readonly type: "request";
  readonly id: number;
  readonly action?: unknown;
  readonly provider?: unknown;
  readonly auth_store?: unknown;
  readonly model?: unknown;
  readonly model_spec?: unknown;
  readonly reasoning?: unknown;
  readonly max_output_tokens?: unknown;
  readonly session_id?: unknown;
  readonly request?: unknown;
}

interface WorkerCancelCommand {
  readonly type: "cancel";
  readonly id: number;
}

const allowLoopback = process.env.RENOA_MODEL_ALLOW_LOOPBACK === "1";
const active = new Map<number, AbortController>();
let shuttingDown = false;
let writeTail: Promise<void> = Promise.resolve();

function writeLine(payload: unknown): Promise<void> {
  const encoded = `${JSON.stringify(payload)}\n`;
  const next = writeTail.then(
    () =>
      new Promise<void>((resolve, reject) => {
        if (process.stdout.destroyed || process.stdout.writableEnded) {
          resolve();
          return;
        }
        const cleanup = () => {
          process.stdout.off("error", onError);
          process.stdout.off("close", onClose);
          process.stdout.off("drain", onDrain);
        };
        const onError = (error: Error) => {
          cleanup();
          reject(error);
        };
        const onClose = () => {
          cleanup();
          resolve();
        };
        const onDrain = () => {
          cleanup();
          resolve();
        };
        process.stdout.once("error", onError);
        process.stdout.once("close", onClose);
        const ok = process.stdout.write(encoded);
        if (ok) {
          cleanup();
          resolve();
        } else {
          process.stdout.once("drain", onDrain);
        }
      }),
  );
  // Keep the queue alive for subsequent frames; stdout failures terminate the worker.
  writeTail = next.catch(() => {
    shutdown(1);
  });
  return next;
}

function optionalString(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function optionalMaxOutput(value: unknown): string | number | undefined {
  return typeof value === "string" || typeof value === "number" ? value : undefined;
}

function parseCommand(raw: string): WorkerRequestCommand | WorkerCancelCommand | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw) as unknown;
  } catch {
    return undefined;
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return undefined;
  }
  const record = parsed as Record<string, unknown>;
  const id = record.id;
  if (typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0) {
    return undefined;
  }
  if (record.type === "cancel") {
    return { type: "cancel", id };
  }
  if (record.type === "request") {
    return record as unknown as WorkerRequestCommand;
  }
  return undefined;
}

async function handleRequest(command: WorkerRequestCommand): Promise<void> {
  const { id } = command;
  const isStream = command.action === "stream";
  if (active.has(id)) {
    if (isStream) {
      await writeLine({
        type: "record",
        id,
        record: wireError(new Error(`duplicate in-flight request id ${id}`), {
          provider: isProviderId(command.provider) ? command.provider : "unknown",
          model: optionalString(command.model) ?? "unknown",
        }),
      });
      await writeLine({ type: "end", id });
    } else {
      await writeLine({
        type: "envelope",
        id,
        envelope: { ok: false, error: `duplicate in-flight request id ${id}` },
      });
    }
    return;
  }

  const controller = new AbortController();
  active.set(id, controller);
  let emittedControl = false;
  try {
    let config: BridgeConfig;
    try {
      config = parseBridgeConfig(
        {
          action: optionalString(command.action),
          provider: optionalString(command.provider),
          authStorePath: optionalString(command.auth_store),
          modelId: optionalString(command.model),
          modelSpec: optionalString(command.model_spec),
          reasoningLevel: optionalString(command.reasoning),
          maxOutputTokens: optionalMaxOutput(command.max_output_tokens),
          sessionId: optionalString(command.session_id),
        },
        allowLoopback,
      );
    } catch (error) {
      throw Object.assign(error instanceof Error ? error : new Error(String(error)), {
        categoryHint: "invalid_request",
      });
    }

    const wireRequest = config.action === "stream" ? parseWireModelRequest(command.request) : undefined;
    await runBridgeAction(
      config,
      wireRequest,
      (record) => {
        if (config.action === "stream") {
          return writeLine({ type: "record", id, record });
        }
        emittedControl = true;
        return writeLine({ type: "envelope", id, envelope: record });
      },
      controller.signal,
    );

    if (config.action !== "stream" && !emittedControl) {
      await writeLine({
        type: "envelope",
        id,
        envelope: { ok: false, error: "model adapter returned no response" },
      });
    }
  } catch (error) {
    if (isStream) {
      const record = wireError(error, {
        provider: isProviderId(command.provider) ? command.provider : "unknown",
        model: optionalString(command.model) ?? "unknown",
      });
      await writeLine({ type: "record", id, record });
    } else if (!emittedControl) {
      const message = error instanceof Error ? error.message : String(error);
      await writeLine({
        type: "envelope",
        id,
        envelope: { ok: false, error: message },
      });
    }
  } finally {
    active.delete(id);
    if (isStream) {
      await writeLine({ type: "end", id });
    }
    if (shuttingDown && active.size === 0) {
      void writeTail.finally(() => {
        process.exit(process.exitCode ?? 0);
      });
    }
  }
}

function dispatchLine(line: string): void {
  if (shuttingDown) {
    return;
  }
  const trimmed = line.trim();
  if (trimmed.length === 0) {
    return;
  }
  const command = parseCommand(trimmed);
  if (command === undefined) {
    process.stderr.write("worker received an invalid JSON command\n");
    shutdown(1);
    return;
  }
  if (command.type === "cancel") {
    active.get(command.id)?.abort();
    return;
  }
  void handleRequest(command);
}

function shutdown(exitCode: number): void {
  if (shuttingDown) {
    return;
  }
  shuttingDown = true;
  process.exitCode = exitCode;
  for (const controller of active.values()) {
    controller.abort();
  }
  const timer = setTimeout(() => {
    process.exit(exitCode);
  }, SHUTDOWN_GRACE_MS);
  timer.unref();
  void writeTail.finally(() => {
    if (active.size === 0) {
      process.exit(exitCode);
    }
  });
}

function start(): void {
  process.once("SIGINT", () => shutdown(0));
  process.once("SIGTERM", () => shutdown(0));
  process.stdout.on("error", () => shutdown(1));

  // Announce readiness before reading commands so the supervisor knows V8 and
  // the provider module graph are warm.
  void writeLine({ type: "ready", protocol: WORKER_PROTOCOL_VERSION });

  const chunks: Buffer[] = [];
  process.stdin.on("data", (chunk: Buffer | string) => {
    const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, "utf8");
    let offset = 0;
    while (offset < buffer.length) {
      const newline = buffer.indexOf(0x0a, offset);
      if (newline === -1) {
        chunks.push(offset === 0 ? buffer : buffer.subarray(offset));
        return;
      }
      chunks.push(buffer.subarray(offset, newline));
      const line = Buffer.concat(chunks).toString("utf8");
      chunks.length = 0;
      dispatchLine(line);
      offset = newline + 1;
    }
  });
  process.stdin.on("end", () => {
    if (chunks.length > 0) {
      const line = Buffer.concat(chunks).toString("utf8");
      chunks.length = 0;
      dispatchLine(line);
    }
    shutdown(0);
  });
  process.stdin.on("error", () => shutdown(1));
}

start();
