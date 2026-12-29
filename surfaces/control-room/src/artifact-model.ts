import type { TaskEvent } from "@renoa/rcp-client/browser";
import {
  safeArtifactUrl,
  type HostAppState,
  type HostLiveApp,
  type HostSite,
} from "./host-artifacts-client";

export type ArtifactKind = "share" | "site" | "app";
export type ArtifactOrigin = "task" | "host";

export interface ShareArtifact {
  readonly id: string;
  readonly kind: "share";
  readonly origin: "task";
  readonly name: string;
  readonly shareId: string;
  readonly path: string;
  readonly eventId: string | null;
}

export interface SiteArtifact {
  readonly id: string;
  readonly kind: "site";
  readonly origin: ArtifactOrigin;
  readonly name: string;
  readonly path: string;
  readonly url: string | null;
  readonly fileCount: number | null;
  readonly totalBytes: number | null;
  readonly publishedAtMs: number | null;
  readonly eventId: string | null;
}

export interface AppArtifact {
  readonly id: string;
  readonly kind: "app";
  readonly origin: ArtifactOrigin;
  readonly name: string;
  readonly path: string;
  readonly url: string | null;
  readonly state: HostAppState | null;
  readonly failureReason: string | null;
  readonly eventId: string | null;
}

export type PreviewArtifact = ShareArtifact | SiteArtifact | AppArtifact;

const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/;
const SHARE_PATH = /^\/s\/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const SLUG = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const APP_STATE = /\bstate=(running|stopped|failed)\b/;

/** A validated `/s/<uuid>` share path, and nothing else. */
export function safeSharePath(raw: string): string | null {
  const value = raw.trim();
  if (value === "" || CONTROL_CHARACTERS.test(value) || /\s/.test(value)) return null;
  return SHARE_PATH.test(value) ? value : null;
}

/** The share path inside a link href, when that href is Renoa's own share form. */
export function sharePathFromHref(raw: string): string | null {
  return safeSharePath(raw);
}

export function shareArtifact(path: string, name?: string, eventId: string | null = null): ShareArtifact | null {
  const safe = safeSharePath(path);
  if (safe === null) return null;
  const shareId = safe.slice("/s/".length);
  const label = name?.trim();
  return {
    id: `share:${shareId}`,
    kind: "share",
    origin: "task",
    name: label !== undefined && label !== "" ? label : `Shared file ${shareId.slice(0, 8)}`,
    shareId,
    path: safe,
    eventId,
  };
}

export function siteArtifactFromHost(site: HostSite): SiteArtifact {
  return {
    id: `site:${site.name}`,
    kind: "site",
    origin: "host",
    name: site.name,
    path: site.path,
    url: site.url,
    fileCount: site.file_count,
    totalBytes: site.total_bytes,
    publishedAtMs: site.published_at_ms,
    eventId: null,
  };
}

export function appArtifactFromHost(app: HostLiveApp): AppArtifact {
  return {
    id: `app:${app.name}`,
    kind: "app",
    origin: "host",
    name: app.name,
    path: app.path,
    url: app.url,
    state: app.state,
    failureReason: app.failure_reason,
    eventId: null,
  };
}

interface Located {
  readonly kind: "site" | "app";
  readonly name: string;
  readonly path: string;
  readonly state: HostAppState | null;
}

/**
 * Task text can name a site or app, but never supplies its trusted origin: a task-derived mention
 * always carries no url. Only the authenticated Host list may provide an address to frame.
 */
function parseHostedLink(destination: string, state: HostAppState | null): Located | null {
  const trimmed = destination.trim();
  if (trimmed === "" || CONTROL_CHARACTERS.test(trimmed) || /\s/.test(trimmed)) return null;
  let path = trimmed;
  if (!trimmed.startsWith("/")) {
    const safe = safeArtifactUrl(trimmed);
    if (safe === null) return null;
    try {
      path = new URL(safe).pathname;
    } catch {
      return null;
    }
  }
  const site = /^\/sites\/([^/]+)\/$/.exec(path);
  if (site !== null) {
    const name = site[1] ?? "";
    return SLUG.test(name) ? { kind: "site", name, path: `/sites/${name}/`, state: null } : null;
  }
  const app = /^\/apps\/([^/]+)\/$/.exec(path);
  if (app !== null) {
    const name = app[1] ?? "";
    return SLUG.test(name) ? { kind: "app", name, path: `/apps/${name}/`, state } : null;
  }
  return null;
}

interface MarkdownLink {
  readonly index: number;
  readonly label: string;
  readonly destination: string;
}

function markdownLinks(text: string): MarkdownLink[] {
  const links: MarkdownLink[] = [];
  const pattern = /\[([^\]\n]{1,200})\]\(([^)\s]+)\)/g;
  for (const match of text.matchAll(pattern)) {
    links.push({
      index: match.index ?? 0,
      label: (match[1] ?? "").trim(),
      destination: match[2] ?? "",
    });
  }
  return links;
}

function extractShares(text: string, eventId: string | null, push: (artifact: ShareArtifact) => void): void {
  for (const link of markdownLinks(text)) {
    const safe = safeSharePath(link.destination);
    if (safe === null) continue;
    const artifact = shareArtifact(safe, link.label, eventId);
    if (artifact !== null) push(artifact);
  }
  const raw = /(^|[\s([{"'])(\/s\/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?![0-9a-z-])/gi;
  for (const match of text.matchAll(raw)) {
    const safe = safeSharePath(match[2] ?? "");
    if (safe === null) continue;
    const artifact = shareArtifact(safe, undefined, eventId);
    if (artifact !== null) push(artifact);
  }
}

function hostedFromText(text: string): Located[] {
  const found: Located[] = [];
  const seen = new Set<string>();
  const add = (located: Located | null) => {
    if (located === null) return;
    const key = `${located.kind}:${located.name}`;
    if (seen.has(key)) return;
    seen.add(key);
    found.push(located);
  };
  for (const link of markdownLinks(text)) {
    add(parseHostedLink(link.destination, null));
  }
  const absolute = /https?:\/\/[^\s)\]`"']+/gi;
  for (const match of text.matchAll(absolute)) {
    add(parseHostedLink((match[0] ?? "").replace(/[.,;:]+$/, ""), null));
  }
  return found;
}

function extractHosted(
  text: string,
  eventId: string | null,
  kind: "site" | "app",
  push: (artifact: PreviewArtifact) => void,
  stateOverride?: HostAppState | null,
): void {
  if (kind === "app") {
    for (const line of text.split("\n")) {
      const stateMatch = APP_STATE.exec(line);
      const state = stateOverride ?? (stateMatch ? (stateMatch[1] as HostAppState) : null);
      for (const located of hostedFromText(line)) {
        if (located.kind !== "app") continue;
        push(appFromLocated(located, eventId, state, null));
      }
    }
    return;
  }
  for (const located of hostedFromText(text)) {
    if (located.kind !== "site") continue;
    push(siteFromLocated(located, eventId, ""));
  }
}

function siteFromLocated(located: Located, eventId: string | null, _label: string): SiteArtifact {
  return {
    id: `site:${located.name}`,
    kind: "site",
    origin: "task",
    name: located.name,
    path: located.path,
    url: null,
    fileCount: null,
    totalBytes: null,
    publishedAtMs: null,
    eventId,
  };
}

function appFromLocated(located: Located, eventId: string | null, state: HostAppState | null, failureReason: string | null): AppArtifact {
  return {
    id: `app:${located.name}`,
    kind: "app",
    origin: "task",
    name: located.name,
    path: located.path,
    url: null,
    state: state ?? located.state,
    failureReason,
    eventId,
  };
}

function preferNewer(previous: PreviewArtifact | undefined, next: PreviewArtifact): PreviewArtifact {
  if (previous === undefined) return next;
  if (previous.kind === "share" && next.kind === "share") {
    return next.name.startsWith("Shared file ") && !previous.name.startsWith("Shared file ")
      ? { ...next, name: previous.name }
      : next;
  }
  if (previous.kind === "site" && next.kind === "site") {
    return {
      ...next,
      url: null,
      fileCount: next.fileCount ?? previous.fileCount,
      totalBytes: next.totalBytes ?? previous.totalBytes,
      publishedAtMs: next.publishedAtMs ?? previous.publishedAtMs,
    };
  }
  if (previous.kind === "app" && next.kind === "app") {
    return {
      ...next,
      url: null,
      state: next.state ?? previous.state,
      failureReason: next.failureReason ?? previous.failureReason,
    };
  }
  return next;
}

/** Newest-first artifacts found in durable task events. */
export function extractTaskArtifacts(events: readonly TaskEvent[]): PreviewArtifact[] {
  const ordered = new Map<string, { artifact: PreviewArtifact; order: number }>();
  const tools = new Map<string, string>();
  let order = 0;
  function push(artifact: PreviewArtifact): void {
    const key = artifact.id;
    const existing = ordered.get(key);
    ordered.set(key, {
      artifact: preferNewer(existing?.artifact, artifact),
      // First sighting keeps its place, so re-mentioning an old artifact never makes it newest.
      order: existing?.order ?? order++,
    });
  }
  for (const record of events) {
    if (record.kind.type !== "execution_event") continue;
    const eventId = record.kind.event.eventId;
    const kind = record.kind.event.kind;
    if (kind.type === "tool_started") {
      tools.set(kind.call_id, kind.name.trim().toLocaleLowerCase());
      continue;
    }
    if (kind.type === "assistant_message") {
      extractShares(kind.text, eventId, push);
      for (const line of kind.text.split("\n")) {
        const stateMatch = APP_STATE.exec(line);
        for (const located of hostedFromText(line)) {
          if (located.kind === "site") push(siteFromLocated(located, eventId, ""));
          else push(appFromLocated(located, eventId, stateMatch ? (stateMatch[1] as HostAppState) : null, null));
        }
      }
      continue;
    }
    if (kind.type !== "tool_finished" || kind.is_error) continue;
    const name = tools.get(kind.call_id);
    if (name === "share_file" || name === undefined) {
      extractShares(kind.output, eventId, push);
    }
    if (name === "site_manage") {
      extractHosted(kind.output, eventId, "site", push);
    }
    if (name === "app_manage") {
      extractHosted(kind.output, eventId, "app", push);
    }
  }
  return [...ordered.values()]
    .sort((left, right) => right.order - left.order)
    .map((entry) => entry.artifact);
}

export function newestTaskArtifactId(taskArtifacts: readonly PreviewArtifact[]): string | null {
  return taskArtifacts[0]?.id ?? null;
}

/**
 * Host lists are authoritative once loaded; before they load (or when their read fails), task
 * events still provide previewable sites and apps.
 */
export function mergeArtifacts(
  taskArtifacts: readonly PreviewArtifact[],
  sites: readonly HostSite[] | null,
  apps: readonly HostLiveApp[] | null,
): PreviewArtifact[] {
  const shares = taskArtifacts.filter((artifact): artifact is ShareArtifact => artifact.kind === "share");
  const taskSites = taskArtifacts.filter((artifact): artifact is SiteArtifact => artifact.kind === "site");
  const taskApps = taskArtifacts.filter((artifact): artifact is AppArtifact => artifact.kind === "app");
  const siteArtifacts = sites === null
    ? taskSites
    : [...sites].sort((left, right) => right.published_at_ms - left.published_at_ms).map(siteArtifactFromHost);
  const appArtifacts = apps === null
    ? taskApps
    : [...apps].sort((left, right) =>
      Number(right.state === "running") - Number(left.state === "running") ||
      right.updated_at_ms - left.updated_at_ms ||
      left.name.localeCompare(right.name)).map(appArtifactFromHost);
  return [...shares, ...siteArtifacts, ...appArtifacts];
}

export interface ArtifactPanelState {
  readonly open: boolean;
  readonly selectedId: string | null;
  readonly pinnedId: string | null;
  readonly dismissed: boolean;
  readonly lastTaskArtifactId: string | null;
}

export const initialArtifactPanelState: ArtifactPanelState = {
  open: false,
  selectedId: null,
  pinnedId: null,
  dismissed: false,
  lastTaskArtifactId: null,
};

export type ArtifactPanelAction =
  | {
      readonly type: "sync";
      readonly artifacts: readonly PreviewArtifact[];
      readonly newestTaskArtifactId: string | null;
    }
  | { readonly type: "select"; readonly id: string }
  | { readonly type: "dismiss" }
  | { readonly type: "open"; readonly artifacts: readonly PreviewArtifact[] };

function availableOrFirst(artifacts: readonly PreviewArtifact[], ids: (string | null)[]): string | null {
  const present = new Set(artifacts.map((artifact) => artifact.id));
  return ids.find((id): id is string => id !== null && present.has(id)) ?? artifacts[0]?.id ?? null;
}

export function reduceArtifactPanel(
  state: ArtifactPanelState,
  action: ArtifactPanelAction,
): ArtifactPanelState {
  if (action.type === "select") {
    return { ...state, open: true, selectedId: action.id, pinnedId: action.id, dismissed: false };
  }
  if (action.type === "dismiss") {
    return { ...state, open: false, pinnedId: null, dismissed: true };
  }
  if (action.type === "open") {
    const selectedId = availableOrFirst(action.artifacts, [state.pinnedId, state.selectedId]);
    return { ...state, open: true, selectedId, dismissed: false };
  }
  const { artifacts, newestTaskArtifactId } = action;
  const selectedId = availableOrFirst(artifacts, [state.selectedId, state.pinnedId]);
  const freshTaskArtifact = newestTaskArtifactId !== null && newestTaskArtifactId !== state.lastTaskArtifactId;
  if (freshTaskArtifact) {
    if (state.pinnedId !== null) {
      return {
        ...state,
        open: true,
        dismissed: false,
        selectedId: availableOrFirst(artifacts, [state.pinnedId, newestTaskArtifactId]),
        lastTaskArtifactId: newestTaskArtifactId,
      };
    }
    const present = artifacts.some((artifact) => artifact.id === newestTaskArtifactId);
    return {
      ...state,
      open: true,
      dismissed: false,
      selectedId: present ? newestTaskArtifactId : selectedId,
      lastTaskArtifactId: newestTaskArtifactId,
    };
  }
  return {
    ...state,
    selectedId: state.selectedId !== null && artifacts.some((artifact) => artifact.id === state.selectedId)
      ? state.selectedId
      : selectedId,
    lastTaskArtifactId: newestTaskArtifactId ?? state.lastTaskArtifactId,
  };
}
