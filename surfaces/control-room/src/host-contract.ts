export interface Agent { id: string; name: string; created_by: string | null; preset_id: string | null }
export type Schedule =
  | { kind: "once"; at: string }
  | { kind: "cron"; expression: string; timezone: string }
  | { kind: "interval"; every_seconds: number; until?: string | null };
export type AutomationRunStatus = "succeeded" | "failed" | "skipped";
export interface AutomationRun {
  id: string; status: AutomationRunStatus; due_ms: number;
  finished_at_ms?: number | null; failed_tool_calls?: number | null; summary?: string | null;
}
export interface Automation { id: string; agent_id: string; name: string; schedule: Schedule; enabled: boolean;
  revision: number; next_due_ms: number; pending_runs: number; completed_runs: number;
  plugin?: string | null; failed_runs?: number; skipped_runs?: number; last_run?: AutomationRun | null;
  has_check?: boolean; disarm_on_trigger?: boolean | null; last_checked_ms?: number | null;
  last_check_error?: string | null }
export interface Operation { id: string; command_id: string; position: number;
  state: "queued" | "unfinished" | "outcome_unknown" | "waiting" | "completed" | "failed" | "cancelled" }
export type Session = { id: string; agent_id: string | null } & (
  { observation: "unavailable"; reason: string } |
  { observation: "available"; event_count: number; queued_operations: number; active_operation: Operation | null; latest_operation: Operation | null });
export type ConnectionAuthorization = "none" | "oauth" | "credentials" | "unknown";
export interface Connection {
  id: string; catalog_available: boolean; tool_count: number; selected_by_agents: string[];
  name?: string; auth?: ConnectionAuthorization;
}
export interface Plugin { digest: string; name: string; version: string | null }
export interface Skill { digest: string; name: string }
export interface HostSnapshot { host_id: string; agents: Agent[]; sessions: Session[]; automations: Automation[];
  connections: Connection[]; plugins: Plugin[]; skills: Skill[] }

type RecordValue = Record<string, unknown>;
const record = (v: unknown): v is RecordValue => typeof v === "object" && v !== null && !Array.isArray(v);
const text = (v: unknown): v is string => typeof v === "string";
const id = (v: unknown): v is string => text(v) && /^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i.test(v);
const count = (v: unknown): v is number => Number.isSafeInteger(v) && (v as number) >= 0;
const array = (v: unknown, check: (v: unknown) => boolean): boolean => Array.isArray(v) && v.every(check);
const nullable = (v: unknown, check: (v: unknown) => boolean): boolean => v === null || check(v);
function operation(v: unknown): boolean {
  return nullable(v, v => record(v) && id(v.id) && id(v.command_id) && count(v.position) &&
    ["queued", "unfinished", "outcome_unknown", "waiting", "completed", "failed", "cancelled"].includes(v.state as string));
}
function connectionAuth(v: unknown): boolean {
  return v === "none" || v === "oauth" || v === "credentials" || v === "unknown";
}
function optionalField(v: RecordValue, key: string, check: (value: unknown) => boolean): boolean {
  return !Object.hasOwn(v, key) || check(v[key]);
}
function automationRun(v: unknown): boolean {
  if (!record(v) || !id(v.id) || !["succeeded", "failed", "skipped"].includes(v.status as string) || !Number.isSafeInteger(v.due_ms)) return false;
  return optionalField(v, "finished_at_ms", x => x === null || Number.isSafeInteger(x)) &&
    optionalField(v, "failed_tool_calls", x => x === null || count(x)) &&
    optionalField(v, "summary", x => x === null || text(x));
}
function automation(v: unknown): boolean {
  if (!record(v) || !id(v.id) || !id(v.agent_id) || !text(v.name) || !schedule(v.schedule) ||
    typeof v.enabled !== "boolean" || !count(v.revision) || !count(v.next_due_ms) ||
    !count(v.pending_runs) || !count(v.completed_runs)) return false;
  return optionalField(v, "plugin", x => x === null || text(x)) &&
    optionalField(v, "failed_runs", count) && optionalField(v, "skipped_runs", count) &&
    optionalField(v, "last_run", x => x === null || automationRun(x)) &&
    optionalField(v, "has_check", x => typeof x === "boolean") &&
    optionalField(v, "disarm_on_trigger", x => x === null || typeof x === "boolean") &&
    optionalField(v, "last_checked_ms", x => x === null || Number.isSafeInteger(x)) &&
    optionalField(v, "last_check_error", x => x === null || text(x));
}
function schedule(v: unknown): boolean {
  if (!record(v)) return false;
  if (v.kind === "once") return text(v.at) && Number.isFinite(Date.parse(v.at));
  if (v.kind === "interval") {
    const validEvery = count(v.every_seconds) && v.every_seconds >= 5 && v.every_seconds <= 3600;
    const validUntil = v.until === undefined || v.until === null || (text(v.until) && Number.isFinite(Date.parse(v.until)));
    return validEvery && validUntil;
  }
  return v.kind === "cron" && text(v.expression) && text(v.timezone);
}
export function parseHost(value: unknown): HostSnapshot {
  if (!record(value) || !id(value.host_id) ||
    !array(value.agents, v => record(v) && id(v.id) && text(v.name) && nullable(v.created_by, id) && nullable(v.preset_id, text)) ||
    !array(value.sessions, v => record(v) && id(v.id) && nullable(v.agent_id, id) && (
      v.observation === "unavailable" ? text(v.reason) : v.observation === "available" && count(v.event_count) &&
      count(v.queued_operations) && operation(v.active_operation) && operation(v.latest_operation))) ||
    !array(value.automations, automation) ||
    !array(value.connections, v => record(v) && text(v.id) && typeof v.catalog_available === "boolean" && count(v.tool_count) && array(v.selected_by_agents, text) &&
      optionalField(v, "name", text) && optionalField(v, "auth", connectionAuth)) ||
    !array(value.plugins, v => record(v) && text(v.digest) && text(v.name) && nullable(v.version, text)) ||
    !array(value.skills, v => record(v) && text(v.digest) && text(v.name))) {
    throw new Error("The Host returned an incompatible snapshot. Your last received state is preserved.");
  }
  return value as unknown as HostSnapshot;
}
