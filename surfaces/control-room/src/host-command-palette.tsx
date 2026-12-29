import { useEffect, useMemo, useRef, useState } from "react";
import { MagnifyingGlass } from "@phosphor-icons/react";
import type { HostSnapshot } from "./host-contract";
import type { TaskSummary } from "@renoa/rcp-client/browser";
import { agentHref, agentName, connectionName, displayName, isEarlier, scheduleText } from "./host-presentation";
import { agentPresence } from "./host-presentation";
import { taskTitle } from "./task-model";
import type { HostLiveApp, HostSite } from "./host-artifacts-client";
import type { PreviewArtifact } from "./artifact-model";
import type { Theme } from "./theme";
import { themeName } from "./theme";

type PaletteCategory = "actions" | "agents" | "tasks" | "automations" | "connections" | "artifacts";
export interface PaletteItem {
  readonly id: string;
  readonly category: PaletteCategory;
  readonly label: string;
  readonly detail?: string;
  readonly keywords?: string;
  readonly run: () => void;
}

const CATEGORY_LABEL: Record<PaletteCategory, string> = {
  actions: "Action", agents: "Agent", tasks: "Task", automations: "Automation", connections: "Connection", artifacts: "Artifact",
};

export function isPaletteShortcut(event: Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "altKey" | "isComposing">): boolean {
  return !event.isComposing && !event.altKey && (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k";
}

/** Consumes Escape in the capture phase so an open palette closes without triggering Underlying shortcuts. */
export function handlePaletteEscape(
  event: Pick<KeyboardEvent, "key" | "preventDefault" | "stopImmediatePropagation">,
  onClose: () => void,
): boolean {
  if (event.key !== "Escape") return false;
  event.preventDefault();
  event.stopImmediatePropagation();
  onClose();
  return true;
}

export function movePaletteSelection(current: number, delta: number, count: number): number {
  if (count <= 0) return 0;
  return ((current + delta) % count + count) % count;
}

export function filterPaletteItems(items: readonly PaletteItem[], query: string): PaletteItem[] {
  const tokens = query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return [...items];
  return items.filter((item) => {
    const haystack = `${item.label} ${item.detail ?? ""} ${item.keywords ?? ""} ${item.category}`.toLocaleLowerCase();
    return tokens.every((token) => haystack.includes(token));
  });
}

export function buildHostPaletteItems(options: {
  readonly snapshot: HostSnapshot | null;
  readonly theme: Theme;
  readonly navigate: (href: string) => void;
  readonly toggleTheme: () => void;
  readonly onNewTask?: (() => void) | undefined;
  readonly onRunAutomation?: ((automationId: string) => void) | undefined;
  readonly artifacts?: { readonly sites: readonly HostSite[] | null; readonly apps: readonly HostLiveApp[] | null } | null | undefined;
  readonly onPreviewArtifact?: ((id: string) => void) | undefined;
  readonly onAddNetworkSecret?: (() => void) | undefined;
}): PaletteItem[] {
  const { snapshot, theme, navigate, toggleTheme, onNewTask, onRunAutomation, artifacts, onPreviewArtifact, onAddNetworkSecret } = options;
  const items: PaletteItem[] = [
    { id: "action-home", category: "actions", label: "Go to Home", keywords: "needs you feed", run: () => navigate("#home") },
    { id: "action-agents", category: "actions", label: "Open Agents", keywords: "directory map", run: () => navigate("#agents") },
    { id: "action-work", category: "actions", label: "Open Work", keywords: "tasks activity automations", run: () => navigate("#work") },
    { id: "action-connections", category: "actions", label: "Open Connections", keywords: "plugins apps library", run: () => navigate("#library") },
    { id: "action-secrets", category: "actions", label: "Open Network Secrets", keywords: "secrets vault proxy hosts environment", run: () => navigate("#library/secrets") },
    { id: "action-system", category: "actions", label: "Open System", keywords: "health diagnostics", run: () => navigate("#overview") },
    { id: "action-theme", category: "actions", label: `Switch to ${themeName(theme === "dark" ? "light" : "dark")} theme`, keywords: "toggle paper graphite dark light appearance theme", run: toggleTheme },
  ];
  if (onNewTask) {
    items.push({ id: "action-new-task", category: "actions", label: "New task", keywords: "compose message conversation", run: onNewTask });
  }
  if (onAddNetworkSecret) {
    items.push({ id: "action-add-secret", category: "actions", label: "Add network secret", keywords: "secrets vault proxy hosts environment", run: onAddNetworkSecret });
  }
  for (const site of artifacts?.sites ?? []) {
    items.push({
      id: `artifact-site-${site.name}`, category: "artifacts", label: site.name,
      detail: `Published site${site.url === null ? " · gateway not configured" : ""}`,
      keywords: `site ${site.path} artifact preview`,
      run: () => { if (onPreviewArtifact) onPreviewArtifact(`site:${site.name}`); else navigate("#work"); },
    });
  }
  for (const app of (artifacts?.apps ?? []).filter((candidate) => candidate.state === "running")) {
    items.push({
      id: `artifact-app-${app.name}`, category: "artifacts", label: app.name,
      detail: "Live app · running",
      keywords: `app ${app.path} artifact preview`,
      run: () => { if (onPreviewArtifact) onPreviewArtifact(`app:${app.name}`); else navigate("#work"); },
    });
  }
  if (snapshot === null) return items;
  for (const agent of snapshot.agents.filter((candidate) => !isEarlier(candidate))) {
    const presence = agentPresence(snapshot, agent);
    items.push({
      id: `agent-${agent.id}`, category: "agents", label: displayName(agent.name),
      detail: `Agent · ${presence.label}`, keywords: agent.id,
      run: () => navigate(agentHref(agent.id, "overview")),
    });
  }
  for (const session of snapshot.sessions) {
    const owner = session.agent_id === null ? "Unassigned session" : agentName(snapshot, session.agent_id);
    const state = session.observation === "available"
      ? (session.active_operation ?? session.latest_operation)?.state.replaceAll("_", " ") ?? "idle"
      : "records unavailable";
    items.push({
      id: `session-${session.id}`, category: "tasks", label: `${owner} · session ${session.id.slice(0, 8)}`,
      detail: `Task session · ${state}`, keywords: session.id,
      run: () => navigate(session.agent_id ? agentHref(session.agent_id, "activity") : "#work"),
    });
  }
  for (const automation of snapshot.automations) {
    const owner = agentName(snapshot, automation.agent_id);
    items.push({
      id: `automation-${automation.id}`, category: "automations", label: automation.name,
      detail: `${owner} · ${scheduleText(automation)} · ${automation.enabled ? "Enabled" : "Paused"}`,
      run: () => navigate(agentHref(automation.agent_id, "automations")),
    });
    if (onRunAutomation) {
      items.push({
        id: `automation-run-${automation.id}`, category: "automations", label: `Run ${automation.name} now`,
        detail: `${owner} · admit a run now`, keywords: "start retry execute",
        run: () => onRunAutomation(automation.id),
      });
    }
  }
  for (const connection of snapshot.connections) {
    const name = connectionName(snapshot, connection);
    items.push({
      id: `connection-${connection.id}`, category: "connections", label: name,
      detail: connection.catalog_available ? `${connection.tool_count} tools · ${connection.selected_by_agents.length} agents` : "Catalog unavailable",
      keywords: connection.id, run: () => navigate("#library/accounts"),
    });
  }
  for (const plugin of snapshot.plugins) {
    items.push({
      id: `plugin-${plugin.digest}`, category: "connections", label: plugin.name,
      detail: `Plugin${plugin.version ? ` · ${plugin.version}` : ""}`, keywords: plugin.digest,
      run: () => navigate("#library"),
    });
  }
  for (const skill of snapshot.skills) {
    items.push({
      id: `skill-${skill.digest}`, category: "connections", label: skill.name,
      detail: "Skill · shared library", keywords: skill.digest, run: () => navigate("#library"),
    });
  }
  return items;
}

export function buildTaskPaletteItems(options: {
  readonly tasks: readonly TaskSummary[];
  readonly theme: Theme;
  readonly selectTask: (taskId: string) => void;
  readonly toggleTheme: () => void;
  readonly onOpenView?: ((view: "home" | "agents" | "library" | "overview") => void) | undefined;
  readonly onNewTask?: (() => void) | undefined;
  readonly artifacts?: readonly PreviewArtifact[] | undefined;
  readonly onPreviewArtifact?: ((id: string) => void) | undefined;
}): PaletteItem[] {
  const { tasks, theme, selectTask, toggleTheme, onOpenView, onNewTask, artifacts, onPreviewArtifact } = options;
  const items: PaletteItem[] = [
    { id: "task-action-theme", category: "actions", label: `Switch to ${themeName(theme === "dark" ? "light" : "dark")} theme`, keywords: "toggle paper graphite appearance", run: toggleTheme },
  ];
  if (onOpenView) {
    items.push(
      { id: "task-action-home", category: "actions", label: "Go to Home", keywords: "needs you feed", run: () => onOpenView("home") },
      { id: "task-action-agents", category: "actions", label: "Open Agents", keywords: "directory", run: () => onOpenView("agents") },
      { id: "task-action-connections", category: "actions", label: "Open Connections", keywords: "plugins apps library", run: () => onOpenView("library") },
      { id: "task-action-system", category: "actions", label: "Open System", keywords: "health diagnostics", run: () => onOpenView("overview") },
    );
  }
  if (onNewTask) items.push({ id: "task-action-new", category: "actions", label: "New task", keywords: "compose conversation", run: onNewTask });
  for (const task of tasks) {
    items.push({
      id: `task-${task.taskId}`, category: "tasks", label: taskTitle(task.target),
      detail: `${task.target} · ${task.status}`, keywords: task.taskId,
      run: () => selectTask(task.taskId),
    });
  }
  for (const artifact of artifacts ?? []) {
    const active = artifact.kind === "site" || (artifact.kind === "app" && artifact.state === "running");
    if (!active) continue;
    items.push({
      id: `task-artifact-${artifact.id}`,
      category: "artifacts",
      label: artifact.name,
      detail: artifact.kind === "site" ? "Published site" : "Live app · running",
      keywords: `${artifact.kind} ${artifact.path} artifact preview`,
      run: () => { if (onPreviewArtifact) onPreviewArtifact(artifact.id); },
    });
  }
  return items;
}

export function CommandPalette({ open, items, onClose }: {
  readonly open: boolean;
  readonly items: readonly PaletteItem[];
  readonly onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const filtered = useMemo(() => filterPaletteItems(items, query), [items, query]);
  useEffect(() => {
    if (!open) return;
    setQuery("");
    setSelected(0);
    const frame = requestAnimationFrame(() => input.current?.focus());
    const escape = (event: KeyboardEvent) => {
      handlePaletteEscape(event, onClose);
    };
    window.addEventListener("keydown", escape, true);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("keydown", escape, true);
    };
  }, [open, onClose]);
  useEffect(() => {
    setSelected((current) => countClamp(current, filtered.length));
  }, [filtered.length]);
  if (!open) return null;
  const active = filtered[selected];
  function choose(item: PaletteItem): void {
    onClose();
    item.run();
  }
  return <div className="command-palette-backdrop" role="presentation" onMouseDown={(event) => {
    if (event.target === event.currentTarget) onClose();
  }}>
    <div className="command-palette" role="dialog" aria-modal="true" aria-label="Command palette">
      <div className="command-palette-search">
        <MagnifyingGlass size={18} aria-hidden="true" />
        <input
          ref={input}
          role="combobox"
          aria-expanded="true"
          aria-controls="command-palette-list"
          aria-activedescendant={active ? `command-option-${active.id}` : undefined}
          aria-label="Search or run a command"
          placeholder="Search agents, tasks, automations, connections or commands…"
          value={query}
          onChange={(event) => { setQuery(event.target.value); setSelected(0); }}
          onKeyDown={(event) => {
            if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onClose(); }
            else if (event.key === "ArrowDown") { event.preventDefault(); setSelected((current) => movePaletteSelection(current, 1, filtered.length)); }
            else if (event.key === "ArrowUp") { event.preventDefault(); setSelected((current) => movePaletteSelection(current, -1, filtered.length)); }
            else if (event.key === "Enter" && active) { event.preventDefault(); choose(active); }
          }}
        />
        <kbd>Esc</kbd>
      </div>
      <ul id="command-palette-list" role="listbox" aria-label="Commands" className="command-palette-list">
        {filtered.map((item, index) => <li
          key={item.id}
          id={`command-option-${item.id}`}
          role="option"
          aria-selected={index === selected}
          data-selected={index === selected || undefined}
          onMouseEnter={() => setSelected(index)}
          onClick={() => choose(item)}
        >
          <span className="command-palette-category">{CATEGORY_LABEL[item.category]}</span>
          <span className="command-palette-copy">
            <strong>{item.label}</strong>
            {item.detail && <small>{item.detail}</small>}
          </span>
        </li>)}
        {!filtered.length && <li className="command-palette-empty" role="status">Nothing matches “{query.trim()}”.</li>}
      </ul>
      <footer className="command-palette-help"><span><kbd>↑</kbd><kbd>↓</kbd> navigate</span><span><kbd>↵</kbd> run</span><span><kbd>⌘K</kbd> toggle</span></footer>
    </div>
  </div>;
}

function countClamp(value: number, count: number): number {
  if (count <= 0) return 0;
  return Math.min(Math.max(value, 0), count - 1);
}
