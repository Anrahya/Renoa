import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import {
  RcpSurfaceClient,
  type SubmitTextOptions,
  type TaskEvent,
  type TextCommandInput,
} from "../src/index.js";
import type { PendingTextCommand, RcpSurfaceState } from "../src/contract.js";
import { RcpSurfaceClientCore } from "../src/core-client.js";
import { type Fixture, startFixture } from "./fixture.js";

let fixture: Fixture;

before(async () => {
  fixture = await startFixture();
});

after(async () => {
  await fixture.stop();
});

test("text commands keep their old wire shape unless options ask for more", async () => {
  const input = await submitAndReadInput("default", "plain message");
  assert.deepEqual(input, { type: "text", text: "plain message" });
});

test("steer and attachments are serialized with the exact RCP names", async () => {
  const attachment = {
    uploadId: "00000000-0000-0000-0000-000000000101",
    name: "notes.md",
    mimeType: "text/markdown",
  };
  const input = await submitAndReadInput("steer", "take this now", {
    steer: true,
    attachments: [attachment],
  });
  assert.deepEqual(input, {
    type: "text",
    text: "take this now",
    steer: true,
    attachments: [attachment],
  });
});

test("queueing explicitly omits steer from the wire", async () => {
  const input = await submitAndReadInput("queue", "run after this", { steer: false });
  assert.deepEqual(input, { type: "text", text: "run after this" });
});

async function submitAndReadInput(
  name: string,
  text: string,
  options?: SubmitTextOptions,
): Promise<TextCommandInput> {
  const surface = new RcpSurfaceClient({
    endpoint: fixture.endpoint,
    authentication: { type: "device", credentials: fixture.credentials },
    statePath: `${fixture.statePath}.submit-${name}`,
  });
  const observed = Promise.withResolvers<TextCommandInput>();
  let commandId: string | undefined;
  await surface.connect();
  await surface.attach(fixture.tasks[1].taskId, (event: TaskEvent) => {
    if (
      event.kind.type === "command_submitted" &&
      event.kind.command.commandId === commandId
    ) {
      observed.resolve(event.kind.command.input);
    }
  });
  const submission =
    options === undefined
      ? await surface.submitText(fixture.tasks[1].taskId, text)
      : await surface.submitText(fixture.tasks[1].taskId, text, options);
  commandId = submission.commandId;
  await Promise.all([submission.accepted, observed.promise]);
  await surface.close();
  return observed.promise;
}

test("invalid attachments are rejected before anything reaches the outbox", async () => {
  const state = new RecordingState();
  const surface = new RcpSurfaceClientCore({
    endpoint: fixture.endpoint,
    authentication: { type: "device", credentials: fixture.credentials },
    state,
  });
  await surface.connect();
  const validId = "00000000-0000-0000-0000-000000000101";
  const invalid = [
    { uploadId: validId, name: "", mimeType: "text/plain" },
    { uploadId: validId, name: "line\nbreak", mimeType: "text/plain" },
    { uploadId: validId, name: "delete\u007f", mimeType: "text/plain" },
    { uploadId: validId, name: "é".repeat(128), mimeType: "text/plain" },
    { uploadId: validId, name: "a.txt", mimeType: "" },
    { uploadId: validId, name: "a.txt", mimeType: "text" },
    { uploadId: validId, name: "a.txt", mimeType: "/plain" },
    { uploadId: validId, name: "a.txt", mimeType: "text/" },
    { uploadId: validId, name: "a.txt", mimeType: "text/plain/x" },
    { uploadId: validId, name: "a.txt", mimeType: "text/pla in" },
    { uploadId: validId, name: "a.txt", mimeType: "téxt/plain" },
    { uploadId: validId, name: "a.txt", mimeType: `t/${"x".repeat(254)}` },
  ];
  for (const attachment of invalid) {
    await assert.rejects(
      surface.submitText(fixture.tasks[0].taskId, "bad attachment", { attachments: [attachment] }),
      /attachment/,
    );
  }
  assert.equal(state.enqueued.length, 0);
  await surface.close();
});

test("the Rust attachment bounds are accepted at their exact limit", async () => {
  const input = await submitAndReadInput("limits", "boundary attachment", {
    attachments: [{
      uploadId: "00000000-0000-0000-0000-000000000102",
      name: "é".repeat(127),
      mimeType: `t/${"x".repeat(253)}`,
    }],
  });
  assert.equal(input.attachments?.length, 1);
  assert.equal(input.attachments?.[0]?.name, "é".repeat(127));
});

class RecordingState implements RcpSurfaceState {
  readonly enqueued: PendingTextCommand[] = [];
  async cursor(): Promise<number | null> { return null; }
  async advanceCursor(): Promise<void> {}
  async enqueueCommand(command: PendingTextCommand): Promise<void> { this.enqueued.push(command); }
  async pendingCommands(): Promise<readonly PendingTextCommand[]> { return [...this.enqueued]; }
  async removeCommand(commandId: string): Promise<void> {
    const index = this.enqueued.findIndex((command) => command.commandId === commandId);
    if (index !== -1) this.enqueued.splice(index, 1);
  }
  async close(): Promise<void> {}
}
