import { useId } from "react";
import { Play } from "@phosphor-icons/react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Switch } from "@/components/ui/switch";
import type { Automation } from "./host-contract";
import { useChange, type Controls } from "./host-controls";
import { scheduleText, timestamp } from "./host-presentation";

function runWord(status: string): string {
  if (status === "failed") return "Failed";
  if (status === "skipped") return "Skipped";
  return "Succeeded";
}

export function ProfileAutomation({ automation, controls }: { automation: Automation; controls: Controls }) {
  const change = useChange(controls, `/v1/host/automations/${automation.id}/enabled`);
  const run = useChange(controls, `/v1/host/automations/${automation.id}/run`);
  const id = useId();
  const lastRun = automation.last_run ?? null;
  const failed = automation.failed_runs ?? 0;
  const skipped = automation.skipped_runs ?? 0;
  const hasCheck = automation.has_check === true;
  return <article className="flex flex-col gap-4 border-b pb-5 last:border-0">
    <Field orientation="horizontal" data-disabled={change.disabled || change.pending}>
      <FieldContent><FieldLabel htmlFor={id}>{automation.name}</FieldLabel><FieldDescription>{scheduleText(automation)}</FieldDescription></FieldContent>
      <Switch id={id} aria-label={`Enable schedule: ${automation.name}`} checked={automation.enabled} disabled={change.disabled || change.pending} onCheckedChange={enabled => void change.save({ expected_revision: automation.revision, enabled })} />
    </Field>
    <div className="flex flex-wrap items-center gap-2">
      <Badge variant="outline">{automation.enabled ? "Enabled" : "Paused"}</Badge>
      <span className="text-xs text-muted-foreground">{automation.enabled ? `Scheduled · Next ${timestamp(automation.next_due_ms)}` : "Quiet · Schedule inactive"}</span>
      {failed > 0 && <Badge variant="destructive">{failed} failed</Badge>}
      {skipped > 0 && <Badge variant="secondary">{skipped} skipped</Badge>}
    </div>
    {lastRun && <div className="flex flex-wrap items-center gap-2 text-sm">
      <Badge variant={lastRun.status === "failed" ? "destructive" : "secondary"}>Last run · {runWord(lastRun.status)}</Badge>
      {lastRun.finished_at_ms != null && <span className="text-xs text-muted-foreground">{timestamp(lastRun.finished_at_ms)}</span>}
      {lastRun.summary && <span className="text-xs text-muted-foreground">{lastRun.summary}</span>}
    </div>}
    {hasCheck && automation.last_check_error && <p className="rounded-md border border-destructive/40 p-3 text-sm text-destructive" role="status">Check failed: {automation.last_check_error}</p>}
    {automation.pending_runs > 0 && <p className="text-sm">{automation.pending_runs} admitted {automation.pending_runs === 1 ? "run" : "runs"}</p>}
    <div className="flex flex-wrap items-center gap-2">
      <Button type="button" variant="outline" size="sm" disabled={controls.preview || !controls.available || run.busy} onClick={() => void run.save({})}>
        <Play data-icon="inline-start" />{run.busy ? "Starting…" : "Run now"}
      </Button>
      {run.notice && <p role="status" className="text-sm text-muted-foreground">{run.notice}</p>}
    </div>
    {change.pending && <Button variant="outline" className="w-fit" disabled={change.disabled} onClick={() => void change.save({ expected_revision: automation.revision, enabled: !automation.enabled })}>Retry saved change</Button>}
    {change.notice && <p role="status" className="text-sm text-muted-foreground">{change.notice}</p>}
    {(change.busy || run.busy) && <p role="status" className="text-sm text-muted-foreground">Saving…</p>}
    <details className="text-xs text-muted-foreground"><summary>Schedule details</summary><div className="mt-3 flex flex-col gap-2">
      <p>Revision {automation.revision} · {automation.completed_runs} completed runs · {automation.pending_runs} pending</p>
      {hasCheck && <p>This schedule is checked before each run{automation.last_checked_ms != null ? ` · last checked ${timestamp(automation.last_checked_ms)}` : ""}.</p>}
      <p>Pausing stops future scheduling. Work already admitted can still complete.</p>
      <code>{automation.id}</code>
    </div></details>
  </article>;
}
