import { useEffect, useState } from "react";
import { ArrowClockwise, Pulse } from "@phosphor-icons/react";
import { Button } from "@/components/ui/button";
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field";
import type { Controls } from "./host-controls";
import { HEARTBEAT_PRESETS, readHeartbeat, setHeartbeat } from "./host-heartbeat-client";
import { TonePill } from "./host-part-pill";

function presetLabel(hours: number): string {
  return hours === 0 ? "Off" : `${hours}h`;
}

export function HeartbeatSettings({ agentId, controls }: { readonly agentId: string; readonly controls: Controls }) {
  const [hours, setHours] = useState<number | null>(null);
  const [busy, setBusy] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const live = controls.available && !controls.preview;

  useEffect(() => {
    if (!live) {
      setError(null);
      return;
    }
    const controller = new AbortController();
    setError(null);
    readHeartbeat(agentId, fetch, controller.signal)
      .then((value) => { if (!controller.signal.aborted) setHours(value); })
      .catch((failure: unknown) => { if (!controller.signal.aborted) setError(failure instanceof Error ? failure.message : String(failure)); });
    return () => controller.abort();
  }, [agentId, live, attempt]);

  async function save(next: number): Promise<void> {
    if (!live || busy !== null) return;
    setBusy(next);
    setError(null);
    setNotice(null);
    try {
      const saved = await setHeartbeat(controls.hostId, agentId, next);
      setHours(saved);
      setNotice(saved === 0 ? "Heartbeat is off." : `Agent checks in every ${saved} ${saved === 1 ? "hour" : "hours"}.`);
      controls.refresh();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(null);
    }
  }

  return <section className="profile-settings-section" aria-labelledby="profile-heartbeat">
    <div>
      <h3 id="profile-heartbeat" className="font-medium">Heartbeat</h3>
      <p className="mt-1 text-muted-foreground">How often this agent checks in on its own, from off to every 24 hours.</p>
      <div className="mt-3"><TonePill part="loop">Workflow</TonePill></div>
    </div>
    <div className="flex min-w-0 flex-col gap-4">
      {!controls.preview && !controls.available
        ? <p role="status" className="text-sm text-muted-foreground">Heartbeat settings are unavailable while the Host is disconnected.</p>
        : <Field>
          <FieldLabel id="heartbeat-label">Check-in cadence</FieldLabel>
          <FieldContent>
            <div className="flex flex-wrap gap-2" role="group" aria-labelledby="heartbeat-label">
              {HEARTBEAT_PRESETS.map((preset) => <Button
                key={preset}
                type="button"
                size="sm"
                variant={hours === preset ? "default" : "outline"}
                aria-pressed={hours === preset}
                data-hours={preset}
                disabled={!live || busy !== null || hours === null}
                onClick={() => void save(preset)}
              >{busy === preset ? "Saving…" : presetLabel(preset)}</Button>)}
            </div>
            <FieldDescription>{controls.preview ? "Heartbeat settings are available on your live Host." : hours === null ? "Loading current cadence…" : hours === 0 ? "Heartbeat is off." : `Checks in every ${hours} ${hours === 1 ? "hour" : "hours"}.`}</FieldDescription>
          </FieldContent>
        </Field>}
      {error && <div className="flex flex-wrap items-center gap-3 rounded-md border border-destructive/40 p-3 text-sm text-destructive" role="alert">
        <span>{error}</span>
        <Button type="button" variant="outline" size="sm" onClick={() => { setError(null); setAttempt((value) => value + 1); }}><ArrowClockwise data-icon="inline-start" />Retry</Button>
      </div>}
      {notice && <p role="status" className="flex items-center gap-2 text-sm text-muted-foreground"><Pulse size={15} aria-hidden="true" />{notice}</p>}
    </div>
  </section>;
}
