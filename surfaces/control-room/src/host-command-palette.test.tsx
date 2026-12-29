import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { HostSnapshot } from "./host-contract";
import {
  CommandPalette, buildHostPaletteItems, filterPaletteItems, isPaletteShortcut, movePaletteSelection,
  type PaletteItem,
} from "./host-command-palette";

const snapshot: HostSnapshot = {
  host_id: "host",
  agents: [{ id: "00000000-0000-0000-0000-000000000010", name: "Arcee", created_by: null, preset_id: null }],
  sessions: [{
    id: "00000000-0000-0000-0000-000000000020", agent_id: "00000000-0000-0000-0000-000000000010",
    observation: "available", event_count: 2, queued_operations: 0, active_operation: null,
    latest_operation: { id: "00000000-0000-0000-0000-000000000021", command_id: "00000000-0000-0000-0000-000000000022", position: 1, state: "waiting" },
  }],
  automations: [{
    id: "00000000-0000-0000-0000-000000000030", agent_id: "00000000-0000-0000-0000-000000000010", name: "Morning brief",
    schedule: { kind: "cron", expression: "0 9 * * *", timezone: "UTC" }, enabled: true, revision: 1,
    next_due_ms: 1000, pending_runs: 0, completed_runs: 0,
  }],
  connections: [{ id: "mail", catalog_available: true, tool_count: 8, selected_by_agents: [] }],
  plugins: [{ digest: "d", name: "Mail plugin", version: "1.0" }], skills: [{ digest: "s", name: "Triage" }],
};

describe("⌘K command palette", () => {
  it("matches the keyboard shortcut only for the intended modifiers", () => {
    expect(isPaletteShortcut({ key: "k", metaKey: true, ctrlKey: false, altKey: false, isComposing: false })).toBe(true);
    expect(isPaletteShortcut({ key: "K", metaKey: false, ctrlKey: true, altKey: false, isComposing: false })).toBe(true);
    expect(isPaletteShortcut({ key: "k", metaKey: true, ctrlKey: false, altKey: true, isComposing: false })).toBe(false);
    expect(isPaletteShortcut({ key: "k", metaKey: true, ctrlKey: false, altKey: false, isComposing: true })).toBe(false);
    expect(isPaletteShortcut({ key: "j", metaKey: true, ctrlKey: false, altKey: false, isComposing: false })).toBe(false);
  });

  it("filters across commands, agents, tasks, automations and connections", () => {
    const items = buildHostPaletteItems({
      snapshot, theme: "light", navigate: () => undefined, toggleTheme: () => undefined,
      onNewTask: () => undefined, onRunAutomation: () => undefined,
    });
    expect(items.map((item) => item.label)).toEqual(expect.arrayContaining([
      "Go to Home", "Open Work", "Switch to Graphite theme", "New task", "Arcee",
      "Run Morning brief now", "mail",
    ]));
    expect(filterPaletteItems(items, "graphite").map((item) => item.id)).toEqual(["action-theme"]);
    expect(filterPaletteItems(items, "morning run").map((item) => item.id)).toContain("automation-run-00000000-0000-0000-0000-000000000030");
    expect(filterPaletteItems(items, "mail").map((item) => item.id)).toEqual(expect.arrayContaining(["connection-mail", "plugin-d"]));
    expect(filterPaletteItems(items, "nothing matches this")).toEqual([]);
  });

  it("executes the Run now action exposed to the palette", () => {
    const run = vi.fn();
    const items = buildHostPaletteItems({
      snapshot, theme: "light", navigate: () => undefined, toggleTheme: () => undefined,
      onRunAutomation: run,
    });
    const action = items.find((entry) => entry.id === "automation-run-00000000-0000-0000-0000-000000000030");
    expect(action?.label).toBe("Run Morning brief now");
    action?.run();
    expect(run).toHaveBeenCalledWith("00000000-0000-0000-0000-000000000030");
  });

  it("wraps keyboard selection in both directions", () => {
    expect(movePaletteSelection(0, 1, 3)).toBe(1);
    expect(movePaletteSelection(2, 1, 3)).toBe(0);
    expect(movePaletteSelection(0, -1, 3)).toBe(2);
    expect(movePaletteSelection(4, 1, 0)).toBe(0);
  });

  it("renders accessible dialog and listbox semantics", () => {
    const items: PaletteItem[] = [
      { id: "home", category: "actions", label: "Go to Home", run: () => undefined },
      { id: "work", category: "actions", label: "Open Work", run: () => undefined },
    ];
    const html = renderToStaticMarkup(<CommandPalette open items={items} onClose={() => undefined} />);
    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain('role="combobox"');
    expect(html).toContain('role="listbox"');
    expect(html).toContain('role="option"');
    expect(html).toContain('aria-selected="true"');
    expect(html).toContain("Go to Home");
    expect(html).toContain("Open Work");
  });
});
