import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { HomeContent } from "./host-home";
import { feedGroups } from "./host-home-model";
import { ConnectionsView } from "./host-library";
import { hostRoute } from "./host-navigation";
import { authFormatLabel, consumeOpenCreateSignal, mergeCreatedSecret, SecretsListGate } from "./host-secrets-panel";
import { AddNetworkSecretModal, secretModalCanDismiss } from "./host-secret-modal";
import modalSource from "./host-secret-modal.tsx?raw";
import type { NetworkSecretMeta } from "./host-secrets-client";
import type { OwnerFeedController } from "./use-owner-feed";
import type { FeedItem, OwnerFeedPage } from "./host-owner-feed";
import type { HostSnapshot } from "./host-contract";

const controls = { hostId: "host", refresh: () => undefined, available: true, preview: false };
const host: HostSnapshot = { host_id: "host", agents: [], sessions: [], automations: [], connections: [], plugins: [], skills: [] };
const firstId = "00000000-0000-4000-8000-000000000100";
const secondId = "00000000-0000-4000-8000-000000000101";
function secretMeta(id = firstId, name = "Payments"): NetworkSecretMeta {
  return {
    id, name, allowed_hosts: ["api.example.com"], auth_format: { kind: "bearer" },
    placeholder_env_var: "MY_API_KEY", created_at_ms: 10, updated_at_ms: 10,
  };
}

function feedController(overrides: Partial<OwnerFeedController> = {}): OwnerFeedController {
  return {
    page: null, loading: false, error: null, busyId: null,
    reload: async () => undefined, markSeen: async () => undefined,
    dismiss: async () => undefined, answer: async () => "command", clearError: () => undefined,
    ...overrides,
  };
}

describe("network secrets UI surfaces", () => {
  it("routes the secrets tab through #library/secrets", () => {
    expect(hostRoute("#library/secrets")).toEqual({ view: "library", agent: null, section: "work", tab: "secrets" });
    const html = renderToStaticMarkup(<ConnectionsView host={host} tab="secrets" controls={controls} />);
    expect(html).toContain("trigger-secrets");
    expect(html).toContain("Network secrets stay write-only");
    expect(html).toContain("Add secret");
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>.*?Add secret<\/button>/s);
  });

  it("consumes the parent create signal so remounting never reopens the Add Secret modal", () => {
    let parentSignal = 0;
    let modalOpen = false;
    const consume = () => { parentSignal = 0; };
    parentSignal += 1;

    // First mount of the panel opens the modal and consumes the signal.
    if (consumeOpenCreateSignal(parentSignal, true, consume)) modalOpen = true;
    expect(modalOpen).toBe(true);
    expect(parentSignal).toBe(0);

    // Navigating to plugins unmounts the panel; coming back mounts it fresh.
    modalOpen = false;
    if (consumeOpenCreateSignal(parentSignal, true, consume)) modalOpen = true;
    expect(modalOpen).toBe(false);
  });

  it("ignores a stale list answer after a create or a delete and dedupes retried creates", async () => {
    const gate = new SecretsListGate();
    let secrets: NetworkSecretMeta[] | null = null;

    // A list read is in flight; a create succeeds before it answers.
    const listed = gate.begin();
    const create = secretMeta(firstId, "Payments");
    gate.cancel();
    secrets = mergeCreatedSecret(secrets, create);
    expect(gate.isCurrent(listed)).toBe(false);
    if (gate.isCurrent(listed)) secrets = [];
    expect(secrets).toEqual([create]);

    // An idempotent retry returns the already-listed secret; it replaces rather than duplicates.
    const updated = secretMeta(firstId, "Payments v2");
    secrets = mergeCreatedSecret(secrets, updated);
    expect(secrets).toEqual([updated]);

    // A refetch is in flight; a delete succeeds first.
    const refetch = gate.begin();
    const removed = secretMeta(secondId, "Old");
    secrets = mergeCreatedSecret(secrets, removed);
    gate.cancel();
    secrets = secrets.filter((candidate) => candidate.id !== secondId);
    expect(gate.isCurrent(refetch)).toBe(false);
    if (gate.isCurrent(refetch)) secrets = [removed];
    expect(secrets).toEqual([updated]);
  });

  it("masks the .env paste input and blocks dismissal while a create is in flight", () => {
    expect(modalSource).toMatch(/id="secret-env-paste"[\s\S]*?type="password"/);
    expect(modalSource).toContain('autoComplete="off"');
    expect(secretModalCanDismiss(false)).toBe(true);
    expect(secretModalCanDismiss(true)).toBe(false);
  });

  it("renders the Add Network Secret modal copy and write-only password field", () => {
    const html = renderToStaticMarkup(<AddNetworkSecretModal open controls={controls} onClose={() => undefined} />);
    expect(html).toContain("Add Network Secret");
    expect(html).toContain("Never exposed inside your environment. The proxy injects this secret only on requests to allowed hosts.");
    expect(html).toContain("Paste a single KEY=VALUE line or fill fields below");
    expect(html).toContain("Paste .env");
    expect(html).toContain('type="password"');
    expect(html).toContain('autoComplete="new-password"');
    expect(html).toContain('placeholder="api.example.com, *.example.com"');
    expect(html).toContain("At least one host is required (comma-separated). Leaving this empty does not allow all hosts.");
    expect(html).toContain("Placeholder env var");
    expect(html).toContain("Save Secret");
    expect(html).toContain("Cancel");
    expect(renderToStaticMarkup(<AddNetworkSecretModal open={false} controls={controls} onClose={() => undefined} />)).toBe("");
  });

  it("labels auth formats and disables adding when previewing or disconnected", () => {
    expect(authFormatLabel({ kind: "bearer" })).toBe("Bearer");
    expect(authFormatLabel({ kind: "header", header_name: "x-api-key" })).toBe("Header: x-api-key");
    expect(authFormatLabel({ kind: "basic" })).toBe("Basic");
    expect(authFormatLabel({ kind: "query", query_param: "api_key" })).toBe("Query: api_key");

    const preview = renderToStaticMarkup(
      <ConnectionsView host={host} tab="secrets" controls={{ ...controls, available: false, preview: true }} />,
    );
    expect(preview).toContain("Network secrets are read-only here");
    expect(preview).toContain('disabled=""');
  });
});

describe("urgent handoff notify_owner in Needs you", () => {
  const agent = { id: "agent-1", name: "Renoa" };
  const item: FeedItem = {
    id: "00000000-0000-0000-0000-000000000001", sequence: 4, kind: "update",
    agent, title: "Sign in to continue", body: "The site is waiting on your sign-in.",
    at_ms: 100, done: false, action: "open", subject_id: "task-1", urgency: "now", choices: null,
  };
  const page: OwnerFeedPage = {
    today: "One handoff needs you.", unread: 1, seen_through: 2,
    items: [
      item,
      { ...item, id: "00000000-0000-0000-0000-000000000002", sequence: 5, title: "Away note", urgency: "soon" },
    ],
    next_before: null,
  };

  it("splits urgent updates out of away notes", () => {
    const groups = feedGroups(page);
    expect(groups.urgentUpdates.map((entry) => entry.id)).toEqual([item.id]);
    expect(groups.updates.map((entry) => entry.id)).toEqual(["00000000-0000-0000-0000-000000000002"]);
  });

  it("shows the urgent handoff inside Needs you with Open agent and never All quiet", () => {
    const html = renderToStaticMarkup(
      <HomeContent host={host} controls={controls} feedEnabled feed={feedController({ page })} />,
    );
    expect(html).toContain("Sign in to continue");
    expect(html).toContain('href="#agent/agent-1/activity"');
    expect(html).toContain("Open agent");
    expect(html).not.toContain("All quiet.");
    expect(html).toContain("While you were away");
    expect(html.indexOf("Sign in to continue")).toBeLessThan(html.indexOf("While you were away"));
  });
});
