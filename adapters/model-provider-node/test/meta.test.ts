import assert from "node:assert/strict";
import { join } from "node:path";
import { test } from "node:test";

import { findCatalogModel, loadPinnedCatalog, validateModelSpec } from "../src/catalog.js";
import type { WireModelRequest } from "../src/contract.js";
import { SqliteCredentialStore } from "../src/credentials.js";
import { loadCatalog, loadRuntime } from "../src/runtime.js";
import { createStore, oauthCredential, responsesSse, startFakeServer, tempDir } from "./helpers.js";
import { completedRecord, runStream } from "./stream-support.js";

const META_KEY = { type: "api_key", key: "meta-test-key" } as const;
const BASE_URL = "https://api.meta.ai/v1";

test("Meta advertises Muse models including Muse Ember 1.1 on api.meta.ai over Responses", () => {
  const catalog = loadPinnedCatalog("meta");
  for (const id of ["muse-ember-1.0", "muse-ember-1.1", "muse-spark-1.3", "muse-wonder-1.0"]) {
    assert.ok(catalog.some((entry) => entry.id === id), `expected ${id} in Meta catalog`);
  }

  const ember = findCatalogModel("meta", "muse-ember-1.1");
  assert.ok(ember);
  assert.equal(ember.name, "Muse Ember 1.1");
  assert.equal(ember.model.api, "openai-responses");
  assert.equal(ember.model.provider, "meta");
  assert.equal(ember.model.baseUrl, BASE_URL);
  assert.deepEqual(ember.model.input, ["text", "image"]);
  assert.equal(ember.model.contextWindow, 1_048_576);
  assert.equal(ember.model.maxTokens, 524_288);
  assert.deepEqual([...ember.reasoning_levels], ["minimal", "low", "medium", "high", "xhigh", "max"]);

  assert.throws(
    () =>
      validateModelSpec(
        { ...ember.model, baseUrl: "https://api.example.com/v1" },
        "meta",
        "muse-ember-1.1",
      ),
    /invalid/u,
  );
  assert.throws(
    () =>
      validateModelSpec(
        { ...ember.model, api: "openai-completions" },
        "meta",
        "muse-ember-1.1",
      ),
    /invalid/u,
  );
  assert.throws(
    () =>
      validateModelSpec(
        { ...ember.model, api: "anthropic-messages" },
        "meta",
        "muse-ember-1.1",
      ),
    /invalid/u,
  );
});

test("Meta requires an API key credential and returns an empty catalog when unconnected", async () => {
  const directory = tempDir();
  const path = join(directory.path, "credentials.sqlite");
  try {
    assert.deepEqual(await loadCatalog("meta", path), []);

    const store = new SqliteCredentialStore(path);
    store.write("meta", oauthCredential());
    store.close();
    await assert.rejects(loadCatalog("meta", path), /Meta requires an API key/u);
  } finally {
    directory.close();
  }
});

test("Muse Ember 1.1 rejects unsupported off reasoning before dispatching a request", () => {
  const directory = tempDir();
  try {
    const store = createStore(directory.path, META_KEY, "meta");
    store.close();
    assert.throws(
      () =>
        loadRuntime({
          provider: "meta",
          modelId: "muse-ember-1.1",
          authStorePath: join(directory.path, "credentials.sqlite"),
          reasoningLevel: "off",
        }),
      /muse-ember-1\.1 does not support off reasoning/u,
    );
  } finally {
    directory.close();
  }
});

test("Muse Ember 1.1 streams over Meta Responses with Bearer auth, store=false, and reasoning effort", async () => {
  const request: WireModelRequest = {
    system_prompt: "You are a test model.",
    messages: [{ role: "user", content: [{ type: "text", text: "Check status." }] }],
    tools: [
      {
        name: "lookup",
        description: "Look up a value.",
        input_schema: { type: "object", properties: { q: { type: "string" } }, required: ["q"] },
      },
    ],
  };
  const server = await startFakeServer();
  server.enqueue({ sse: responsesSse("minimal-ok") });
  server.enqueue({ sse: responsesSse("max-ok") });
  const directory = tempDir();
  try {
    const minimalRecords = await runStream({
      directory: directory.path,
      provider: "meta",
      modelId: "muse-ember-1.1",
      baseUrl: server.baseUrl,
      credential: META_KEY,
      reasoningLevel: "minimal",
      maxOutputTokens: 65_536,
      request,
    });
    const maxRecords = await runStream({
      directory: directory.path,
      provider: "meta",
      modelId: "muse-ember-1.1",
      baseUrl: server.baseUrl,
      credential: META_KEY,
      reasoningLevel: "max",
      maxOutputTokens: 65_536,
      request,
    });

    const completed = completedRecord(maxRecords);
    assert.equal(completed.response.metadata.provider, "meta");
    assert.equal(completed.response.metadata.model, "muse-ember-1.1");
    assert.equal(completed.response.metadata.api, "openai-responses");
    assert.equal(completedRecord(minimalRecords).response.stop_reason, "stop");

    const [minimal, max] = server.requests;
    assert.ok(minimal && max);
    assert.equal(minimal.method, "POST");
    assert.equal(minimal.url, "/v1/responses");
    assert.equal(minimal.headers.authorization, "Bearer meta-test-key");
    assert.equal(minimal.headers["user-agent"], "renoa/0.1.0");

    const minimalBody = JSON.parse(minimal.body) as Record<string, unknown>;
    assert.equal(minimalBody.model, "muse-ember-1.1");
    assert.equal(minimalBody.store, false);
    assert.equal(minimalBody.max_output_tokens, 65_536);
    assert.equal(minimalBody.prompt_cache_key, "11111111-1111-4111-8111-111111111111");
    assert.deepEqual(minimalBody.reasoning, { effort: "minimal", summary: "auto" });
    assert.deepEqual(minimalBody.include, ["reasoning.encrypted_content"]);

    const maxBody = JSON.parse(max.body) as Record<string, unknown>;
    assert.deepEqual(maxBody.reasoning, { effort: "max", summary: "auto" });
    assert.deepEqual(maxBody.include, ["reasoning.encrypted_content"]);
  } finally {
    await server.close();
    directory.close();
  }
});
