import { describe, expect, it } from "vitest";
import {
  clearFeedReply, pendingFeedReply, reserveFeedReply, submitOwnerTaskText, type OwnerReplyClient,
} from "./host-task-submit";

function memoryStorage(): Storage {
  const values = new Map<string, string>();
  return {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => { values.set(key, value); },
    removeItem: (key) => { values.delete(key); },
    clear: () => { values.clear(); }, key: (index) => [...values.keys()][index] ?? null,
    get length() { return values.size; },
  };
}

const taskId = "00000000-0000-0000-0000-000000000010";

describe("durable feed ask replies", () => {
  it("reserves one commandId per idempotency key and clears it only explicitly", () => {
    const storage = memoryStorage();
    const first = reserveFeedReply("item-1:Ship it", taskId, "Ship it", storage);
    expect(reserveFeedReply("item-1:Ship it", taskId, "Ship it", storage).commandId).toBe(first.commandId);
    expect(pendingFeedReply("item-1:Ship it", storage)?.commandId).toBe(first.commandId);
    clearFeedReply("item-1:Ship it", first.commandId, storage);
    expect(pendingFeedReply("item-1:Ship it", storage)).toBeNull();
  });

  it("reuses the exact same commandId when an unacknowledged reply is retried", async () => {
    const storage = memoryStorage();
    const sent: Array<string | undefined> = [];
    let attempt = 0;
    const createClient = (): OwnerReplyClient => ({
      connect: async () => undefined,
      close: async () => undefined,
      submitText: async (_taskId, _text, options) => {
        sent.push(options?.commandId);
        attempt += 1;
        const accepted = attempt === 1 ? Promise.reject(new Error("ack lost")) : Promise.resolve();
        return { commandId: options?.commandId ?? "missing", accepted };
      },
    });
    const dependencies = {
      createClient, readTicket: async () => "a".repeat(64), storage,
    };
    const options = { steer: true, idempotencyKey: "item-1:Ship it" };
    await expect(submitOwnerTaskText(taskId, "Ship it", options, fetch, dependencies)).rejects.toThrow("ack lost");
    expect(pendingFeedReply("item-1:Ship it", storage)?.commandId).toBe(sent[0]);
    const commandId = await submitOwnerTaskText(taskId, "Ship it", options, fetch, dependencies);
    expect(sent[0]).toBeDefined();
    expect(sent[1]).toBe(sent[0]);
    expect(commandId).toBe(sent[0]);
    expect(pendingFeedReply("item-1:Ship it", storage)).toBeNull();
  });
});
