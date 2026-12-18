import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { statSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";
import { test } from "node:test";

import { SqliteCredentialStore } from "../src/credentials.js";
import {
  createStore,
  loopbackModel,
  oauthCredential,
  responsesSse,
  startFakeServer,
  tempDir,
  userRequest,
} from "./helpers.js";

const workerEntry = fileURLToPath(new URL("../src/worker.js", import.meta.url));

interface WorkerHarness {
  send(command: unknown): void;
  nextMessage(timeoutMs?: number): Promise<Record<string, unknown>>;
  close(): Promise<number | null>;
}

async function startWorker(extraEnv: Record<string, string> = {}): Promise<WorkerHarness> {
  const child = spawn(process.execPath, ["--dns-result-order=ipv4first", workerEntry], {
    env: { ...process.env, ...extraEnv },
    stdio: ["pipe", "pipe", "pipe"],
  });
  let stderr = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk: string) => {
    stderr += chunk;
  });

  const queue: Record<string, unknown>[] = [];
  const waiters: Array<(msg: Record<string, unknown>) => void> = [];
  let buffer = "";
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk: string) => {
    buffer += chunk;
    while (true) {
      const idx = buffer.indexOf("\n");
      if (idx === -1) {
        break;
      }
      const line = buffer.slice(0, idx).trim();
      buffer = buffer.slice(idx + 1);
      if (line.length === 0) {
        continue;
      }
      const parsed = JSON.parse(line) as Record<string, unknown>;
      const waiter = waiters.shift();
      if (waiter !== undefined) {
        waiter(parsed);
      } else {
        queue.push(parsed);
      }
    }
  });

  const nextMessage = (timeoutMs = 10_000): Promise<Record<string, unknown>> => {
    const existing = queue.shift();
    if (existing !== undefined) {
      return Promise.resolve(existing);
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        reject(new Error(`timed out waiting for worker message (stderr: ${stderr})`));
      }, timeoutMs);
      waiters.push((msg) => {
        clearTimeout(timer);
        resolve(msg);
      });
    });
  };

  const ready = await nextMessage();
  assert.deepEqual(ready, { type: "ready", protocol: 1 });

  return {
    send(command: unknown) {
      child.stdin.write(`${JSON.stringify(command)}\n`);
    },
    nextMessage,
    close() {
      return new Promise((resolve) => {
        child.once("close", (code) => resolve(code));
        child.stdin.end();
      });
    },
  };
}

test("persistent worker multiplexes catalog, describe, and multi-round streams in one process", async () => {
  const server = await startFakeServer();
  const directory = tempDir();
  const authStore = join(directory.path, "credentials.sqlite");
  const store = createStore(directory.path, oauthCredential(), "xai");
  store.write("deepseek", { type: "api_key", key: "fixture-deepseek-key" });
  store.close();
  const model = loopbackModel("xai", "grok-4.6", server.baseUrl);
  const worker = await startWorker({ RENOA_MODEL_ALLOW_LOOPBACK: "1" });
  try {
    // Dispatch two catalog calls + one describe concurrently.
    worker.send({ type: "request", id: 1, action: "catalog", provider: "xai", auth_store: authStore });
    worker.send({ type: "request", id: 2, action: "catalog", provider: "deepseek", auth_store: authStore });
    worker.send({
      type: "request",
      id: 3,
      action: "describe",
      provider: "xai",
      model: "grok-4.6",
      auth_store: authStore,
      model_spec: JSON.stringify(model),
      reasoning: "high",
    });

    const controlResults = new Map<number, Record<string, unknown>>();
    for (let i = 0; i < 3; i += 1) {
      const msg = await worker.nextMessage();
      assert.equal(msg.type, "envelope");
      controlResults.set(msg.id as number, msg.envelope as Record<string, unknown>);
    }

    assert.equal(controlResults.get(1)?.ok, true);
    assert.equal(controlResults.get(2)?.ok, true);
    const described = controlResults.get(3) as { ok: boolean; response: { model_binding_id: string } };
    assert.equal(described.ok, true);
    assert.equal(described.response.model_binding_id.length, 64);

    // Run two consecutive streams on the same warm worker.
    for (const [id, text] of [
      [4, "first-round"],
      [5, "second-round"],
    ] as const) {
      server.enqueue({ sse: responsesSse(text) });
      worker.send({
        type: "request",
        id,
        action: "stream",
        provider: "xai",
        model: "grok-4.6",
        auth_store: authStore,
        model_spec: JSON.stringify(model),
        reasoning: "high",
        max_output_tokens: 128,
        request: userRequest(),
      });
      let sawCompleted = false;
      while (true) {
        const msg = await worker.nextMessage();
        assert.equal(msg.id, id);
        if (msg.type === "end") {
          break;
        }
        assert.equal(msg.type, "record");
        const record = msg.record as { event: string; response?: { content: Array<{ text?: string }> } };
        if (record.event === "completed") {
          sawCompleted = true;
          assert.equal(record.response?.content[0]?.text, text);
        }
      }
      assert.equal(sawCompleted, true);
    }

    const exitCode = await worker.close();
    assert.equal(exitCode, 0);
  } finally {
    await server.close();
    directory.close();
  }
});

test("persistent worker isolates errors and refuses loopback without process env gate", async () => {
  const server = await startFakeServer();
  const directory = tempDir();
  const authStore = join(directory.path, "credentials.sqlite");
  const store = createStore(directory.path, oauthCredential(), "xai");
  store.close();
  const model = loopbackModel("xai", "grok-4.6", server.baseUrl);
  // Intentionally do NOT set RENOA_MODEL_ALLOW_LOOPBACK.
  const worker = await startWorker({ RENOA_MODEL_ALLOW_LOOPBACK: "0" });
  try {
    worker.send({
      type: "request",
      id: 1,
      action: "describe",
      provider: "xai",
      model: "grok-4.6",
      auth_store: authStore,
      model_spec: JSON.stringify(model),
    });
    const refused = await worker.nextMessage();
    assert.equal(refused.type, "envelope");
    assert.equal((refused.envelope as { ok: boolean }).ok, false);

    // Worker stays healthy for subsequent valid requests.
    worker.send({
      type: "request",
      id: 2,
      action: "catalog",
      provider: "xai",
      auth_store: authStore,
    });
    const ok = await worker.nextMessage();
    assert.equal(ok.type, "envelope");
    assert.equal((ok.envelope as { ok: boolean }).ok, true);
    assert.equal(await worker.close(), 0);
  } finally {
    await server.close();
    directory.close();
  }
});

test("persistent worker cancels one in-flight stream without disturbing another request", async () => {
  const server = await startFakeServer();
  const directory = tempDir();
  const authStore = join(directory.path, "credentials.sqlite");
  const store = createStore(directory.path, oauthCredential(), "xai");
  store.close();
  const model = loopbackModel("xai", "grok-4.6", server.baseUrl);
  const worker = await startWorker({ RENOA_MODEL_ALLOW_LOOPBACK: "1" });
  try {
    server.enqueue({ hang: true });
    worker.send({
      type: "request",
      id: 10,
      action: "stream",
      provider: "xai",
      model: "grok-4.6",
      auth_store: authStore,
      model_spec: JSON.stringify(model),
      max_output_tokens: 128,
      request: userRequest(),
    });
    // Wait until the provider HTTP request is actually in flight, then cancel id 10
    // while running a concurrent catalog request on id 11.
    while (true) {
      const msg = await worker.nextMessage();
      assert.equal(msg.id, 10);
      if (msg.type === "record" && (msg.record as { event?: string }).event === "provider_request") {
        break;
      }
    }
    worker.send({ type: "request", id: 11, action: "catalog", provider: "xai", auth_store: authStore });
    worker.send({ type: "cancel", id: 10 });

    let gotCatalog = false;
    let sawCancelledError = false;
    let endedStream = false;
    while (!gotCatalog || !endedStream) {
      const msg = await worker.nextMessage();
      if (msg.id === 11 && msg.type === "envelope") {
        assert.equal((msg.envelope as { ok: boolean }).ok, true);
        gotCatalog = true;
      } else if (msg.id === 10 && msg.type === "record") {
        const record = msg.record as { event?: string; error_kind?: string };
        if (record.event === "error") {
          assert.equal(record.error_kind, "cancelled");
          sawCancelledError = true;
        }
      } else if (msg.id === 10 && msg.type === "end") {
        endedStream = true;
      }
    }
    assert.equal(sawCancelledError, true);
    assert.equal(await worker.close(), 0);
  } finally {
    await server.close();
    directory.close();
  }
});

test("SqliteCredentialStore preserves ctime on 0600 DELETE stores and converts WAL v1 stores back to DELETE", () => {
  const directory = tempDir();
  const path = join(directory.path, "credentials.sqlite");
  try {
    const initial = createStore(directory.path, oauthCredential(), "xai");
    initial.close();
    const before = statSync(path, { bigint: true }).ctimeNs;

    const reader = new SqliteCredentialStore(path);
    assert.equal(reader.read("xai")?.type, "oauth");
    reader.close();
    const after = statSync(path, { bigint: true }).ctimeNs;
    assert.equal(after, before, "read-only open must not bump ctime on an already-0600 DELETE store");

    // Flip an already-initialized user_version=1 store into WAL mode externally.
    const raw = new DatabaseSync(path);
    raw.exec("PRAGMA journal_mode = WAL;");
    raw.close();

    const reopened = new SqliteCredentialStore(path);
    assert.equal(reopened.read("xai")?.type, "oauth");
    reopened.close();

    const check = new DatabaseSync(path);
    const mode = check.prepare("PRAGMA journal_mode").get() as { journal_mode: string };
    check.close();
    assert.equal(mode.journal_mode.toLowerCase(), "delete");
  } finally {
    directory.close();
  }
});
