import assert from "node:assert/strict";
import { join } from "node:path";
import { test } from "node:test";

import { findCatalogModel, loadPinnedCatalog, validateModelSpec } from "../src/catalog.js";
import type { WireModelRequest } from "../src/contract.js";
import { SqliteCredentialStore } from "../src/credentials.js";
import { loadCatalog, loadRuntime } from "../src/runtime.js";
import { createStore, oauthCredential, startFakeServer, successfulChat, tempDir } from "./helpers.js";
import { completedRecord, runStream } from "./stream-support.js";

const COMMAND_CODE_KEY = { type: "api_key", key: "command-code-test-key" } as const;
const BASE_URL = "https://api.commandcode.ai/provider/v1";
const MODEL_ID = "deepseek/deepseek-v4.1-flash";

test("Command Code advertises DeepSeek V4.1 Flash on api.commandcode.ai over Chat Completions", () => {
  const catalog = loadPinnedCatalog("command-code");
  assert.deepEqual(
    catalog.map((entry) => entry.id),
    [MODEL_ID],
  );

  const flash = findCatalogModel("command-code", MODEL_ID);
  assert.ok(flash);
  assert.equal(flash.name, "DeepSeek V4.1 Flash");
  assert.equal(flash.model.api, "openai-completions");
  assert.equal(flash.model.provider, "command-code");
  assert.equal(flash.model.baseUrl, BASE_URL);
  assert.deepEqual(flash.model.input, ["text", "image"]);
  assert.equal(flash.model.contextWindow, 1_000_000);
  assert.equal(flash.model.maxTokens, 128_000);
  assert.deepEqual([...flash.reasoning_levels], ["off", "low", "high", "max"]);

  assert.throws(
    () =>
      validateModelSpec(
        { ...flash.model, baseUrl: "https://api.example.com/provider/v1" },
        "command-code",
        MODEL_ID,
      ),
    /invalid/u,
  );
  assert.throws(
    () =>
      validateModelSpec(
        { ...flash.model, api: "openai-responses" },
        "command-code",
        MODEL_ID,
      ),
    /invalid/u,
  );
  assert.throws(
    () =>
      validateModelSpec(
        { ...flash.model, api: "anthropic-messages" },
        "command-code",
        MODEL_ID,
      ),
    /invalid/u,
  );
});

test("Command Code requires an API key credential and returns an empty catalog when unconnected", async () => {
  const directory = tempDir();
  const path = join(directory.path, "credentials.sqlite");
  try {
    assert.deepEqual(await loadCatalog("command-code", path), []);

    const store = new SqliteCredentialStore(path);
    store.write("command-code", oauthCredential());
    store.close();
    await assert.rejects(loadCatalog("command-code", path), /Command Code requires an API key/u);
  } finally {
    directory.close();
  }
});

test("Command Code DeepSeek V4.1 Flash rejects unsupported reasoning levels before dispatch", () => {
  const directory = tempDir();
  try {
    const store = createStore(directory.path, COMMAND_CODE_KEY, "command-code");
    store.close();
    for (const level of ["minimal", "medium", "xhigh"] as const) {
      assert.throws(
        () =>
          loadRuntime({
            provider: "command-code",
            modelId: MODEL_ID,
            authStorePath: join(directory.path, "credentials.sqlite"),
            reasoningLevel: level,
          }),
        new RegExp(`does not support ${level} reasoning`, "u"),
      );
    }
  } finally {
    directory.close();
  }
});

test("Command Code DeepSeek V4.1 Flash streams with Bearer auth, deepseek thinking, and reasoning_content replay", async () => {
  const request: WireModelRequest = {
    system_prompt: "You are a test model.",
    messages: [
      { role: "user", content: [{ type: "text", text: "Look it up." }] },
      {
        role: "assistant",
        content: [
          { type: "reasoning", text: "check the city", signature: "reasoning_content", redacted: false },
          { type: "tool_call", id: "call_1", name: "lookup", arguments: { q: "city" } },
        ],
        stop_reason: "tool_use",
        usage: null,
        metadata: { api: "openai-completions", provider: "command-code", model: MODEL_ID },
      },
      {
        role: "tool",
        result: {
          call_id: "call_1",
          name: "lookup",
          content: [{ type: "text", text: "Paris" }],
          details: null,
          is_error: false,
        },
      },
    ],
    tools: [
      {
        name: "lookup",
        description: "Look up a value.",
        input_schema: { type: "object", properties: { q: { type: "string" } }, required: ["q"] },
      },
    ],
  };

  const server = await startFakeServer();
  server.enqueue({ sse: successfulChat("high") });
  server.enqueue({ sse: successfulChat("low") });
  server.enqueue({ sse: successfulChat("max") });
  server.enqueue({ sse: successfulChat("off") });
  const directory = tempDir();
  try {
    const highRecords = await runStream({
      directory: directory.path,
      provider: "command-code",
      modelId: MODEL_ID,
      baseUrl: server.baseUrl,
      credential: COMMAND_CODE_KEY,
      reasoningLevel: "high",
      maxOutputTokens: 65_536,
      request,
    });
    for (const level of ["low", "max", "off"] as const) {
      await runStream({
        directory: directory.path,
        provider: "command-code",
        modelId: MODEL_ID,
        baseUrl: server.baseUrl,
        credential: COMMAND_CODE_KEY,
        reasoningLevel: level,
        maxOutputTokens: 65_536,
        request,
      });
    }

    const completed = completedRecord(highRecords);
    assert.equal(completed.response.metadata.provider, "command-code");
    assert.equal(completed.response.metadata.model, MODEL_ID);
    assert.equal(completed.response.metadata.api, "openai-completions");

    const [high, low, max, off] = server.requests;
    assert.ok(high && low && max && off);
    assert.equal(high.method, "POST");
    assert.equal(high.url, "/v1/chat/completions");
    assert.equal(high.headers.authorization, "Bearer command-code-test-key");
    assert.equal(high.headers["user-agent"], "renoa/0.1.0");

    const highBody = JSON.parse(high.body) as Record<string, unknown>;
    assert.equal(highBody.model, MODEL_ID);
    assert.equal(highBody.max_tokens, 65_536);
    assert.equal(highBody.max_completion_tokens, undefined);
    assert.equal(highBody.store, undefined);
    assert.deepEqual(highBody.thinking, { type: "enabled" });
    assert.equal(highBody.reasoning_effort, "high");
    const messages = highBody.messages as { role: string; reasoning_content?: string }[];
    assert.equal(messages[0]?.role, "system");
    assert.equal(messages.some((message) => message.role === "developer"), false);
    const assistant = messages.find((message) => message.role === "assistant");
    assert.equal(assistant?.reasoning_content, "check the city");
    assert.deepEqual(highBody.tools, [
      {
        type: "function",
        function: {
          name: "lookup",
          description: "Look up a value.",
          parameters: { type: "object", properties: { q: { type: "string" } }, required: ["q"] },
          strict: false,
        },
      },
    ]);

    const lowBody = JSON.parse(low.body) as Record<string, unknown>;
    assert.deepEqual(lowBody.thinking, { type: "enabled" });
    assert.equal(lowBody.reasoning_effort, "low");

    const maxBody = JSON.parse(max.body) as Record<string, unknown>;
    assert.deepEqual(maxBody.thinking, { type: "enabled" });
    assert.equal(maxBody.reasoning_effort, "max");

    const offBody = JSON.parse(off.body) as Record<string, unknown>;
    assert.deepEqual(offBody.thinking, { type: "disabled" });
    assert.equal(offBody.reasoning_effort, undefined);
  } finally {
    await server.close();
    directory.close();
  }
});
